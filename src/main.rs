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
use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, HANDLE, HWND};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, KillTimer, PostQuitMessage, SetTimer, TranslateMessage, MSG,
    WM_TIMER,
};

use crate::tray::TrayController;
use crate::types::{AppConfig, AppEvent, NetworkState, TargetWarpAction, WarpStatus};

const UI_TIMER_INTERVAL_MS: u32 = 250;
const STATUS_POLL_INTERVAL: Duration = Duration::from_secs(5);
const CONNECTING_RECHECK_DELAY: Duration = Duration::from_millis(1200);

/// Guarda RAII para el mutex de instancia única de Win32.
struct SingleInstanceGuard {
    handle: HANDLE,
}

impl SingleInstanceGuard {
    /// Intenta adquirir el mutex global de instancia única.
    /// Devuelve `Ok(None)` si ya existe otra instancia en ejecución.
    fn try_acquire() -> anyhow::Result<Option<Self>> {
        // SAFETY: Crea un mutex nombrado en el espacio de sesión local del usuario.
        let handle = unsafe {
            CreateMutexW(
                None,
                false,
                w!("Local\\WarpAutoGuard_SingleInstance_Mutex"),
            )?
        };

        // SAFETY: Consulta inmediatamente el último error Win32 tras `CreateMutexW`.
        let last_err = unsafe { GetLastError() };
        if last_err == ERROR_ALREADY_EXISTS {
            // SAFETY: Libera el descriptor duplicado antes de salir.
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
            // SAFETY: Libera el handle del mutex adquirido al iniciar la aplicación.
            unsafe {
                let _ = CloseHandle(self.handle);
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
                let _ = warp::apply_action(action);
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
    network: NetworkState,
    warp_status: WarpStatus,
    tray: TrayController,
    warp_worker: WarpWorker,
    last_status_poll: Instant,
}

impl AppState {
    fn apply_policy(&self) {
        let Some(target) = config::target_warp_action(&self.config, self.network.as_ref()) else {
            return;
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
        let _ = self
            .tray
            .update(&self.warp_status, self.network.as_ref(), &self.config);
    }

    fn handle_event(&mut self, event: AppEvent) -> bool {
        match event {
            AppEvent::NetworkChanged(new_network) => {
                if self.network != new_network {
                    self.network = new_network;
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
                let should_toggle = self
                    .network
                    .as_ref()
                    .is_some_and(|net| net.category.is_private());
                if should_toggle {
                    if let Some(net) = self.network.as_ref() {
                        config::toggle_forced_private_network(&mut self.config, &net.name);
                        let _ = config::save_config(&self.config);
                        self.apply_policy();
                        self.sync_tray();
                    }
                }
            }
            AppEvent::ToggleDohOnTrusted => {
                self.config.use_doh_on_trusted = !self.config.use_doh_on_trusted;
                let _ = config::save_config(&self.config);
                self.apply_policy();
                self.sync_tray();
            }
            AppEvent::TogglePause => {
                self.config.paused = !self.config.paused;
                let _ = config::save_config(&self.config);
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

    let config = config::load_config().unwrap_or_default();
    let initial_warp_status =
        warp::get_status().unwrap_or_else(|e| WarpStatus::Unknown(e.to_string()));
    let initial_network = network::current_network().unwrap_or(None);

    let tray = TrayController::new()?;
    let (event_tx, event_rx) = mpsc::channel::<AppEvent>();
    let _network_monitor = network::start_network_monitor(event_tx.clone())?;
    let warp_worker = WarpWorker::spawn(event_tx)?;

    let mut state = AppState {
        config,
        network: initial_network,
        warp_status: initial_warp_status,
        tray,
        warp_worker,
        last_status_poll: Instant::now(),
    };

    state.apply_policy();
    state.sync_tray();

    // Temporizador Win32 ligero para drenar eventos de canal/menú sin consumir CPU en reposo.
    // SAFETY: Crea un temporizador en la cola de mensajes del hilo actual.
    let timer_id = unsafe { SetTimer(None, 0, UI_TIMER_INTERVAL_MS, None) };

    let mut msg = MSG::default();
    loop {
        // SAFETY: Bucle principal estándar de mensajes Win32 para el tray icon y menú `muda`.
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            break;
        }

        // SAFETY: Despacha primero los mensajes Win32 para que `tray-icon` y `muda` procesen sus callbacks.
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

    if timer_id != 0 {
        // SAFETY: Libera el temporizador asociado al hilo actual.
        unsafe {
            let _ = KillTimer(None, timer_id);
        }
    }

    Ok(())
}

fn main() {
    let _ = run_app();
}
