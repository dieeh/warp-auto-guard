# Versiones y Contratos de Crates

- Usa exactamente las versiones definidas en `Cargo.toml` sin actualizarlas ni añadir dependencias extra sin aprobación del Arquitecto.
- Para APIs de Windows (`windows` crate), importa explícitamente cada feature necesaria en `Cargo.toml` (ej. `Win32_Networking_NetworkListManager`, `Win32_System_Com`, `Win32_UI_WindowsAndMessaging`).
- Todos los structs compartidos entre módulos (`NetworkState`, `AppConfig`, `WarpStatus`) residen en `src/types.rs` y deben derivar `Debug, Clone, PartialEq, Eq`.
