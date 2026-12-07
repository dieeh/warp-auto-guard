use std::io::ErrorKind;
use std::os::windows::process::CommandExt;
use std::process::{Command, Output};

use anyhow::{bail, Context, Result};

use crate::types::WarpStatus;

const CREATE_NO_WINDOW: u32 = 0x08000000;
const PRIMARY_WARP_CLI: &str = "warp-cli";
const FALLBACK_WARP_CLI: &str = r"C:\Program Files\Cloudflare\Cloudflare WARP\warp-cli.exe";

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

/// Parsea la salida de texto de `warp-cli status` a [`WarpStatus`].
pub fn parse_status_output(output: &str) -> WarpStatus {
    let lower = output.to_ascii_lowercase();

    // IMPORTANTE: "Disconnected" contiene "Connected", por lo que debe evaluarse antes.
    if lower.contains("disconnected") {
        WarpStatus::Disconnected
    } else if lower.contains("connecting") {
        WarpStatus::Connecting
    } else if lower.contains("connected") {
        WarpStatus::Connected
    } else {
        WarpStatus::Unknown(output.trim().to_string())
    }
}

/// Consulta el estado actual del cliente Cloudflare WARP mediante `warp-cli status`.
pub fn get_status() -> Result<WarpStatus> {
    let stdout = run_warp_cli(&["status"])?;
    Ok(parse_status_output(&stdout))
}

/// Conecta Cloudflare WARP mediante `warp-cli connect`.
pub fn connect() -> Result<()> {
    run_warp_cli(&["connect"])?;
    Ok(())
}

/// Desconecta Cloudflare WARP mediante `warp-cli disconnect`.
pub fn disconnect() -> Result<()> {
    run_warp_cli(&["disconnect"])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_status_output_detects_connected() {
        assert_eq!(
            parse_status_output("Status update: Connected\n"),
            WarpStatus::Connected
        );
        assert_eq!(parse_status_output("connected"), WarpStatus::Connected);
    }

    #[test]
    fn parse_status_output_detects_disconnected_before_connected() {
        assert_eq!(
            parse_status_output("Status update: Disconnected\n"),
            WarpStatus::Disconnected
        );
        assert_eq!(
            parse_status_output("Status update: Disconnected\nReason: Manual"),
            WarpStatus::Disconnected
        );
        assert_eq!(
            parse_status_output("disconnected"),
            WarpStatus::Disconnected
        );
    }

    #[test]
    fn parse_status_output_detects_connecting() {
        assert_eq!(
            parse_status_output("Status update: Connecting\n"),
            WarpStatus::Connecting
        );
        assert_eq!(parse_status_output("connecting"), WarpStatus::Connecting);
    }

    #[test]
    fn parse_status_output_returns_unknown_for_unrecognized_output() {
        assert_eq!(
            parse_status_output("  Status update: Registration Missing  \n"),
            WarpStatus::Unknown("Status update: Registration Missing".to_string())
        );
        assert_eq!(
            parse_status_output("   "),
            WarpStatus::Unknown(String::new())
        );
    }
}
