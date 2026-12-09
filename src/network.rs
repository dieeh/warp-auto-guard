use std::sync::{mpsc, Arc, Mutex};
use std::thread::{self, JoinHandle};

use windows::core::{implement, IUnknown, Interface};
use windows::Win32::Foundation::{
    HWND, LPARAM, RPC_E_CHANGED_MODE, S_FALSE, S_OK, WPARAM,
};
use windows::Win32::Networking::NetworkListManager::{
    IEnumNetworks, INetwork, INetworkListManager, INetworkListManagerEvents,
    INetworkListManagerEvents_Impl, NetworkListManager, NLM_CONNECTIVITY,
    NLM_ENUM_NETWORK_CONNECTED, NLM_NETWORK_CATEGORY,
    NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED, NLM_NETWORK_CATEGORY_PRIVATE,
    NLM_NETWORK_CATEGORY_PUBLIC,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IConnectionPoint,
    IConnectionPointContainer, CLSCTX_ALL, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, KillTimer, PeekMessageW, PostThreadMessageW,
    SetTimer, TranslateMessage, MSG, PM_NOREMOVE, WM_QUIT, WM_TIMER, WM_USER,
};

use crate::types::{AppEvent, NetworkCategory, NetworkInfo};

/// Intervalo de respaldo (en milisegundos) para detectar cambios de categoría de red sin evento de conectividad.
const NETWORK_POLL_INTERVAL_MS: u32 = 1500;
/// Límite defensivo de interfaces enumeradas por consulta COM para evitar bucles anómalos.
const MAX_ENUMERATED_NETWORKS: usize = 256;

/// Guarda RAII para inicializar y liberar COM en modo STA en el hilo actual.
struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    /// Inicializa COM en el hilo actual con `COINIT_APARTMENTTHREADED`.
    /// Si COM ya estaba inicializado en otro modo (`RPC_E_CHANGED_MODE`), no falla y evita llamar a `CoUninitialize`.
    fn init_sta() -> anyhow::Result<Self> {
        // SAFETY: `CoInitializeEx(None, COINIT_APARTMENTTHREADED)` es seguro de invocar una vez por hilo;
        // solo marcamos `should_uninit = true` si esta llamada devolvió `S_OK` o `S_FALSE`.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(anyhow::anyhow!(
                "No se pudo inicializar COM en modo STA: {hr:?}"
            ))
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Balancea únicamente una inicialización COM exitosa previa en este mismo hilo STA
            // y se destruye después de liberar todos los punteros/suscripciones COM locales.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Guarda RAII para desuscribir `INetworkListManagerEvents` al salir del bucle.
struct ConnectionPointGuard {
    connection_point: IConnectionPoint,
    cookie: u32,
}

impl Drop for ConnectionPointGuard {
    fn drop(&mut self) {
        // SAFETY: `connection_point` pertenece al apartamento STA actual y `cookie` proviene de
        // una llamada `Advise` exitosa previa que aún no fue revocada.
        unsafe {
            let _ = self.connection_point.Unadvise(self.cookie);
        }
    }
}

/// Guarda RAII para liberar el temporizador Win32 del hilo observador.
struct ThreadTimerGuard {
    timer_id: usize,
}

impl Drop for ThreadTimerGuard {
    fn drop(&mut self) {
        if self.timer_id != 0 {
            // SAFETY: `timer_id` fue devuelto por `SetTimer(None, ...)` en este mismo hilo Win32.
            unsafe {
                let _ = KillTimer(None, self.timer_id);
            }
        }
    }
}

/// Convierte una categoría NLM de Windows en `NetworkCategory` con respaldo fail-closed a `Public`.
fn map_network_category(category: NLM_NETWORK_CATEGORY) -> NetworkCategory {
    match category {
        NLM_NETWORK_CATEGORY_PRIVATE => NetworkCategory::Private,
        NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED => NetworkCategory::DomainAuthenticated,
        NLM_NETWORK_CATEGORY_PUBLIC => NetworkCategory::Public,
        _ => NetworkCategory::Public,
    }
}

/// Enumera todas las redes activas conectadas a Internet de forma *fail-closed*.
///
/// Ante errores individuales de consulta en una interfaz (conectividad o categoría), asume
/// `NetworkCategory::Public` para nunca degradar silenciosamente la protección.
fn query_active_networks(manager: &INetworkListManager) -> anyhow::Result<Vec<NetworkInfo>> {
    // SAFETY: `manager` es una instancia COM válida en el apartamento STA del hilo actual.
    let networks: IEnumNetworks = unsafe { manager.GetNetworks(NLM_ENUM_NETWORK_CONNECTED)? };
    let mut active = Vec::new();

    for _ in 0..MAX_ENUMERATED_NETWORKS {
        let mut batch: [Option<INetwork>; 1] = [None];
        let mut fetched: u32 = 0;

        // SAFETY: `batch` tiene capacidad exacta para 1 `INetwork` y `fetched` apunta a un `u32` válido en pila.
        unsafe { networks.Next(&mut batch, Some(&mut fetched))? };
        if fetched == 0 {
            break;
        }

        let Some(network) = batch.first_mut().and_then(Option::take) else {
            continue;
        };

        // SAFETY: `network` es un puntero COM válido con conteo de referencias administrado por `windows-core`.
        let internet_check = unsafe { network.IsConnectedToInternet() };
        let force_fail_closed = match internet_check {
            Ok(flag) => {
                if !flag.as_bool() {
                    continue;
                }
                false
            }
            Err(_) => true,
        };

        // SAFETY: `GetName` devuelve un `BSTR` propiedad del llamador; `windows_core::BSTR` invoca
        // `SysFreeString` automáticamente en `Drop`, permaneciendo válido mientras viva `name_bstr`.
        let name = match unsafe { network.GetName() } {
            Ok(name_bstr) => {
                let raw = name_bstr.display().to_string();
                crate::config::sanitize_network_name(&raw)
                    .unwrap_or_else(|| "Red desconocida".to_string())
            }
            Err(_) => "Red desconocida".to_string(),
        };

        let category = if force_fail_closed {
            NetworkCategory::Public
        } else {
            // SAFETY: `network` sigue siendo válido dentro del mismo apartamento COM STA.
            match unsafe { network.GetCategory() } {
                Ok(raw_category) => map_network_category(raw_category),
                Err(_) => NetworkCategory::Public,
            }
        };

        active.push(NetworkInfo { name, category });
    }

    Ok(active)
}

/// Selecciona la red de mayor riesgo (priorizando cualquier red `Public`) para consultas puntuales.
pub fn select_highest_risk_network(networks: &[NetworkInfo]) -> Option<NetworkInfo> {
    networks
        .iter()
        .find(|net| net.category == NetworkCategory::Public)
        .cloned()
        .or_else(|| networks.first().cloned())
}

/// Consulta todas las redes activas con salida a Internet en el momento actual.
pub fn current_networks() -> anyhow::Result<Vec<NetworkInfo>> {
    let _com = ComGuard::init_sta()?;

    // SAFETY: Crea una instancia local de `NetworkListManager` tras inicializar COM STA en este hilo.
    let manager: INetworkListManager =
        unsafe { CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)? };

    query_active_networks(&manager)
}

/// Consulta la red activa de mayor riesgo conectada a Internet en el momento actual.
pub fn current_network() -> anyhow::Result<Option<NetworkInfo>> {
    let networks = current_networks()?;
    Ok(select_highest_risk_network(&networks))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MonitorSnapshot {
    Networks(Vec<NetworkInfo>),
    QueryFailed,
}

/// Estado compartido entre el sink de eventos COM y el temporizador del hilo observador.
struct MonitorContext {
    manager: INetworkListManager,
    sender: mpsc::Sender<AppEvent>,
    last_state: Mutex<MonitorSnapshot>,
}

// SAFETY: `MonitorContext` se crea y utiliza exclusivamente dentro del hilo STA propietario de
// `manager`; ningún otro hilo accede a los punteros COM contenidos ni desreferencia `manager`.
unsafe impl Send for MonitorContext {}
// SAFETY: Los callbacks de `INetworkListManagerEvents` y `WM_TIMER` se despachan únicamente en el
// hilo STA propietario mediante la cola de mensajes Win32.
unsafe impl Sync for MonitorContext {}

impl MonitorContext {
    fn refresh_and_notify(&self) {
        let next_snapshot = match query_active_networks(&self.manager) {
            Ok(networks) => MonitorSnapshot::Networks(networks),
            Err(err) => {
                eprintln!("WarpAutoGuard: error consultando redes COM ({err:#}); aplicando fail-closed");
                MonitorSnapshot::QueryFailed
            }
        };

        let mut guard = match self.last_state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };

        if *guard != next_snapshot {
            *guard = next_snapshot.clone();
            match next_snapshot {
                MonitorSnapshot::Networks(nets) => {
                    let _ = self.sender.send(AppEvent::NetworkChanged(nets));
                }
                MonitorSnapshot::QueryFailed => {
                    let _ = self.sender.send(AppEvent::NetworkQueryFailed);
                }
            }
        }
    }
}

/// Receptor de eventos COM `INetworkListManagerEvents` para cambios de conectividad.
#[implement(INetworkListManagerEvents)]
struct NetworkEventsSink {
    context: Arc<MonitorContext>,
}

impl INetworkListManagerEvents_Impl for NetworkEventsSink_Impl {
    fn ConnectivityChanged(
        &self,
        _newconnectivity: NLM_CONNECTIVITY,
    ) -> windows::core::Result<()> {
        self.context.refresh_and_notify();
        Ok(())
    }
}

/// Guarda de ciclo de vida del hilo observador de cambios de red.
///
/// Al destruirse (`Drop`), envía `WM_QUIT` al hilo observador y espera su finalización con `join()`.
pub struct NetworkMonitorGuard {
    thread_id: u32,
    handle: Option<JoinHandle<()>>,
}

impl Drop for NetworkMonitorGuard {
    fn drop(&mut self) {
        if self.thread_id != 0 {
            // SAFETY: `thread_id` corresponde al hilo Win32 del observador mientras vivió su bucle;
            // `PostThreadMessageW` con `WM_QUIT` es segura aunque el hilo ya haya salido.
            unsafe {
                let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }

        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Inicia un hilo STA dedicado para monitorear cambios de red y de categoría en Windows.
///
/// Emite inmediatamente el estado inicial mediante `AppEvent::NetworkChanged` (o
/// `AppEvent::NetworkQueryFailed` si falla la consulta inicial), registra un sink
/// `INetworkListManagerEvents` y ejecuta un bucle Win32 con respaldo de 1.5 segundos.
pub fn start_network_monitor(
    sender: mpsc::Sender<AppEvent>,
) -> anyhow::Result<NetworkMonitorGuard> {
    let (ready_tx, ready_rx) = mpsc::sync_channel::<anyhow::Result<u32>>(1);

    let handle = thread::Builder::new()
        .name("warp-network-monitor".to_string())
        .spawn(move || {
            run_monitor_thread(sender, ready_tx);
        })?;

    match ready_rx.recv() {
        Ok(Ok(thread_id)) => Ok(NetworkMonitorGuard {
            thread_id,
            handle: Some(handle),
        }),
        Ok(Err(err)) => {
            let _ = handle.join();
            Err(err)
        }
        Err(_) => {
            let _ = handle.join();
            Err(anyhow::anyhow!(
                "El hilo observador de red terminó inesperadamente durante la inicialización"
            ))
        }
    }
}

/// Ejecuta el ciclo completo del hilo observador STA asegurando que todos los objetos COM
/// se destruyan antes de `ComGuard` (`CoUninitialize`).
fn run_monitor_thread(
    sender: mpsc::Sender<AppEvent>,
    ready_tx: mpsc::SyncSender<anyhow::Result<u32>>,
) {
    let _com = match ComGuard::init_sta() {
        Ok(guard) => guard,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    if let Err(err) = run_monitor_loop(sender, &ready_tx) {
        let _ = ready_tx.send(Err(err));
    }
}

/// Configura los objetos COM, notifica el estado inicial y ejecuta el bucle `GetMessageW`.
fn run_monitor_loop(
    sender: mpsc::Sender<AppEvent>,
    ready_tx: &mpsc::SyncSender<anyhow::Result<u32>>,
) -> anyhow::Result<()> {
    // SAFETY: Crea `INetworkListManager` dentro del apartamento COM STA recién inicializado.
    let manager: INetworkListManager =
        unsafe { CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)? };

    let initial_snapshot = match query_active_networks(&manager) {
        Ok(networks) => {
            let _ = sender.send(AppEvent::NetworkChanged(networks.clone()));
            MonitorSnapshot::Networks(networks)
        }
        Err(err) => {
            eprintln!("WarpAutoGuard: error en consulta inicial COM ({err:#}); aplicando fail-closed");
            let _ = sender.send(AppEvent::NetworkQueryFailed);
            MonitorSnapshot::QueryFailed
        }
    };

    let context = Arc::new(MonitorContext {
        manager: manager.clone(),
        sender,
        last_state: Mutex::new(initial_snapshot),
    });

    let sink = NetworkEventsSink {
        context: Arc::clone(&context),
    };
    let sink_unknown: IUnknown = windows::core::ComObject::new(sink).into_interface();

    let container: IConnectionPointContainer = manager.cast()?;
    // SAFETY: `container` es un `IConnectionPointContainer` válido en este apartamento STA.
    let connection_point: IConnectionPoint =
        unsafe { container.FindConnectionPoint(&INetworkListManagerEvents::IID)? };
    // SAFETY: `sink_unknown` implementa `INetworkListManagerEvents` y `_cp_guard` revocará
    // `cookie` con `Unadvise` antes de liberar `sink_unknown` y `ComGuard`.
    let cookie = unsafe { connection_point.Advise(&sink_unknown)? };
    let _cp_guard = ConnectionPointGuard {
        connection_point,
        cookie,
    };

    // Garantiza la creación de la cola de mensajes Win32 antes de exponer `thread_id`.
    let mut msg = MSG::default();
    // SAFETY: `PeekMessageW` con `PM_NOREMOVE` inicializa la cola de mensajes del hilo actual.
    unsafe {
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
    }

    // SAFETY: Crea un temporizador sin ventana asociado a la cola del hilo actual.
    let timer_id = unsafe { SetTimer(None, 0, NETWORK_POLL_INTERVAL_MS, None) };
    if timer_id == 0 {
        return Err(anyhow::anyhow!(
            "No se pudo crear el temporizador de monitoreo de red (SetTimer)"
        ));
    }
    let _timer_guard = ThreadTimerGuard { timer_id };

    // SAFETY: `GetCurrentThreadId` no tiene precondiciones ni puede fallar.
    let thread_id = unsafe { GetCurrentThreadId() };
    if ready_tx.send(Ok(thread_id)).is_err() {
        return Ok(());
    }

    loop {
        // SAFETY: `msg` es un `MSG` válido en pila; `GetMessageW` bloquea hasta recibir mensajes Win32/COM.
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            break;
        }

        if msg.message == WM_TIMER && msg.hwnd == HWND::default() && msg.wParam.0 == timer_id {
            context.refresh_and_notify();
        }

        // SAFETY: Despacha mensajes Win32 (incluidos callbacks COM STA) para este hilo.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{map_network_category, select_highest_risk_network};
    use crate::types::{NetworkCategory, NetworkInfo};
    use windows::Win32::Networking::NetworkListManager::{
        NLM_NETWORK_CATEGORY, NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED,
        NLM_NETWORK_CATEGORY_PRIVATE, NLM_NETWORK_CATEGORY_PUBLIC,
    };

    #[test]
    fn maps_public_network_category() {
        assert_eq!(
            map_network_category(NLM_NETWORK_CATEGORY_PUBLIC),
            NetworkCategory::Public
        );
    }

    #[test]
    fn maps_private_network_category() {
        assert_eq!(
            map_network_category(NLM_NETWORK_CATEGORY_PRIVATE),
            NetworkCategory::Private
        );
    }

    #[test]
    fn maps_domain_authenticated_network_category() {
        assert_eq!(
            map_network_category(NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED),
            NetworkCategory::DomainAuthenticated
        );
    }

    #[test]
    fn maps_unknown_network_category_to_public_as_safe_default() {
        assert_eq!(
            map_network_category(NLM_NETWORK_CATEGORY(999)),
            NetworkCategory::Public
        );
    }

    #[test]
    fn select_highest_risk_network_prefers_public_in_mixed_interfaces() {
        let nets = vec![
            NetworkInfo {
                name: "EthernetPrivada".to_string(),
                category: NetworkCategory::Private,
            },
            NetworkInfo {
                name: "WiFiPublica".to_string(),
                category: NetworkCategory::Public,
            },
        ];

        let selected = select_highest_risk_network(&nets).expect("debe devolver una red");
        assert_eq!(selected.name, "WiFiPublica");
        assert_eq!(selected.category, NetworkCategory::Public);
    }
}
