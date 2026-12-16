# RustDJ Phase 2 + Phase 3 Core (Cabina Pro)
- Target: OS-agnostic single portable binary (`x86_64-pc-windows-msvc`, Linux, macOS)
- Constraint: Strict RT isolation (`src/audio/`), 4 GB RAM efficiency, zero `.unwrap()` outside tests

## Specs
- S7 (Bipolar Filter & Crossfader Curves): `BipolarFilter` in `src/audio/dsp.rs` (`[-1.0, 1.0]`, LPF 20 kHz -> 80 Hz, HPF 20 Hz -> 12 kHz, `Q = 0.9`, ~10 ms smoothing, smooth dry/wet bypass around `0.0`, flat neutral ±0.2 dB, >= 18 dB cut at ±0.8). `CrossfaderCurve` (`ConstantPower`, `Smooth`, `Cut`) in `src/audio/engine.rs`.
- S8 (BPM Detection): `detect_bpm(samples, sample_rate) -> Option<f32>` in `src/analysis/bpm.rs` using 100 Hz onset flux envelope + autocorrelation (70..=180 BPM) + parabolic interpolation; stored in `TrackData::bpm`.
- S9 (Deck Pro Features): Pitch range `±8%` / `±16%` / `±50%`, 8 Hot Cues (`trigger_hot_cue`, `clear_hot_cue`), BPM Auto-Loops (`set_auto_loop`, `halve_loop`, `double_loop`, `exit_loop`), `BipolarFilter`, and `PFL` toggle in `src/audio/deck.rs`.
- S10 (8-Pad Sampler & Split Mono): RT-safe `Sampler` (`NUM_SAMPLER_PADS = 8`) with 4 built-in starter DJ pads (< 500 KB RAM) + async custom jingle loading; `OutputRoutingMode` (`StereoMaster`, `SplitMono` L=Master / R=Headphones with `CueMix` and per-deck `PFL`).
- S11 (UI Cabina Pro): Top bar Stereo/Split Mono + Cue/Master Mix; live BPM + `< 30 s` end-of-track alert; draggable `JogWheel`; Pitch Range selector; 8 Hot Cue pads (left click trigger/set, right click clear); Auto-Loop bar (`1/2/4/8`, `/2`, `x2`, `EXIT`); Mixer PFL, Bipolar Filter, Crossfader Curve toggle; 8-pad Sampler strip (`STOP`, `VOL`, right-click load jingle).

## Tasks
- [ ] T7: Bipolar Filter & Crossfader Curves (`src/audio/dsp.rs`, `src/audio/engine.rs`) | Specs: S7 | Route: inline | Commit: pending
- [ ] T8: Automatic BPM Detection (`src/analysis/bpm.rs`, `src/analysis/mod.rs`, `src/analysis/loader.rs`) | Specs: S8 | Route: inline | Commit: pending
- [ ] T9: Deck Upgrades — Pitch Ranges, 8 Hot Cues, Auto-Loops, Filter & PFL (`src/audio/deck.rs`) | Specs: S9 | Route: inline | Commit: pending
- [ ] T10: 8-Pad Sampler & Split Mono Routing (`src/audio/sampler.rs`, `src/audio/engine.rs`) | Specs: S10 | Route: inline | Commit: pending
- [ ] T11: UI Upgrade & Hardening (`src/ui/widgets.rs`, `src/ui/app.rs`, `src/analysis/loader.rs`) | Specs: S11 | Route: inline | Commit: pending

## Log
- L1: User requested adding VirtualDJ-like features all at once: sound effects/jingles beyond 2 decks, filters/crossfader curves/pitch ranges/jog wheels, BPM/hot cues/auto-loops, keeping everything usable on 4 GB RAM and ready for stronger PCs later.
