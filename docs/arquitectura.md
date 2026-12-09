# Arquitectura del Sistema — WarpAutoGuard

`WarpAutoGuard` es un agente nativo para Windows 10 y Windows 11 (`x86_64`) compilado con enlazado estático CRT (`+crt-static`), Control Flow Guard (`-C control-flow-guard`), verificación de desbordamiento (`overflow-checks = true`) y subsistema gráfico silencioso (`#![windows_subsystem = "windows"]`). Su diseño desacopla la detección de eventos COM, la interfaz de bandeja y la ejecución aislada de `warp-cli.exe` para evitar bloqueos en el hilo de interfaz y reducir la superficie de ataque.

## Diagrama de Componentes y Módulos

```mermaid
flowchart TB
    subgraph WinOS["Sistema Operativo Windows 10/11 (x86_64)"]
        NLM["COM INetworkListManager\n(Enumeración multi-interfaz)"]
        WinMsg["Cola de Mensajes Win32\n(GetMessageW / DispatchMessageW)"]
        AppData["%APPDATA%\\WarpAutoGuard\\config.toml\n(<= 64 KiB, anti-reparse points)"]
        WarpCLI["%ProgramFiles%\\Cloudflare\\Cloudflare WARP\\warp-cli.exe\n(Ruta canónica, env_clear, timeout 10s)"]
    end

    subgraph App["WarpAutoGuard (warp-auto-guard.exe)"]
        Main["src/main.rs\nDLL Hardening, Mutex Local\\ y Bucle Win32"]
        Net["src/network.rs\nObservador COM STA (RAII + Fail-Closed)"]
        Tray["src/tray.rs\nSystem Tray (tray-icon + muda)"]
        Config["src/config.rs\nPersistencia Atómica Defensiva y Reglas"]
        Warp["src/warp.rs\nCliente CLI Validado y Acotado"]
        Types["src/types.rs\nContratos Compartidos"]
    end

    NLM -- "Eventos COM + Fallback 1.5s" --> Net
    Net -- "NetworkChanged(Vec) / NetworkQueryFailed" --> Main
    Tray -- "MenuEvent" --> Main
    Main <--> Config
    Config <--> AppData
    Main -- "mpsc::Sender<WarpCommand>" --> Warp
    Warp -- "Command (CREATE_NO_WINDOW + 64 KiB cap)" --> WarpCLI
    Warp -- "AppEvent::WarpStatusChanged" --> Main
    Main -- "Actualiza Icono y Menú" --> Tray
    WinMsg <--> Main

    Main -.-> Types
    Net -.-> Types
    Tray -.-> Types
    Config -.-> Types
    Warp -.-> Types
```

## Responsabilidad por Módulo

El archivo `src/types.rs` centraliza todos los tipos de dominio compartidos (`NetworkCategory`, `NetworkInfo`, `NetworkState`, `WarpStatus`, `TargetWarpAction`, `AppConfig` y `AppEvent`), garantizando contratos estrictos entre hilos mediante derivaciones `Debug, Clone, PartialEq, Eq`.

El módulo `src/main.rs` actúa como coordinador central en el hilo principal. Como primera instrucción del proceso invoca `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` para mitigar *DLL Sideloading*. A continuación adquiere el mutex de sesión local `Local\WarpAutoGuard_SingleInstance_Mutex` (`CreateMutexW`), saliendo limpiamente tanto ante `ERROR_ALREADY_EXISTS` como ante `ERROR_ACCESS_DENIED`. Administra el trabajador secuencial de WARP (`WarpWorker`), un guard RAII para el temporizador Win32 (`MainTimerGuard`) y el bucle `GetMessageW` / `DispatchMessageW`, forzando evaluación *fail-closed* (`TargetWarpAction::FullWarp`) si se recibe `AppEvent::NetworkQueryFailed`.

El módulo `src/network.rs` inicializa un apartamento COM STA (`ComGuard`) en un hilo dedicado, instancia `INetworkListManager` y suscribe `INetworkListManagerEvents` mediante un guard RAII (`ConnectionPointGuard`) junto con un temporizador de respaldo de `1500 ms` (`ThreadTimerGuard`), asegurando que todo recurso COM se libere antes de `CoUninitialize()`. En cada evaluación enumera todas las interfaces conectadas a Internet (hasta un máximo defensivo de 256); ante categorías desconocidas o fallos parciales de consulta en una interfaz asume `NetworkCategory::Public`, y ante fallos globales de COM emite `AppEvent::NetworkQueryFailed`.

El módulo `src/config.rs` gestiona la lectura y escritura atómica defensiva de `%APPDATA%\WarpAutoGuard\config.toml`. Rechaza enlaces simbólicos y *reparse points* (`FILE_ATTRIBUTE_REPARSE_POINT`) en directorio padre y archivo destino, limita la lectura a `64 KiB`, sanitiza nombres de red (sin caracteres de control, máx. `128` caracteres y `128` entradas en `forced_private_networks`) y escribe en un temporal único con PID/contador abierto con `create_new(true)` antes de sincronizar (`sync_all`) y renombrar. Si el archivo está corrupto o excede límites, `load_config_safe()` registra el error y cae a `AppConfig::default()` sin provocar pánico. Además implementa la evaluación multi-interfaz *fail-closed* (`target_warp_action_for_networks` y `select_display_network`).

El módulo `src/warp.rs` valida y canoniza exclusivamente la ruta de instalación confiable de Cloudflare WARP bajo `%ProgramFiles%` / `%ProgramW6432%` / `C:\Program Files` (`Cloudflare\Cloudflare WARP\warp-cli.exe`), eliminando toda dependencia de `%PATH%` e impidiendo *symlinks* o *junctions*. Cada invocación usa `CREATE_NO_WINDOW` (`0x08000000`), `current_dir` fijado al directorio de instalación, entorno limpiado (`env_clear`) con solo 7 variables de sistema esenciales, `stdin` nulo, timeout de `10 s` y lectura concurrente acotada a `64 KiB` por stream (`stdout`/`stderr`).

El módulo `src/tray.rs` genera en memoria un buffer RGBA de 32×32 píxeles con tres estados visuales diferenciados (verde para túnel `warp+doh`, azul/cian para solo DNS `doh`, ámbar/gris para desconectado/desconocido) y administra el menú contextual nativo mediante `tray-icon` y `muda`, sanitizando caracteres de control en nombres de red y acotando tooltips a `120` caracteres.
