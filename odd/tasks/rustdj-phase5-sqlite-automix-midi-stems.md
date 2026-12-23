# RustDJ Phase 5 (Complete Pro Ecosystem: SQLite, VDJ Import, Automix, USB MIDI & AI Stems)
- Target: OS-agnostic single portable binary (`x86_64-pc-windows-msvc`, Linux, macOS)
- Constraint: Strict RT isolation (`src/audio/`), zero `egui`/`eframe` in `src/audio/`, zero `.unwrap()` outside `#[cfg(test)]`

## Specs
- S21 (SQLite & VDJ Import): `rusqlite = { version = "0.32", features = ["bundled"] }` in `src/library/db.rs` storing per-track BPM, CUE (s), 8 Hot Cues (s), play count, and MIDI bindings in portable `rustdj.sqlite`. Read-only VirtualDJ `database.xml` parser in `src/library/vdj_import.rs` handling XML entities, `Scan Bpm` (seconds-per-beat or direct BPM), and `Poi Type="cue"`.
- S22 (Automix): `AutomixEngine` in `src/library/automix.rs` with queue, skip-played, automatic preloading (`remaining <= transition + 6 s`), auto-start, and smooth crossfading (`3..=20 s`).
- S23 (USB MIDI): `midir = "0.10"` lock-free `MidiManager` in `src/midi/mod.rs` with `rtrb::RingBuffer<RawMidiEvent>`, Note On + CC parser, port list/connect/disconnect, and 1-click MIDI Learn persisted in SQLite.
- S24 (Real Dual-Stem Playback): `AudioSource::Stems(Arc<StemTrackData>)` in `src/audio/deck.rs` giving studio-grade separation (`>= 40 dB` isolation) on the existing `VOC`/`INS`/`ACAP`/`INST` controls, bypassing Mid/Side DSP when active; plus `StemSeparatorWorker` in `src/analysis/stems.rs` checking cached stems or invoking `demucs --two-stems=vocals` on demand (no bloated ONNX DLLs in portable `.exe`).
- S25 (UI & Hardening): Top bar `MIDI` & `AUTOMIX` buttons; Library `Importar VDJ` + `+Q` enqueue; Deck `STEMS IA` button (left-click cache/Demucs, right-click pick vocals+inst pair); auto-save/restore cues & BPM via SQLite; Floating `Controladora MIDI` & `Automix` windows. Static checks, `cargo clippy --all-targets -- -D warnings`, `cargo test`, `cargo build --release`.

## Tasks
- [x] T21: SQLite DB & VirtualDJ `database.xml` Importer (`Cargo.toml`, `src/library/db.rs`, `src/library/vdj_import.rs`, `src/library/mod.rs`) | Specs: S21 | Route: inline | Commit: 51c59db
- [x] T22: Automix Engine (`src/library/automix.rs`, `src/library/mod.rs`) | Specs: S22 | Route: inline | Commit: b70abb5
- [x] T23: USB MIDI Controller Engine (`src/midi/mod.rs`, `src/main.rs`) | Specs: S23 | Route: inline | Commit: e601e19
- [x] T24: Real Dual-Stem Playback & AI Stem Worker (`src/analysis/stems.rs`, `src/analysis/mod.rs`, `src/audio/deck.rs`, `src/audio/engine.rs`) | Specs: S24 | Route: inline | Commit: 2b61e94
- [x] T25: Full UI Integration & Hardening (`src/ui/app.rs`, `src/analysis/stems.rs`, `src/main.rs`) | Specs: S25 | Route: inline | Commit: pending

## Log
- L1: "adelante continua con lo de demas" (WSL reached `index.crates.io` online, implementing SQLite + VDJ import, Automix, USB MIDI via `midir`, and real dual-stem AI playback + on-demand `demucs`/cached stems).
