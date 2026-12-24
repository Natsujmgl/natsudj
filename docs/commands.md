# RustDJ — Comandos frecuentes

Guía rápida para copiar el proyecto desde WSL a Windows, recompilar el ejecutable portable y ejecutar las verificaciones de desarrollo.

## Sincronizar WSL → Windows y compilar `.exe`

1. **Cerrar `rust-dj.exe`** en Windows si está abierto (evita `os error 5: Acceso denegado`).
2. **En WSL**, copiar el código fuente (sin `target/`):

```bash
mkdir -p /mnt/c/proyectos/rust-dj
cp -r /home/projects/ardj/{Cargo.toml,Cargo.lock,src} /mnt/c/proyectos/rust-dj/
```

3. **En PowerShell (Windows)**, compilar el binario portable:

```powershell
cd C:\proyectos\rust-dj
cargo build --release
```

El ejecutable queda en:

```text
C:\proyectos\rust-dj\target\release\rust-dj.exe
```

## Desarrollo y verificación (WSL)

Si `cargo` no está en el `PATH` de la terminal actual, cargalo primero:

```bash
export PATH="$HOME/.cargo/bin:$PATH"
```

| Tarea | Comando |
|-------|---------|
| Chequear errores y warnings (estricto) | `cargo clippy --all-targets -- -D warnings` |
| Correr todos los tests | `cargo test` |
| Correr un test puntual | `cargo test nombre_del_test` |
| Compilar binario de Linux (release) | `cargo build --release` |
| Ver tamaño del binario generado | `ls -lh target/release/rust-dj` |
| Verificar aislamiento UI en audio | `grep -rnE "egui\|eframe" src/audio/` |
| Verificar ausencia de `.unwrap()` | `grep -rn "\.unwrap(" src/` |

## Git (estado e historial)

```bash
git status -s
git log --oneline -n 10
```

## Stems por IA (opcional)

Para que el botón `STEMS` separe pistas automáticamente cuando no hay caché previa:

```bash
pip install demucs
```

## Problemas comunes

| Error | Solución |
|-------|----------|
| `Acceso denegado. (os error 5)` en Windows | Cerrar `rust-dj.exe` antes de correr `cargo build --release`. |
| `cargo: command not found` en WSL | Ejecutar `export PATH="$HOME/.cargo/bin:$PATH"`. |
| Binario de WSL no corre en Windows | No copiar `target/release/rust-dj`; recompilar siempre en Windows para generar el `.exe`. |
| Dónde se guardan datos portables | `rustdj.cfg`, `rustdj.sqlite` y `stems/` se crean junto al ejecutable si la carpeta tiene permisos de escritura. |
