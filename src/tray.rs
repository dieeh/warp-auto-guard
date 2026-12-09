use crate::types::{AppConfig, AppEvent, NetworkInfo, WarpStatus};
use muda::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

const ICON_SIZE: u32 = 32;
const ICON_BYTES: usize = (ICON_SIZE * ICON_SIZE * 4) as usize;
const MAX_DISPLAY_NETWORK_CHARS: usize = 64;
const MAX_TOOLTIP_CHARS: usize = 120;

/// Estado visual del icono en la bandeja del sistema.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayVisualState {
    /// Túnel completo + DNS activo (verde).
    FullWarp,
    /// Modo solo DNS DoH activo (azul/cian).
    DnsOnly,
    /// Desconectado o desconocido (ámbar/gris).
    Inactive,
}

impl TrayVisualState {
    fn from_warp_status(status: &WarpStatus) -> Self {
        match status {
            WarpStatus::ConnectedWarp | WarpStatus::Connecting => Self::FullWarp,
            WarpStatus::ConnectedDoh => Self::DnsOnly,
            WarpStatus::Disconnected | WarpStatus::Unknown(_) => Self::Inactive,
        }
    }
}

/// Interpola linealmente un canal de color entre `a` y `b` con factor `t` en `[0.0, 1.0]`.
#[inline]
fn lerp_u8(a: u8, b: u8, t: f32) -> u8 {
    let t = t.clamp(0.0, 1.0);
    (a as f32 + (b as f32 - a as f32) * t).round() as u8
}

/// Mezcla dos colores RGB según un factor `t` en `[0.0, 1.0]`.
#[inline]
fn blend_rgb(bg: [u8; 3], fg: [u8; 3], t: f32) -> [u8; 3] {
    [
        lerp_u8(bg[0], fg[0], t),
        lerp_u8(bg[1], fg[1], t),
        lerp_u8(bg[2], fg[2], t),
    ]
}

/// Calcula la cobertura suavizada (antialiasing) a partir de una distancia firmada (`<= 0` dentro).
#[inline]
fn smooth_coverage(sdf: f32) -> f32 {
    (0.5 - sdf).clamp(0.0, 1.0)
}

/// Distancia firmada aproximada para una silueta de escudo centrada en `(0.0, 0.0)`.
fn shield_sdf(dx: f32, dy: f32) -> f32 {
    let half_w = 5.4_f32;
    let top_y = -6.0_f32;
    let mid_y = 0.2_f32;
    let bot_y = 7.0_f32;

    if dy < top_y {
        let excess_x = (dx.abs() - half_w).max(0.0);
        let excess_y = top_y - dy;
        return (excess_x * excess_x + excess_y * excess_y).sqrt();
    }

    if dy > bot_y {
        let excess_y = dy - bot_y;
        return (dx * dx + excess_y * excess_y).sqrt();
    }

    let width_at_y = if dy <= mid_y {
        half_w
    } else {
        let t = ((dy - mid_y) / (bot_y - mid_y)).clamp(0.0, 1.0);
        half_w * (1.0 - t.powf(1.25))
    };

    let dist_x = dx.abs() - width_at_y;
    let dist_top = top_y - dy;
    let dist_bot = dy - bot_y;

    if dist_x <= 0.0 {
        dist_x.max(dist_top).max(dist_bot)
    } else {
        dist_x
    }
}

/// Genera un buffer RGBA de 32x32 píxeles (`4096` bytes) en memoria con una insignia
/// circular y silueta de escudo con antialiasing suave.
///
/// - `FullWarp`: paleta verde (`#22C55E` / `#16A34A`)
/// - `DnsOnly`: paleta azul/cian (`#38BDF8` / `#0284C7`)
/// - `Inactive`: paleta ámbar/gris (`#F59E0B` / `#6B7280`)
pub fn build_status_rgba(state: TrayVisualState) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(ICON_BYTES);
    let center = (ICON_SIZE as f32 - 1.0) * 0.5;
    let outer_radius = 14.0_f32;
    let ring_inner = 11.6_f32;
    let ring_outer = 12.9_f32;

    let (top_color, bottom_color, ring_color, shield_color) = match state {
        TrayVisualState::FullWarp => (
            [0x22, 0xC5, 0x5E], // #22C55E
            [0x16, 0xA3, 0x4A], // #16A34A
            [0xDC, 0xFC, 0xE7], // #DCFCE7
            [0xFF, 0xFF, 0xFF], // #FFFFFF
        ),
        TrayVisualState::DnsOnly => (
            [0x38, 0xBD, 0xF8], // #38BDF8
            [0x02, 0x84, 0xC7], // #0284C7
            [0xE0, 0xF2, 0xFE], // #E0F2FE
            [0xFF, 0xFF, 0xFF], // #FFFFFF
        ),
        TrayVisualState::Inactive => (
            [0xF5, 0x9E, 0x0B], // #F59E0B
            [0x6B, 0x72, 0x80], // #6B7280
            [0xE5, 0xE7, 0xEB], // #E5E7EB
            [0xFE, 0xF3, 0xC7], // #FEF3C7
        ),
    };

    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();

            let outer_cov = smooth_coverage(dist - outer_radius);
            if outer_cov <= 0.0 {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }

            let grad_t = ((y as f32) / (ICON_SIZE as f32 - 1.0)).clamp(0.0, 1.0);
            let mut rgb = blend_rgb(top_color, bottom_color, grad_t);

            let ring_cov =
                smooth_coverage(dist - ring_outer) * smooth_coverage(ring_inner - dist);
            if ring_cov > 0.0 {
                rgb = blend_rgb(rgb, ring_color, ring_cov * 0.85);
            }

            let shield_cov = smooth_coverage(shield_sdf(dx, dy));
            if shield_cov > 0.0 {
                rgb = blend_rgb(rgb, shield_color, shield_cov);
            }

            let alpha = (outer_cov * 255.0).round() as u8;
            rgba.extend_from_slice(&[rgb[0], rgb[1], rgb[2], alpha]);
        }
    }

    rgba
}

fn sanitize_display_text(raw: &str, max_chars: usize) -> String {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(max_chars)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "Red desconocida".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Formatea la etiqueta de estado de Cloudflare WARP reflejando modo y perfil de red.
pub fn format_status_label(status: &WarpStatus, network: Option<&NetworkInfo>) -> String {
    match status {
        WarpStatus::ConnectedWarp | WarpStatus::ConnectedDoh => match network {
            Some(net) => format!("WARP: {} ({})", status.label(), net.category.label()),
            None => format!("WARP: {}", status.label()),
        },
        WarpStatus::Disconnected | WarpStatus::Connecting | WarpStatus::Unknown(_) => {
            format!("WARP: {}", status.label())
        }
    }
}

/// Formatea la etiqueta de red activa sanitizada para el menú de la bandeja.
pub fn format_network_label(network: Option<&NetworkInfo>) -> String {
    match network {
        Some(net) => {
            let safe_name = sanitize_display_text(&net.name, MAX_DISPLAY_NETWORK_CHARS);
            format!("Red: {} ({})", safe_name, net.category.label())
        }
        None => "Red: Sin conexión".to_string(),
    }
}

/// Formatea el texto emergente (tooltip) acotado al límite seguro de `NOTIFYICONDATAW`.
pub fn format_tooltip(status: &WarpStatus, network: Option<&NetworkInfo>) -> String {
    let full = format!(
        "WarpAutoGuard — {} | {}",
        format_status_label(status, network),
        format_network_label(network)
    );

    if full.chars().count() <= MAX_TOOLTIP_CHARS {
        full
    } else {
        let mut truncated: String = full.chars().take(MAX_TOOLTIP_CHARS.saturating_sub(3)).collect();
        truncated.push_str("...");
        truncated
    }
}

/// Controlador del icono y menú contextual en la bandeja del sistema de Windows.
pub struct TrayController {
    tray_icon: TrayIcon,
    status_item: MenuItem,
    network_item: MenuItem,
    force_private_item: CheckMenuItem,
    doh_on_trusted_item: CheckMenuItem,
    pause_item: CheckMenuItem,
    quit_item: MenuItem,
    icon_full_warp: Icon,
    icon_dns_only: Icon,
    icon_inactive: Icon,
    last_visual_state: Option<TrayVisualState>,
}

impl TrayController {
    /// Inicializa el menú contextual, genera los iconos en memoria y crea el icono
    /// de la bandeja del sistema en estado inactivo.
    pub fn new() -> anyhow::Result<Self> {
        let status_item = MenuItem::new("WARP: Desconectado", false, None);
        let network_item = MenuItem::new("Red: Sin conexión", false, None);
        let force_private_item =
            CheckMenuItem::new("Activar siempre WARP en esta red privada", false, false, None);
        let doh_on_trusted_item = CheckMenuItem::new(
            "Usar DNS seguro (DoH) en redes privadas confiables",
            true,
            true,
            None,
        );
        let pause_item = CheckMenuItem::new("Pausar automatización", true, false, None);
        let quit_item = MenuItem::new("Salir", true, None);

        let menu = Menu::new();
        menu.append_items(&[
            &status_item,
            &network_item,
            &PredefinedMenuItem::separator(),
            &force_private_item,
            &doh_on_trusted_item,
            &pause_item,
            &PredefinedMenuItem::separator(),
            &quit_item,
        ])?;

        let icon_full_warp = Icon::from_rgba(
            build_status_rgba(TrayVisualState::FullWarp),
            ICON_SIZE,
            ICON_SIZE,
        )?;
        let icon_dns_only = Icon::from_rgba(
            build_status_rgba(TrayVisualState::DnsOnly),
            ICON_SIZE,
            ICON_SIZE,
        )?;
        let icon_inactive = Icon::from_rgba(
            build_status_rgba(TrayVisualState::Inactive),
            ICON_SIZE,
            ICON_SIZE,
        )?;

        let tray_icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("WarpAutoGuard")
            .with_icon(icon_inactive.clone())
            .build()?;

        Ok(Self {
            tray_icon,
            status_item,
            network_item,
            force_private_item,
            doh_on_trusted_item,
            pause_item,
            quit_item,
            icon_full_warp,
            icon_dns_only,
            icon_inactive,
            last_visual_state: Some(TrayVisualState::Inactive),
        })
    }

    /// Actualiza las etiquetas, estados de casillas, tooltip e icono de la bandeja
    /// según el estado actual de WARP, la red detectada y la configuración.
    pub fn update(
        &mut self,
        warp_status: &WarpStatus,
        network: Option<&NetworkInfo>,
        config: &AppConfig,
        allow_force_private: bool,
    ) -> anyhow::Result<()> {
        self.status_item
            .set_text(format_status_label(warp_status, network));
        self.network_item.set_text(format_network_label(network));
        self.tray_icon
            .set_tooltip(Some(format_tooltip(warp_status, network)))?;

        match network {
            Some(net) if allow_force_private && net.category.is_private() => {
                self.force_private_item.set_enabled(true);
                let forced = crate::config::is_network_forced(config, &net.name);
                self.force_private_item.set_checked(forced);
            }
            _ => {
                self.force_private_item.set_enabled(false);
                self.force_private_item.set_checked(false);
            }
        }

        self.doh_on_trusted_item
            .set_checked(config.use_doh_on_trusted);
        self.pause_item.set_checked(config.paused);

        let visual_state = TrayVisualState::from_warp_status(warp_status);
        if self.last_visual_state != Some(visual_state) {
            let icon = match visual_state {
                TrayVisualState::FullWarp => self.icon_full_warp.clone(),
                TrayVisualState::DnsOnly => self.icon_dns_only.clone(),
                TrayVisualState::Inactive => self.icon_inactive.clone(),
            };
            self.tray_icon.set_icon(Some(icon))?;
            self.last_visual_state = Some(visual_state);
        }

        Ok(())
    }

    /// Lee de forma no bloqueante los eventos del menú contextual y los mapea a `AppEvent`.
    pub fn poll_menu_event(&self) -> Option<AppEvent> {
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == self.force_private_item.id() {
                return Some(AppEvent::ToggleForcePrivateNetwork);
            }
            if event.id == self.doh_on_trusted_item.id() {
                return Some(AppEvent::ToggleDohOnTrusted);
            }
            if event.id == self.pause_item.id() {
                return Some(AppEvent::TogglePause);
            }
            if event.id == self.quit_item.id() {
                return Some(AppEvent::Quit);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::NetworkCategory;

    #[test]
    fn build_status_rgba_dimensions_and_differences() {
        let full = build_status_rgba(TrayVisualState::FullWarp);
        let doh = build_status_rgba(TrayVisualState::DnsOnly);
        let inactive = build_status_rgba(TrayVisualState::Inactive);

        assert_eq!(full.len(), 4096);
        assert_eq!(doh.len(), 4096);
        assert_eq!(inactive.len(), 4096);
        assert_ne!(full, doh);
        assert_ne!(full, inactive);
        assert_ne!(doh, inactive);

        for buf in [&full, &doh, &inactive] {
            let has_opaque = buf.as_chunks::<4>().0.iter().any(|px| px[3] == 255);
            let has_transparent = buf.as_chunks::<4>().0.iter().any(|px| px[3] == 0);
            assert!(has_opaque);
            assert!(has_transparent);
        }
    }

    #[test]
    fn format_status_label_variants() {
        let public_net = NetworkInfo {
            name: "CafeWiFi".to_string(),
            category: NetworkCategory::Public,
        };
        let private_net = NetworkInfo {
            name: "MiCasa".to_string(),
            category: NetworkCategory::Private,
        };

        assert_eq!(
            format_status_label(&WarpStatus::ConnectedWarp, Some(&public_net)),
            "WARP: Túnel + DNS (Pública)"
        );
        assert_eq!(
            format_status_label(&WarpStatus::ConnectedDoh, Some(&private_net)),
            "WARP: Solo DNS DoH (Privada)"
        );
        assert_eq!(
            format_status_label(&WarpStatus::Disconnected, Some(&private_net)),
            "WARP: Desconectado"
        );
        assert_eq!(
            format_status_label(&WarpStatus::Connecting, None),
            "WARP: Conectando..."
        );
        assert_eq!(
            format_status_label(&WarpStatus::Unknown("Error".into()), None),
            "WARP: Desconocido"
        );
    }

    #[test]
    fn format_network_label_variants() {
        assert_eq!(format_network_label(None), "Red: Sin conexión");

        let public_net = NetworkInfo {
            name: "CafeWiFi".to_string(),
            category: NetworkCategory::Public,
        };
        assert_eq!(
            format_network_label(Some(&public_net)),
            "Red: CafeWiFi (Pública)"
        );

        let private_net = NetworkInfo {
            name: "MiCasa".to_string(),
            category: NetworkCategory::Private,
        };
        assert_eq!(
            format_network_label(Some(&private_net)),
            "Red: MiCasa (Privada)"
        );

        let domain_net = NetworkInfo {
            name: "CorpNet".to_string(),
            category: NetworkCategory::DomainAuthenticated,
        };
        assert_eq!(
            format_network_label(Some(&domain_net)),
            "Red: CorpNet (Privada)"
        );
    }

    #[test]
    fn format_tooltip_combines_status_and_network() {
        let net = NetworkInfo {
            name: "Oficina".to_string(),
            category: NetworkCategory::Private,
        };
        let tooltip = format_tooltip(&WarpStatus::ConnectedDoh, Some(&net));
        assert!(tooltip.contains("WARP: Solo DNS DoH (Privada)"));
        assert!(tooltip.contains("Red: Oficina (Privada)"));

        let disconnected_tooltip = format_tooltip(&WarpStatus::Disconnected, None);
        assert!(disconnected_tooltip.contains("WARP: Desconectado"));
        assert!(disconnected_tooltip.contains("Red: Sin conexión"));
    }

    #[test]
    fn format_network_label_and_tooltip_sanitize_and_bound_output() {
        let dirty_net = NetworkInfo {
            name: format!("Red\x00\n\t{}", "X".repeat(120)),
            category: NetworkCategory::Public,
        };

        let label = format_network_label(Some(&dirty_net));
        assert!(!label.chars().any(|c| c.is_control()));

        let tooltip = format_tooltip(&WarpStatus::ConnectedWarp, Some(&dirty_net));
        assert!(!tooltip.chars().any(|c| c.is_control()));
        assert!(tooltip.chars().count() <= MAX_TOOLTIP_CHARS);
        assert!(tooltip.ends_with("..."));
    }
}
