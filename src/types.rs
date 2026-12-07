use serde::{Deserialize, Serialize};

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

/// Estado operativo del cliente Cloudflare WARP (`warp-cli`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WarpStatus {
    Connected,
    Disconnected,
    Connecting,
    Unknown(String),
}

impl WarpStatus {
    /// Devuelve `true` cuando WARP está conectado.
    pub fn is_connected(&self) -> bool {
        matches!(self, Self::Connected)
    }

    /// Devuelve `true` cuando WARP está conectado o en proceso de conexión.
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Connected | Self::Connecting)
    }

    /// Etiqueta legible del estado de WARP para la interfaz.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Connected => "Activo",
            Self::Disconnected => "Inactivo",
            Self::Connecting => "Conectando...",
            Self::Unknown(_) => "Desconocido",
        }
    }
}

/// Configuración persistente de WarpAutoGuard en `%APPDATA%\WarpAutoGuard\config.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Redes privadas donde el usuario eligió mantener WARP siempre activo.
    pub forced_private_networks: Vec<String>,
    /// Si la automatización de conexión/desconexión está pausada manualmente.
    pub paused: bool,
}

/// Eventos internos enviados hacia el bucle principal Win32.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEvent {
    /// Cambio detectado en la red activa (o `None` si no hay conexión).
    NetworkChanged(Option<NetworkInfo>),
    /// Cambio detectado en el estado de `warp-cli`.
    WarpStatusChanged(WarpStatus),
    /// El usuario alternó la excepción de la red privada actual desde el menú.
    ToggleForcePrivateNetwork,
    /// El usuario pausó o reanudó la automatización desde el menú.
    TogglePause,
    /// El usuario solicitó salir de la aplicación.
    Quit,
}
