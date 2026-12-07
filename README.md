# WarpAutoGuard (`warp-auto-guard`)

Utilidad nativa, silenciosa y ultraligera para Windows 10 y Windows 11 (`x86_64`) que selecciona dinámicamente el modo de Cloudflare WARP (`warp+doh`, `doh` o desconexión) según el perfil de confianza de la red activa detectada por Windows.

## Problema que resuelve

Al alternar entre redes públicas (aeropuertos, cafeterías, Wi-Fi abiertas) y redes privadas confiables (hogar, oficina, dominio corporativo), cambiar manualmente el modo de Cloudflare WARP o desconectarlo es propenso a olvidos. `WarpAutoGuard` observa en segundo plano el perfil de red asignado por Windows y aplica la política automáticamente:

- **Redes Públicas o Privadas forzadas:** activa el túnel completo **Traffic and DNS (`warp+doh`)** y conecta WARP. Permite recordar excepciones en redes privadas mediante la opción `"Activar siempre WARP en esta red privada"`.
- **Redes Privadas confiables (`Private` / `DomainAuthenticated`):** activa por defecto **DNS only (`doh`)** sobre HTTPS para proteger las consultas DNS sin el overhead de enrutar todo el tráfico por el túnel. Desde el menú del System Tray (`use_doh_on_trusted` en `config.toml`) se puede alternar en cualquier momento entre `doh` (`"Usar DNS seguro (DoH) en redes privadas confiables"`) o desconexión total (`warp-cli disconnect`).
- **Sin conexión:** mantiene el estado actual sin invocar cambios innecesarios.
- **Modo Pausado:** suspende temporalmente las transiciones automáticas manteniendo el monitoreo visual.

La aplicación corre sin ventana de consola (`#![windows_subsystem = "windows"]`), consume mínimos recursos en reposo y se controla desde el System Tray con icono RGBA embebido en memoria: verde (`warp+doh`), azul/cian (`doh`) y ámbar/gris (desconectado).

## Arquitectura por módulos

```text
src/
├── main.rs      Instancia única (CreateMutexW), trabajador secuencial de warp-cli y bucle Win32 (GetMessageW)
├── network.rs   Detección COM STA con INetworkListManager y suscripción INetworkListManagerEvents + respaldo 1.5s
├── warp.rs      Control de modos (warp+doh / doh / disconnect) e inspección de settings con CREATE_NO_WINDOW (0x08000000)
├── config.rs    Lectura y escritura atómica (.tmp + sync_all + rename) en %APPDATA%\WarpAutoGuard\config.toml
├── tray.rs      Icono RGBA 32x32 en memoria (verde/azul/ámbar) y menú contextual nativo (tray-icon + muda)
└── types.rs     Contratos compartidos (NetworkCategory, TargetWarpAction, WarpStatus, AppConfig, AppEvent)
```

Características técnicas clave:

- **Eventos de red nativos (COM STA)**: utiliza `INetworkListManager` e `IConnectionPointContainer` (`INetworkListManagerEvents`) para reaccionar en menos de 2 segundos ante cambios de red o de categoría Pública/Privada.
- **Cero parpadeo de consola**: todas las ejecuciones de `warp-cli` emplean `CommandExt::creation_flags(0x08000000)` (`CREATE_NO_WINDOW`).
- **Binario 100% autónomo (`~771 KB`)**: compilado con `opt-level = "z"`, `lto = true`, `codegen-units = 1`, `strip = true` y enlazado estático de CRT (`+crt-static` en `.cargo/config.toml`), sin dependencias de `vcruntime140.dll`.

## Requisitos previos

- Windows 10 o Windows 11 (`x86_64`).
- Cliente oficial **Cloudflare WARP** instalado, con `warp-cli` disponible en `PATH` o en la ruta estándar:
  `C:\Program Files\Cloudflare\Cloudflare WARP\warp-cli.exe`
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

- [Arquitectura del Sistema](docs/arquitectura.md) — Diagrama de componentes, concurrencia COM STA y aislamiento de hilos.
- [Flujo de Decisión y Secuencia](docs/flujo-estados.md) — Árbol de reglas (`warp+doh` vs `doh`) y secuencia de eventos.
- [Resiliencia y Máquina de Estados](docs/resiliencia-estados.md) — Manejo de concurrencia, estados transitorios de conexión y recuperación tras suspensión.
- [Instalación y Operación](docs/instalacion-operacion.md) — Compilación estática, despliegue en `AppData` y formato de `config.toml`.

## Licencia

Distribuido bajo la licencia [MIT](LICENSE).
