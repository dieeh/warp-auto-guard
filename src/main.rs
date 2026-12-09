#![windows_subsystem = "windows"]

pub mod config;
pub mod network;
pub mod tray;
pub mod types;
pub mod warp;

use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::core::w;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ACCESS_DENIED, ERROR_ALREADY_EXISTS, HANDLE, HWND,
};
use windows::Win32::System::LibraryLoader::{
    SetDefaultDllDirectories, LOAD_LIBRARY_SEARCH_SYSTEM32,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, KillTimer, PostQuitMessage, SetTimer, TranslateMessage, MSG,
    WM_TIMER,
};

use crate::tray::TrayController;
use crate::types::{AppConfig, AppEvent, NetworkCategory, NetworkInfo, TargetWarpAction, WarpStatus};

const UI_TIMER_INTERVAL_MS: u32 = 250;
const STATUS_POLL_INTERVAL: Duration = Duration::from_secs(5);
const CONNECTING_RECHECK_DELAY: Duration = Duration::from_millis(1200);

/// Restringe la resolución dinámica de DLLs a `%SystemRoot%\System32` para mitigar DLL Sideloading.
fn harden_dll_search_order() {
    // SAFETY: `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` solo modifica la política de
    // búsqueda de DLLs del proceso actual antes de cargar componentes COM/Win32 adicionales.
    if let Err(err) = unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) } {
        eprintln!("WarpAutoGuard: no se pudo endurecer el orden de búsqueda de DLLs ({err:?})");
    }
}

/// Guarda RAII para el mutex de instancia única de Win32.
struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    /// Intenta adquirir el mutex de instancia única en el espacio `Local\`.
    /// Devuelve `Ok(None)` si ya existe otra instancia (`ERROR_ALREADY_EXISTS` o `ERROR_ACCESS_DENIED`).
    fn try_acquire() -> anyhow::Result<Option<Self>> {
        // SAFETY: `CreateMutexW` recibe un nombre UTF-16 estático válido (`Local\...`) y atributos nulos.
        let result = unsafe {
            CreateMutexW(
                None,
                false,
                w!("Local\\WarpAutoGuard_SingleInstance_Mutex"),
            )
        };

        let handle = match result {
            Ok(h) => h,
            Err(err) if err.code() == ERROR_ACCESS_DENIED.to_hresult() => return Ok(None),
            Err(err) => return Err(err.into()),
        };

        // SAFETY: `GetLastError` consulta de forma inmediata el código de Win32 tras `CreateMutexW`.
        let last_err = unsafe { GetLastError() };
        if last_err == ERROR_ALREADY_EXISTS {
            // SAFETY: `handle` es un descriptor válido recién abierto por `CreateMutexW`.
            unsafe {
                let _ = CloseHandle(handle);
            }
            return Ok(None);
        }

        Ok(Some(Self { handle }))
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: Libera el descriptor del mutex adquirido exitosamente por esta instancia.
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// Guarda RAII para el temporizador Win32 del bucle principal.
struct MainTimerGuard {
    timer_id: usize,
}

impl Drop for MainTimerGuard {
    fn drop(&mut self) {
        if self.timer_id != 0 {
            // SAFETY: `timer_id` fue creado mediante `SetTimer(None, ...)` en este hilo Win32.
            unsafe {
                let _ = KillTimer(None, self.timer_id);
            }
        }
    }
}

/// Comandos ejecutados secuencialmente en el hilo trabajador de `warp-cli`.
enum WarpCommand {
    Refresh,
    Apply(TargetWarpAction),
    Shutdown,
}

/// Administra un hilo dedicado para invocar `warp-cli` sin bloquear el bucle Win32.
struct WarpWorker {
    tx: mpsc::Sender<WarpCommand>,
    handle: Option<JoinHandle<()>>,
}

impl WarpWorker {
    fn spawn(event_tx: mpsc::Sender<AppEvent>) -> anyhow::Result<Self> {
        let (cmd_tx, cmd_rx) = mpsc::channel::<WarpCommand>();
        let handle = thread::Builder::new()
            .name("warp-cli-worker".to_string())
            .spawn(move || run_warp_worker(cmd_rx, event_tx))?;

        Ok(Self {
            tx: cmd_tx,
            handle: Some(handle),
        })
    }

    fn send(&self, cmd: WarpCommand) {
        let _ = self.tx.send(cmd);
    }
}

impl Drop for WarpWorker {
    fn drop(&mut self) {
        let _ = self.tx.send(WarpCommand::Shutdown);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_warp_worker(cmd_rx: mpsc::Receiver<WarpCommand>, event_tx: mpsc::Sender<AppEvent>) {
    let mut pending_recheck = false;

    loop {
        let next_cmd = if pending_recheck {
            match cmd_rx.recv_timeout(CONNECTING_RECHECK_DELAY) {
                Ok(cmd) => cmd,
                Err(RecvTimeoutError::Timeout) => WarpCommand::Refresh,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        } else {
            match cmd_rx.recv() {
                Ok(cmd) => cmd,
                Err(_) => break,
            }
        };

        // Si llegan múltiples comandos seguidos, procesa primero Shutdown o colapsa al último.
        let mut latest_cmd = next_cmd;
        while let Ok(newer) = cmd_rx.try_recv() {
            if matches!(latest_cmd, WarpCommand::Shutdown) {
                break;
            }
            latest_cmd = newer;
        }

        match latest_cmd {
            WarpCommand::Shutdown => break,
            WarpCommand::Apply(action) => {
                if let Err(err) = warp::apply_action(action) {
                    eprintln!("WarpAutoGuard: error aplicando acción WARP ({err:#})");
                }
            }
            WarpCommand::Refresh => {}
        }

        let status = match warp::get_status() {
            Ok(status) => status,
            Err(err) => WarpStatus::Unknown(err.to_string()),
        };

        let is_connecting = matches!(status, WarpStatus::Connecting);
        if event_tx.send(AppEvent::WarpStatusChanged(status)).is_err() {
            break;
        }
        pending_recheck = is_connecting;
    }
}

struct AppState {
    config: AppConfig,
    networks: Vec<NetworkInfo>,
    network_query_failed: bool,
    warp_status: WarpStatus,
    tray: TrayController,
    warp_worker: WarpWorker,
    last_status_poll: Instant,
}

impl AppState {
    fn apply_policy(&self) {
        if self.config.paused {
            return;
        }

        let target = if self.network_query_failed {
            // Evaluación fail-closed ante fallo al consultar interfaces de red.
            TargetWarpAction::FullWarp
        } else {
            let Some(action) = config::target_warp_action_for_networks(&self.config, &self.networks)
            else {
                return;
            };
            action
        };

        let already_satisfied = match target {
            TargetWarpAction::FullWarp => matches!(self.warp_status, WarpStatus::ConnectedWarp),
            TargetWarpAction::DnsOnly => matches!(self.warp_status, WarpStatus::ConnectedDoh),
            TargetWarpAction::Disconnect => matches!(self.warp_status, WarpStatus::Disconnected),
        };

        if !already_satisfied {
            self.warp_worker.send(WarpCommand::Apply(target));
        }
    }

    fn sync_tray(&mut self) {
        let display_network = if self.network_query_failed {
            None
        } else {
            config::select_display_network(&self.config, &self.networks)
        };
        let allow_force_private = !self.network_query_failed
            && !self
                .networks
                .iter()
                .any(|net| net.category == NetworkCategory::Public);

        let _ = self.tray.update(
            &self.warp_status,
            display_network,
            &self.config,
            allow_force_private,
        );
    }

    fn handle_event(&mut self, event: AppEvent) -> bool {
        match event {
            AppEvent::NetworkChanged(new_networks) => {
                if self.network_query_failed || self.networks != new_networks {
                    self.networks = new_networks;
                    self.network_query_failed = false;
                    self.apply_policy();
                    self.sync_tray();
                }
            }
            AppEvent::NetworkQueryFailed => {
                if !self.network_query_failed {
                    self.network_query_failed = true;
                    self.apply_policy();
                    self.sync_tray();
                }
            }
            AppEvent::WarpStatusChanged(new_status) => {
                if self.warp_status != new_status {
                    self.warp_status = new_status;
                    self.sync_tray();
                }
            }
            AppEvent::ToggleForcePrivateNetwork => {
                let has_public = self
                    .networks
                    .iter()
                    .any(|net| net.category == NetworkCategory::Public);
                if !self.network_query_failed && !has_public {
                    if let Some(net) = config::select_display_network(&self.config, &self.networks)
                    {
                        if net.category.is_private() {
                            let target_name = net.name.clone();
                            config::toggle_forced_private_network(&mut self.config, &target_name);
                            if let Err(err) = config::save_config(&self.config) {
                                eprintln!("WarpAutoGuard: error guardando config.toml ({err:#})");
                            }
                            self.apply_policy();
                            self.sync_tray();
                        }
                    }
                }
            }
            AppEvent::ToggleDohOnTrusted => {
                self.config.use_doh_on_trusted = !self.config.use_doh_on_trusted;
                if let Err(err) = config::save_config(&self.config) {
                    eprintln!("WarpAutoGuard: error guardando config.toml ({err:#})");
                }
                self.apply_policy();
                self.sync_tray();
            }
            AppEvent::TogglePause => {
                self.config.paused = !self.config.paused;
                if let Err(err) = config::save_config(&self.config) {
                    eprintln!("WarpAutoGuard: error guardando config.toml ({err:#})");
                }
                if !self.config.paused {
                    self.apply_policy();
                }
                self.sync_tray();
            }
            AppEvent::Quit => return true,
        }

        false
    }
}

fn run_app() -> anyhow::Result<()> {
    let Some(_instance_guard) = SingleInstanceGuard::try_acquire()? else {
        return Ok(());
    };

    let config = config::load_config_safe();
    let initial_warp_status =
        warp::get_status().unwrap_or_else(|e| WarpStatus::Unknown(e.to_string()));
    let (initial_networks, initial_query_failed) = match network::current_networks() {
        Ok(nets) => (nets, false),
        Err(err) => {
            eprintln!("WarpAutoGuard: error consultando red inicial ({err:#}); aplicando fail-closed");
            (Vec::new(), true)
        }
    };

    let tray = TrayController::new()?;
    let (event_tx, event_rx) = mpsc::channel::<AppEvent>();
    let _network_monitor = network::start_network_monitor(event_tx.clone())?;
    let warp_worker = WarpWorker::spawn(event_tx)?;

    let mut state = AppState {
        config,
        networks: initial_networks,
        network_query_failed: initial_query_failed,
        warp_status: initial_warp_status,
        tray,
        warp_worker,
        last_status_poll: Instant::now(),
    };

    state.apply_policy();
    state.sync_tray();

    // SAFETY: Crea un temporizador sin ventana en la cola de mensajes del hilo actual;
    // `_timer_guard` garantiza invocar `KillTimer` al salir del ámbito.
    let timer_id = unsafe { SetTimer(None, 0, UI_TIMER_INTERVAL_MS, None) };
    let _timer_guard = MainTimerGuard { timer_id };

    let mut msg = MSG::default();
    loop {
        // SAFETY: `msg` es un `MSG` válido en pila; `GetMessageW` procesa mensajes Win32/tray/muda.
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            break;
        }

        // SAFETY: Despacha primero mensajes Win32 para que `tray-icon` y `muda` procesen sus callbacks.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let mut should_quit = false;

        while let Some(menu_event) = state.tray.poll_menu_event() {
            if state.handle_event(menu_event) {
                should_quit = true;
                break;
            }
        }

        if !should_quit {
            while let Ok(app_event) = event_rx.try_recv() {
                if state.handle_event(app_event) {
                    should_quit = true;
                    break;
                }
            }
        }

        if !should_quit
            && msg.message == WM_TIMER
            && msg.hwnd == HWND::default()
            && msg.wParam.0 == timer_id
            && state.last_status_poll.elapsed() >= STATUS_POLL_INTERVAL
        {
            state.last_status_poll = Instant::now();
            state.warp_worker.send(WarpCommand::Refresh);
        }

        if should_quit {
            // SAFETY: Solicita la salida limpia del bucle `GetMessageW`.
            unsafe {
                PostQuitMessage(0);
            }
            break;
        }
    }

    Ok(())
}

fn main() {
    harden_dll_search_order();
    if let Err(err) = run_app() {
        eprintln!("WarpAutoGuard: error fatal en ejecución ({err:#})");
    }
}
