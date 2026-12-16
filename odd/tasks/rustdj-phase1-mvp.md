# RustDJ Phase 1 MVP
- Target: OS-agnostic single portable binary (`x86_64-pc-windows-msvc`, Linux, macOS)
- Reference HW: Windows 10, Intel Core i5 10th gen, 4 GB RAM, no external audio interface

## Specs
- S1 (RT Isolation & Lock-Free): Strict RT isolation in `cpal` callback (`src/audio/engine.rs`, `src/audio/deck.rs`): no heap allocation, no dropping `Arc<TrackData>`, no `Mutex`/`RwLock`, no disk I/O or per-sample logging. Replace old tracks via `rtrb::RingBuffer<Arc<TrackData>>` trash queue (cap 32) dropped on UI thread. Command queue `rtrb::RingBuffer<AudioCommand>` (cap 256). `SharedTelemetry` atomic wait-free (`Ordering::Relaxed`). Zero `egui`/`eframe` imports in `src/audio/`. Zero `.unwrap()` in decoding/directories/UI.
- S2 (DSP — `src/audio/dsp.rs`): `Biquad` Direct Form II Transposed with subnormal flush (`|z1| < 1e-24` or `|z2| < 1e-24` -> `0.0`); LR4 crossover (two cascaded Butterworth 2nd-order `Q = 0.70710678`) at `250 Hz` and `2500 Hz` with 2nd-order All-Pass at `2500 Hz` on low branch for phase alignment; `ThreeBandEq` stereo with `~8 ms` gain smoothing and Kill per band. Flat response within `±0.5 dB` (`100 Hz + 1000 Hz + 6000 Hz`), Kill attenuation `>= 24 dB` (`80 Hz` / `8000 Hz`), exact `0.0` states after silence.
- S3 (Analysis & Deck — `src/analysis/`, `src/audio/deck.rs`): Async `TrackLoader` decoding MP3/WAV/FLAC/OGG/AAC/M4A via `symphonia` to interleaved stereo `i16` `Arc<[i16]>` with 15-minute RAM cap (`MAX_RAM_TRACK_SECS`) and decoupled `AudioSource` enum for Phase 2 streaming; linear ~2000-bin `WaveformPeak` with 1-pole low/mid/high energy ratios. `Deck` with `f64` fractional head, sample-rate ratio + pitch `±16%` + pitch bend (`-/+`), 4-point cubic Hermite interpolation, `~3 ms` anti-click ramp, Seek, and Pioneer/VDJ CUE state machine (`2048` frames threshold + `SET CUE`).
- S4 (Audio Engine — `src/audio/engine.rs`): `cpal` output stream supporting `F32`/`I16`/`U16` (graceful offline fallback when no device exists), constant-power crossfader `theta = (x + 1.0) * (pi / 4.0)` smoothed `~6 ms`, Master gain + `tanh` soft limiter.
- S5 (UI & Library — `src/library/`, `src/ui/`): `eframe` with `Renderer::Glow` (`30 FPS` playing / `8-10 FPS` idle). 4-zone VDJ 8 dark layout: Top bar (`38 px`, device Hz/channels, Master slider + peak %); Top parallel waveforms (Deck A blue, Deck B red, `~14 s` sliding window, yellow CUE line, draggable seek); 3-column booth (Deck A | Center Mixer EQ/Kill/Gain/VU/Crossfader | Deck B); Bottom OS-agnostic folder browser (`directories` + `rfd`, live search, `[A]`/`[B]`, green played check). Double-click resets sliders; shortcuts `Q/W` (Deck A), `O/P` (Deck B) disabled when text input focused, separate `cue_key_held` and `cue_btn_held`.
- S6 (Hardening): `cargo clippy --all-targets -- -D warnings`, `cargo test` 100% pass, `cargo build --release` zero warnings.

## Tasks
- [x] T1: Cargo project & pure DSP (`Cargo.toml`, `src/audio/mod.rs`, `src/audio/dsp.rs`) | Specs: S1, S2 | Route: inline | Commit: ff9ca27
- [ ] T2: Analysis & Deck logic (`src/analysis/*`, `src/audio/deck.rs`) | Specs: S1, S3 | Route: inline | Commit: pending
- [ ] T3: Lock-free audio engine (`src/audio/engine.rs`) | Specs: S1, S4 | Route: inline | Commit: pending
- [ ] T4: Library browser & custom UI widgets (`src/library/mod.rs`, `src/ui/widgets.rs`) | Specs: S1, S5 | Route: inline | Commit: pending
- [ ] T5: VDJ 8 main application (`src/ui/mod.rs`, `src/ui/app.rs`, `src/main.rs`) | Specs: S1, S5 | Route: inline | Commit: pending
- [ ] T6: Hardening, architectural checks & release build | Specs: S1, S6 | Route: inline | Commit: pending

## Log
- L1: "Hola, en base a este documento @[RustDJ — PRD, RFC-001, Análisis VirtualDJ 8 vs Mixxx y Prompt Maestro.md] podrias analizarlo y crear el proyecto que se plantea?" (Followed by user confirmation to install `libasound2-dev` + `pkg-config` and proceed natively in WSL).
