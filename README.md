# NatsuDJ (RustDJ)

Mezclador DJ liviano, multiplataforma y de un solo ejecutable portable escrito en Rust. Diseñado para correr con fluidez incluso en notebooks modestas (4 GB de RAM, sin placa de audio externa) y con una interfaz clara, botones grandes y guía integrada.

## Características principales

| Área | Qué incluye |
|------|-------------|
| **Motor de audio en tiempo real** | Salida de baja latencia (`cpal`), colas lock-free (`rtrb`), aislamiento estricto del hilo de audio y soporte de streaming para pistas largas (> 15 min) con RAM acotada. |
| **Dos platos (Deck A / Deck B)** | Reproducción MP3, WAV, FLAC, OGG, AAC/M4A (`symphonia`), formas de onda paralelas y completas, jog wheel, `PLAY`/`PAUSE`, `CUE`, `SET CUE`, 8 Hot Cues, Auto-Loops (`1/2/4/8`, `/2`, `x2`), `SYNC` de BPM, `MT` (Master Tempo / Keylock) y `AUTO-GAIN`. |
| **Mixer y separación Vocal/Instrumental** | Ecualizador aislador de 3 bandas (LR4) con `KILL`, filtro bipolar LPF/HPF, crossfader con 3 curvas (`PWR`, `SMOOTH`, `CUT`), pre-escucha **Split Mono** para auriculares sin placa externa, aislador `VOC`/`INS` (`ACAP`/`INST`/`FULL`) en tiempo real y soporte para **Stems duales** (caché/manual o Demucs opcional). |
| **FX, Sampler y Grabación** | Efectos sincronizados al BPM (`ECHO`, `FLG`, `REV`), `BRAKE` de vinilo, sampler de 8 pads (4 sintetizados integrados + carga de jingles propios) y grabación del Master a `.wav` estéreo de 16 bits (`REC`). |
| **Biblioteca, Automix y Control externo** | Base de datos SQLite portable (`rustdj.sqlite`), importador de solo lectura para `database.xml`, cola **Automix** con transición automática, **USB MIDI** con MIDI Learn (`midir`) y control externo OSC/UDP. |
| **Accesibilidad y atajos** | Botones y tipografía ampliados, **Guía de uso** integrada (`? GUÍA`) y ventana **Teclado Rápido** (`Tab`) con remapeo de teclas en 1 clic guardado automáticamente. |

## Biblioteca local

1. En el panel inferior, usá **Elegir carpeta** para elegir tu carpeta de música. NatsuDJ la recuerda al volver a abrir el mismo ejecutable.
2. En **Biblioteca**, buscá por título, artista o nombre de archivo, incluyendo los temas en subcarpetas. Si el archivo no trae etiquetas, se muestra su nombre. El escaneo no copia ni modifica los archivos.
3. Pulsá **Cargar A** o **Cargar B** junto a un tema para cargarlo sin iniciar la reproducción. Usá **Actualizar** después de agregar o quitar archivos, o **Explorar** para navegar una carpeta a la vez.

## Inicio rápido

### 1. Compilar desde el código fuente

Requiere [Rust](https://rustup.rs) (edition 2021).

- **Windows (PowerShell)**:
  ```powershell
  git clone https://github.com/Natsujmgl/natsudj.git
  cd natsudj
  cargo build --release
  ```
  El ejecutable portable queda en `target\release\rust-dj.exe`.

- **Linux (Ubuntu / Debian / WSL)**:
  ```bash
  sudo apt update && sudo apt install -y libasound2-dev pkg-config
  git clone https://github.com/Natsujmgl/natsudj.git
  cd natsudj
  cargo build --release
  ```
  El binario queda en `target/release/rust-dj`.

### 2. Distribución portable

Para bajar un binario precompilado, iniciá sesión en GitHub, abrí [Actions → Windows x64](https://github.com/Natsujmgl/natsudj/actions/workflows/windows.yml) y elegí una ejecución exitosa. En **Artifacts**, descargá **NatsuDJ-Windows-x64**, descomprimí el ZIP y ejecutá `rust-dj.exe`. El workflow prueba y compila para Windows x64; el artefacto está disponible durante 14 días y el ejecutable no tiene firma digital.

Al achicar la ventana, los decks cambian de distribución y el mixer pasa debajo. Usá el desplazamiento vertical en la cabina para acceder a todos los controles y el horizontal en Jingles si no entran todos los pads.

El binario generado en `target/release/` es autocontenido. Para usarlo en otra PC con el mismo sistema operativo, alcanza con copiar ese único archivo a una carpeta propia (por ejemplo `C:\NatsuDJ\rust-dj.exe`).

Al ejecutarse, si la carpeta tiene permisos de escritura, guarda sus datos portables junto al ejecutable:
- `rustdj.cfg` — última carpeta, jingles personalizados, puerto externo y atajos de teclado.
- `rustdj.sqlite` — BPM, CUE, Hot Cues, historial de reproducción y mapeos MIDI.
- `stems/` — caché local de pistas separadas (si se usa Stems).

### 3. Stems por IA (opcional)

No hace falta instalar nada para usar el aislador `VOC`/`INS` incluido. Si además querés separación de estudio automática al hacer clic izquierdo en `STEMS`, instalá Demucs por separado:

```bash
pip install demucs
```

También podés hacer **clic derecho sobre `STEMS`** para cargar directamente un par de archivos `vocals` + `instrumental` ya separados.

## Verificación y desarrollo

```bash
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
```

Más comandos útiles (sincronización WSL → Windows y solución de problemas) en [docs/commands.md](docs/commands.md).

## Licencia y avisos de terceros

Este proyecto se distribuye bajo la licencia **MIT** — ver [LICENSE](LICENSE).

Dependencias directas de código abierto utilizadas:
- `cpal` — Apache-2.0
- `symphonia` — MPL-2.0
- `eframe` / `egui`, `rtrb`, `directories` — MIT OR Apache-2.0
- `rfd`, `rusqlite` (SQLite: dominio público), `midir` — MIT

Todos los sonidos iniciales del sampler son sintetizados matemáticamente por código propio; el repositorio no incluye música ni archivos de audio con derechos de terceros.

> **Aviso de marcas:** *VirtualDJ* es una marca registrada de Atomix Productions. Este proyecto es un desarrollo independiente de código abierto, sin afiliación ni respaldo de Atomix Productions; cualquier referencia responde exclusivamente a compatibilidad de lectura de metadatos (`database.xml`).

### Arrastrar y soltar audio

Arrastrá archivos MP3, WAV, FLAC, OGG, AAC o M4A desde el explorador a la ventana de RustDJ. Elegí **Deck A** o **Deck B** para cargar cada archivo; si soltás varios, se muestran uno por uno. No se inicia la reproducción automáticamente.
