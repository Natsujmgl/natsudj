# RustDJ Phase 3 Upgrade (Vocal/Inst DSP, Persistent Jingles, MIDI & Floating Shortcuts)
- Target: OS-agnostic single portable binary (`x86_64-pc-windows-msvc`, Linux, macOS)
- Constraint: Strict RT isolation (`src/audio/`), zero `egui`/`eframe` in `src/audio/`, zero `.unwrap()` outside tests

## Specs
- S12 (Vocal/Inst DSP): `VocalIsolator` in `src/audio/dsp.rs` using Mid/Side + phase-aligned LR4 vocal band (`250 Hz`–`4000 Hz`) with `All-Pass` alignment on Mid low (`4000 Hz`) and Side (`250 Hz` + `4000 Hz`), `~8 ms` smoothing. Neutral `(1.0, 1.0)` within `±0.5 dB`; Instrumental `(0.0, 1.0)` attenuates center 1 kHz `>= 20 dB` while preserving 80 Hz center + 1 kHz Side within `±1.0 dB`; Vocal `(1.0, 0.0)` preserves center 1 kHz within `±1.0 dB` while attenuating 80 Hz center + 1 kHz Side `>= 20 dB`. Wired into `Deck` + `AudioCommand::SetVocalInst`.
- S13 (Portable Config): `src/config/mod.rs` (`AppConfig`, `SavedMidiBinding`, `config_file_path()` preferring writable `exe_dir/rustdj.cfg` with `directories::ProjectDirs` fallback) persisting `last_dir`, `sampler_paths`, and `midi_bindings`.
- S14 (MIDI Controller): `midir = "0.10"` + `src/midi/mod.rs` (`MidiManager` with `rtrb::RingBuffer<RawMidiEvent>`, Note On + CC parser, port list/connect/disconnect, 1-click MIDI Learn).
- S15 (UI Upgrade): Per-deck `VOC`/`INST` sliders + `ACAP`/`INST`/`FULL` quick toggles; explicit `+` upload button on each Sampler pad + `+Pad` from Library; VDJ-style keyboard shortcuts (`F1–F12`, `1–8`, `Z..M`, Arrows, `Esc`, `Tab`) + clickable Floating Keyboard window ("Teclado Volador"); Floating MIDI Learn window; Top bar `Teclado` & `MIDI` buttons.

## Tasks
- [x] T12: Mid/Side Vocal/Instrumental Isolator (`src/audio/dsp.rs`, `src/audio/deck.rs`, `src/audio/engine.rs`) | Specs: S12 | Route: inline | Commit: pending
- [ ] T13: Portable Config Persistence (`src/config/mod.rs`) | Specs: S13 | Route: inline | Commit: pending
- [ ] T14: External MIDI Controller Support (`Cargo.toml`, `src/midi/mod.rs`) | Specs: S14 | Route: inline | Commit: pending
- [ ] T15: UI Integration & Final Hardening (`src/ui/app.rs`, `src/main.rs`) | Specs: S15 | Route: inline | Commit: pending

## Log
- L1: "vamos por el DSP mientras, y veamos si tenemos mas funciones que podemos habilitar, agregar jingles, poder subir vos mismo tus sonidos, conexion a una herramienta externa capaz. un teclado volador de las teclas rapidas de uso, no se f1 para pausar o play la pista a, f7 para despausar etc, igual a virtualdj"
