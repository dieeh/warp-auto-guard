use std::fs;
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::os::windows::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};

use crate::types::{TargetWarpAction, WarpStatus};

const CREATE_NO_WINDOW: u32 = 0x08000000;
const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
const WARP_CLI_RELATIVE_SUBPATH: &str = r"Cloudflare\Cloudflare WARP\warp-cli.exe";
const DEFAULT_PROGRAM_FILES: &str = r"C:\Program Files";
const WARP_CLI_TIMEOUT: Duration = Duration::from_secs(10);
const WARP_CLI_POLL_INTERVAL: Duration = Duration::from_millis(25);
const MAX_WARP_CLI_OUTPUT_BYTES: usize = 64 * 1024;
const ALLOWED_ENV_VARS: [&str; 7] = [
    "SystemRoot",
    "WINDIR",
    "SystemDrive",
    "ProgramData",
    "LOCALAPPDATA",
    "APPDATA",
    "USERPROFILE",
];

/// Modo operativo configurado en Cloudflare WARP (`warp-cli settings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WarpMode {
    /// Túnel completo + DNS sobre HTTPS (`WarpWithDnsOverHttps` / `warp+doh`).
    WarpDoh,
    /// Solo DNS sobre HTTPS (`DnsOverHttps` / `doh`).
    Doh,
    /// Otro modo configurado manualmente (ej. Proxy, TunnelOnly).
    Other(String),
}

fn is_reparse_point_or_symlink(meta: &fs::Metadata) -> bool {
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
}

fn path_starts_with_case_insensitive(path: &Path, root: &Path) -> bool {
    let path_parts: Vec<String> = path
        .components()
        .map(normalize_component_for_compare)
        .collect();
    let root_parts: Vec<String> = root
        .components()
        .map(normalize_component_for_compare)
        .collect();

    if root_parts.is_empty() || path_parts.len() < root_parts.len() {
        return false;
    }

    path_parts
        .iter()
        .zip(root_parts.iter())
        .all(|(left, right)| left == right)
}

fn normalize_component_for_compare(component: Component<'_>) -> String {
    component.as_os_str().to_string_lossy().to_ascii_lowercase()
}

fn trusted_program_files_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    for env_key in ["ProgramFiles", "ProgramW6432"] {
        if let Some(val) = std::env::var_os(env_key) {
            let candidate = PathBuf::from(val);
            if candidate.is_absolute() && !roots.contains(&candidate) {
                roots.push(candidate);
            }
        }
    }

    let default_root = PathBuf::from(DEFAULT_PROGRAM_FILES);
    if !roots.contains(&default_root) {
        roots.push(default_root);
    }
    roots
}

/// Valida que `candidate` sea un ejecutable `warp-cli.exe` real (sin symlinks ni
/// reparse points en el binario ni en sus directorios inmediatos) y que tras
/// canonizarlo resida dentro de alguna de las raíces confiables `trusted_roots`.
pub fn validate_trusted_warp_cli_path(
    candidate: &Path,
    trusted_roots: &[PathBuf],
) -> Result<PathBuf> {
    if !candidate.is_absolute() {
        bail!(
            "Ruta de warp-cli rechazada por no ser absoluta: {}",
            candidate.display()
        );
    }

    let Some(file_name) = candidate.file_name().and_then(|n| n.to_str()) else {
        bail!(
            "Ruta de warp-cli inválida sin nombre de archivo: {}",
            candidate.display()
        );
    };
    if !file_name.eq_ignore_ascii_case("warp-cli.exe") {
        bail!(
            "Ejecutable inesperado para warp-cli (solo se permite warp-cli.exe): {}",
            candidate.display()
        );
    }

    let exe_meta = fs::symlink_metadata(candidate).with_context(|| {
        format!(
            "No se encontró o no se pudo inspeccionar {}",
            candidate.display()
        )
    })?;
    if !exe_meta.is_file() || is_reparse_point_or_symlink(&exe_meta) {
        bail!(
            "El binario warp-cli.exe no es un archivo regular confiable: {}",
            candidate.display()
        );
    }

    // Verifica también que las carpetas inmediatas de instalación no sean junctions/symlinks.
    if let Some(app_dir) = candidate.parent() {
        let app_meta = fs::symlink_metadata(app_dir).with_context(|| {
            format!(
                "No se pudo inspeccionar el directorio {}",
                app_dir.display()
            )
        })?;
        if !app_meta.is_dir() || is_reparse_point_or_symlink(&app_meta) {
            bail!(
                "Directorio de warp-cli rechazado por ser reparse point/symlink: {}",
                app_dir.display()
            );
        }

        if let Some(vendor_dir) = app_dir.parent() {
            let vendor_meta = fs::symlink_metadata(vendor_dir).with_context(|| {
                format!(
                    "No se pudo inspeccionar el directorio {}",
                    vendor_dir.display()
                )
            })?;
            if !vendor_meta.is_dir() || is_reparse_point_or_symlink(&vendor_meta) {
                bail!(
                    "Directorio proveedor rechazado por ser reparse point/symlink: {}",
                    vendor_dir.display()
                );
            }
        }
    }

    let canonical_exe = fs::canonicalize(candidate).with_context(|| {
        format!(
            "No se pudo canonizar la ruta de warp-cli: {}",
            candidate.display()
        )
    })?;

    let mut matches_trusted_root = false;
    for root in trusted_roots {
        let Ok(root_meta) = fs::symlink_metadata(root) else {
            continue;
        };
        if !root_meta.is_dir() || is_reparse_point_or_symlink(&root_meta) {
            continue;
        }
        let Ok(canonical_root) = fs::canonicalize(root) else {
            continue;
        };
        if path_starts_with_case_insensitive(&canonical_exe, &canonical_root) {
            matches_trusted_root = true;
            break;
        }
    }

    if !matches_trusted_root {
        bail!(
            "La ruta canónica de warp-cli.exe queda fuera de los directorios confiables: {}",
            canonical_exe.display()
        );
    }

    Ok(canonical_exe)
}

fn resolve_trusted_warp_cli_path() -> Result<PathBuf> {
    let roots = trusted_program_files_roots();
    let mut errors = Vec::new();

    for root in &roots {
        let candidate = root.join(WARP_CLI_RELATIVE_SUBPATH);
        match validate_trusted_warp_cli_path(&candidate, &roots) {
            Ok(valid) => return Ok(valid),
            Err(err) => errors.push(format!("{}: {err}", candidate.display())),
        }
    }

    bail!(
        "No se encontró una instalación confiable de Cloudflare WARP ({})",
        errors.join("; ")
    )
}

fn read_stream_bounded<R: Read>(mut reader: R, max_bytes: usize) -> Vec<u8> {
    let mut output = Vec::new();
    let mut buf = [0u8; 4096];

    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if output.len() < max_bytes {
                    let remaining = max_bytes.saturating_sub(output.len());
                    let to_copy = n.min(remaining);
                    if let Some(slice) = buf.get(..to_copy) {
                        output.extend_from_slice(slice);
                    }
                }
            }
        }
    }

    output
}

fn join_reader_bytes(handle: Option<thread::JoinHandle<Vec<u8>>>) -> Vec<u8> {
    match handle {
        Some(h) => h.join().unwrap_or_default(),
        None => Vec::new(),
    }
}

fn run_warp_cli(args: &[&str]) -> Result<String> {
    let exe_path = resolve_trusted_warp_cli_path()?;
    let safe_dir = exe_path.parent().with_context(|| {
        format!(
            "No se pudo determinar el directorio de trabajo seguro para {}",
            exe_path.display()
        )
    })?;

    let mut cmd = Command::new(&exe_path);
    cmd.args(args)
        .current_dir(safe_dir)
        .creation_flags(CREATE_NO_WINDOW)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    for var_name in ALLOWED_ENV_VARS {
        if let Some(val) = std::env::var_os(var_name) {
            cmd.env(var_name, val);
        }
    }

    let mut child = cmd.spawn().with_context(|| {
        format!(
            "Error al ejecutar '{} {}'",
            exe_path.display(),
            args.join(" ")
        )
    })?;

    let stdout_pipe = child
        .stdout
        .take()
        .context("No se pudo capturar stdout de warp-cli")?;
    let stderr_pipe = child
        .stderr
        .take()
        .context("No se pudo capturar stderr de warp-cli")?;

    let stdout_thread = thread::Builder::new()
        .name("warp-stdout-reader".to_string())
        .spawn(move || read_stream_bounded(stdout_pipe, MAX_WARP_CLI_OUTPUT_BYTES))
        .ok();
    let stderr_thread = thread::Builder::new()
        .name("warp-stderr-reader".to_string())
        .spawn(move || read_stream_bounded(stderr_pipe, MAX_WARP_CLI_OUTPUT_BYTES))
        .ok();

    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(exit_status)) => break exit_status,
            Ok(None) => {
                if started.elapsed() >= WARP_CLI_TIMEOUT {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = join_reader_bytes(stdout_thread);
                    let _ = join_reader_bytes(stderr_thread);
                    bail!(
                        "warp-cli {} excedió el tiempo máximo de {}s y fue terminado",
                        args.join(" "),
                        WARP_CLI_TIMEOUT.as_secs()
                    );
                }
                thread::sleep(WARP_CLI_POLL_INTERVAL);
            }
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = join_reader_bytes(stdout_thread);
                let _ = join_reader_bytes(stderr_thread);
                return Err(err).with_context(|| {
                    format!("Error esperando la finalización de warp-cli {}", args.join(" "))
                });
            }
        }
    };

    let stdout_bytes = join_reader_bytes(stdout_thread);
    let stderr_bytes = join_reader_bytes(stderr_thread);
    let stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();

    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes);
        let detail = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        bail!(
            "warp-cli {} falló con código {:?}: {}",
            args.join(" "),
            status.code(),
            detail
        );
    }

    Ok(stdout)
}

/// Extrae el modo activo a partir de la salida de `warp-cli settings`.
pub fn parse_mode_from_settings(output: &str) -> Option<WarpMode> {
    for line in output.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        let Some(pos) = lower.find("mode:") else {
            continue;
        };

        let Some(raw_slice) = trimmed.get(pos.saturating_add("mode:".len())..) else {
            continue;
        };
        let raw_value = raw_slice.trim();
        let value_lower = raw_value.to_ascii_lowercase();

        // IMPORTANTE: "WarpWithDnsOverHttps" contiene "DnsOverHttps", por lo que debe evaluarse antes.
        if value_lower.contains("warpwithdnsoverhttps")
            || value_lower.contains("warp+doh")
            || value_lower.contains("warpwithdnsovertls")
            || value_lower.contains("warp+dot")
            || value_lower == "warp"
        {
            return Some(WarpMode::WarpDoh);
        }

        if value_lower.contains("dnsoverhttps")
            || value_lower.contains("dnsovertls")
            || value_lower == "doh"
            || value_lower == "dot"
        {
            return Some(WarpMode::Doh);
        }

        if !raw_value.is_empty() {
            return Some(WarpMode::Other(raw_value.to_string()));
        }
    }

    None
}

/// Parsea la salida de texto de `warp-cli status` y el modo detectado a [`WarpStatus`].
pub fn parse_status_output(output: &str, mode: Option<WarpMode>) -> WarpStatus {
    let lower = output.to_ascii_lowercase();

    // IMPORTANTE: "Disconnected" contiene "Connected", por lo que debe evaluarse antes.
    if lower.contains("disconnected") {
        WarpStatus::Disconnected
    } else if lower.contains("connecting") {
        WarpStatus::Connecting
    } else if lower.contains("connected") {
        match mode {
            Some(WarpMode::Doh) => WarpStatus::ConnectedDoh,
            _ => WarpStatus::ConnectedWarp,
        }
    } else {
        WarpStatus::Unknown(output.trim().to_string())
    }
}

/// Consulta el modo actualmente configurado en Cloudflare WARP mediante `warp-cli settings`.
pub fn get_current_mode() -> Result<Option<WarpMode>> {
    let stdout = run_warp_cli(&["settings"])?;
    Ok(parse_mode_from_settings(&stdout))
}

/// Consulta el estado actual del cliente Cloudflare WARP distinguiendo túnel completo vs solo DoH.
pub fn get_status() -> Result<WarpStatus> {
    let status_out = run_warp_cli(&["status"])?;
    let preliminary = parse_status_output(&status_out, None);

    if matches!(preliminary, WarpStatus::ConnectedWarp) {
        let mode = get_current_mode().ok().flatten();
        Ok(parse_status_output(&status_out, mode))
    } else {
        Ok(preliminary)
    }
}

/// Aplica la acción objetivo sobre `warp-cli` configurando el modo y estado de conexión.
pub fn apply_action(action: TargetWarpAction) -> Result<()> {
    match action {
        TargetWarpAction::FullWarp => {
            if !matches!(get_current_mode().ok().flatten(), Some(WarpMode::WarpDoh)) {
                run_warp_cli(&["mode", "warp+doh"])?;
            }
            run_warp_cli(&["connect"])?;
        }
        TargetWarpAction::DnsOnly => {
            if !matches!(get_current_mode().ok().flatten(), Some(WarpMode::Doh)) {
                run_warp_cli(&["mode", "doh"])?;
            }
            run_warp_cli(&["connect"])?;
        }
        TargetWarpAction::Disconnect => {
            run_warp_cli(&["disconnect"])?;
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static WARP_TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn unique_temp_root() -> PathBuf {
        let id = WARP_TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "warp_cli_sec_test_{}_{}",
            std::process::id(),
            id
        ));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn validate_trusted_warp_cli_path_rejects_relative_untrusted_and_wrong_binary() {
        let trusted_root = unique_temp_root().join("trusted_pf");
        let untrusted_root = unique_temp_root().join("untrusted_user");
        let untrusted_exe = untrusted_root.join(WARP_CLI_RELATIVE_SUBPATH);
        let wrong_exe = trusted_root.join(r"Cloudflare\Cloudflare WARP\cmd.exe");

        fs::create_dir_all(untrusted_exe.parent().expect("parent")).expect("mkdir untrusted");
        fs::write(&untrusted_exe, b"stub").expect("write untrusted");
        fs::create_dir_all(wrong_exe.parent().expect("parent")).expect("mkdir trusted");
        fs::write(&wrong_exe, b"stub").expect("write wrong");
        fs::create_dir_all(&trusted_root).expect("mkdir root");

        let roots = vec![trusted_root.clone()];

        assert!(validate_trusted_warp_cli_path(Path::new("warp-cli"), &roots).is_err());
        assert!(validate_trusted_warp_cli_path(&untrusted_exe, &roots).is_err());
        assert!(validate_trusted_warp_cli_path(&wrong_exe, &roots).is_err());
        assert!(
            validate_trusted_warp_cli_path(wrong_exe.parent().expect("dir"), &roots).is_err()
        );

        let _ = fs::remove_dir_all(trusted_root.parent().expect("root"));
        let _ = fs::remove_dir_all(untrusted_root.parent().expect("root"));
    }

    #[test]
    fn validate_trusted_warp_cli_path_accepts_canonical_binary_in_trusted_root() {
        let base = unique_temp_root();
        let trusted_root = base.join("ProgramFiles");
        let trusted_exe = trusted_root.join(WARP_CLI_RELATIVE_SUBPATH);

        fs::create_dir_all(trusted_exe.parent().expect("parent")).expect("mkdir");
        fs::write(&trusted_exe, b"stub").expect("write exe");

        let resolved = validate_trusted_warp_cli_path(&trusted_exe, &[trusted_root])
            .expect("debe aceptar warp-cli.exe válido dentro de la raíz confiable");
        assert!(resolved.is_absolute());
        assert!(resolved
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case("warp-cli.exe")));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parse_mode_from_settings_distinguishes_warp_doh_and_doh_only() {
        let warp_settings = "\
(1) Always On: false\n\
(2) Mode: WarpWithDnsOverHttps\n\
(3) Families: Off\n";
        assert_eq!(
            parse_mode_from_settings(warp_settings),
            Some(WarpMode::WarpDoh)
        );

        let doh_settings = "\
(1) Always On: false\n\
(2) Mode: DnsOverHttps\n\
(3) Families: Off\n";
        assert_eq!(parse_mode_from_settings(doh_settings), Some(WarpMode::Doh));

        assert_eq!(
            parse_mode_from_settings("Mode: warp+doh\n"),
            Some(WarpMode::WarpDoh)
        );
        assert_eq!(
            parse_mode_from_settings("Mode: doh\n"),
            Some(WarpMode::Doh)
        );
        assert_eq!(
            parse_mode_from_settings("Mode: Proxy\n"),
            Some(WarpMode::Other("Proxy".to_string()))
        );
        assert_eq!(parse_mode_from_settings("No mode line here"), None);
    }

    #[test]
    fn parse_status_output_detects_connected_modes() {
        assert_eq!(
            parse_status_output("Status update: Connected\n", Some(WarpMode::WarpDoh)),
            WarpStatus::ConnectedWarp
        );
        assert_eq!(
            parse_status_output("Status update: Connected\n", Some(WarpMode::Doh)),
            WarpStatus::ConnectedDoh
        );
        assert_eq!(
            parse_status_output("Status update: Connected\n", None),
            WarpStatus::ConnectedWarp
        );
    }

    #[test]
    fn parse_status_output_detects_disconnected_connecting_and_unknown() {
        assert_eq!(
            parse_status_output("Status update: Disconnected\n", Some(WarpMode::Doh)),
            WarpStatus::Disconnected
        );
        assert_eq!(
            parse_status_output("Status update: Connecting\n", Some(WarpMode::WarpDoh)),
            WarpStatus::Connecting
        );
        assert_eq!(
            parse_status_output("  Status update: Registration Missing  \n", None),
            WarpStatus::Unknown("Status update: Registration Missing".to_string())
        );
    }

    #[test]
    fn parse_mode_from_settings_handles_unicode_without_panicking() {
        let output = "ÁÉÍÓÚ ñ Mode: DnsOverHttps\nßMode: WarpWithDnsOverHttps\n";
        assert_eq!(parse_mode_from_settings(output), Some(WarpMode::Doh));
        assert_eq!(parse_mode_from_settings("ßMode:"), None);
    }
}
