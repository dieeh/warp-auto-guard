# Resiliencia, Concurrencia y Máquina de Estados de WARP

Dado que los equipos portátiles entran frecuentemente en suspensión (`Sleep` / `Modern Standby`) y cambian de adaptador de red de forma abrupta, el servicio subyacente de Cloudflare (`CloudflareWARP`) y el demonio `warp-cli.exe` pueden tardar varios segundos en reinicializar sus sockets tras despertar el sistema.

Para evitar que estas latencias bloqueen la interfaz del System Tray o saturen la CPU con reintentos agresivos, `WarpAutoGuard` separa el bucle de mensajes Win32 del hilo trabajador (`run_warp_worker` en `src/main.rs`) mediante canales `std::sync::mpsc` y una máquina de estados con verificación diferida.

## Máquina de Estados del Trabajador (`run_warp_worker`)

```mermaid
stateDiagram-v2
    [*] --> Idle: Inicio del hilo trabajador

    Idle --> Evaluating: Recibe WarpCommand Apply
    Idle --> QueryingStatus: Recibe WarpCommand Refresh

    Evaluating --> SwitchingMode: Modo actual distinto al objetivo
    Evaluating --> ExecutingAction: Modo actual coincide con objetivo

    SwitchingMode --> ExecutingAction: warp-cli mode OK
    SwitchingMode --> ErrorBackoff: Error al cambiar modo

    ExecutingAction --> VerifyingState: warp-cli connect o disconnect OK
    ExecutingAction --> ErrorBackoff: Error de ejecucion CLI

    VerifyingState --> ConnectingWait: Estado Connecting
    VerifyingState --> Synced: Estado Connected o Disconnected

    ConnectingWait --> QueryingStatus: Timeout recheck sin bloquear UI
    ConnectingWait --> Evaluating: Nuevo comando Apply recibido

    ErrorBackoff --> Idle: Notifica Error y espera fallback 1.5s
    Synced --> Idle: Actualiza icono y menu en Tray

```

## Estrategia de Sincronización y Manejo de Fallos

La arquitectura implementa tres mecanismos de protección para garantizar estabilidad en segundo plano en Windows 10 y Windows 11.

En primer lugar, la **desacoplación mediante canales `mpsc`** evita que cualquier subproceso `warp-cli.exe` congele el menú contextual. Cuando el usuario hace clic en el System Tray o Windows dispara un evento COM `INetworkListManagerEvents`, el hilo principal envía un mensaje no bloqueante al trabajador y retorna de inmediato al bucle `GetMessageW`.

En segundo lugar, durante la transición de conexión (`WarpStatus::Connecting`), el trabajador entra en una **espera interrumpible con `recv_timeout`**. Si el usuario vuelve a cambiar de red o alterna una opción del menú mientras WARP aún está negociando el túnel WireGuard, el nuevo comando interrumpe el temporizador al instante y aplica el estado más reciente sin encolar acciones obsoletas.

Por último, ante **errores transitorios tras despertar de suspensión** (cuando `warp-svc` aún no responde a `warp-cli status`), el fallo se captura de forma controlada, se reporta en el menú de estado del System Tray y se reevalúa automáticamente en el siguiente ciclo de verificación del observador de red (`1500 ms`), recuperando el túnel o el modo DoH sin intervención manual.
