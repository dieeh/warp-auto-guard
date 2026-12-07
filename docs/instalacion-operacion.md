# Instalación, Configuración y Operación

## Requisitos del Sistema

Para ejecutar el binario compilado se requiere Windows 10 o Windows 11 (`x86_64`) con el cliente oficial de Cloudflare WARP instalado y su servicio (`CloudflareWARP`) activo. El ejecutable busca `warp-cli.exe` en el `PATH` del sistema o en la ruta estándar `C:\Program Files\Cloudflare\Cloudflare WARP\warp-cli.exe`.

Para compilar desde el código fuente se requiere la toolchain de Rust `x86_64-pc-windows-msvc` junto con MSVC Build Tools y Windows SDK.

## Compilación Estática

El archivo `.cargo/config.toml` configura `-C target-feature=+crt-static` y el perfil `release` aplica optimización de tamaño (`opt-level = "z"`, `lto = true`, `codegen-units = 1`, `strip = true`), produciendo un único ejecutable portátil sin dependencias externas de `vcruntime140.dll`:

```powershell
cargo build --release --target x86_64-pc-windows-msvc

```

El binario resultante se genera en `target\x86_64-pc-windows-msvc\release\warp-auto-guard.exe`.

## Despliegue y Arranque Automático en Windows

Para instalar el ejecutable en una ubicación fija del perfil de usuario y registrarlo en el inicio de sesión de Windows sin requerir elevación de administrador, ejecuta en PowerShell:

```powershell
$InstallDir = "$env:LOCALAPPDATA\WarpAutoGuard"
New-Item -ItemType Directory -Force -Path $InstallDir | Out-Null

Stop-Process -Name "warp-auto-guard" -Force -ErrorAction SilentlyContinue
Copy-Item ".\target\x86_64-pc-windows-msvc\release\warp-auto-guard.exe" -Destination "$InstallDir\warp-auto-guard.exe" -Force

Set-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "WarpAutoGuard" -Value "`"$InstallDir\warp-auto-guard.exe`""
Start-Process "$InstallDir\warp-auto-guard.exe"

```

## Estructura de `config.toml`

La configuración persistente se almacena automáticamente en `%APPDATA%\WarpAutoGuard\config.toml`. Puede editarse desde el menú contextual del icono en la bandeja del sistema o directamente en texto plano:

```toml
# Lista de redes privadas donde se fuerza el túnel completo (warp+doh)
forced_private_networks = ["Red_Universidad", "Lab_Redes"]

# Si es true, las redes privadas confiables usan DNS only (doh).
# Si es false, WARP se desconecta por completo en redes privadas confiables.
use_doh_on_trusted = true

# Pausa temporalmente la automatización sin cerrar el agente
paused = false

```

## Desinstalación

Para detener el agente, eliminar su entrada de arranque automático y limpiar los archivos locales:

```powershell
Stop-Process -Name "warp-auto-guard" -Force -ErrorAction SilentlyContinue
Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "WarpAutoGuard" -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force "$env:LOCALAPPDATA\WarpAutoGuard" -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force "$env:APPDATA\WarpAutoGuard" -ErrorAction SilentlyContinue

```
