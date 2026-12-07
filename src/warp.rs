use std::io::ErrorKind;
use std::os::windows::process::CommandExt;
use std::process::{Command, Output};

use anyhow::{bail, Context, Result};

use crate::types::{TargetWarpAction, WarpStatus};

const CREATE_NO_WINDOW: u32 = 0x08000000;
const PRIMARY_WARP_CLI: &str = "warp-cli";
const FALLBACK_WARP_CLI: &str = r"C:\Program Files\Cloudflare\Cloudflare WARP\warp-cli.exe";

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

fn spawn_warp_cli(program: &str, args: &[&str]) -> std::io::Result<Output> {
    Command::new(program)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
}

fn run_warp_cli(args: &[&str]) -> Result<String> {
    let output = match spawn_warp_cli(PRIMARY_WARP_CLI, args) {
        Ok(out) => out,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            spawn_warp_cli(FALLBACK_WARP_CLI, args).with_context(|| {
                format!(
                    "No se pudo ejecutar '{}' ni la ruta alternativa '{}'",
                    PRIMARY_WARP_CLI, FALLBACK_WARP_CLI
                )
            })?
        }
        Err(err) => {
            return Err(err).with_context(|| {
                format!("Error al ejecutar '{} {}'", PRIMARY_WARP_CLI, args.join(" "))
            });
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        bail!(
            "warp-cli {} falló con código {:?}: {}",
            args.join(" "),
            output.status.code(),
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

        let raw_value = trimmed[pos + "mode:".len()..].trim();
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
}
