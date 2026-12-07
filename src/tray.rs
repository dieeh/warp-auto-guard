use crate::types::{AppConfig, AppEvent, NetworkInfo, WarpStatus};
use muda::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

const ICON_SIZE: u32 = 32;
const ICON_BYTES: usize = (ICON_SIZE * ICON_SIZE * 4) as usize;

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
/// - `active == true`: paleta verde (`#22C55E` / `#16A34A`) con borde y escudo claros.
/// - `active == false`: paleta ámbar/gris (`#F59E0B` / `#6B7280`) para estado inactivo.
pub fn build_status_rgba(active: bool) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(ICON_BYTES);
    let center = (ICON_SIZE as f32 - 1.0) * 0.5;
    let outer_radius = 14.0_f32;
    let ring_inner = 11.6_f32;
    let ring_outer = 12.9_f32;

    let (top_color, bottom_color, ring_color, shield_color) = if active {
        (
            [0x22, 0xC5, 0x5E], // #22C55E
            [0x16, 0xA3, 0x4A], // #16A34A
            [0xDC, 0xFC, 0xE7], // #DCFCE7 (borde claro)
            [0xFF, 0xFF, 0xFF], // #FFFFFF (centro claro)
        )
    } else {
        (
            [0xF5, 0x9E, 0x0B], // #F59E0B (ámbar)
            [0x6B, 0x72, 0x80], // #6B7280 (gris)
            [0xE5, 0xE7, 0xEB], // #E5E7EB (borde claro)
            [0xFE, 0xF3, 0xC7], // #FEF3C7 (centro ámbar claro)
        )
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

            // Aro claro sutil cerca del borde de la insignia.
            let ring_cov =
                smooth_coverage(dist - ring_outer) * smooth_coverage(ring_inner - dist);
            if ring_cov > 0.0 {
                rgb = blend_rgb(rgb, ring_color, ring_cov * 0.85);
            }

            // Escudo central nítido con antialiasing.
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

/// Formatea la etiqueta de estado de Cloudflare WARP para el menú de la bandeja.
pub fn format_status_label(status: &WarpStatus) -> String {
    format!("WARP: {}", status.label())
}

/// Formatea la etiqueta de red activa para el menú de la bandeja.
pub fn format_network_label(network: Option<&NetworkInfo>) -> String {
    match network {
        Some(net) => format!("Red: {} ({})", net.name, net.category.label()),
        None => "Red: Sin conexión".to_string(),
    }
}

/// Formatea el texto emergente (tooltip) del icono de la bandeja del sistema.
pub fn format_tooltip(status: &WarpStatus, network: Option<&NetworkInfo>) -> String {
    format!(
        "WarpAutoGuard — {} | {}",
        format_status_label(status),
        format_network_label(network)
    )
}

/// Controlador del icono y menú contextual en la bandeja del sistema de Windows.
pub struct TrayController {
    tray_icon: TrayIcon,
    status_item: MenuItem,
    network_item: MenuItem,
    force_private_item: CheckMenuItem,
    pause_item: CheckMenuItem,
    quit_item: MenuItem,
    icon_active: Icon,
    icon_inactive: Icon,
    last_active: Option<bool>,
}

impl TrayController {
    /// Inicializa el menú contextual, genera los iconos en memoria y crea el icono
    /// de la bandeja del sistema en estado inactivo.
    pub fn new() -> anyhow::Result<Self> {
        let status_item = MenuItem::new("WARP: Inactivo", false, None);
        let network_item = MenuItem::new("Red: Sin conexión", false, None);
        let force_private_item =
            CheckMenuItem::new("Activar siempre WARP en esta red privada", false, false, None);
        let pause_item = CheckMenuItem::new("Pausar automatización", true, false, None);
        let quit_item = MenuItem::new("Salir", true, None);

        let menu = Menu::new();
        menu.append_items(&[
            &status_item,
            &network_item,
            &PredefinedMenuItem::separator(),
            &force_private_item,
            &pause_item,
            &PredefinedMenuItem::separator(),
            &quit_item,
        ])?;

        let icon_active = Icon::from_rgba(build_status_rgba(true), ICON_SIZE, ICON_SIZE)?;
        let icon_inactive = Icon::from_rgba(build_status_rgba(false), ICON_SIZE, ICON_SIZE)?;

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
            pause_item,
            quit_item,
            icon_active,
            icon_inactive,
            last_active: Some(false),
        })
    }

    /// Actualiza las etiquetas, estados de casillas, tooltip e icono de la bandeja
    /// según el estado actual de WARP, la red detectada y la configuración.
    pub fn update(
        &mut self,
        warp_status: &WarpStatus,
        network: Option<&NetworkInfo>,
        config: &AppConfig,
    ) -> anyhow::Result<()> {
        self.status_item.set_text(format_status_label(warp_status));
        self.network_item.set_text(format_network_label(network));
        self.tray_icon
            .set_tooltip(Some(format_tooltip(warp_status, network)))?;

        match network {
            Some(net) if net.category.is_private() => {
                self.force_private_item.set_enabled(true);
                let forced = crate::config::is_network_forced(config, &net.name);
                self.force_private_item.set_checked(forced);
            }
            _ => {
                self.force_private_item.set_enabled(false);
                self.force_private_item.set_checked(false);
            }
        }

        self.pause_item.set_checked(config.paused);

        let is_active = warp_status.is_active();
        if self.last_active != Some(is_active) {
            let icon = if is_active {
                self.icon_active.clone()
            } else {
                self.icon_inactive.clone()
            };
            self.tray_icon.set_icon(Some(icon))?;
            self.last_active = Some(is_active);
        }

        Ok(())
    }

    /// Lee de forma no bloqueante los eventos del menú contextual y los mapea a `AppEvent`.
    pub fn poll_menu_event(&self) -> Option<AppEvent> {
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if event.id == self.force_private_item.id() {
                return Some(AppEvent::ToggleForcePrivateNetwork);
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
        let active = build_status_rgba(true);
        let inactive = build_status_rgba(false);

        assert_eq!(active.len(), 4096);
        assert_eq!(inactive.len(), 4096);
        assert_ne!(active, inactive);

        let has_opaque_active = active.as_chunks::<4>().0.iter().any(|px| px[3] == 255);
        let has_transparent_active = active.as_chunks::<4>().0.iter().any(|px| px[3] == 0);
        let has_opaque_inactive = inactive.as_chunks::<4>().0.iter().any(|px| px[3] == 255);
        let has_transparent_inactive = inactive.as_chunks::<4>().0.iter().any(|px| px[3] == 0);

        assert!(has_opaque_active);
        assert!(has_transparent_active);
        assert!(has_opaque_inactive);
        assert!(has_transparent_inactive);
    }

    #[test]
    fn format_status_label_variants() {
        assert_eq!(format_status_label(&WarpStatus::Connected), "WARP: Activo");
        assert_eq!(
            format_status_label(&WarpStatus::Disconnected),
            "WARP: Inactivo"
        );
        assert_eq!(
            format_status_label(&WarpStatus::Connecting),
            "WARP: Conectando..."
        );
        assert_eq!(
            format_status_label(&WarpStatus::Unknown("Error".into())),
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
        let tooltip = format_tooltip(&WarpStatus::Connected, Some(&net));
        assert!(tooltip.contains("WARP: Activo"));
        assert!(tooltip.contains("Red: Oficina (Privada)"));

        let disconnected_tooltip = format_tooltip(&WarpStatus::Disconnected, None);
        assert!(disconnected_tooltip.contains("WARP: Inactivo"));
        assert!(disconnected_tooltip.contains("Red: Sin conexión"));
    }
}
