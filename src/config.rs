use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::types::{AppConfig, NetworkCategory, NetworkInfo};

const APP_DIR_NAME: &str = "WarpAutoGuard";
const CONFIG_FILE_NAME: &str = "config.toml";

/// Devuelve la ruta del archivo de configuración en `%APPDATA%\WarpAutoGuard\config.toml`.
pub fn config_path() -> Result<PathBuf> {
    let base_dir = dirs::config_dir()
        .context("No se pudo determinar el directorio de configuración del usuario (%APPDATA%)")?;
    Ok(base_dir.join(APP_DIR_NAME).join(CONFIG_FILE_NAME))
}

/// Carga la configuración desde la ruta predeterminada (`%APPDATA%\WarpAutoGuard\config.toml`).
pub fn load_config() -> Result<AppConfig> {
    let path = config_path()?;
    load_config_from(&path)
}

/// Carga la configuración desde una ruta específica.
///
/// Si el archivo no existe, devuelve `Ok(AppConfig::default())`.
pub fn load_config_from(path: &Path) -> Result<AppConfig> {
    let content = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(AppConfig::default()),
        Err(err) => {
            return Err(err).with_context(|| {
                format!("No se pudo leer el archivo de configuración: {}", path.display())
            });
        }
    };

    toml::from_str(&content).with_context(|| {
        format!(
            "No se pudo deserializar el archivo de configuración TOML: {}",
            path.display()
        )
    })
}

/// Guarda la configuración en la ruta predeterminada (`%APPDATA%\WarpAutoGuard\config.toml`).
pub fn save_config(config: &AppConfig) -> Result<()> {
    let path = config_path()?;
    save_config_to(&path, config)
}

/// Guarda la configuración de forma atómica en una ruta específica.
///
/// Crea los directorios padres si no existen, escribe a un archivo temporal
/// `config.toml.tmp` en el mismo directorio, ejecuta `sync_all()` y reemplaza el
/// archivo destino mediante `std::fs::rename`.
pub fn save_config_to(path: &Path, config: &AppConfig) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent).with_context(|| {
                format!(
                    "No se pudo crear el directorio de configuración: {}",
                    parent.display()
                )
            })?;
        }
    }

    let file_name = path
        .file_name()
        .context("La ruta de configuración debe incluir un nombre de archivo")?;
    let tmp_name = format!("{}.tmp", file_name.to_string_lossy());
    let tmp_path = path.with_file_name(tmp_name);

    let serialized = toml::to_string_pretty(config)
        .context("No se pudo serializar la configuración a formato TOML")?;

    let write_result = (|| -> Result<()> {
        let mut file = File::create(&tmp_path).with_context(|| {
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

/// Indica si una red privada está marcada para mantener WARP siempre activo.
pub fn is_network_forced(config: &AppConfig, network_name: &str) -> bool {
    let trimmed = network_name.trim();
    if trimmed.is_empty() {
        return false;
    }

    config
        .forced_private_networks
        .iter()
        .any(|entry| entry.trim() == trimmed)
}

/// Alterna la presencia de una red privada en `forced_private_networks`.
///
/// Recorta espacios en blanco, ignora nombres vacíos y evita duplicados.
/// Devuelve `true` si la red quedó agregada o `false` si fue removida (o ignorada).
pub fn toggle_forced_private_network(config: &mut AppConfig, network_name: &str) -> bool {
    let trimmed = network_name.trim();
    if trimmed.is_empty() {
        return false;
    }

    let original_len = config.forced_private_networks.len();
    config
        .forced_private_networks
        .retain(|entry| entry.trim() != trimmed);

    if config.forced_private_networks.len() < original_len {
        false
    } else {
        config.forced_private_networks.push(trimmed.to_string());
        true
    }
}

/// Evalúa si WARP debe conectarse (`Some(true)`), desconectarse (`Some(false)`) o no
/// realizar cambios automáticos (`None`) según la configuración y la red actual.
pub fn should_connect_warp(config: &AppConfig, network: Option<&NetworkInfo>) -> Option<bool> {
    if config.paused {
        return None;
    }

    let info = network?;
    match info.category {
        NetworkCategory::Public => Some(true),
        NetworkCategory::Private | NetworkCategory::DomainAuthenticated => {
            Some(is_network_forced(config, &info.name))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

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
    fn load_missing_file_returns_default() {
        let dir = unique_temp_dir();
        let path = dir.join("config.toml");

        let loaded = load_config_from(&path).expect("debe devolver default si no existe");
        assert_eq!(loaded, AppConfig::default());
    }

    #[test]
    fn save_and_load_atomic_persistence_roundtrip() {
        let dir = unique_temp_dir();
        let path = dir.join("nested").join("config.toml");

        let initial = AppConfig {
            forced_private_networks: vec!["CasaWiFi".to_string()],
            paused: false,
        };
        save_config_to(&path, &initial).expect("debe guardar configuración inicial");
        assert!(path.exists());
        assert!(!path.with_file_name("config.toml.tmp").exists());

        let loaded_initial = load_config_from(&path).expect("debe cargar configuración inicial");
        assert_eq!(loaded_initial, initial);

        let updated = AppConfig {
            forced_private_networks: vec!["CasaWiFi".to_string(), "OficinaCorp".to_string()],
            paused: true,
        };
        save_config_to(&path, &updated).expect("debe reemplazar configuración existente");
        assert!(!path.with_file_name("config.toml.tmp").exists());

        let loaded_updated = load_config_from(&path).expect("debe cargar configuración actualizada");
        assert_eq!(loaded_updated, updated);

        let _ = fs::remove_dir_all(&dir);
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

        // Simula duplicados preexistentes en disco y verifica limpieza al alternar.
        config.forced_private_networks = vec![
            "Oficina".to_string(),
            " Oficina ".to_string(),
            "Otra".to_string(),
        ];
        assert!(!toggle_forced_private_network(&mut config, "Oficina"));
        assert_eq!(config.forced_private_networks, vec!["Otra".to_string()]);
    }

    #[test]
    fn should_connect_warp_evaluates_all_rules() {
        let mut config = AppConfig::default();
        let public_net = make_network("CafeWiFi", NetworkCategory::Public);
        let private_net = make_network("CasaWiFi", NetworkCategory::Private);
        let domain_net = make_network("CorpAD", NetworkCategory::DomainAuthenticated);

        // Sin red -> None
        assert_eq!(should_connect_warp(&config, None), None);

        // Pública -> Conectar
        assert_eq!(should_connect_warp(&config, Some(&public_net)), Some(true));

        // Privada no listada -> Desconectar
        assert_eq!(should_connect_warp(&config, Some(&private_net)), Some(false));

        // DomainAuthenticated no listada -> Desconectar
        assert_eq!(should_connect_warp(&config, Some(&domain_net)), Some(false));

        // Privada en forced_private_networks -> Conectar
        assert!(toggle_forced_private_network(&mut config, "CasaWiFi"));
        assert_eq!(should_connect_warp(&config, Some(&private_net)), Some(true));

        // DomainAuthenticated en forced_private_networks -> Conectar
        assert!(toggle_forced_private_network(&mut config, "CorpAD"));
        assert_eq!(should_connect_warp(&config, Some(&domain_net)), Some(true));

        // Paused -> None incluso en red pública o privada forzada
        config.paused = true;
        assert_eq!(should_connect_warp(&config, Some(&public_net)), None);
        assert_eq!(should_connect_warp(&config, Some(&private_net)), None);
        assert_eq!(should_connect_warp(&config, Some(&domain_net)), None);
        assert_eq!(should_connect_warp(&config, None), None);
    }
}
