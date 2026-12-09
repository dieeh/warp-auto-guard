# WarpAutoGuard (`warp-auto-guard`)

Utilidad nativa, silenciosa y ultraligera para Windows 10 y Windows 11 (`x86_64`) que selecciona dinámicamente el modo de Cloudflare WARP (`warp+doh`, `doh` o desconexión) según el perfil de confianza de las redes activas detectadas por Windows.

## Problema que resuelve

Al alternar entre redes públicas (aeropuertos, cafeterías, Wi-Fi abiertas) y redes privadas confiables (hogar, oficina, dominio corporativo), cambiar manualmente el modo de Cloudflare WARP o desconectarlo es propenso a olvidos. `WarpAutoGuard` observa en segundo plano todas las interfaces activas con salida a Internet y aplica la política con criterio **fail-closed**:

- **Redes Públicas, mixtas (Pública + Privada) o Privadas forzadas:** activa el túnel completo **Traffic and DNS (`warp+doh`)** y conecta WARP. Si coexisten múltiples interfaces activas (por ejemplo Ethernet privada y Wi-Fi pública) o si ocurre un error transitorio al consultar Windows NLM, la evaluación fuerza `warp+doh` sin degradar protección. Permite recordar excepciones en redes privadas mediante `"Activar siempre WARP en esta red privada"`.
- **Redes Privadas confiables (`Private` / `DomainAuthenticated`):** cuando todas las interfaces activas son privadas y ninguna está forzada, activa por defecto **DNS only (`doh`)** sobre HTTPS para proteger consultas DNS sin el overhead de enrutar todo el tráfico por el túnel. Desde el menú del System Tray (`use_doh_on_trusted` en `config.toml`) se puede alternar en cualquier momento entre `doh` (`"Usar DNS seguro (DoH) en redes privadas confiables"`) o desconexión total (`warp-cli disconnect`).
- **Sin conexión:** mantiene el estado actual sin invocar cambios innecesarios.
- **Modo Pausado:** suspende temporalmente las transiciones automáticas manteniendo el monitoreo visual.

La aplicación corre sin ventana de consola (`#![windows_subsystem = "windows"]`), consume mínimos recursos en reposo y se controla desde el System Tray con icono RGBA embebido en memoria: verde (`warp+doh`), azul/cian (`doh`) y ámbar/gris (desconectado).

## Arquitectura por módulos

```text
src/
├── main.rs      Hardening DLL (System32), mutex Local\, trabajador secuencial de warp-cli y bucle Win32
├── network.rs   Enumeración multi-interfaz COM STA fail-closed (INetworkListManager) con guards RAII y respaldo 1.5s
├── warp.rs      Control de modos (warp+doh / doh / disconnect) sobre ruta validada en %ProgramFiles%, timeout 10s y salida acotada
├── config.rs    Lectura/escritura atómica defensiva (<= 64 KiB, anti-reparse points, sanitización) en %APPDATA%\WarpAutoGuard\config.toml
├── tray.rs      Icono RGBA 32x32 en memoria (verde/azul/ámbar) y menú contextual nativo sanitizado (tray-icon + muda)
└── types.rs     Contratos compartidos (NetworkCategory, TargetWarpAction, WarpStatus, AppConfig, AppEvent)
```

Características técnicas y de seguridad clave:

- **Eventos de red nativos y fail-closed (COM STA)**: utiliza `INetworkListManager` e `IConnectionPointContainer` (`INetworkListManagerEvents`) evaluando todas las interfaces conectadas a Internet para reaccionar en menos de 2 segundos sin degradar protección ante redes mixtas, categorías desconocidas o errores transitorios.
- **Ejecución aislada y anti-PATH Hijacking**: invoca `warp-cli.exe` únicamente desde rutas absolutas canónicas validadas en `%ProgramFiles%` (sin usar `%PATH%` ni shells), rechazando *symlinks*/*reparse points*, con `CREATE_NO_WINDOW` (`0x08000000`), entorno filtrado (`env_clear`), timeout de `10 s` y lectura acotada a `64 KiB` por stream.
- **Hardening del proceso y persistencia**: aplica `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)` al arrancar, valida `Local\` mutex (`ERROR_ALREADY_EXISTS` y `ERROR_ACCESS_DENIED`), acota y sanitiza `config.toml` (`<= 64 KiB`, máx. `128` redes de `128` caracteres) con respaldo automático a valores seguros si está corrupto.
- **Binario 100% autónomo (`~835 KB`)**: compilado con `opt-level = "z"`, `lto = true`, `codegen-units = 1`, `strip = true`, `overflow-checks = true`, enlazado estático CRT (`+crt-static`) y Control Flow Guard (`-C control-flow-guard`), sin dependencias de `vcruntime140.dll`.

## Requisitos previos

- Windows 10 o Windows 11 (`x86_64`).
- Cliente oficial **Cloudflare WARP** instalado en la ruta estándar del sistema (no se resuelve desde `%PATH%` por seguridad):
  `%ProgramFiles%\Cloudflare\Cloudflare WARP\warp-cli.exe` (habitualmente `C:\Program Files\Cloudflare\Cloudflare WARP\warp-cli.exe`).
- Para compilar desde código fuente:
  - Toolchain de Rust (`x86_64-pc-windows-msvc`).
  - Visual Studio Build Tools / Visual Studio 2022 con carga de trabajo C++ y Windows SDK.

## Compilación desde fuente

```powershell
cargo test --target x86_64-pc-windows-msvc
cargo build --release --target x86_64-pc-windows-msvc
```

El ejecutable estático se genera en:

```text
target\x86_64-pc-windows-msvc\release\warp-auto-guard.exe
```

## Instalación y arranque automático (PowerShell)

Copia `warp-auto-guard.exe` a una ruta permanente (por ejemplo `%LOCALAPPDATA%\WarpAutoGuard\warp-auto-guard.exe`) y regístralo en el inicio de sesión del usuario actual (`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`):

```powershell
$installDir = "$env:LOCALAPPDATA\WarpAutoGuard"
New-Item -ItemType Directory -Path $installDir -Force | Out-Null
Copy-Item ".\target\x86_64-pc-windows-msvc\release\warp-auto-guard.exe" "$installDir\warp-auto-guard.exe" -Force

Set-ItemProperty `
  -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" `
  -Name "WarpAutoGuard" `
  -Value "`"$installDir\warp-auto-guard.exe`""

Start-Process "$installDir\warp-auto-guard.exe"
```

Para deshabilitar el arranque automático:

```powershell
Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "WarpAutoGuard"
```

## Documentación Técnica

- [Arquitectura del Sistema](docs/arquitectura.md) — Diagrama de componentes, concurrencia COM STA, aislamiento de hilos y medidas de hardening.
- [Flujo de Decisión y Secuencia](docs/flujo-estados.md) — Árbol de reglas *fail-closed* multi-interfaz (`warp+doh` vs `doh`) y secuencia de eventos.
- [Resiliencia y Máquina de Estados](docs/resiliencia-estados.md) — Manejo de concurrencia, timeouts de CLI, errores transitorios y recuperación tras suspensión.
- [Instalación y Operación](docs/instalacion-operacion.md) — Compilación estática con CFG, despliegue en `AppData`, límites defensivos y formato de `config.toml`.

## Licencia

Distribuido bajo la licencia [MIT](LICENSE).
