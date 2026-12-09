# Instalación, Configuración y Operación

## Requisitos del Sistema

Para ejecutar el binario compilado se requiere Windows 10 o Windows 11 (`x86_64`) con el cliente oficial de Cloudflare WARP instalado y su servicio (`CloudflareWARP`) activo.

Por mitigación contra *PATH Hijacking*, `WarpAutoGuard` **no** busca `warp-cli.exe` en `%PATH%` ni en el directorio actual; únicamente valida y ejecuta el binario regular canónico en la instalación estándar del sistema (sin *symlinks* ni *reparse points*):

```text
%ProgramFiles%\Cloudflare\Cloudflare WARP\warp-cli.exe
```

*(Habitualmente `C:\Program Files\Cloudflare\Cloudflare WARP\warp-cli.exe`, con respaldo en `%ProgramW6432%` si aplica).*

Para compilar desde el código fuente se requiere la toolchain de Rust `x86_64-pc-windows-msvc` junto con MSVC Build Tools y Windows SDK.

## Compilación Estática y Endurecida

El archivo `.cargo/config.toml` habilita enlazado estático de CRT y Control Flow Guard (`-C target-feature=+crt-static` y `-C control-flow-guard`), mientras que el perfil `release` en `Cargo.toml` aplica `opt-level = "z"`, `lto = true`, `codegen-units = 1`, `strip = true` y `overflow-checks = true`, generando un único ejecutable autónomo (`~835 KB`) sin dependencias de `vcruntime140.dll`:

```powershell
cargo test --target x86_64-pc-windows-msvc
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

## Estructura y Límites Defensivos de `config.toml`

La configuración persistente se almacena automáticamente mediante escritura atómica (archivo temporal único con PID/contador abierto con `create_new(true)`, `sync_all` y `rename`) en `%APPDATA%\WarpAutoGuard\config.toml`:

```toml
# Lista de redes privadas donde se fuerza el túnel completo (warp+doh)
forced_private_networks = ["Red_Universidad", "Lab_Redes"]

# Si es true, las redes privadas confiables usan DNS only (doh).
# Si es false, WARP se desconecta por completo en redes privadas confiables.
use_doh_on_trusted = true

# Pausa temporalmente la automatización sin cerrar el agente
paused = false
```

Validaciones aplicadas al leer y guardar `config.toml`:
- Tamaño máximo permitido de lectura: `64 KiB` (`MAX_CONFIG_FILE_BYTES`).
- Máximo `128` entradas en `forced_private_networks` (`MAX_FORCED_NETWORKS`) y `128` caracteres por nombre (`MAX_NETWORK_NAME_CHARS`), eliminando caracteres de control y duplicados.
- Rechazo explícito de enlaces simbólicos y *reparse points* (`FILE_ATTRIBUTE_REPARSE_POINT`) tanto en el directorio `%APPDATA%\WarpAutoGuard` como en el archivo `config.toml`.
- Si `config.toml` está corrupto, excede límites o falla la validación, la aplicación registra el error y continúa con los valores por defecto seguros (`use_doh_on_trusted = true`, `paused = false`) sin cerrarse.

## Desinstalación

Para detener el agente, eliminar su entrada de arranque automático y limpiar los archivos locales:

```powershell
Stop-Process -Name "warp-auto-guard" -Force -ErrorAction SilentlyContinue
Remove-ItemProperty -Path "HKCU:\Software\Microsoft\Windows\CurrentVersion\Run" -Name "WarpAutoGuard" -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force "$env:LOCALAPPDATA\WarpAutoGuard" -ErrorAction SilentlyContinue
Remove-Item -Recurse -Force "$env:APPDATA\WarpAutoGuard" -ErrorAction SilentlyContinue
```
