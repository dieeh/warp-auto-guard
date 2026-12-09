use serde::{Deserialize, Serialize};

fn default_true() -> bool {
    true
}

/// Categoría de confianza de la red activa reportada por Windows (`NLM_NETWORK_CATEGORY`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetworkCategory {
    /// Red pública (cafeterías, aeropuertos, redes no confiables).
    Public,
    /// Red privada de confianza (hogar, oficina).
    Private,
    /// Red autenticada contra un dominio corporativo (Active Directory).
    DomainAuthenticated,
}

impl NetworkCategory {
    /// Indica si la categoría corresponde a una red considerada privada/confiable por Windows.
    pub fn is_private(&self) -> bool {
        matches!(self, Self::Private | Self::DomainAuthenticated)
    }

    /// Etiqueta legible para mostrar en el menú de la bandeja del sistema.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Public => "Pública",
            Self::Private | Self::DomainAuthenticated => "Privada",
        }
    }
}

/// Información de la red activa conectada a Internet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetworkInfo {
    /// Nombre o SSID del perfil de red en Windows.
    pub name: String,
    /// Categoría de red asignada por Windows.
    pub category: NetworkCategory,
}

/// Estado actual de la red (ninguna red conectada si es `None`).
pub type NetworkState = Option<NetworkInfo>;

/// Acción deseada sobre Cloudflare WARP según el perfil de red y la configuración.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetWarpAction {
    /// Red pública o red privada forzada: requiere modo `warp+doh` y estado conectado.
    FullWarp,
    /// Red privada confiable con `use_doh_on_trusted == true`: requiere modo `doh` y estado conectado.
    DnsOnly,
    /// Red privada confiable con `use_doh_on_trusted == false`: desconectar WARP.
    Disconnect,
}

/// Estado operativo del cliente Cloudflare WARP (`warp-cli`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WarpStatus {
    /// Túnel WARP + DNS activo (`warp+doh`).
    ConnectedWarp,
    /// Solo DNS sobre HTTPS activo (`doh`).
    ConnectedDoh,
    Disconnected,
    Connecting,
    Unknown(String),
}

impl WarpStatus {
    /// Devuelve `true` cuando WARP está conectado en cualquiera de sus modos.
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::ConnectedWarp | Self::ConnectedDoh)
    }

    /// Devuelve `true` cuando WARP está conectado o en proceso de conexión.
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            Self::ConnectedWarp | Self::ConnectedDoh | Self::Connecting
        )
    }

    /// Etiqueta legible del estado de WARP para la interfaz.
    pub fn label(&self) -> &'static str {
        match self {
            Self::ConnectedWarp => "Túnel + DNS",
            Self::ConnectedDoh => "Solo DNS DoH",
            Self::Disconnected => "Desconectado",
            Self::Connecting => "Conectando...",
            Self::Unknown(_) => "Desconocido",
        }
    }
}

/// Configuración persistente de WarpAutoGuard en `%APPDATA%\WarpAutoGuard\config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Redes privadas donde el usuario eligió mantener el túnel completo WARP siempre activo.
    pub forced_private_networks: Vec<String>,
    /// Usa modo solo DNS seguro (`doh`) en redes privadas confiables en lugar de desconectar.
    #[serde(default = "default_true")]
    pub use_doh_on_trusted: bool,
    /// Si la automatización de conexión/desconexión está pausada manualmente.
    pub paused: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            forced_private_networks: Vec::new(),
            use_doh_on_trusted: true,
            paused: false,
        }
    }
}

/// Eventos internos enviados hacia el bucle principal Win32.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEvent {
    /// Cambio detectado en el conjunto de redes activas con salida a Internet.
    NetworkChanged(Vec<NetworkInfo>),
    /// Error transitorio al consultar COM `INetworkListManager` (evaluación fail-closed).
    NetworkQueryFailed,
    /// Cambio detectado en el estado de `warp-cli`.
    WarpStatusChanged(WarpStatus),
    /// El usuario alternó la excepción de la red privada actual desde el menú.
    ToggleForcePrivateNetwork,
    /// El usuario alternó el uso de DNS seguro (DoH) en redes privadas confiables.
    ToggleDohOnTrusted,
    /// El usuario pausó o reanudó la automatización desde el menú.
    TogglePause,
    /// El usuario solicitó salir de la aplicación.
    Quit,
}
