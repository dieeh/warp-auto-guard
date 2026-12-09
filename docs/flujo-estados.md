# Flujo de Decisión y Secuencia de Eventos

`WarpAutoGuard` evalúa cada transición de red con criterio **fail-closed** sobre todas las interfaces activas conectadas a Internet, combinando la categoría reportada por Windows (`Public` vs `Private`/`DomainAuthenticated`), la lista sanitizada de excepciones (`forced_private_networks`) y la preferencia de cifrado DNS en redes confiables (`use_doh_on_trusted`).

## Árbol de Decisión de Red (Fail-Closed Multi-Interfaz)

```mermaid
flowchart TD
    Start(["Evento: Cambio de Red, Error COM o Configuración"]) --> Paused{"¿Automatización\npausada?"}
    Paused -- "Sí (paused = true)" --> NoOp["Mantener estado actual\nActualizar etiqueta en Tray"]
    Paused -- "No" --> QueryErr{"¿Error al consultar\nWindows NLM (COM)?"}

    QueryErr -- "Sí (NetworkQueryFailed)" --> ModeFull["TargetWarpAction::FullWarp\nModo: warp-cli mode warp+doh\nAcción: warp-cli connect"]
    QueryErr -- "No" --> Connected{"¿Hay al menos una interfaz\ncon salida a Internet?"}

    Connected -- "No (lista vacía)" --> WaitNet["Esperar conectividad\nActualizar estado en Tray"]
    Connected -- "Sí" --> AnyPublic{"¿Alguna interfaz activa\nes Public o desconocida?"}

    AnyPublic -- "Sí (ej. Ethernet Privada + Wi-Fi Pública)" --> ModeFull
    AnyPublic -- "No (todas Private / Domain)" --> AnyForced{"¿Algún nombre/SSID está en\nforced_private_networks?"}

    AnyForced -- "Sí (ej. Red Universidad)" --> ModeFull
    AnyForced -- "No (ej. Red Hogar)" --> CheckDoh{"¿use_doh_on_trusted\nhabilitado?"}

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
    participant WarpWorker as main.rs / warp.rs
    participant WarpCLI as "%ProgramFiles%\\...\\warp-cli.exe"

    Usuario->>WinNLM: Conecta a Wi-Fi (ej. Red_Universidad)
    WinNLM->>NetThread: ConnectivityChanged / Timer 1.5s
    NetThread->>WinNLM: GetNetworks(NLM_ENUM_NETWORK_CONNECTED)
    WinNLM-->>NetThread: Todas las interfaces con Internet (Vec<NetworkInfo>)
    NetThread->>MainLoop: AppEvent::NetworkChanged(networks)
    MainLoop->>Config: target_warp_action_for_networks(&config, &networks)
    Config-->>MainLoop: TargetWarpAction::FullWarp
    MainLoop->>WarpWorker: WarpCommand::Apply(FullWarp)
    WarpWorker->>WarpWorker: Valida ruta canónica anti-PATH Hijacking
    WarpWorker->>WarpCLI: mode warp+doh (CREATE_NO_WINDOW, env_clear, timeout 10s)
    WarpCLI-->>WarpWorker: Success (stdout <= 64 KiB)
    WarpWorker->>WarpCLI: connect (CREATE_NO_WINDOW, env_clear, timeout 10s)
    WarpCLI-->>WarpWorker: Success
    WarpWorker->>MainLoop: AppEvent::WarpStatusChanged(ConnectedWarp)
    MainLoop->>MainLoop: Actualiza icono Tray a Verde y menú contextual
```

## Tabla de Comportamiento por Escenario

| Escenario de Red                          | Interfaces Activas                   | En `forced_private_networks` | `use_doh_on_trusted` | Modo WARP Aplicado         | Estado Final                |
| ----------------------------------------- | ------------------------------------ | ---------------------------- | -------------------- | -------------------------- | --------------------------- |
| Wi-Fi Cafetería / Aeropuerto              | `Public`                             | N/A                          | N/A                  | `warp+doh` (Traffic & DNS) | Conectado (Verde)           |
| Multi-interfaz mixta (Ethernet + Wi-Fi)   | `Private` + `Public` simultáneas     | N/A                          | N/A                  | `warp+doh` (Fail-Closed)   | Conectado (Verde)           |
| Error COM o categoría desconocida         | `NetworkQueryFailed` / desconocida   | N/A                          | N/A                  | `warp+doh` (Fail-Closed)   | Conectado (Verde)           |
| Red Universidad / Oficina                 | `Private` / `DomainAuthenticated`    | Sí                           | N/A                  | `warp+doh` (Traffic & DNS) | Conectado (Verde)           |
| Red Hogar (Por defecto)                   | `Private` / `DomainAuthenticated`    | No                           | `true`               | `doh` (DNS only HTTPS)     | Conectado Solo DNS (Azul)   |
| Red Hogar (Modo estricto local)           | `Private` / `DomainAuthenticated`    | No                           | `false`              | Ninguno                    | Desconectado (Ámbar/Gris)   |
