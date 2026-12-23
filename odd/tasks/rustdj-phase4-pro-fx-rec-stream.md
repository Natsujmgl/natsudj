# RustDJ Phase 4 (Pro Booth: Auto-Gain, Keylock, Sync, FX, Streaming & WAV REC)
- Target: OS-agnostic single portable binary (`x86_64-pc-windows-msvc`, Linux, macOS)
- Constraint: Pure Rust, zero new crates (`--offline`), strict RT isolation (`src/audio/`), zero `egui`/`eframe` in `src/audio/`, zero `.unwrap()` outside `#[cfg(test)]`

## Specs
- S16 (Auto-Gain & Keylock): `TrackData::auto_gain` normalized RMS targeting `0.20` (~`-14 dBFS`, clamped `0.35..=2.5`, `1.0` if silent). Pure-Rust RT-safe WSOLA dual-grain Hann overlap-add `KeylockState` in `src/audio/keylock.rs` preserving pitch within `440 ± 18 Hz` at `1.16x` tempo. Wired into `Deck` with smoothers and reset on seek/cue/hotcue/loop-wrap.
- S17 (Deck FX & Vinyl Brake): Pre-allocated zero-alloc `DeckFx` in `src/audio/fx.rs` supporting `Off`, BPM-synced `Echo` (3/4 dotted beat), `Flanger`, and stereo Schroeder `Reverb`. Momentary `VinylBrake` smoothly ramping playback step down/up bypassing Keylock for authentic pitch drop.
- S18 (Streaming > 15 min): `StreamingTrack` in `src/analysis/stream.rs` decoding 10 s chunks over `rtrb` (bounded RAM ~7 MB), off-RT chunk disposal via generalized `TrashItem` ringbuffer, graceful background seek, auto-selected by `TrackLoader` for decks exceeding `MAX_RAM_TRACK_SECS`.
- S19 (Master WAV Recorder): `RecorderTap` + `MasterRecorder` in `src/audio/recorder.rs` writing 16-bit stereo PCM `.wav` via lock-free `rtrb` (`65536` samples), patching RIFF header sizes cleanly on stop, reusable across multiple recordings.
- S20 (UI & Hardening): Top bar `REC` (file save dialog + timer + summary) and `AUTO-GAIN` toggle; Deck `STREAM` badge, `MT` (Master Tempo), octave-aware `SYNC`, `FX` (`OFF`/`ECHO`/`FLG`/`REV` + `WET` + momentary `BRAKE`). Static checks, `cargo clippy --all-targets --offline -- -D warnings`, `cargo test --offline`, `cargo build --release --offline`.

## Tasks
- [x] T16: Auto-Gain & Master Tempo / Keylock (`src/analysis/loader.rs`, `src/audio/keylock.rs`, `src/audio/deck.rs`) | Specs: S16 | Route: inline | Commit: 3362d5a
- [x] T17: BPM-Synced Deck FX & Vinyl Brake (`src/audio/fx.rs`, `src/audio/deck.rs`) | Specs: S17 | Route: inline | Commit: 25e5a22
- [ ] T18: Long-Track Streaming > 15 min (`src/analysis/stream.rs`, `src/analysis/loader.rs`, `src/audio/deck.rs`, `src/audio/engine.rs`) | Specs: S18 | Route: inline | Commit: pending
- [ ] T19: Master WAV Recording (`src/audio/recorder.rs`, `src/audio/engine.rs`) | Specs: S19 | Route: inline | Commit: pending
- [ ] T20: UI Integration & Final Hardening (`src/ui/app.rs`) | Specs: S20 | Route: inline | Commit: pending

## Log
- L1: "adelante con eso" (proceeding with zero-new-crate pure-Rust Pro Booth features: Master Tempo, Sync, Auto-Gain, Deck FX + Vinyl Brake, Streaming > 15 min, and Master WAV REC).
