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
