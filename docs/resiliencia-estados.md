# Resiliencia, Concurrencia y Máquina de Estados de WARP

Dado que los equipos portátiles entran frecuentemente en suspensión (`Sleep` / `Modern Standby`) y cambian de adaptador de red de forma abrupta, el servicio subyacente de Cloudflare (`CloudflareWARP`) y el cliente `warp-cli.exe` pueden tardar varios segundos en reinicializar sus sockets o incluso quedar bloqueados temporalmente tras despertar el sistema.

Para evitar que estas latencias bloqueen la interfaz del System Tray, agoten memoria o degraden la seguridad de forma silenciosa, `WarpAutoGuard` separa el bucle de mensajes Win32 del hilo trabajador (`run_warp_worker` en `src/main.rs`) mediante canales `std::sync::mpsc`, subprocesos acotados con timeout y evaluación *fail-closed*.

## Máquina de Estados del Trabajador (`run_warp_worker`)

```mermaid
stateDiagram-v2
    [*] --> Idle: Inicio del hilo trabajador

    Idle --> Evaluating: Recibe WarpCommand Apply
    Idle --> QueryingStatus: Recibe WarpCommand Refresh

    Evaluating --> SwitchingMode: Modo actual distinto al objetivo
    Evaluating --> ExecutingAction: Modo actual coincide con objetivo

    SwitchingMode --> ExecutingAction: warp-cli mode OK (<= 10s)
    SwitchingMode --> ErrorBackoff: Error CLI o timeout 10s (kill)

    ExecutingAction --> VerifyingState: warp-cli connect o disconnect OK
    ExecutingAction --> ErrorBackoff: Error CLI o timeout 10s (kill)

    VerifyingState --> ConnectingWait: Estado Connecting
    VerifyingState --> Synced: ConnectedWarp, ConnectedDoh o Disconnected

    ConnectingWait --> QueryingStatus: Timeout 1.2s sin bloquear UI
    ConnectingWait --> Evaluating: Nuevo comando Apply recibido

    ErrorBackoff --> Idle: Notifica Unknown y espera próximo ciclo
    Synced --> Idle: Actualiza icono y menú en Tray
```

## Estrategia de Sincronización, Límites y Manejo de Fallos

La arquitectura implementa cinco mecanismos de protección y resiliencia para operar en segundo plano de forma segura en Windows 10 y Windows 11:

1. **Desacoplación mediante canales `mpsc` y colapso de comandos:** cuando el usuario interactúa con el System Tray o Windows dispara un evento COM `INetworkListManagerEvents`, el hilo principal envía un mensaje no bloqueante al trabajador y retorna de inmediato al bucle `GetMessageW`. Si se acumulan múltiples comandos mientras `warp-cli.exe` ejecuta, el trabajador prioriza `Shutdown` o colapsa al comando más reciente sin ejecutar acciones obsoletas.
2. **Timeout de subprocesos (`10 s`) y lectura acotada (`64 KiB`):** cada invocación de `warp-cli.exe` en `src/warp.rs` corre con hilos lectores independientes para `stdout` y `stderr` acotados a `64 KiB` (evitando *pipe deadlocks* y consumo ilimitado de RAM). Si el demonio `warp-svc` no responde en `10 s`, el hijo se termina explícitamente con `kill()` + `wait()` para no bloquear al trabajador indefinidamente.
3. **Espera interrumpible durante `WarpStatus::Connecting`:** tras solicitar conexión, el trabajador espera `1200 ms` con `recv_timeout` para confirmar la transición a `ConnectedWarp` o `ConnectedDoh`. Cualquier nuevo evento de red o clic en el menú interrumpe la espera al instante.
4. **Recuperación *fail-closed* ante errores de consulta COM (`AppEvent::NetworkQueryFailed`):** si `INetworkListManager` devuelve error transitorio al despertar de suspensión, `WarpAutoGuard` nunca degrada protección a `DnsOnly` ni `Disconnect`; fuerza `TargetWarpAction::FullWarp` (mientras no esté pausado) y retoma la evaluación normal automáticamente en el siguiente ciclo de `1500 ms` del observador COM.
5. **Tolerancia a configuración corrupta o manipulada (`load_config_safe`):** si `config.toml` está malformado, supera `64 KiB` o apunta a un *reparse point*, el agente no entra en pánico ni se cierra; registra el fallo de forma controlada y opera con los valores seguros por defecto (`use_doh_on_trusted = true`, `paused = false`).
