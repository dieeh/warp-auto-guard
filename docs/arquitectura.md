# Arquitectura del Sistema — WarpAutoGuard

`WarpAutoGuard` es un agente nativo para Windows 10 y Windows 11 (`x86_64`) compilado con enlazado estático CRT (`+crt-static`) y subsistema gráfico silencioso (`#![windows_subsystem = "windows"]`). Su diseño desacopla la detección de eventos del sistema operativo, la interfaz de bandeja y la ejecución de `warp-cli` para evitar bloqueos en el hilo de interfaz de usuario y mantener un consumo mínimo de memoria.

## Diagrama de Componentes y Módulos

```mermaid
flowchart TB
    subgraph WinOS["Sistema Operativo Windows 10/11 (x86_64)"]
        NLM["COM INetworkListManager\n(NetworkStatusChanged)"]
        WinMsg["Cola de Mensajes Win32\n(GetMessageW / DispatchMessageW)"]
        AppData["%APPDATA%\\WarpAutoGuard\\config.toml"]
        WarpCLI["warp-cli.exe\n(CREATE_NO_WINDOW 0x08000000)"]
    end

    subgraph App["WarpAutoGuard (warp-auto-guard.exe)"]
        Main["src/main.rs\nOrquestador y Bucle Principal"]
        Net["src/network.rs\nObservador COM STA"]
        Tray["src/tray.rs\nSystem Tray (tray-icon + muda)"]
        Config["src/config.rs\nPersistencia Atómica y Reglas"]
        Warp["src/warp.rs\nWorker Asíncrono CLI"]
        Types["src/types.rs\nContratos Compartidos"]
    end

    NLM -- "Eventos COM + Fallback 1.5s" --> Net
    Net -- "mpsc::Sender<AppEvent>" --> Main
    Tray -- "MenuEvent / TrayIconEvent" --> Main
    Main <--> Config
    Config <--> AppData
    Main -- "mpsc::Sender<WarpCommand>" --> Warp
    Warp -- "std::process::Command" --> WarpCLI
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

El módulo `src/main.rs` actúa como coordinador central en el hilo principal. Al arrancar adquiere un mutex nombrado del sistema (`CreateMutexW`) para impedir instancias duplicadas, levanta los hilos secundarios de red y control de WARP, e ingresa al bucle de mensajes Win32 (`GetMessageW` / `DispatchMessageW`) procesando eventos sin realizar polling activo sobre la CPU.

El módulo `src/network.rs` inicializa un apartamento COM STA (`CoInitializeEx`) en un hilo dedicado e instancia `INetworkListManager` junto con un punto de conexión `INetworkListManagerEvents` (`IConnectionPointContainer`). Ante cualquier cambio de conectividad o perfil de red, consulta el nombre/SSID activo y su categoría (`Public`, `Private` o `DomainAuthenticated`), respaldado por un temporizador de verificación de 1500 ms.

El módulo `src/config.rs` gestiona la lectura y escritura atómica de `%APPDATA%\WarpAutoGuard\config.toml` escribiendo primero en un archivo temporal `.tmp`, sincronizando en disco (`sync_all`) y renombrando el archivo. Además contiene la función pura de evaluación de reglas (`should_connect_warp` / evaluación de `TargetWarpAction`).

El módulo `src/warp.rs` ejecuta un hilo trabajador que recibe comandos mediante canal `mpsc`, evitando que la latencia de `warp-cli` congele el menú de la bandeja. Todas las invocaciones (`mode warp+doh`, `mode doh`, `connect`, `disconnect`, `status`) utilizan `CommandExt::creation_flags(0x08000000)` para suprimir cualquier ventana de consola.

El módulo `src/tray.rs` genera en memoria un buffer RGBA de 32×32 píxeles según el estado activo (verde para túnel activo, ámbar/gris para solo DNS o desconectado) y administra el menú contextual nativo mediante `tray-icon` y `muda`.
