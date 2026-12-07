# Reglas de Arquitectura Rust (Windows x86_64)

- **Plataforma exclusiva:** Solo Windows 10/11 (`x86_64-pc-windows-msvc`). Prohibido usar `#[cfg(unix)]` o dependencias de Linux/macOS.
- **Sin consola:** El binario final usa `#![windows_subsystem = "windows"]`. Todo subproceso (`warp-cli`) debe usar `std::os::windows::process::CommandExt` con `.creation_flags(0x08000000)` (`CREATE_NO_WINDOW`).
- **Verificación rápida:** Usa `cargo check --message-format=short` para validar cambios durante el desarrollo; ejecuta `cargo build --release` únicamente en la integración final.
- **Gestión de contexto:** No leas `Cargo.lock` ni el directorio `target/`. Lee únicamente el archivo del módulo asignado y las firmas públicas declaradas en `src/types.rs`.
