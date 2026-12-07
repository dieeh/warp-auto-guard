---
description: Verifica tipos, ejecuta tests unitarios y compila el binario estático optimizado para Windows x86_64.
---

# Workflow: Verificación y Compilación Estática (Windows x86_64)

Ejecuta los siguientes pasos de forma secuencial para validar y construir el ejecutable portable de `WarpAutoGuard`. Si algún paso falla, detente, analiza únicamente el error reportado en consola y corrige el módulo afectado antes de continuar.

## Paso 1: Asegurar configuración de enlazado estático (CRT Static)

Verifica que exista el archivo `.cargo/config.toml` con la bandera `+crt-static` para evitar dependencias dinámicas (`vcruntime140.dll`) al mover el binario entre equipos Windows 10/11. Si no existe, créalo con este contenido exacto:

```toml
[target.x86_64-pc-windows-msvc]
rustflags = ["-C", "target-feature=+crt-static"]
```

## Paso 2: Verificación rápida de sintaxis y tipos

Ejecuta `cargo check` con salida compacta para detectar errores de compilación o del borrow checker consumiendo el mínimo contexto posible:

```powershell
cargo check --target x86_64-pc-windows-msvc --message-format=short

```

## Paso 3: Ejecución de pruebas unitarias

Ejecuta las pruebas unitarias de serialización de `config.toml` y evaluación de reglas de red (Pública vs. Privada y excepciones) sin levantar la interfaz gráfica ni modificar el estado real de `warp-cli`:

```powershell
cargo test --lib -- --nocapture

```

## Paso 4: Compilación Release optimizada

Detén cualquier instancia previa de `warp-auto-guard.exe` que pueda estar bloqueando el archivo de salida en Windows y compila el binario final:

```powershell
Stop-Process -Name "warp-auto-guard" -Force -ErrorAction SilentlyContinue
cargo build --release --target x86_64-pc-windows-msvc

```

## Paso 5: Auditoría del binario resultante

Verifica que el ejecutable se haya generado correctamente, comprueba que su tamaño sea ligero (idealmente menor a 5 MB) y valida que no dependa de librerías externas dinámicas no nativas del sistema operativo:

```powershell
Get-Item .\target\x86_64-pc-windows-msvc\release\warp-auto-guard.exe | Select-Object Name, @{Name="SizeMB";Expression={[math]::Round($_.Length / 1MB, 2)}}, LastWriteTime

```

Al finalizar con éxito, reporta exclusivamente la ruta del ejecutable generado y su tamaño en megabytes.
