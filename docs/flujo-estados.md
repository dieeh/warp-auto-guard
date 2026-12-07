# Flujo de Decisión y Secuencia de Eventos

`WarpAutoGuard` evalúa cada transición de red combinando la categoría reportada por Windows (`Public` vs `Private`/`DomainAuthenticated`), la lista de excepciones de redes privadas desconfiadas (`forced_private_networks`) y la preferencia de cifrado DNS en redes confiables (`use_doh_on_trusted`).

## Árbol de Decisión de Red

```mermaid
flowchart TD
    Start(["Evento: Cambio de Red o Configuración"]) --> Paused{"¿Automatización\npausada?"}
    Paused -- "Sí (paused = true)" --> NoOp["Mantener estado actual\nActualizar etiqueta en Tray"]
    Paused -- "No" --> Connected{"¿Hay conectividad\na Internet?"}

    Connected -- "No / Sin red" --> WaitNet["Esperar conectividad\nActualizar estado en Tray"]
    Connected -- "Sí" --> Cat{"Categoría de Red\nen Windows"}

    Cat -- "Public" --> ModeFull["TargetWarpAction::FullWarp\nModo: warp-cli mode warp+doh\nAcción: warp-cli connect"]
    Cat -- "Private / Domain" --> Forced{"¿Nombre/SSID en\nforced_private_networks?"}

    Forced -- "Sí (ej. Red Universidad)" --> ModeFull
    Forced -- "No (ej. Red Hogar)" --> CheckDoh{"¿use_doh_on_trusted\nhabilitado?"}

    CheckDoh -- "Sí (Por defecto)" --> ModeDoh["TargetWarpAction::DnsOnly\nModo: warp-cli mode doh\nAcción: warp-cli connect"]
    CheckDoh -- "No" --> ModeOff["TargetWarpAction::Disconnect\nAcción: warp-cli disconnect"]

```

## Diagrama de Secuencia ante Cambio de Red

```mermaid
sequenceDiagram
    autonumber
    actor Usuario
    participant WinNLM as Windows NLM (COM)
    participant NetThread as network.rs (Hilo STA)
    participant MainLoop as main.rs (Bucle Win32)
    participant Config as config.rs
    participant WarpWorker as warp.rs (Worker)
    participant WarpCLI as warp-cli.exe

    Usuario->>WinNLM: Conecta a Wi-Fi (ej. Red_Universidad)
    WinNLM->>NetThread: OnNetworkConnectivityChanged / PropertyChanged
    NetThread->>WinNLM: GetNetworks(NLM_ENUM_NETWORK_CONNECTED)
    WinNLM-->>NetThread: Nombre: "Red_Universidad", Categoría: Private
    NetThread->>MainLoop: AppEvent::NetworkChanged(NetworkState)
    MainLoop->>Config: Evaluar regla(NetworkState, AppConfig)
    Config-->>MainLoop: TargetWarpAction::FullWarp
    MainLoop->>WarpWorker: WarpCommand::Apply(FullWarp)
    WarpWorker->>WarpCLI: warp-cli mode warp+doh (CREATE_NO_WINDOW)
    WarpCLI-->>WarpWorker: Success
    WarpWorker->>WarpCLI: warp-cli connect (CREATE_NO_WINDOW)
    WarpCLI-->>WarpWorker: Success
    WarpWorker->>MainLoop: AppEvent::WarpStatusChanged(ConnectedWarp)
    MainLoop->>MainLoop: Actualiza icono Tray a Verde y menú contextual

```

## Tabla de Comportamiento por Escenario

| Escenario de Red                | Categoría Windows | En `forced_private_networks` | `use_doh_on_trusted` | Modo WARP Aplicado         | Estado Final         |
| ------------------------------- | ----------------- | ---------------------------- | -------------------- | -------------------------- | -------------------- |
| Wi-Fi Cafetería / Aeropuerto    | `Public`          | N/A                          | N/A                  | `warp+doh` (Traffic & DNS) | Conectado            |
| Red Universidad / Oficina       | `Private`         | Sí                           | N/A                  | `warp+doh` (Traffic & DNS) | Conectado            |
| Red Hogar (Por defecto)         | `Private`         | No                           | `true`               | `doh` (DNS only HTTPS)     | Conectado (Solo DNS) |
| Red Hogar (Modo estricto local) | `Private`         | No                           | `false`              | Ninguno                    | Desconectado         |
