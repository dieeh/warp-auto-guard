# WarpAutoGuard (`warp-auto-guard`)

Utilidad nativa, silenciosa y ultraligera para Windows 10 y Windows 11 (`x86_64`) que automatiza el estado de Cloudflare WARP (`warp-cli`) según el perfil de confianza de la red activa detectada por Windows.

## Problema que resuelve

Al cambiar entre redes públicas (aeropuertos, cafeterías, Wi-Fi abiertas) y redes privadas de confianza (hogar, oficina, dominio corporativo), mantener Cloudflare WARP activado o desactivado manualmente es propenso a olvidos. `WarpAutoGuard` observa en segundo plano el perfil de red asignado por Windows y aplica la política automáticamente:

- Red **Pública**: conecta WARP automáticamente.
- Red **Privada** o **Dominio**: desconecta WARP automáticamente, salvo que el usuario marque la excepción `"Activar siempre WARP en esta red privada"` desde el menú de la bandeja del sistema.
- Red **Sin conexión**: mantiene el estado sin invocar cambios innecesarios.
- Modo **Pausado**: suspende temporalmente las transiciones automáticas manteniendo el monitoreo visual.

La aplicación corre sin ventana de consola (`#![windows_subsystem = "windows"]`), consume mínimos recursos en reposo y se controla desde un icono en el System Tray con estado gráfico generado en memoria (verde = WARP activo, ámbar/gris = WARP inactivo).

## Arquitectura por módulos

```text
src/
├── main.rs      Instancia única (CreateMutexW), trabajador secuencial de warp-cli y bucle Win32 (GetMessageW)
├── network.rs   Detección COM STA con INetworkListManager y suscripción INetworkListManagerEvents + respaldo 1.5s
├── warp.rs      Envoltorio de warp-cli (status/connect/disconnect) con CREATE_NO_WINDOW (0x08000000)
├── config.rs    Lectura y escritura atómica (.tmp + sync_all + rename) en %APPDATA%\WarpAutoGuard\config.toml
├── tray.rs      Icono RGBA 32x32 embebido en memoria y menú contextual nativo (tray-icon + muda)
└── types.rs     Contratos compartidos (NetworkCategory, NetworkInfo, WarpStatus, AppConfig, AppEvent)
```

Características técnicas clave:
- **Eventos de red nativos (COM STA)**: utiliza `INetworkListManager` e `IConnectionPointContainer` (`INetworkListManagerEvents`) para reaccionar en menos de 2 segundos ante cambios de red o de categoría Pública/Privada.
- **Cero parpadeo de consola**: todas las ejecuciones de `warp-cli` emplean `CommandExt::creation_flags(0x08000000)` (`CREATE_NO_WINDOW`).
- **Binario 100% autónomo (`~767 KB`)**: compilado con `opt-level = "z"`, `lto = true`, `codegen-units = 1`, `strip = true` y enlazado estático de CRT (`+crt-static` en `.cargo/config.toml`), sin dependencias de `vcruntime140.dll`.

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

## Licencia

Distribuido bajo la licencia [MIT](LICENSE).
