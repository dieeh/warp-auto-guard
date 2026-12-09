use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{bail, Context, Result};

use crate::types::{AppConfig, NetworkCategory, NetworkInfo, TargetWarpAction};

const APP_DIR_NAME: &str = "WarpAutoGuard";
const CONFIG_FILE_NAME: &str = "config.toml";
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// Tamaño máximo permitido para `config.toml` al leerlo desde disco (64 KiB).
pub const MAX_CONFIG_FILE_BYTES: u64 = 64 * 1024;
/// Cantidad máxima de redes forzadas almacenadas en `forced_private_networks`.
pub const MAX_FORCED_NETWORKS: usize = 128;
/// Longitud máxima en caracteres Unicode de un nombre de red almacenado.
pub const MAX_NETWORK_NAME_CHARS: usize = 128;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Devuelve la ruta del archivo de configuración en `%APPDATA%\WarpAutoGuard\config.toml`.
pub fn config_path() -> Result<PathBuf> {
    let base_dir = dirs::config_dir()
        .context("No se pudo determinar el directorio de configuración del usuario (%APPDATA%)")?;
    Ok(base_dir.join(APP_DIR_NAME).join(CONFIG_FILE_NAME))
}

/// Sanitiza un nombre de red eliminando caracteres de control y acotando su longitud.
///
/// Devuelve `None` si el nombre queda vacío tras limpiar espacios y caracteres de control.
pub fn sanitize_network_name(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|ch| !ch.is_control())
        .take(MAX_NETWORK_NAME_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Normaliza y acota la configuración cargada o editada en memoria.
pub fn sanitize_config(config: &mut AppConfig) {
    let mut sanitized = Vec::new();
    for entry in &config.forced_private_networks {
        let Some(clean) = sanitize_network_name(entry) else {
            continue;
        };
        if !sanitized.contains(&clean) {
            sanitized.push(clean);
            if sanitized.len() >= MAX_FORCED_NETWORKS {
                break;
            }
        }
    }
    config.forced_private_networks = sanitized;
}

fn is_reparse_point_or_symlink(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

fn ensure_not_reparse_point(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_reparse_point_or_symlink(&meta) {
                bail!(
                    "Ruta rechazada por ser enlace simbólico o reparse point: {}",
                    path.display()
                );
            }
            Ok(())
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err).with_context(|| {
            format!(
                "No se pudo inspeccionar atributos de seguridad de {}",
                path.display()
            )
        }),
    }
}

/// Carga la configuración desde la ruta predeterminada (`%APPDATA%\WarpAutoGuard\config.toml`).
pub fn load_config() -> Result<AppConfig> {
    let path = config_path()?;
    load_config_from(&path)
}

/// Carga la configuración desde la ruta predeterminada aplicando un fallback seguro ante fallos.
pub fn load_config_safe() -> AppConfig {
    match config_path() {
        Ok(path) => load_config_or_default(&path),
        Err(err) => {
            eprintln!("WarpAutoGuard: no se pudo resolver config.toml ({err:#}); usando valores por defecto");
            AppConfig::default()
        }
    }
}

/// Carga la configuración desde `path`; ante archivo corrupto o inválido registra el error y
/// devuelve un estado por defecto seguro sin provocar pánico.
pub fn load_config_or_default(path: &Path) -> AppConfig {
    match load_config_from(path) {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!(
                "WarpAutoGuard: configuración inválida en {} ({err:#}); usando valores por defecto seguros",
                path.display()
            );
            AppConfig::default()
        }
    }
}

/// Carga la configuración desde una ruta específica validando tamaño, reparse points y sintaxis.
///
/// Si el archivo no existe, devuelve `Ok(AppConfig::default())`.
pub fn load_config_from(path: &Path) -> Result<AppConfig> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            ensure_not_reparse_point(parent)?;
        }
    }
    ensure_not_reparse_point(path)?;

    let file = match File::open(path) {
        Ok(f) => f,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(AppConfig::default()),
        Err(err) => {
            return Err(err).with_context(|| {
                format!("No se pudo abrir el archivo de configuración: {}", path.display())
            });
        }
    };

    let metadata = file.metadata().with_context(|| {
        format!(
            "No se pudieron leer los metadatos del archivo de configuración: {}",
            path.display()
        )
    })?;
    if !metadata.is_file() {
        bail!(
            "La ruta de configuración no es un archivo regular: {}",
            path.display()
        );
    }
    if metadata.len() > MAX_CONFIG_FILE_BYTES {
        bail!(
            "El archivo de configuración excede el límite permitido de {} bytes: {}",
            MAX_CONFIG_FILE_BYTES,
            path.display()
        );
    }

    let mut bytes = Vec::new();
    file.take(MAX_CONFIG_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .with_context(|| {
            format!(
                "No se pudo leer el archivo de configuración: {}",
                path.display()
            )
        })?;
    if bytes.len() as u64 > MAX_CONFIG_FILE_BYTES {
        bail!(
            "El archivo de configuración excede el límite permitido de {} bytes: {}",
            MAX_CONFIG_FILE_BYTES,
            path.display()
        );
    }

    let content = String::from_utf8(bytes).with_context(|| {
        format!(
            "El archivo de configuración no contiene UTF-8 válido: {}",
            path.display()
        )
    })?;

    let mut config: AppConfig = toml::from_str(&content).with_context(|| {
        format!(
            "No se pudo deserializar el archivo de configuración TOML: {}",
            path.display()
        )
    })?;
    sanitize_config(&mut config);
    Ok(config)
}

/// Guarda la configuración en la ruta predeterminada (`%APPDATA%\WarpAutoGuard\config.toml`).
pub fn save_config(config: &AppConfig) -> Result<()> {
    let path = config_path()?;
    save_config_to(&path, config)
}

/// Guarda la configuración de forma atómica en una ruta específica.
///
/// Sanitiza el contenido, valida ausencia de symlinks/reparse points en el directorio padre
/// y en el destino, escribe en un archivo temporal exclusivo (`create_new(true)`), ejecuta
/// `sync_all()` y reemplaza el archivo destino mediante `std::fs::rename`.
pub fn save_config_to(path: &Path, config: &AppConfig) -> Result<()> {
    let mut clean_config = config.clone();
    sanitize_config(&mut clean_config);

    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            ensure_not_reparse_point(parent)?;
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "No se pudo crear el directorio de configuración: {}",
                    parent.display()
                )
            })?;
            ensure_not_reparse_point(parent)?;
            let parent_meta = fs::symlink_metadata(parent).with_context(|| {
                format!(
                    "No se pudo verificar el directorio de configuración: {}",
                    parent.display()
                )
            })?;
            if !parent_meta.is_dir() {
                bail!(
                    "La ruta padre de configuración no es un directorio: {}",
                    parent.display()
                );
            }
        }
    }

    ensure_not_reparse_point(path)?;

    let file_name = path
        .file_name()
        .context("La ruta de configuración debe incluir un nombre de archivo")?;
    let counter = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_name = format!(
        "{}.{}.{}.tmp",
        file_name.to_string_lossy(),
        std::process::id(),
        counter
    );
    let tmp_path = path.with_file_name(tmp_name);

    let serialized = toml::to_string_pretty(&clean_config)
        .context("No se pudo serializar la configuración a formato TOML")?;

    let write_result = (|| -> Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .with_context(|| {
                format!(
                    "No se pudo crear el archivo temporal de configuración: {}",
                    tmp_path.display()
                )
            })?;
        file.write_all(serialized.as_bytes()).with_context(|| {
            format!(
                "No se pudo escribir en el archivo temporal de configuración: {}",
                tmp_path.display()
            )
        })?;
        file.sync_all().with_context(|| {
            format!(
                "No se pudo sincronizar en disco el archivo temporal: {}",
                tmp_path.display()
            )
        })?;
        Ok(())
    })();

    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = ensure_not_reparse_point(path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err).with_context(|| {
            format!(
                "No se pudo reemplazar el archivo de configuración {} con {}",
                path.display(),
                tmp_path.display()
            )
        });
    }

    Ok(())
}

/// Indica si una red privada está marcada para mantener el túnel completo WARP siempre activo.
pub fn is_network_forced(config: &AppConfig, network_name: &str) -> bool {
    let Some(target) = sanitize_network_name(network_name) else {
        return false;
    };

    config
        .forced_private_networks
        .iter()
        .filter_map(|entry| sanitize_network_name(entry))
        .any(|clean| clean == target)
}

/// Alterna la presencia de una red privada en `forced_private_networks`.
///
/// Sanitiza el nombre, evita duplicados y respeta [`MAX_FORCED_NETWORKS`].
/// Devuelve `true` si la red quedó agregada o `false` si fue removida (o ignorada).
pub fn toggle_forced_private_network(config: &mut AppConfig, network_name: &str) -> bool {
    let Some(target) = sanitize_network_name(network_name) else {
        return false;
    };

    sanitize_config(config);
    let original_len = config.forced_private_networks.len();
    config
        .forced_private_networks
        .retain(|entry| entry != &target);

    if config.forced_private_networks.len() < original_len
        || config.forced_private_networks.len() >= MAX_FORCED_NETWORKS
    {
        false
    } else {
        config.forced_private_networks.push(target);
        true
    }
}

/// Evalúa de forma *fail-closed* la acción objetivo sobre WARP considerando todas las interfaces activas.
///
/// Si hay múltiples interfaces conectadas simultáneamente (ej. Ethernet privada y Wi-Fi pública),
/// la presencia de cualquier red pública o privada forzada exige `TargetWarpAction::FullWarp`.
/// Devuelve `None` si la automatización está pausada o no hay redes conectadas.
pub fn target_warp_action_for_networks(
    config: &AppConfig,
    networks: &[NetworkInfo],
) -> Option<TargetWarpAction> {
    if config.paused || networks.is_empty() {
        return None;
    }

    let has_public = networks
        .iter()
        .any(|net| net.category == NetworkCategory::Public);
    if has_public {
        return Some(TargetWarpAction::FullWarp);
    }

    let has_forced_private = networks
        .iter()
        .any(|net| net.category.is_private() && is_network_forced(config, &net.name));
    if has_forced_private {
        return Some(TargetWarpAction::FullWarp);
    }

    if config.use_doh_on_trusted {
        Some(TargetWarpAction::DnsOnly)
    } else {
        Some(TargetWarpAction::Disconnect)
    }
}

/// Selecciona la red representativa para mostrar en la interfaz, priorizando la de mayor riesgo.
pub fn select_display_network<'a>(
    config: &AppConfig,
    networks: &'a [NetworkInfo],
) -> Option<&'a NetworkInfo> {
    if let Some(public_net) = networks
        .iter()
        .find(|net| net.category == NetworkCategory::Public)
    {
        return Some(public_net);
    }

    if let Some(forced_net) = networks
        .iter()
        .find(|net| net.category.is_private() && is_network_forced(config, &net.name))
    {
        return Some(forced_net);
    }

    networks.first()
}

/// Evalúa la acción objetivo sobre WARP para una sola red opcional.
pub fn target_warp_action(
    config: &AppConfig,
    network: Option<&NetworkInfo>,
) -> Option<TargetWarpAction> {
    let info = network?;
    target_warp_action_for_networks(config, std::slice::from_ref(info))
}

#[cfg(test)]
mod tests {
    use super::*;

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_dir() -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "warp_auto_guard_test_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn make_network(name: &str, category: NetworkCategory) -> NetworkInfo {
        NetworkInfo {
            name: name.to_string(),
            category,
        }
    }

    #[test]
    fn load_missing_file_returns_default_with_doh_enabled() {
        let dir = unique_temp_dir();
        let path = dir.join("config.toml");

        let loaded = load_config_from(&path).expect("debe devolver default si no existe");
        assert_eq!(loaded, AppConfig::default());
        assert!(loaded.use_doh_on_trusted);
    }

    #[test]
    fn load_legacy_toml_without_use_doh_on_trusted_defaults_to_true() {
        let dir = unique_temp_dir();
        let path = dir.join("config.toml");
        fs::create_dir_all(&dir).expect("debe crear directorio temporal");
        fs::write(&path, "forced_private_networks = [\"CasaWiFi\"]\npaused = false\n")
            .expect("debe escribir config heredado");

        let loaded = load_config_from(&path).expect("debe deserializar config heredado");
        assert_eq!(loaded.forced_private_networks, vec!["CasaWiFi".to_string()]);
        assert!(loaded.use_doh_on_trusted);
        assert!(!loaded.paused);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_corrupt_toml_falls_back_to_safe_default_without_panic() {
        let dir = unique_temp_dir();
        let path = dir.join("config.toml");
        fs::create_dir_all(&dir).expect("debe crear directorio temporal");
        fs::write(&path, "forced_private_networks = [\"sin cerrar\npaused = ???")
            .expect("debe escribir config corrupto");

        assert!(load_config_from(&path).is_err());
        let fallback = load_config_or_default(&path);
        assert_eq!(fallback, AppConfig::default());
        assert!(fallback.use_doh_on_trusted);
        assert!(!fallback.paused);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_oversized_config_rejected_and_falls_back_safely() {
        let dir = unique_temp_dir();
        let path = dir.join("config.toml");
        fs::create_dir_all(&dir).expect("debe crear directorio temporal");
        let oversized = format!(
            "paused = false\n# {}\n",
            "A".repeat((MAX_CONFIG_FILE_BYTES as usize) + 128)
        );
        fs::write(&path, oversized).expect("debe escribir config sobredimensionado");

        let err = load_config_from(&path).expect_err("debe rechazar archivo mayor a 64 KiB");
        assert!(err.to_string().contains("excede el límite"));

        let fallback = load_config_or_default(&path);
        assert_eq!(fallback, AppConfig::default());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_and_load_atomic_persistence_roundtrip() {
        let dir = unique_temp_dir();
        let path = dir.join("nested").join("config.toml");

        let initial = AppConfig {
            forced_private_networks: vec!["CasaWiFi".to_string()],
            use_doh_on_trusted: true,
            paused: false,
        };
        save_config_to(&path, &initial).expect("debe guardar configuración inicial");
        assert!(path.exists());

        let loaded_initial = load_config_from(&path).expect("debe cargar configuración inicial");
        assert_eq!(loaded_initial, initial);

        let updated = AppConfig {
            forced_private_networks: vec!["CasaWiFi".to_string(), "OficinaCorp".to_string()],
            use_doh_on_trusted: false,
            paused: true,
        };
        save_config_to(&path, &updated).expect("debe reemplazar configuración existente");

        let loaded_updated = load_config_from(&path).expect("debe cargar configuración actualizada");
        assert_eq!(loaded_updated, updated);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sanitize_network_name_strips_control_chars_and_bounds_length() {
        assert_eq!(sanitize_network_name("  \n\r\t  "), None);
        assert_eq!(
            sanitize_network_name("  WiFi\x00Casa\x1b[31m  "),
            Some("WiFiCasa[31m".to_string())
        );

        let long_utf8 = "á".repeat(MAX_NETWORK_NAME_CHARS + 20);
        let clean = sanitize_network_name(&long_utf8).expect("debe truncar sin fallar");
        assert_eq!(clean.chars().count(), MAX_NETWORK_NAME_CHARS);

        let mut cfg = AppConfig {
            forced_private_networks: (0..(MAX_FORCED_NETWORKS + 15))
                .map(|i| format!("Red_{i}"))
                .collect(),
            use_doh_on_trusted: true,
            paused: false,
        };
        sanitize_config(&mut cfg);
        assert_eq!(cfg.forced_private_networks.len(), MAX_FORCED_NETWORKS);
        assert!(!toggle_forced_private_network(&mut cfg, "RedExtra"));
    }

    #[test]
    fn toggle_forced_private_network_trims_ignores_empty_and_avoids_duplicates() {
        let mut config = AppConfig::default();

        assert!(!toggle_forced_private_network(&mut config, ""));
        assert!(!toggle_forced_private_network(&mut config, "   \t  "));
        assert!(config.forced_private_networks.is_empty());

        assert!(toggle_forced_private_network(&mut config, "  MiRedCasa  "));
        assert_eq!(config.forced_private_networks, vec!["MiRedCasa".to_string()]);
        assert!(is_network_forced(&config, "MiRedCasa"));
        assert!(is_network_forced(&config, " MiRedCasa "));

        assert!(!toggle_forced_private_network(&mut config, "MiRedCasa"));
        assert!(config.forced_private_networks.is_empty());
        assert!(!is_network_forced(&config, "MiRedCasa"));

        config.forced_private_networks = vec![
            "Oficina".to_string(),
            " Oficina ".to_string(),
            "Otra".to_string(),
        ];
        assert!(!toggle_forced_private_network(&mut config, "Oficina"));
        assert_eq!(config.forced_private_networks, vec!["Otra".to_string()]);
    }

    #[test]
    fn target_warp_action_evaluates_full_warp_doh_and_disconnect() {
        let mut config = AppConfig::default();
        let public_net = make_network("CafeWiFi", NetworkCategory::Public);
        let private_net = make_network("CasaWiFi", NetworkCategory::Private);
        let domain_net = make_network("CorpAD", NetworkCategory::DomainAuthenticated);

        assert_eq!(target_warp_action(&config, None), None);
        assert_eq!(
            target_warp_action(&config, Some(&public_net)),
            Some(TargetWarpAction::FullWarp)
        );
        assert_eq!(
            target_warp_action(&config, Some(&private_net)),
            Some(TargetWarpAction::DnsOnly)
        );
        assert_eq!(
            target_warp_action(&config, Some(&domain_net)),
            Some(TargetWarpAction::DnsOnly)
        );

        config.use_doh_on_trusted = false;
        assert_eq!(
            target_warp_action(&config, Some(&private_net)),
            Some(TargetWarpAction::Disconnect)
        );
        assert_eq!(
            target_warp_action(&config, Some(&domain_net)),
            Some(TargetWarpAction::Disconnect)
        );
        assert_eq!(
            target_warp_action(&config, Some(&public_net)),
            Some(TargetWarpAction::FullWarp)
        );

        assert!(toggle_forced_private_network(&mut config, "CasaWiFi"));
        assert!(toggle_forced_private_network(&mut config, "CorpAD"));
        assert_eq!(
            target_warp_action(&config, Some(&private_net)),
            Some(TargetWarpAction::FullWarp)
        );
        assert_eq!(
            target_warp_action(&config, Some(&domain_net)),
            Some(TargetWarpAction::FullWarp)
        );

        config.paused = true;
        assert_eq!(target_warp_action(&config, Some(&public_net)), None);
        assert_eq!(target_warp_action(&config, Some(&private_net)), None);
        assert_eq!(target_warp_action(&config, Some(&domain_net)), None);
        assert_eq!(target_warp_action(&config, None), None);
    }

    #[test]
    fn fail_closed_when_public_and_private_networks_are_simultaneous() {
        let private_first = vec![
            make_network("EthernetOficina", NetworkCategory::Private),
            make_network("WiFiCafe", NetworkCategory::Public),
        ];
        let public_first = vec![
            make_network("WiFiCafe", NetworkCategory::Public),
            make_network("EthernetOficina", NetworkCategory::Private),
        ];

        for use_doh in [true, false] {
            let cfg = AppConfig {
                forced_private_networks: Vec::new(),
                use_doh_on_trusted: use_doh,
                paused: false,
            };
            assert_eq!(
                target_warp_action_for_networks(&cfg, &private_first),
                Some(TargetWarpAction::FullWarp)
            );
            assert_eq!(
                target_warp_action_for_networks(&cfg, &public_first),
                Some(TargetWarpAction::FullWarp)
            );
            assert_eq!(
                select_display_network(&cfg, &private_first).map(|n| n.name.as_str()),
                Some("WiFiCafe")
            );
        }
    }

    #[test]
    fn fail_closed_when_one_of_multiple_private_networks_is_forced() {
        let nets = vec![
            make_network("CasaWiFi", NetworkCategory::Private),
            make_network("CorpVPN", NetworkCategory::DomainAuthenticated),
        ];
        let cfg = AppConfig {
            forced_private_networks: vec!["CorpVPN".to_string()],
            use_doh_on_trusted: false,
            paused: false,
        };

        assert_eq!(
            target_warp_action_for_networks(&cfg, &nets),
            Some(TargetWarpAction::FullWarp)
        );
        assert_eq!(
            select_display_network(&cfg, &nets).map(|n| n.name.as_str()),
            Some("CorpVPN")
        );
    }
}
