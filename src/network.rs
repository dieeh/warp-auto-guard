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

use crate::types::{AppEvent, NetworkCategory, NetworkInfo, NetworkState};

/// Intervalo de respaldo (en milisegundos) para detectar cambios de categoría de red sin evento de conectividad.
const NETWORK_POLL_INTERVAL_MS: u32 = 1500;

/// Guarda RAII para inicializar y liberar COM en modo STA en el hilo actual.
struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    /// Inicializa COM en el hilo actual con `COINIT_APARTMENTTHREADED`.
    /// Si COM ya estaba inicializado en otro modo (`RPC_E_CHANGED_MODE`), no falla y evita llamar a `CoUninitialize`.
    fn init_sta() -> anyhow::Result<Self> {
        // SAFETY: Inicializa el apartamento COM del hilo actual según las reglas de Win32.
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
            // SAFETY: Balancea únicamente una inicialización exitosa previa en este mismo hilo.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// Convierte una categoría NLM de Windows en `NetworkCategory`.
fn map_network_category(category: NLM_NETWORK_CATEGORY) -> NetworkCategory {
    match category {
        NLM_NETWORK_CATEGORY_PRIVATE => NetworkCategory::Private,
        NLM_NETWORK_CATEGORY_DOMAIN_AUTHENTICATED => NetworkCategory::DomainAuthenticated,
        NLM_NETWORK_CATEGORY_PUBLIC => NetworkCategory::Public,
        _ => NetworkCategory::Public,
    }
}

/// Consulta las redes conectadas a través de `INetworkListManager` priorizando la que tenga salida a Internet.
fn query_active_network(manager: &INetworkListManager) -> anyhow::Result<NetworkState> {
    // SAFETY: `manager` es una instancia COM válida en el apartamento del hilo actual.
    let networks: IEnumNetworks = unsafe { manager.GetNetworks(NLM_ENUM_NETWORK_CONNECTED)? };

    loop {
        let mut batch: [Option<INetwork>; 1] = [None];
        let mut fetched: u32 = 0;

        // SAFETY: El búfer `batch` tiene capacidad para 1 elemento y `fetched` apunta a memoria válida.
        unsafe { networks.Next(&mut batch, Some(&mut fetched))? };
        if fetched == 0 {
            break;
        }

        let Some(network) = batch[0].take() else {
            continue;
        };

        // SAFETY: `network` es un puntero COM válido devuelto por `IEnumNetworks::Next`.
        let is_internet = unsafe { network.IsConnectedToInternet()? };
        if !is_internet.as_bool() {
            continue;
        }

        // SAFETY: `network` sigue siendo válido y se consultan sus propiedades básicas.
        let name_bstr = unsafe { network.GetName()? };
        let name = name_bstr.display().to_string();
        let raw_category = unsafe { network.GetCategory()? };

        return Ok(Some(NetworkInfo {
            name,
            category: map_network_category(raw_category),
        }));
    }

    Ok(None)
}

/// Consulta la red activa conectada a Internet en el momento actual.
///
/// Inicializa COM en modo STA de forma segura en el hilo invocador (tolerando `RPC_E_CHANGED_MODE`)
/// y enumera las redes conectadas, devolviendo la primera con conectividad a Internet o `Ok(None)`.
pub fn current_network() -> anyhow::Result<Option<NetworkInfo>> {
    let _com = ComGuard::init_sta()?;

    // SAFETY: Crea una instancia local del servicio NetworkListManager tras inicializar COM.
    let manager: INetworkListManager =
        unsafe { CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)? };

    query_active_network(&manager)
}

/// Estado compartido entre el sink de eventos COM y el temporizador del hilo observador.
struct MonitorContext {
    manager: INetworkListManager,
    sender: mpsc::Sender<AppEvent>,
    last_state: Mutex<NetworkState>,
}

// SAFETY: `MonitorContext` solo se utiliza desde el hilo STA propietario donde `manager` fue creado.
unsafe impl Send for MonitorContext {}
// SAFETY: `MonitorContext` solo se utiliza desde el hilo STA propietario donde `manager` fue creado.
unsafe impl Sync for MonitorContext {}

impl MonitorContext {
    fn refresh_and_notify(&self) {
        let Ok(current) = query_active_network(&self.manager) else {
            return;
        };

        let mut guard = match self.last_state.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };

        if *guard != current {
            *guard = current.clone();
            let _ = self.sender.send(AppEvent::NetworkChanged(current));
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
            // SAFETY: Envía `WM_QUIT` a la cola de mensajes del hilo observador para detener su bucle Win32.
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
/// Emite inmediatamente el estado inicial mediante `AppEvent::NetworkChanged`, registra un sink
/// `INetworkListManagerEvents` y ejecuta un bucle de mensajes Win32 con un temporizador de respaldo
/// de 1.5 segundos para detectar cambios de categoría (Pública/Privada) sin reconexión.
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

/// Ejecuta el ciclo completo del hilo observador STA y libera todos los recursos COM antes de salir.
fn run_monitor_thread(
    sender: mpsc::Sender<AppEvent>,
    ready_tx: mpsc::SyncSender<anyhow::Result<u32>>,
) {
    let com = match ComGuard::init_sta() {
        Ok(guard) => guard,
        Err(err) => {
            let _ = ready_tx.send(Err(err));
            return;
        }
    };

    if let Err(err) = run_monitor_loop(sender, &ready_tx) {
        let _ = ready_tx.send(Err(err));
    }

    drop(com);
}

/// Configura los objetos COM, notifica el estado inicial y ejecuta el bucle `GetMessageW`.
fn run_monitor_loop(
    sender: mpsc::Sender<AppEvent>,
    ready_tx: &mpsc::SyncSender<anyhow::Result<u32>>,
) -> anyhow::Result<()> {
    // SAFETY: Crea `INetworkListManager` dentro del hilo STA recién inicializado.
    let manager: INetworkListManager =
        unsafe { CoCreateInstance(&NetworkListManager, None, CLSCTX_ALL)? };

    let initial = query_active_network(&manager)?;
    let _ = sender.send(AppEvent::NetworkChanged(initial.clone()));

    let context = Arc::new(MonitorContext {
        manager: manager.clone(),
        sender,
        last_state: Mutex::new(initial),
    });

    let sink = NetworkEventsSink {
        context: Arc::clone(&context),
    };
    let sink_unknown: IUnknown = windows::core::ComObject::new(sink).into_interface();

    let container: IConnectionPointContainer = manager.cast()?;
    // SAFETY: Obtiene el punto de conexión para `INetworkListManagerEvents` y suscribe el sink.
    let connection_point: IConnectionPoint =
        unsafe { container.FindConnectionPoint(&INetworkListManagerEvents::IID)? };
    // SAFETY: `sink_unknown` implementa `INetworkListManagerEvents` y permanecerá vivo hasta `Unadvise`.
    let cookie = unsafe { connection_point.Advise(&sink_unknown)? };

    // Garantiza la creación de la cola de mensajes Win32 antes de exponer `thread_id`.
    let mut msg = MSG::default();
    // SAFETY: `PeekMessageW` con `PM_NOREMOVE` fuerza la creación de la cola de mensajes del hilo.
    unsafe {
        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
    }

    // SAFETY: Temporizador sin ventana asociado a la cola del hilo actual.
    let timer_id = unsafe { SetTimer(None, 0, NETWORK_POLL_INTERVAL_MS, None) };
    if timer_id == 0 {
        // SAFETY: Revierte la suscripción COM si no se pudo crear el temporizador.
        unsafe {
            let _ = connection_point.Unadvise(cookie);
        }
        return Err(anyhow::anyhow!(
            "No se pudo crear el temporizador de monitoreo de red (SetTimer)"
        ));
    }

    // SAFETY: Devuelve el ID del hilo Win32 actual.
    let thread_id = unsafe { GetCurrentThreadId() };
    if ready_tx.send(Ok(thread_id)).is_err() {
        // SAFETY: Limpia temporizador y suscripción si el llamador abandonó la espera.
        unsafe {
            let _ = KillTimer(None, timer_id);
            let _ = connection_point.Unadvise(cookie);
        }
        return Ok(());
    }

    loop {
        // SAFETY: Bucle estándar de despacho de mensajes Win32 en el hilo STA.
        let ret = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if ret.0 <= 0 {
            break;
        }

        if msg.message == WM_TIMER && msg.hwnd == HWND::default() && msg.wParam.0 == timer_id {
            context.refresh_and_notify();
        }

        // SAFETY: Traduce y despacha mensajes Win32 (incluidos callbacks COM STA).
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // SAFETY: Limpieza ordenada de temporizador y punto de conexión antes de liberar COM.
    unsafe {
        let _ = KillTimer(None, timer_id);
        let _ = connection_point.Unadvise(cookie);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::map_network_category;
    use crate::types::NetworkCategory;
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
}
