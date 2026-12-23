use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Key, Sense, Vec2};

use crate::analysis::loader::{LoadStatus, LoadTarget, TrackData, TrackLoader};
use crate::analysis::stems::{StemJobStatus, StemSeparatorWorker};
use crate::analysis::stream::StreamMetadata;
use crate::audio::deck::{DeckId, PitchRange, NUM_HOT_CUES};
use crate::audio::engine::{AudioCommand, AudioEngine, CrossfaderCurve, OutputRoutingMode};
use crate::audio::fx::FxKind;
use crate::audio::sampler::{builtin_starter_pads, NUM_SAMPLER_PADS};
use crate::config::AppConfig;
use crate::external::{ExternalCommand, ExternalControlServer};
use crate::library::automix::{AutomixAction, AutomixEngine, DeckSnapshot};
use crate::library::db::LibraryDb;
use crate::library::vdj_import::{default_vdj_database_path, import_vdj_database_file};
use crate::library::LibraryBrowser;
use crate::midi::{MidiAction, MidiManager};
use crate::ui::widgets::{
    eq_band_row, format_time, jog_wheel, overview_waveform, parallel_waveform, vu_meter, BG_DARK,
    CUE_COLOR, DECK_A_COLOR, DECK_B_COLOR, HOT_CUE_COLORS, PANEL_BG,
};

const PAD_KEY_HINTS: [&str; NUM_SAMPLER_PADS] = ["Z", "X", "C", "V", "B", "N", "M", ","];

struct DeckUiState {
    track: Option<Arc<TrackData>>,
    stream_meta: Option<StreamMetadata>,
    loading: bool,
    error: Option<String>,
    pitch_pct: f32,
    pitch_range: PitchRange,
    keylock: bool,
    ai_stems_active: bool,
    stems_loading: bool,
    stems_error: Option<String>,
    fx_kind: FxKind,
    fx_wet: f32,
    brake_held: bool,
    gain: f32,
    eq_low: f32,
    eq_mid: f32,
    eq_high: f32,
    kill_low: bool,
    kill_mid: bool,
    kill_high: bool,
    vocal: f32,
    inst: f32,
    filter: f32,
    pfl: bool,
    cue_key_held: bool,
    cue_btn_held: bool,
    bend_neg_held: bool,
    bend_pos_held: bool,
}

impl Default for DeckUiState {
    fn default() -> Self {
        Self {
            track: None,
            stream_meta: None,
            loading: false,
            error: None,
            pitch_pct: 0.0,
            pitch_range: PitchRange::Pct16,
            keylock: false,
            ai_stems_active: false,
            stems_loading: false,
            stems_error: None,
            fx_kind: FxKind::Off,
            fx_wet: 0.45,
            brake_held: false,
            gain: 1.0,
            eq_low: 1.0,
            eq_mid: 1.0,
            eq_high: 1.0,
            kill_low: false,
            kill_mid: false,
            kill_high: false,
            vocal: 1.0,
            inst: 1.0,
            filter: 0.0,
            pfl: false,
            cue_key_held: false,
            cue_btn_held: false,
            bend_neg_held: false,
            bend_pos_held: false,
        }
    }
}

/// Main VirtualDJ 8-inspired Cabina Pro application state.
pub struct DjApp {
    engine: AudioEngine,
    loader: TrackLoader,
    deck_a: DeckUiState,
    deck_b: DeckUiState,
    crossfader: f32,
    crossfader_curve: CrossfaderCurve,
    master_gain: f32,
    routing_mode: OutputRoutingMode,
    cue_mix: f32,
    auto_gain_enabled: bool,
    rec_status_msg: Option<String>,
    sampler_labels: [String; NUM_SAMPLER_PADS],
    sampler_paths: [Option<PathBuf>; NUM_SAMPLER_PADS],
    selected_pad_slot: usize,
    sampler_volume: f32,
    library: LibraryBrowser,
    db: Option<LibraryDb>,
    automix: AutomixEngine,
    midi: MidiManager,
    stem_worker: StemSeparatorWorker,
    external: ExternalControlServer,
    external_port_edit: u16,
    show_shortcuts_window: bool,
    show_external_window: bool,
    show_midi_window: bool,
    show_automix_window: bool,
    vdj_import_status: Option<String>,
    last_frame_time: Instant,
    last_config_error: Option<String>,
}

impl DjApp {
    pub fn new() -> Self {
        let cfg = AppConfig::load();
        let db = LibraryDb::open_default().ok();
        let saved_midi = db
            .as_ref()
            .map(|d| d.load_midi_bindings())
            .unwrap_or_default();
        let mut engine = AudioEngine::new();
        let loader = TrackLoader::new();

        let mut sampler_labels: [String; NUM_SAMPLER_PADS] =
            std::array::from_fn(|i| format!("Pad {}", i + 1));

        for (slot, track) in builtin_starter_pads() {
            if slot < NUM_SAMPLER_PADS {
                sampler_labels[slot] = track.title.clone();
                let _ = engine.send(AudioCommand::SamplerLoad { slot, track });
            }
        }

        for (slot, maybe_path) in cfg.sampler_paths.iter().enumerate() {
            if let Some(path) = maybe_path {
                if path.is_file() {
                    let _ = loader.request_load(LoadTarget::SamplerPad(slot), path.clone());
                }
            }
        }

        let mut library = LibraryBrowser::new();
        if let Some(dir) = &cfg.last_dir {
            if dir.is_dir() {
                library.set_dir(dir.clone());
            }
        }

        Self {
            engine,
            loader,
            deck_a: DeckUiState::default(),
            deck_b: DeckUiState::default(),
            crossfader: 0.0,
            crossfader_curve: CrossfaderCurve::ConstantPower,
            master_gain: 1.0,
            routing_mode: OutputRoutingMode::StereoMaster,
            cue_mix: 0.0,
            auto_gain_enabled: true,
            rec_status_msg: None,
            sampler_labels,
            sampler_paths: cfg.sampler_paths,
            selected_pad_slot: 0,
            sampler_volume: 0.85,
            library,
            db,
            automix: AutomixEngine::new(),
            midi: MidiManager::new(&saved_midi),
            stem_worker: StemSeparatorWorker::new(),
            external: ExternalControlServer::new(cfg.external_port),
            external_port_edit: cfg.external_port,
            show_shortcuts_window: false,
            show_external_window: false,
            show_midi_window: false,
            show_automix_window: false,
            vdj_import_status: None,
            last_frame_time: Instant::now(),
            last_config_error: None,
        }
    }

    fn deck_state_mut(&mut self, deck: DeckId) -> &mut DeckUiState {
        match deck {
            DeckId::A => &mut self.deck_a,
            DeckId::B => &mut self.deck_b,
        }
    }

    fn save_config(&mut self) {
        let cfg = AppConfig {
            last_dir: Some(self.library.current_dir.clone()),
            sampler_paths: self.sampler_paths.clone(),
            external_port: self.external.port(),
        };
        if let Err(err) = cfg.save() {
            self.last_config_error = Some(err);
        } else {
            self.last_config_error = None;
        }
    }

    fn request_load_target(&mut self, target: LoadTarget, path: PathBuf) {
        match target {
            LoadTarget::Deck(deck) => {
                let state = self.deck_state_mut(deck);
                state.loading = true;
                state.error = None;
            }
            LoadTarget::SamplerPad(slot) => {
                if slot < NUM_SAMPLER_PADS {
                    self.sampler_paths[slot] = Some(path.clone());
                    self.save_config();
                }
            }
        }
        if let Err(err) = self.loader.request_load(target, path) {
            if let LoadTarget::Deck(deck) = target {
                let state = self.deck_state_mut(deck);
                state.loading = false;
                state.error = Some(err);
            }
        }
    }

    fn poll_loader(&mut self) {
        while let Some(status) = self.loader.try_recv() {
            match status {
                LoadStatus::Loaded { target, track } => match target {
                    LoadTarget::Deck(deck) => {
                        let track_path = track.path.clone();
                        let detected_bpm = track.bpm;
                        let saved_rec = self.db.as_ref().and_then(|d| d.get_track(&track_path));
                        if let Some(db) = &self.db {
                            if let Some(bpm) = detected_bpm {
                                db.upsert_bpm(&track_path, bpm);
                            }
                            db.increment_play_count(&track_path);
                        }
                        let state = self.deck_state_mut(deck);
                        state.track = Some(Arc::clone(&track));
                        state.stream_meta = None;
                        state.ai_stems_active = false;
                        state.stems_loading = false;
                        state.stems_error = None;
                        state.loading = false;
                        state.error = None;
                        let _ = self.engine.send(AudioCommand::LoadTrack { deck, track });
                        if let Some(rec) = saved_rec {
                            let _ = self.engine.send(AudioCommand::RestoreCues {
                                deck,
                                cue_secs: rec.cue_secs,
                                hot_cues_secs: rec.hot_cues_secs,
                            });
                        }
                    }
                    LoadTarget::SamplerPad(slot) => {
                        if slot < NUM_SAMPLER_PADS {
                            self.sampler_labels[slot] = track.title.clone();
                            let _ = self.engine.send(AudioCommand::SamplerLoad { slot, track });
                        }
                    }
                },
                LoadStatus::LoadedStream { deck, stream, meta } => {
                    let state = self.deck_state_mut(deck);
                    state.track = None;
                    state.stream_meta = Some(meta);
                    state.loading = false;
                    state.error = None;
                    let _ = self.engine.send(AudioCommand::LoadStream { deck, stream });
                }
                LoadStatus::Error { target, message } => {
                    if let LoadTarget::Deck(deck) = target {
                        let state = self.deck_state_mut(deck);
                        state.loading = false;
                        state.error = Some(message);
                    }
                }
            }
        }
    }

    fn poll_stems(&mut self) {
        while let Some(status) = self.stem_worker.try_recv() {
            match status {
                StemJobStatus::Ready { deck, stems } => {
                    let state = self.deck_state_mut(deck);
                    state.stems_loading = false;
                    state.ai_stems_active = true;
                    state.stems_error = None;
                    let _ = self.engine.send(AudioCommand::LoadStems { deck, stems });
                }
                StemJobStatus::Error { deck, message } => {
                    let state = self.deck_state_mut(deck);
                    state.stems_loading = false;
                    state.stems_error = Some(message);
                }
            }
        }
    }

    fn poll_midi(&mut self) {
        let (events, changed) = self.midi.poll_events();
        if changed {
            let saved = self.midi.to_saved_bindings();
            if let Some(db) = &mut self.db {
                let _ = db.save_midi_bindings(&saved);
            }
        }
        for (action, val) in events {
            let norm = val as f32 / 127.0;
            match action {
                MidiAction::PlayA => {
                    let _ = self.engine.send(AudioCommand::TogglePlay(DeckId::A));
                }
                MidiAction::CueA => {
                    let _ = self.engine.send(AudioCommand::CuePress(DeckId::A));
                    let _ = self.engine.send(AudioCommand::CueRelease(DeckId::A));
                }
                MidiAction::PlayB => {
                    let _ = self.engine.send(AudioCommand::TogglePlay(DeckId::B));
                }
                MidiAction::CueB => {
                    let _ = self.engine.send(AudioCommand::CuePress(DeckId::B));
                    let _ = self.engine.send(AudioCommand::CueRelease(DeckId::B));
                }
                MidiAction::Crossfader => {
                    self.crossfader = norm * 2.0 - 1.0;
                    let _ = self
                        .engine
                        .send(AudioCommand::SetCrossfader(self.crossfader));
                }
                MidiAction::GainA => {
                    self.deck_a.gain = norm * 2.0;
                    let _ = self.engine.send(AudioCommand::SetGain {
                        deck: DeckId::A,
                        gain: self.deck_a.gain,
                    });
                }
                MidiAction::GainB => {
                    self.deck_b.gain = norm * 2.0;
                    let _ = self.engine.send(AudioCommand::SetGain {
                        deck: DeckId::B,
                        gain: self.deck_b.gain,
                    });
                }
                MidiAction::FilterA => {
                    self.deck_a.filter = norm * 2.0 - 1.0;
                    let _ = self.engine.send(AudioCommand::SetFilter {
                        deck: DeckId::A,
                        value: self.deck_a.filter,
                    });
                }
                MidiAction::FilterB => {
                    self.deck_b.filter = norm * 2.0 - 1.0;
                    let _ = self.engine.send(AudioCommand::SetFilter {
                        deck: DeckId::B,
                        value: self.deck_b.filter,
                    });
                }
                MidiAction::VocalA => {
                    self.deck_a.vocal = norm * 1.5;
                    let _ = self.engine.send(AudioCommand::SetVocalInst {
                        deck: DeckId::A,
                        vocal: self.deck_a.vocal,
                        inst: self.deck_a.inst,
                    });
                }
                MidiAction::InstA => {
                    self.deck_a.inst = norm * 1.5;
                    let _ = self.engine.send(AudioCommand::SetVocalInst {
                        deck: DeckId::A,
                        vocal: self.deck_a.vocal,
                        inst: self.deck_a.inst,
                    });
                }
                MidiAction::VocalB => {
                    self.deck_b.vocal = norm * 1.5;
                    let _ = self.engine.send(AudioCommand::SetVocalInst {
                        deck: DeckId::B,
                        vocal: self.deck_b.vocal,
                        inst: self.deck_b.inst,
                    });
                }
                MidiAction::InstB => {
                    self.deck_b.inst = norm * 1.5;
                    let _ = self.engine.send(AudioCommand::SetVocalInst {
                        deck: DeckId::B,
                        vocal: self.deck_b.vocal,
                        inst: self.deck_b.inst,
                    });
                }
                MidiAction::SamplerPad(slot) => {
                    let _ = self.engine.send(AudioCommand::SamplerTrigger(slot));
                }
            }
        }
    }

    fn deck_snapshot(&self, deck: DeckId) -> DeckSnapshot {
        let state = match deck {
            DeckId::A => &self.deck_a,
            DeckId::B => &self.deck_b,
        };
        let tel = self.engine.telemetry();
        let pos = tel.position(deck);
        let playing = tel.is_active(deck);
        let (loaded, remaining_secs) = if let Some(track) = &state.track {
            let el = pos / track.sample_rate as f64;
            (true, (track.duration_secs - el).max(0.0))
        } else if let Some(meta) = &state.stream_meta {
            let el = pos / meta.sample_rate as f64;
            (true, (meta.duration_secs - el).max(0.0))
        } else {
            (false, 0.0)
        };
        DeckSnapshot {
            loaded,
            loading: state.loading,
            playing,
            remaining_secs,
        }
    }

    fn tick_automix(&mut self, dt_secs: f32) {
        let snap_a = self.deck_snapshot(DeckId::A);
        let snap_b = self.deck_snapshot(DeckId::B);
        let actions = self
            .automix
            .tick(dt_secs, snap_a, snap_b, &self.library.played_tracks);
        for action in actions {
            match action {
                AutomixAction::LoadNext { deck, path } => {
                    self.request_load_target(LoadTarget::Deck(deck), path);
                }
                AutomixAction::StartPlay(deck) => {
                    let _ = self.engine.send(AudioCommand::TogglePlay(deck));
                }
                AutomixAction::SetCrossfader(x) => {
                    self.crossfader = x.clamp(-1.0, 1.0);
                    let _ = self
                        .engine
                        .send(AudioCommand::SetCrossfader(self.crossfader));
                }
            }
        }
    }

    fn persist_cue_secs(&self, deck: DeckId, pos_frame: f64) {
        let (state, sr) = match deck {
            DeckId::A => (&self.deck_a, self.deck_a.track.as_ref().map(|t| t.sample_rate)),
            DeckId::B => (&self.deck_b, self.deck_b.track.as_ref().map(|t| t.sample_rate)),
        };
        if let (Some(db), Some(track), Some(sample_rate)) = (&self.db, &state.track, sr) {
            db.save_cue_secs(&track.path, pos_frame / sample_rate as f64);
        }
    }

    fn persist_hot_cue_secs(&self, deck: DeckId, slot: usize, frame: Option<f64>) {
        let state = match deck {
            DeckId::A => &self.deck_a,
            DeckId::B => &self.deck_b,
        };
        if let (Some(db), Some(track)) = (&self.db, &state.track) {
            let secs = frame.map(|f| f / track.sample_rate as f64);
            db.save_hot_cue_secs(&track.path, slot, secs);
        }
    }

    fn poll_external_commands(&mut self) {
        let cmds = self.external.poll_commands();
        for cmd in cmds {
            match cmd {
                ExternalCommand::PlayA => {
                    let _ = self.engine.send(AudioCommand::TogglePlay(DeckId::A));
                }
                ExternalCommand::CueA => {
                    let _ = self.engine.send(AudioCommand::CuePress(DeckId::A));
                    let _ = self.engine.send(AudioCommand::CueRelease(DeckId::A));
                }
                ExternalCommand::PlayB => {
                    let _ = self.engine.send(AudioCommand::TogglePlay(DeckId::B));
                }
                ExternalCommand::CueB => {
                    let _ = self.engine.send(AudioCommand::CuePress(DeckId::B));
                    let _ = self.engine.send(AudioCommand::CueRelease(DeckId::B));
                }
                ExternalCommand::Crossfader(x) => {
                    self.crossfader = x.clamp(-1.0, 1.0);
                    let _ = self
                        .engine
                        .send(AudioCommand::SetCrossfader(self.crossfader));
                }
                ExternalCommand::GainA(g) => {
                    self.deck_a.gain = g.clamp(0.0, 2.0);
                    let _ = self.engine.send(AudioCommand::SetGain {
                        deck: DeckId::A,
                        gain: self.deck_a.gain,
                    });
                }
                ExternalCommand::GainB(g) => {
                    self.deck_b.gain = g.clamp(0.0, 2.0);
                    let _ = self.engine.send(AudioCommand::SetGain {
                        deck: DeckId::B,
                        gain: self.deck_b.gain,
                    });
                }
                ExternalCommand::FilterA(v) => {
                    self.deck_a.filter = v.clamp(-1.0, 1.0);
                    let _ = self.engine.send(AudioCommand::SetFilter {
                        deck: DeckId::A,
                        value: self.deck_a.filter,
                    });
                }
                ExternalCommand::FilterB(v) => {
                    self.deck_b.filter = v.clamp(-1.0, 1.0);
                    let _ = self.engine.send(AudioCommand::SetFilter {
                        deck: DeckId::B,
                        value: self.deck_b.filter,
                    });
                }
                ExternalCommand::VocalA(v) => {
                    self.deck_a.vocal = v.clamp(0.0, 1.5);
                    let _ = self.engine.send(AudioCommand::SetVocalInst {
                        deck: DeckId::A,
                        vocal: self.deck_a.vocal,
                        inst: self.deck_a.inst,
                    });
                }
                ExternalCommand::InstA(v) => {
                    self.deck_a.inst = v.clamp(0.0, 1.5);
                    let _ = self.engine.send(AudioCommand::SetVocalInst {
                        deck: DeckId::A,
                        vocal: self.deck_a.vocal,
                        inst: self.deck_a.inst,
                    });
                }
                ExternalCommand::VocalB(v) => {
                    self.deck_b.vocal = v.clamp(0.0, 1.5);
                    let _ = self.engine.send(AudioCommand::SetVocalInst {
                        deck: DeckId::B,
                        vocal: self.deck_b.vocal,
                        inst: self.deck_b.inst,
                    });
                }
                ExternalCommand::InstB(v) => {
                    self.deck_b.inst = v.clamp(0.0, 1.5);
                    let _ = self.engine.send(AudioCommand::SetVocalInst {
                        deck: DeckId::B,
                        vocal: self.deck_b.vocal,
                        inst: self.deck_b.inst,
                    });
                }
                ExternalCommand::SamplerPad(slot) => {
                    let _ = self.engine.send(AudioCommand::SamplerTrigger(slot));
                }
                ExternalCommand::SamplerStopAll => {
                    let _ = self.engine.send(AudioCommand::SamplerStopAll);
                }
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            for (deck, state) in [(DeckId::A, &mut self.deck_a), (DeckId::B, &mut self.deck_b)] {
                if state.cue_key_held {
                    state.cue_key_held = false;
                    if !state.cue_btn_held {
                        let _ = self.engine.send(AudioCommand::CueRelease(deck));
                    }
                }
            }
            return;
        }

        let (
            toggle_overlay,
            play_a,
            cue_a_down,
            set_cue_a,
            loop4_a,
            play_b,
            cue_b_down,
            set_cue_b,
            loop4_b,
            hc_triggers,
            pad_triggers,
            stop_pads,
            xf_left,
            xf_right,
            xf_center,
            shift_held,
        ) = ctx.input(|i| {
            let hc = [
                (i.key_pressed(Key::Num1), DeckId::A, 0usize),
                (i.key_pressed(Key::Num2), DeckId::A, 1usize),
                (i.key_pressed(Key::Num3), DeckId::A, 2usize),
                (i.key_pressed(Key::Num4), DeckId::A, 3usize),
                (i.key_pressed(Key::Num5), DeckId::B, 0usize),
                (i.key_pressed(Key::Num6), DeckId::B, 1usize),
                (i.key_pressed(Key::Num7), DeckId::B, 2usize),
                (i.key_pressed(Key::Num8), DeckId::B, 3usize),
            ];
            let pads = [
                i.key_pressed(Key::Z) || i.key_pressed(Key::F9),
                i.key_pressed(Key::X) || i.key_pressed(Key::F10),
                i.key_pressed(Key::C) || i.key_pressed(Key::F11),
                i.key_pressed(Key::V) || i.key_pressed(Key::F12),
                i.key_pressed(Key::B),
                i.key_pressed(Key::N),
                i.key_pressed(Key::M),
                i.key_pressed(Key::Comma),
            ];
            (
                i.key_pressed(Key::Tab),
                i.key_pressed(Key::Q) || i.key_pressed(Key::F1),
                i.key_down(Key::W) || i.key_down(Key::F2),
                i.key_pressed(Key::F3),
                i.key_pressed(Key::F4),
                i.key_pressed(Key::O) || i.key_pressed(Key::F5),
                i.key_down(Key::P) || i.key_down(Key::F6),
                i.key_pressed(Key::F7),
                i.key_pressed(Key::F8),
                hc,
                pads,
                i.key_pressed(Key::Escape),
                i.key_pressed(Key::ArrowLeft),
                i.key_pressed(Key::ArrowRight),
                i.key_pressed(Key::ArrowDown),
                i.modifiers.shift,
            )
        });

        if toggle_overlay {
            self.show_shortcuts_window = !self.show_shortcuts_window;
        }
        if play_a {
            let _ = self.engine.send(AudioCommand::TogglePlay(DeckId::A));
        }
        if set_cue_a {
            let _ = self.engine.send(AudioCommand::SetCueHere(DeckId::A));
        }
        if loop4_a {
            let _ = self.engine.send(AudioCommand::SetAutoLoop {
                deck: DeckId::A,
                beats: 4.0,
            });
        }
        if play_b {
            let _ = self.engine.send(AudioCommand::TogglePlay(DeckId::B));
        }
        if set_cue_b {
            let _ = self.engine.send(AudioCommand::SetCueHere(DeckId::B));
        }
        if loop4_b {
            let _ = self.engine.send(AudioCommand::SetAutoLoop {
                deck: DeckId::B,
                beats: 4.0,
            });
        }

        for (pressed, deck, slot) in hc_triggers {
            if pressed {
                let _ = self.engine.send(AudioCommand::HotCueTrigger { deck, slot });
            }
        }
        for (slot, pressed) in pad_triggers.iter().enumerate() {
            if *pressed {
                let _ = self.engine.send(AudioCommand::SamplerTrigger(slot));
            }
        }
        if stop_pads {
            let _ = self.engine.send(AudioCommand::SamplerStopAll);
        }

        if xf_left {
            self.crossfader = if shift_held {
                -1.0
            } else {
                (self.crossfader - 0.1).clamp(-1.0, 1.0)
            };
            let _ = self
                .engine
                .send(AudioCommand::SetCrossfader(self.crossfader));
        }
        if xf_right {
            self.crossfader = if shift_held {
                1.0
            } else {
                (self.crossfader + 0.1).clamp(-1.0, 1.0)
            };
            let _ = self
                .engine
                .send(AudioCommand::SetCrossfader(self.crossfader));
        }
        if xf_center {
            self.crossfader = 0.0;
            let _ = self.engine.send(AudioCommand::SetCrossfader(0.0));
        }

        Self::sync_cue_key(&mut self.engine, DeckId::A, &mut self.deck_a, cue_a_down);
        Self::sync_cue_key(&mut self.engine, DeckId::B, &mut self.deck_b, cue_b_down);
    }

    fn sync_cue_key(
        engine: &mut AudioEngine,
        deck: DeckId,
        state: &mut DeckUiState,
        key_down: bool,
    ) {
        if key_down && !state.cue_key_held {
            state.cue_key_held = true;
            if !state.cue_btn_held {
                let _ = engine.send(AudioCommand::CuePress(deck));
            }
        } else if !key_down && state.cue_key_held {
            state.cue_key_held = false;
            if !state.cue_btn_held {
                let _ = engine.send(AudioCommand::CueRelease(deck));
            }
        }
    }

    fn render_top_bar(&mut self, ctx: &egui::Context) {
        let info = self.engine.device_info().clone();
        let peak_master = self.engine.telemetry().peak_master();

        egui::TopBottomPanel::top("top_bar")
            .exact_height(38.0)
            .frame(egui::Frame::none().fill(BG_DARK).inner_margin(egui::Margin::symmetric(10.0, 6.0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        egui::RichText::new("RustDJ")
                            .size(16.0)
                            .strong()
                            .color(DECK_A_COLOR),
                    );
                    ui.separator();

                    if info.active {
                        ui.label(
                            egui::RichText::new(format!(
                                "{} | {} Hz | {} ch",
                                info.name, info.sample_rate, info.channels
                            ))
                            .size(11.5)
                            .color(Color32::from_rgb(160, 210, 165)),
                        );
                    } else {
                        let msg = info
                            .status_message
                            .as_deref()
                            .unwrap_or("Offline audio mode");
                        ui.label(
                            egui::RichText::new(format!("Audio offline: {msg}"))
                                .size(11.5)
                                .color(Color32::from_rgb(245, 185, 70)),
                        );
                    }

                    ui.separator();
                    let split_active = self.routing_mode == OutputRoutingMode::SplitMono;
                    let route_label = if split_active {
                        "Split Mono (L:Mst R:Cue)"
                    } else {
                        "Stereo Master"
                    };
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new(route_label).size(11.0))
                                .fill(if split_active {
                                    Color32::from_rgb(45, 120, 170)
                                } else {
                                    Color32::from_rgb(42, 46, 56)
                                }),
                        )
                        .clicked()
                    {
                        self.routing_mode = if split_active {
                            OutputRoutingMode::StereoMaster
                        } else {
                            OutputRoutingMode::SplitMono
                        };
                        let _ = self
                            .engine
                            .send(AudioCommand::SetRoutingMode(self.routing_mode));
                    }

                    if split_active {
                        ui.label(egui::RichText::new("CUE/MST").size(10.5));
                        let mix_resp = ui.add(
                            egui::Slider::new(&mut self.cue_mix, 0.0..=1.0).show_value(false),
                        );
                        if mix_resp.double_clicked() {
                            self.cue_mix = 0.0;
                            let _ = self.engine.send(AudioCommand::SetCueMix(0.0));
                        } else if mix_resp.changed() {
                            let _ = self.engine.send(AudioCommand::SetCueMix(self.cue_mix));
                        }
                    }

                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("Teclado [Tab]").size(11.0))
                                .fill(if self.show_shortcuts_window {
                                    DECK_A_COLOR.gamma_multiply(0.75)
                                } else {
                                    Color32::from_rgb(42, 46, 56)
                                }),
                        )
                        .clicked()
                    {
                        self.show_shortcuts_window = !self.show_shortcuts_window;
                    }

                    let ext_running = self.external.is_running();
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("Externo").size(11.0))
                                .fill(if ext_running {
                                    Color32::from_rgb(45, 155, 85)
                                } else if self.show_external_window {
                                    Color32::from_rgb(65, 72, 90)
                                } else {
                                    Color32::from_rgb(42, 46, 56)
                                }),
                        )
                        .clicked()
                    {
                        self.show_external_window = !self.show_external_window;
                    }

                    let midi_connected = self.midi.connected_port.is_some();
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("MIDI").size(11.0))
                                .fill(if midi_connected {
                                    Color32::from_rgb(45, 155, 85)
                                } else if self.show_midi_window {
                                    Color32::from_rgb(65, 72, 90)
                                } else {
                                    Color32::from_rgb(42, 46, 56)
                                }),
                        )
                        .clicked()
                    {
                        self.show_midi_window = !self.show_midi_window;
                    }

                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("AUTOMIX").size(10.5))
                                .fill(if self.automix.enabled {
                                    Color32::from_rgb(45, 155, 85)
                                } else if self.show_automix_window {
                                    Color32::from_rgb(65, 72, 90)
                                } else {
                                    Color32::from_rgb(42, 46, 56)
                                }),
                        )
                        .clicked()
                    {
                        self.show_automix_window = !self.show_automix_window;
                    }

                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("AUTO-GAIN").size(10.5))
                                .fill(if self.auto_gain_enabled {
                                    Color32::from_rgb(45, 125, 175)
                                } else {
                                    Color32::from_rgb(42, 46, 56)
                                }),
                        )
                        .clicked()
                    {
                        self.auto_gain_enabled = !self.auto_gain_enabled;
                        let _ = self
                            .engine
                            .send(AudioCommand::SetAutoGain(self.auto_gain_enabled));
                    }

                    let is_rec = self.engine.is_recording();
                    let rec_label = if is_rec {
                        format!("REC {}", format_time(self.engine.recording_elapsed_secs()))
                    } else {
                        "REC".to_string()
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(rec_label)
                                    .size(10.5)
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .fill(if is_rec {
                                Color32::from_rgb(205, 45, 45)
                            } else {
                                Color32::from_rgb(80, 42, 46)
                            }),
                        )
                        .on_hover_text("Record Master output to 16-bit Stereo WAV")
                        .clicked()
                    {
                        if is_rec {
                            match self.engine.stop_recording() {
                                Ok(summary) => {
                                    let fname = summary
                                        .path
                                        .file_name()
                                        .and_then(|n| n.to_str())
                                        .unwrap_or("set.wav");
                                    if summary.dropped_samples > 0 {
                                        self.rec_status_msg = Some(format!(
                                            "Grabado: {} ({}, {} drops)",
                                            fname,
                                            format_time(summary.duration_secs),
                                            summary.dropped_samples
                                        ));
                                    } else {
                                        self.rec_status_msg = Some(format!(
                                            "Grabado: {} ({})",
                                            fname,
                                            format_time(summary.duration_secs)
                                        ));
                                    }
                                }
                                Err(err) => {
                                    self.rec_status_msg = Some(format!("Error REC: {err}"));
                                }
                            }
                        } else if let Some(path) = rfd::FileDialog::new()
                            .add_filter("WAV Audio", &["wav"])
                            .set_file_name("RustDJ_Set.wav")
                            .save_file()
                        {
                            if let Err(err) = self.engine.start_recording(path) {
                                self.rec_status_msg = Some(format!("Error REC: {err}"));
                            } else {
                                self.rec_status_msg = None;
                            }
                        }
                    }

                    if let Some(msg) = &self.rec_status_msg {
                        ui.label(
                            egui::RichText::new(msg)
                                .size(10.5)
                                .color(Color32::from_rgb(160, 220, 175)),
                        );
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let peak_pct = (peak_master * 100.0).clamp(0.0, 100.0);
                        ui.label(
                            egui::RichText::new(format!("{peak_pct:3.0}%"))
                                .size(11.5)
                                .monospace()
                                .color(if peak_pct > 90.0 {
                                    DECK_B_COLOR
                                } else {
                                    Color32::LIGHT_GRAY
                                }),
                        );

                        let master_resp = ui.add(
                            egui::Slider::new(&mut self.master_gain, 0.0..=1.5)
                                .show_value(false),
                        );
                        if master_resp.double_clicked() {
                            self.master_gain = 1.0;
                            let _ = self.engine.send(AudioCommand::SetMasterGain(1.0));
                        } else if master_resp.changed() {
                            let _ = self
                                .engine
                                .send(AudioCommand::SetMasterGain(self.master_gain));
                        }

                        ui.label(egui::RichText::new("MASTER").size(11.5).strong());
                    });
                });
            });
    }

    fn render_parallel_waveforms(&mut self, ctx: &egui::Context) {
        let telemetry = Arc::clone(self.engine.telemetry());
        let pos_a = telemetry.position(DeckId::A);
        let cue_a = telemetry.cue_point(DeckId::A);
        let hc_a = telemetry.hot_cues(DeckId::A);
        let la = telemetry.loop_state(DeckId::A);
        let loop_a = la.active.then_some((la.start_frame, la.end_frame));

        let pos_b = telemetry.position(DeckId::B);
        let cue_b = telemetry.cue_point(DeckId::B);
        let hc_b = telemetry.hot_cues(DeckId::B);
        let lb = telemetry.loop_state(DeckId::B);
        let loop_b = lb.active.then_some((lb.start_frame, lb.end_frame));

        egui::TopBottomPanel::top("parallel_waveforms")
            .frame(egui::Frame::none().fill(BG_DARK).inner_margin(egui::Margin::symmetric(8.0, 4.0)))
            .show(ctx, |ui| {
                if let Some(target) = parallel_waveform(
                    ui,
                    self.deck_a.track.as_deref(),
                    pos_a,
                    cue_a,
                    &hc_a,
                    loop_a,
                    DECK_A_COLOR,
                    48.0,
                ) {
                    let _ = self.engine.send(AudioCommand::Seek {
                        deck: DeckId::A,
                        frame: target,
                    });
                }
                ui.add_space(3.0);
                if let Some(target) = parallel_waveform(
                    ui,
                    self.deck_b.track.as_deref(),
                    pos_b,
                    cue_b,
                    &hc_b,
                    loop_b,
                    DECK_B_COLOR,
                    48.0,
                ) {
                    let _ = self.engine.send(AudioCommand::Seek {
                        deck: DeckId::B,
                        frame: target,
                    });
                }
            });
    }

    fn render_library_panel(&mut self, ctx: &egui::Context) {
        let mut dir_changed = false;
        let mut nav_dir: Option<PathBuf> = None;
        let mut load_req: Option<(LoadTarget, PathBuf)> = None;

        egui::TopBottomPanel::bottom("library_panel")
            .resizable(true)
            .default_height(170.0)
            .min_height(100.0)
            .frame(egui::Frame::none().fill(PANEL_BG).inner_margin(egui::Margin::same(8.0)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Up").clicked() {
                        self.library.go_up();
                        dir_changed = true;
                    }
                    if ui.button("Choose Folder").clicked() {
                        if let Some(folder) = rfd::FileDialog::new()
                            .set_directory(&self.library.current_dir)
                            .pick_folder()
                        {
                            self.library.set_dir(folder);
                            dir_changed = true;
                        }
                    }
                    if ui.button("Refresh").clicked() {
                        self.library.refresh();
                    }

                    if ui
                        .button(format!("Target Pad: S{}", self.selected_pad_slot + 1))
                        .on_hover_text("Click to cycle which Sampler pad (+S) loads into")
                        .clicked()
                    {
                        self.selected_pad_slot = (self.selected_pad_slot + 1) % NUM_SAMPLER_PADS;
                    }

                    if ui
                        .button("Importar VDJ")
                        .on_hover_text("Import read-only BPM & Cues from VirtualDJ database.xml")
                        .clicked()
                    {
                        let chosen = default_vdj_database_path().or_else(|| {
                            rfd::FileDialog::new()
                                .add_filter("VirtualDJ DB", &["xml"])
                                .pick_file()
                        });
                        if let Some(xml_path) = chosen {
                            match import_vdj_database_file(&xml_path) {
                                Ok(entries) => {
                                    if let Some(db) = &mut self.db {
                                        match db.import_vdj(&entries) {
                                            Ok(n) => {
                                                self.vdj_import_status =
                                                    Some(format!("VDJ: {n} temas importados"));
                                            }
                                            Err(err) => {
                                                self.vdj_import_status =
                                                    Some(format!("VDJ error: {err}"));
                                            }
                                        }
                                    }
                                }
                                Err(err) => {
                                    self.vdj_import_status = Some(format!("VDJ error: {err}"));
                                }
                            }
                        }
                    }

                    if let Some(status) = &self.vdj_import_status {
                        ui.label(
                            egui::RichText::new(status)
                                .size(11.0)
                                .color(Color32::from_rgb(130, 220, 155)),
                        );
                    }

                    ui.label(
                        egui::RichText::new(self.library.current_dir.to_string_lossy().as_ref())
                            .size(11.5)
                            .color(Color32::from_rgb(160, 168, 184)),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.library.search_query)
                                .hint_text("Search tracks...")
                                .desired_width(210.0),
                        );
                        ui.label("Filter:");
                    });
                });

                if let Some(err) = &self.library.last_error {
                    ui.label(egui::RichText::new(err).color(DECK_B_COLOR).size(11.5));
                }
                if let Some(cfg_err) = &self.last_config_error {
                    ui.label(egui::RichText::new(cfg_err).color(CUE_COLOR).size(11.0));
                }

                ui.separator();

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let entries = self.library.filtered_entries();
                        for entry in entries {
                            ui.horizontal(|ui| {
                                if entry.is_dir {
                                    if ui
                                        .button(format!("[DIR] {}", entry.name))
                                        .clicked()
                                    {
                                        nav_dir = Some(entry.path.clone());
                                    }
                                } else {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("A")
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(DECK_A_COLOR.gamma_multiply(0.75))
                                            .min_size(Vec2::new(22.0, 20.0)),
                                        )
                                        .clicked()
                                    {
                                        load_req =
                                            Some((LoadTarget::Deck(DeckId::A), entry.path.clone()));
                                    }

                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("B")
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(DECK_B_COLOR.gamma_multiply(0.75))
                                            .min_size(Vec2::new(22.0, 20.0)),
                                        )
                                        .clicked()
                                    {
                                        load_req =
                                            Some((LoadTarget::Deck(DeckId::B), entry.path.clone()));
                                    }

                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("+S")
                                                    .size(10.5)
                                                    .strong()
                                                    .color(Color32::BLACK),
                                            )
                                            .fill(CUE_COLOR.gamma_multiply(0.85))
                                            .min_size(Vec2::new(26.0, 20.0)),
                                        )
                                        .on_hover_text("Load sound into selected Sampler Pad")
                                        .clicked()
                                    {
                                        load_req = Some((
                                            LoadTarget::SamplerPad(self.selected_pad_slot),
                                            entry.path.clone(),
                                        ));
                                    }

                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("+Q")
                                                    .size(10.5)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(Color32::from_rgb(80, 95, 130))
                                            .min_size(Vec2::new(26.0, 20.0)),
                                        )
                                        .on_hover_text("Add track to Automix queue")
                                        .clicked()
                                    {
                                        self.automix.enqueue(entry.path.clone());
                                    }

                                    if self.library.is_played(&entry.path) {
                                        ui.label(
                                            egui::RichText::new("✓")
                                                .strong()
                                                .color(Color32::from_rgb(75, 220, 110)),
                                        );
                                    } else {
                                        ui.add_space(14.0);
                                    }

                                    ui.label(&entry.name);
                                }
                            });
                        }
                    });
            });

        if let Some(dir) = nav_dir {
            self.library.set_dir(dir);
            dir_changed = true;
        }
        if dir_changed {
            self.save_config();
        }
        if let Some((target, path)) = load_req {
            self.request_load_target(target, path);
        }
    }

    fn render_sampler_strip(&mut self, ctx: &egui::Context) {
        let mut load_pad_req: Option<(usize, PathBuf)> = None;

        egui::TopBottomPanel::bottom("sampler_strip")
            .exact_height(40.0)
            .frame(egui::Frame::none().fill(Color32::from_rgb(22, 25, 33)).inner_margin(egui::Margin::symmetric(8.0, 5.0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        egui::RichText::new("JINGLES")
                            .strong()
                            .size(11.0)
                            .color(CUE_COLOR),
                    );

                    for slot in 0..NUM_SAMPLER_PADS {
                        let label = format!(
                            "{}: {} [{}]",
                            slot + 1,
                            self.sampler_labels[slot],
                            PAD_KEY_HINTS[slot]
                        );
                        let btn = egui::Button::new(egui::RichText::new(label).size(10.5))
                            .min_size(Vec2::new(82.0, 24.0))
                            .fill(Color32::from_rgb(44, 49, 62));
                        let resp = ui
                            .add(btn)
                            .on_hover_text("Clic: Disparar | Botón + o clic derecho: Subir tu sonido");
                        if resp.clicked() {
                            let _ = self.engine.send(AudioCommand::SamplerTrigger(slot));
                        } else if resp.secondary_clicked() {
                            if let Some(path) = rfd::FileDialog::new()
                                .add_filter("Audio", &["mp3", "wav", "flac", "ogg", "aac", "m4a"])
                                .set_directory(&self.library.current_dir)
                                .pick_file()
                            {
                                load_pad_req = Some((slot, path));
                            }
                        }

                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new("+").size(10.5).strong())
                                    .min_size(Vec2::new(18.0, 24.0))
                                    .fill(Color32::from_rgb(56, 64, 82)),
                            )
                            .on_hover_text("Subir audio/jingle propio a este pad")
                            .clicked()
                        {
                            if let Some(path) = rfd::FileDialog::new()
                                .add_filter("Audio", &["mp3", "wav", "flac", "ogg", "aac", "m4a"])
                                .set_directory(&self.library.current_dir)
                                .pick_file()
                            {
                                load_pad_req = Some((slot, path));
                            }
                        }
                    }

                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("STOP").size(10.5).strong())
                                .fill(Color32::from_rgb(175, 55, 55))
                                .min_size(Vec2::new(42.0, 24.0)),
                        )
                        .clicked()
                    {
                        let _ = self.engine.send(AudioCommand::SamplerStopAll);
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let vol_resp = ui.add(
                            egui::Slider::new(&mut self.sampler_volume, 0.0..=1.5)
                                .show_value(false),
                        );
                        if vol_resp.double_clicked() {
                            self.sampler_volume = 0.85;
                            let _ = self.engine.send(AudioCommand::SamplerSetVolume(0.85));
                        } else if vol_resp.changed() {
                            let _ = self
                                .engine
                                .send(AudioCommand::SamplerSetVolume(self.sampler_volume));
                        }
                        ui.label(egui::RichText::new("VOL").size(10.0));
                    });
                });
            });

        if let Some((slot, path)) = load_pad_req {
            self.request_load_target(LoadTarget::SamplerPad(slot), path);
        }
    }

    fn render_booth(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG_DARK).inner_margin(egui::Margin::same(8.0)))
            .show(ctx, |ui| {
                let total_w = ui.available_width();
                let total_h = ui.available_height();
                let mixer_w = (total_w * 0.31).clamp(275.0, 380.0);
                let deck_w = ((total_w - mixer_w - 16.0) * 0.5).max(230.0);

                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(deck_w, total_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| self.render_deck_panel(ui, DeckId::A),
                    );
                    ui.add_space(4.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(mixer_w, total_h),
                        egui::Layout::top_down(egui::Align::Center),
                        |ui| self.render_mixer_panel(ui),
                    );
                    ui.add_space(4.0);
                    ui.allocate_ui_with_layout(
                        Vec2::new(deck_w, total_h),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| self.render_deck_panel(ui, DeckId::B),
                    );
                });
            });
    }

    fn render_deck_panel(&mut self, ui: &mut egui::Ui, deck: DeckId) {
        let color = match deck {
            DeckId::A => DECK_A_COLOR,
            DeckId::B => DECK_B_COLOR,
        };
        let label = match deck {
            DeckId::A => "DECK A",
            DeckId::B => "DECK B",
        };

        let telemetry = Arc::clone(self.engine.telemetry());
        let pos_frame = telemetry.position(deck);
        let cue_frame = telemetry.cue_point(deck);
        let is_active = telemetry.is_active(deck);
        let hot_cues = telemetry.hot_cues(deck);
        let loop_st = telemetry.loop_state(deck);
        let loop_range = loop_st.active.then_some((loop_st.start_frame, loop_st.end_frame));

        let mut persist_cue = false;
        let mut persist_hc: Option<(usize, Option<f64>)> = None;

        let mut picked_file: Option<PathBuf> = None;

        let other_live_bpm = match deck {
            DeckId::A => self
                .deck_b
                .track
                .as_ref()
                .and_then(|t| t.bpm)
                .map(|b| b * (1.0 + self.deck_b.pitch_pct / 100.0)),
            DeckId::B => self
                .deck_a
                .track
                .as_ref()
                .and_then(|t| t.bpm)
                .map(|b| b * (1.0 + self.deck_a.pitch_pct / 100.0)),
        };

        let (elapsed, remaining, end_warning, active_sr, active_total_frames) = {
            let state = match deck {
                DeckId::A => &self.deck_a,
                DeckId::B => &self.deck_b,
            };
            if let Some(track) = &state.track {
                let sr = track.sample_rate as f64;
                let el = pos_frame / sr;
                let rem = (track.duration_secs - el).max(0.0);
                (
                    el,
                    rem,
                    is_active && rem < 30.0 && rem > 0.0,
                    Some(sr),
                    track.total_frames,
                )
            } else if let Some(meta) = &state.stream_meta {
                let sr = meta.sample_rate as f64;
                let el = pos_frame / sr;
                let rem = (meta.duration_secs - el).max(0.0);
                (
                    el,
                    rem,
                    is_active && rem < 30.0 && rem > 0.0,
                    Some(sr),
                    meta.total_frames,
                )
            } else {
                (0.0, 0.0, false, None, 0)
            }
        };

        let border_color = if end_warning {
            Color32::from_rgb(255, 165, 45)
        } else {
            color.gamma_multiply(0.45)
        };

        egui::Frame::none()
            .fill(PANEL_BG)
            .rounding(6.0)
            .stroke(egui::Stroke::new(if end_warning { 2.0_f32 } else { 1.0_f32 }, border_color))
            .inner_margin(egui::Margin::same(10.0))
            .show(ui, |ui| {
                let state = match deck {
                    DeckId::A => &mut self.deck_a,
                    DeckId::B => &mut self.deck_b,
                };

                // Header: Deck label + Load button + Title
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new(label).strong().size(14.0).color(color));
                    if ui.button("Load").clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Audio", &["mp3", "wav", "flac", "ogg", "aac", "m4a"])
                            .set_directory(&self.library.current_dir)
                            .pick_file()
                        {
                            picked_file = Some(path);
                        }
                    }

                    if state.loading {
                        ui.label(
                            egui::RichText::new("Decoding...")
                                .color(CUE_COLOR)
                                .size(12.0),
                        );
                    } else if let Some(track) = &state.track {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&track.title)
                                    .strong()
                                    .size(13.0)
                                    .color(Color32::WHITE),
                            )
                            .truncate(),
                        );
                    } else if let Some(meta) = &state.stream_meta {
                        ui.label(
                            egui::RichText::new("STREAM")
                                .strong()
                                .size(10.0)
                                .color(Color32::from_rgb(70, 225, 245)),
                        );
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&meta.title)
                                    .strong()
                                    .size(13.0)
                                    .color(Color32::WHITE),
                            )
                            .truncate(),
                        );
                    } else {
                        ui.label(
                            egui::RichText::new("Empty deck")
                                .size(12.0)
                                .color(Color32::GRAY),
                        );
                    }
                });

                if let Some(err) = &state.error {
                    ui.label(egui::RichText::new(err).color(DECK_B_COLOR).size(11.0));
                }

                // Time, live BPM & Pitch readout
                let live_bpm = state
                    .track
                    .as_ref()
                    .and_then(|t| t.bpm)
                    .map(|b| b * (1.0 + state.pitch_pct / 100.0));

                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format_time(elapsed))
                            .monospace()
                            .size(14.0)
                            .color(Color32::WHITE),
                    );
                    let rem_color = if end_warning {
                        Color32::from_rgb(255, 175, 50)
                    } else {
                        Color32::from_rgb(175, 182, 198)
                    };
                    ui.label(
                        egui::RichText::new(format!("-{}", format_time(remaining)))
                            .monospace()
                            .size(13.0)
                            .color(rem_color),
                    );
                    if end_warning {
                        ui.label(
                            egui::RichText::new("<30s")
                                .strong()
                                .size(11.0)
                                .color(Color32::from_rgb(255, 165, 45)),
                        );
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!("{:+.1}%", state.pitch_pct))
                                .monospace()
                                .size(13.0)
                                .color(color),
                        );
                        let bpm_text = match live_bpm {
                            Some(bpm) => format!("{bpm:.1} BPM"),
                            None => "--.- BPM".to_string(),
                        };
                        ui.label(
                            egui::RichText::new(bpm_text)
                                .monospace()
                                .size(12.5)
                                .color(Color32::from_rgb(200, 210, 225)),
                        );
                    });
                });

                ui.add_space(4.0);

                if let Some(target_frame) = overview_waveform(
                    ui,
                    state.track.as_deref(),
                    pos_frame,
                    cue_frame,
                    &hot_cues,
                    loop_range,
                    color,
                    32.0,
                ) {
                    let _ = self.engine.send(AudioCommand::Seek {
                        deck,
                        frame: target_frame,
                    });
                }

                ui.add_space(6.0);

                // Jog wheel + Transport controls + Vertical Pitch fader
                ui.horizontal(|ui| {
                    if let Some(delta_secs) = jog_wheel(ui, elapsed, is_active, color, 68.0) {
                        if let Some(sr) = active_sr {
                            let max_frame = active_total_frames.saturating_sub(1) as f64;
                            let target = (pos_frame + delta_secs * sr).clamp(0.0, max_frame);
                            let _ = self.engine.send(AudioCommand::Seek {
                                deck,
                                frame: target,
                            });
                        }
                    }

                    ui.vertical(|ui| {
                        ui.horizontal(|ui| {
                            let play_text = if is_active { "PAUSE" } else { "PLAY" };
                            let play_fill = if is_active {
                                Color32::from_rgb(45, 165, 85)
                            } else {
                                Color32::from_rgb(46, 52, 66)
                            };
                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(play_text)
                                            .strong()
                                            .size(12.5)
                                            .color(Color32::WHITE),
                                    )
                                    .fill(play_fill)
                                    .min_size(Vec2::new(62.0, 30.0)),
                                )
                                .clicked()
                            {
                                let _ = self.engine.send(AudioCommand::TogglePlay(deck));
                            }

                            let cue_resp = ui.add(
                                egui::Button::new(
                                    egui::RichText::new("CUE")
                                        .strong()
                                        .size(12.5)
                                        .color(Color32::BLACK),
                                )
                                .fill(CUE_COLOR)
                                .min_size(Vec2::new(54.0, 30.0))
                                .sense(Sense::click_and_drag()),
                            );
                            let btn_down = cue_resp.is_pointer_button_down_on();
                            if btn_down && !state.cue_btn_held {
                                state.cue_btn_held = true;
                                if !state.cue_key_held {
                                    let _ = self.engine.send(AudioCommand::CuePress(deck));
                                }
                            } else if !btn_down && state.cue_btn_held {
                                state.cue_btn_held = false;
                                if !state.cue_key_held {
                                    let _ = self.engine.send(AudioCommand::CueRelease(deck));
                                }
                            }

                            if ui
                                .add(
                                    egui::Button::new(egui::RichText::new("SET CUE").size(11.0))
                                        .min_size(Vec2::new(56.0, 30.0)),
                                )
                                .clicked()
                            {
                                let _ = self.engine.send(AudioCommand::SetCueHere(deck));
                                persist_cue = true;
                            }
                        });

                        ui.add_space(4.0);

                        ui.horizontal(|ui| {
                            let neg_resp = ui.add(
                                egui::Button::new(egui::RichText::new("BEND -").size(11.0))
                                    .min_size(Vec2::new(52.0, 24.0))
                                    .sense(Sense::click_and_drag()),
                            );
                            let pos_resp = ui.add(
                                egui::Button::new(egui::RichText::new("BEND +").size(11.0))
                                    .min_size(Vec2::new(52.0, 24.0))
                                    .sense(Sense::click_and_drag()),
                            );

                            let neg_down = neg_resp.is_pointer_button_down_on();
                            let pos_down = pos_resp.is_pointer_button_down_on();
                            if neg_down != state.bend_neg_held || pos_down != state.bend_pos_held {
                                state.bend_neg_held = neg_down;
                                state.bend_pos_held = pos_down;
                                let bend = match (neg_down, pos_down) {
                                    (true, false) => -0.04,
                                    (false, true) => 0.04,
                                    _ => 0.0,
                                };
                                let _ = self
                                    .engine
                                    .send(AudioCommand::SetPitchBend { deck, bend });
                            }

                            if ui
                                .add(
                                    egui::Button::new(egui::RichText::new("0%").size(11.0))
                                        .min_size(Vec2::new(30.0, 24.0)),
                                )
                                .clicked()
                            {
                                state.pitch_pct = 0.0;
                                let _ = self.engine.send(AudioCommand::SetPitch {
                                    deck,
                                    ratio: 1.0,
                                });
                            }

                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new(state.pitch_range.label()).size(10.5),
                                    )
                                    .min_size(Vec2::new(40.0, 24.0)),
                                )
                                .clicked()
                            {
                                state.pitch_range = state.pitch_range.next();
                                let max_p = state.pitch_range.max_pct();
                                state.pitch_pct = state.pitch_pct.clamp(-max_p, max_p);
                                let ratio = 1.0 + (state.pitch_pct as f64 / 100.0);
                                let _ = self
                                    .engine
                                    .send(AudioCommand::SetPitch { deck, ratio });
                            }

                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("MT").size(10.5).strong(),
                                    )
                                    .fill(if state.keylock {
                                        Color32::from_rgb(45, 145, 185)
                                    } else {
                                        Color32::from_rgb(42, 46, 56)
                                    })
                                    .min_size(Vec2::new(30.0, 24.0)),
                                )
                                .on_hover_text("Master Tempo (Keylock) — preserve vocal pitch")
                                .clicked()
                            {
                                state.keylock = !state.keylock;
                                let _ = self.engine.send(AudioCommand::SetKeylock {
                                    deck,
                                    enabled: state.keylock,
                                });
                            }

                            if ui
                                .add(
                                    egui::Button::new(
                                        egui::RichText::new("SYNC").size(10.0).strong(),
                                    )
                                    .fill(Color32::from_rgb(52, 62, 82))
                                    .min_size(Vec2::new(40.0, 24.0)),
                                )
                                .on_hover_text("Match BPM with opposite deck (octave-aware)")
                                .clicked()
                            {
                                if let (Some(my_bpm), Some(target_bpm)) = (
                                    state.track.as_ref().and_then(|t| t.bpm),
                                    other_live_bpm,
                                ) {
                                    let mut ratio = target_bpm / my_bpm.max(1.0);
                                    if ratio > 1.35 {
                                        ratio *= 0.5;
                                    } else if ratio < 0.72 {
                                        ratio *= 2.0;
                                    }
                                    let needed_pct = (ratio - 1.0) * 100.0;
                                    if needed_pct.abs() > 16.0 {
                                        state.pitch_range = PitchRange::Pct50;
                                    } else if needed_pct.abs() > 8.0
                                        && state.pitch_range == PitchRange::Pct8
                                    {
                                        state.pitch_range = PitchRange::Pct16;
                                    }
                                    let max_p = state.pitch_range.max_pct();
                                    state.pitch_pct = needed_pct.clamp(-max_p, max_p);
                                    let clamped_ratio = 1.0 + (state.pitch_pct as f64 / 100.0);
                                    let _ = self.engine.send(AudioCommand::SetPitch {
                                        deck,
                                        ratio: clamped_ratio,
                                    });
                                }
                            }
                        });
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new("PITCH").size(10.0));
                            let max_p = state.pitch_range.max_pct();
                            let pitch_resp = ui.add(
                                egui::Slider::new(&mut state.pitch_pct, -max_p..=max_p)
                                    .vertical()
                                    .show_value(false),
                            );
                            if pitch_resp.double_clicked() {
                                state.pitch_pct = 0.0;
                                let _ = self.engine.send(AudioCommand::SetPitch {
                                    deck,
                                    ratio: 1.0,
                                });
                            } else if pitch_resp.changed() {
                                let ratio = 1.0 + (state.pitch_pct as f64 / 100.0);
                                let _ = self
                                    .engine
                                    .send(AudioCommand::SetPitch { deck, ratio });
                            }
                        });
                    });
                });

                ui.add_space(6.0);

                // 8 Hot Cue pads (left-click: set/jump, right-click: clear)
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("HOT CUES").size(10.0).color(Color32::GRAY));
                    for slot in 0..NUM_HOT_CUES {
                        let is_set = hot_cues[slot].is_some();
                        let fill = if is_set {
                            HOT_CUE_COLORS[slot]
                        } else {
                            Color32::from_rgb(38, 42, 52)
                        };
                        let text_color = if is_set { Color32::BLACK } else { Color32::LIGHT_GRAY };
                        let resp = ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new(format!("{}", slot + 1))
                                        .size(10.5)
                                        .strong()
                                        .color(text_color),
                                )
                                .fill(fill)
                                .min_size(Vec2::new(24.0, 20.0)),
                            )
                            .on_hover_text("Left-click: Set/Jump | Right-click: Clear");
                        if resp.clicked() {
                            let _ = self.engine.send(AudioCommand::HotCueTrigger { deck, slot });
                            if hot_cues[slot].is_none() {
                                persist_hc = Some((slot, Some(pos_frame)));
                            }
                        } else if resp.secondary_clicked() {
                            let _ = self.engine.send(AudioCommand::HotCueClear { deck, slot });
                            persist_hc = Some((slot, None));
                        }
                    }
                });

                ui.add_space(4.0);

                // BPM-quantized Auto-Loops
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("LOOP").size(10.0).color(Color32::GRAY));
                    for (lbl, beats) in [("1", 1.0f32), ("2", 2.0), ("4", 4.0), ("8", 8.0)] {
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new(lbl).size(10.5))
                                    .min_size(Vec2::new(24.0, 20.0)),
                            )
                            .clicked()
                        {
                            let _ = self.engine.send(AudioCommand::SetAutoLoop { deck, beats });
                        }
                    }
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("/2").size(10.5))
                                .min_size(Vec2::new(24.0, 20.0)),
                        )
                        .clicked()
                    {
                        let _ = self.engine.send(AudioCommand::LoopHalve(deck));
                    }
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("x2").size(10.5))
                                .min_size(Vec2::new(24.0, 20.0)),
                        )
                        .clicked()
                    {
                        let _ = self.engine.send(AudioCommand::LoopDouble(deck));
                    }
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("EXIT").size(10.0).strong())
                                .fill(if loop_st.active {
                                    Color32::from_rgb(55, 175, 95)
                                } else {
                                    Color32::from_rgb(38, 42, 52)
                                })
                                .min_size(Vec2::new(36.0, 20.0)),
                        )
                        .clicked()
                    {
                        let _ = self.engine.send(AudioCommand::ExitLoop(deck));
                    }
                });

                ui.add_space(4.0);

                // BPM-synced Deck FX + momentary Vinyl Brake
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("FX").size(10.0).color(Color32::GRAY));
                    let mut fx_changed = false;
                    for (lbl, kind) in [
                        ("OFF", FxKind::Off),
                        ("ECHO", FxKind::Echo),
                        ("FLG", FxKind::Flanger),
                        ("REV", FxKind::Reverb),
                    ] {
                        let active = state.fx_kind == kind;
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new(lbl).size(10.0).strong())
                                    .fill(if active && kind != FxKind::Off {
                                        color.gamma_multiply(0.85)
                                    } else {
                                        Color32::from_rgb(38, 42, 52)
                                    })
                                    .min_size(Vec2::new(34.0, 20.0)),
                            )
                            .clicked()
                        {
                            state.fx_kind = kind;
                            fx_changed = true;
                        }
                    }

                    let wet_resp = ui.add(
                        egui::Slider::new(&mut state.fx_wet, 0.0..=1.0).show_value(false),
                    );
                    if wet_resp.double_clicked() {
                        state.fx_wet = 0.0;
                        fx_changed = true;
                    } else if wet_resp.changed() {
                        fx_changed = true;
                    }

                    if fx_changed {
                        let _ = self.engine.send(AudioCommand::SetFx {
                            deck,
                            kind: state.fx_kind,
                            wet: state.fx_wet,
                        });
                    }

                    let brake_resp = ui.add(
                        egui::Button::new(egui::RichText::new("BRAKE").size(10.0).strong())
                            .fill(if state.brake_held {
                                Color32::from_rgb(205, 70, 55)
                            } else {
                                Color32::from_rgb(48, 42, 46)
                            })
                            .min_size(Vec2::new(46.0, 20.0))
                            .sense(Sense::click_and_drag()),
                    );
                    let brake_down = brake_resp.is_pointer_button_down_on();
                    if brake_down != state.brake_held {
                        state.brake_held = brake_down;
                        let _ = self.engine.send(AudioCommand::SetVinylBrake {
                            deck,
                            active: brake_down,
                        });
                    }

                    let stems_label = if state.stems_loading {
                        "..."
                    } else if state.ai_stems_active {
                        "AI ON"
                    } else {
                        "STEMS"
                    };
                    let stems_resp = ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(stems_label).size(10.0).strong(),
                            )
                            .fill(if state.ai_stems_active {
                                Color32::from_rgb(135, 70, 200)
                            } else {
                                Color32::from_rgb(48, 44, 62)
                            })
                            .min_size(Vec2::new(48.0, 20.0)),
                        )
                        .on_hover_text(
                            "Left-click: Load cached/Demucs AI stems | Right-click: Pick vocals+inst files",
                        );
                    if stems_resp.clicked() && !state.stems_loading {
                        if let Some(track) = &state.track {
                            state.stems_loading = true;
                            state.stems_error = None;
                            self.stem_worker
                                .request_auto(deck, track.path.clone(), track.bpm);
                        }
                    } else if stems_resp.secondary_clicked() && !state.stems_loading {
                        if let Some(track) = &state.track {
                            if let Some(v_path) = rfd::FileDialog::new()
                                .set_title("Seleccionar archivo VOCALS")
                                .add_filter("Audio", &["wav", "mp3", "flac", "ogg"])
                                .set_directory(&self.library.current_dir)
                                .pick_file()
                            {
                                if let Some(i_path) = rfd::FileDialog::new()
                                    .set_title("Seleccionar archivo INSTRUMENTAL")
                                    .add_filter("Audio", &["wav", "mp3", "flac", "ogg"])
                                    .set_directory(&self.library.current_dir)
                                    .pick_file()
                                {
                                    state.stems_loading = true;
                                    state.stems_error = None;
                                    self.stem_worker.request_manual_pair(
                                        deck,
                                        v_path,
                                        i_path,
                                        track.path.clone(),
                                        track.bpm,
                                    );
                                }
                            }
                        }
                    }
                });

                if let Some(stem_err) = &state.stems_error {
                    ui.label(egui::RichText::new(stem_err).color(CUE_COLOR).size(10.0));
                }
            });

        if persist_cue {
            self.persist_cue_secs(deck, pos_frame);
        }
        if let Some((slot, frame)) = persist_hc {
            self.persist_hot_cue_secs(deck, slot, frame);
        }
        if let Some(path) = picked_file {
            self.request_load_target(LoadTarget::Deck(deck), path);
        }
    }

    fn render_channel_strip(
        ui: &mut egui::Ui,
        engine: &mut AudioEngine,
        deck: DeckId,
        state: &mut DeckUiState,
        color: Color32,
        title: &str,
    ) {
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(title).size(11.0).color(color));
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("PFL").size(10.0).strong())
                            .fill(if state.pfl {
                                color
                            } else {
                                Color32::from_rgb(40, 44, 54)
                            })
                            .min_size(Vec2::new(30.0, 16.0)),
                    )
                    .clicked()
                {
                    state.pfl = !state.pfl;
                    let _ = engine.send(AudioCommand::SetDeckPfl {
                        deck,
                        enabled: state.pfl,
                    });
                }
            });

            let mut changed_eq = false;
            changed_eq |= eq_band_row(ui, "HI", &mut state.eq_high, &mut state.kill_high);
            changed_eq |= eq_band_row(ui, "MID", &mut state.eq_mid, &mut state.kill_mid);
            changed_eq |= eq_band_row(ui, "LOW", &mut state.eq_low, &mut state.kill_low);
            if changed_eq {
                let _ = engine.send(AudioCommand::SetEq {
                    deck,
                    low: state.eq_low,
                    mid: state.eq_mid,
                    high: state.eq_high,
                });
                let _ = engine.send(AudioCommand::SetEqKill {
                    deck,
                    low: state.kill_low,
                    mid: state.kill_mid,
                    high: state.kill_high,
                });
            }

            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("FLT").size(9.5));
                let flt_resp =
                    ui.add(egui::Slider::new(&mut state.filter, -1.0..=1.0).show_value(false));
                if flt_resp.double_clicked() {
                    state.filter = 0.0;
                    let _ = engine.send(AudioCommand::SetFilter { deck, value: 0.0 });
                } else if flt_resp.changed() {
                    let _ = engine.send(AudioCommand::SetFilter {
                        deck,
                        value: state.filter,
                    });
                }
            });

            // Vocal / Instrumental Mid-Side DSP Isolator controls.
            let mut changed_iso = false;
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("VOC").size(9.5));
                let r = ui.add(egui::Slider::new(&mut state.vocal, 0.0..=1.5).show_value(false));
                if r.double_clicked() {
                    state.vocal = 1.0;
                    changed_iso = true;
                } else if r.changed() {
                    changed_iso = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("INS").size(9.5));
                let r = ui.add(egui::Slider::new(&mut state.inst, 0.0..=1.5).show_value(false));
                if r.double_clicked() {
                    state.inst = 1.0;
                    changed_iso = true;
                } else if r.changed() {
                    changed_iso = true;
                }
            });
            ui.horizontal(|ui| {
                let acap_active = state.vocal > 0.8 && state.inst < 0.15;
                let inst_active = state.inst > 0.8 && state.vocal < 0.15;
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("ACAP").size(9.0))
                            .fill(if acap_active {
                                Color32::from_rgb(45, 130, 185)
                            } else {
                                Color32::from_rgb(40, 44, 54)
                            })
                            .min_size(Vec2::new(34.0, 16.0)),
                    )
                    .clicked()
                {
                    state.vocal = 1.0;
                    state.inst = 0.0;
                    changed_iso = true;
                }
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("INST").size(9.0))
                            .fill(if inst_active {
                                Color32::from_rgb(175, 115, 45)
                            } else {
                                Color32::from_rgb(40, 44, 54)
                            })
                            .min_size(Vec2::new(34.0, 16.0)),
                    )
                    .clicked()
                {
                    state.vocal = 0.0;
                    state.inst = 1.0;
                    changed_iso = true;
                }
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("FULL").size(9.0))
                            .min_size(Vec2::new(32.0, 16.0)),
                    )
                    .clicked()
                {
                    state.vocal = 1.0;
                    state.inst = 1.0;
                    changed_iso = true;
                }
            });

            if changed_iso {
                let _ = engine.send(AudioCommand::SetVocalInst {
                    deck,
                    vocal: state.vocal,
                    inst: state.inst,
                });
            }
        });
    }

    fn render_mixer_panel(&mut self, ui: &mut egui::Ui) {
        let telemetry = Arc::clone(self.engine.telemetry());
        let peak_a = telemetry.peak_a();
        let peak_b = telemetry.peak_b();
        let peak_m = telemetry.peak_master();

        egui::Frame::none()
            .fill(PANEL_BG)
            .rounding(6.0)
            .stroke(egui::Stroke::new(1.0_f32, Color32::from_rgb(52, 56, 70)))
            .inner_margin(egui::Margin::same(8.0))
            .show(ui, |ui| {
                ui.label(egui::RichText::new("MIXER").strong().size(12.5));
                ui.add_space(2.0);

                ui.columns(2, |cols| {
                    Self::render_channel_strip(
                        &mut cols[0],
                        &mut self.engine,
                        DeckId::A,
                        &mut self.deck_a,
                        DECK_A_COLOR,
                        "EQ A",
                    );
                    Self::render_channel_strip(
                        &mut cols[1],
                        &mut self.engine,
                        DeckId::B,
                        &mut self.deck_b,
                        DECK_B_COLOR,
                        "EQ B",
                    );
                });

                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);

                // Channel Gain Faders + Segmented VU Meters
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("CH A").size(10.0));
                        let resp_a = ui.add(
                            egui::Slider::new(&mut self.deck_a.gain, 0.0..=2.0)
                                .vertical()
                                .show_value(false),
                        );
                        if resp_a.double_clicked() {
                            self.deck_a.gain = 1.0;
                            let _ = self.engine.send(AudioCommand::SetGain {
                                deck: DeckId::A,
                                gain: 1.0,
                            });
                        } else if resp_a.changed() {
                            let _ = self.engine.send(AudioCommand::SetGain {
                                deck: DeckId::A,
                                gain: self.deck_a.gain,
                            });
                        }
                    });

                    vu_meter(ui, peak_a, Vec2::new(14.0, 68.0));
                    vu_meter(ui, peak_m, Vec2::new(14.0, 68.0));
                    vu_meter(ui, peak_b, Vec2::new(14.0, 68.0));

                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("CH B").size(10.0));
                        let resp_b = ui.add(
                            egui::Slider::new(&mut self.deck_b.gain, 0.0..=2.0)
                                .vertical()
                                .show_value(false),
                        );
                        if resp_b.double_clicked() {
                            self.deck_b.gain = 1.0;
                            let _ = self.engine.send(AudioCommand::SetGain {
                                deck: DeckId::B,
                                gain: 1.0,
                            });
                        } else if resp_b.changed() {
                            let _ = self.engine.send(AudioCommand::SetGain {
                                deck: DeckId::B,
                                gain: self.deck_b.gain,
                            });
                        }
                    });
                });

                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("CROSSFADER").size(10.0));
                    let curve_lbl = match self.crossfader_curve {
                        CrossfaderCurve::ConstantPower => "PWR",
                        CrossfaderCurve::Smooth => "SMOOTH",
                        CrossfaderCurve::Cut => "CUT",
                    };
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new(curve_lbl).size(10.0))
                                .min_size(Vec2::new(48.0, 16.0)),
                        )
                        .clicked()
                    {
                        self.crossfader_curve = match self.crossfader_curve {
                            CrossfaderCurve::ConstantPower => CrossfaderCurve::Smooth,
                            CrossfaderCurve::Smooth => CrossfaderCurve::Cut,
                            CrossfaderCurve::Cut => CrossfaderCurve::ConstantPower,
                        };
                        let _ = self
                            .engine
                            .send(AudioCommand::SetCrossfaderCurve(self.crossfader_curve));
                    }
                });
                let xf_resp = ui.add(
                    egui::Slider::new(&mut self.crossfader, -1.0..=1.0).show_value(false),
                );
                if xf_resp.double_clicked() {
                    self.crossfader = 0.0;
                    let _ = self.engine.send(AudioCommand::SetCrossfader(0.0));
                } else if xf_resp.changed() {
                    let _ = self
                        .engine
                        .send(AudioCommand::SetCrossfader(self.crossfader));
                }
            });
    }

    fn render_floating_shortcuts(&mut self, ctx: &egui::Context) {
        if !self.show_shortcuts_window {
            return;
        }
        let mut open = self.show_shortcuts_window;
        egui::Window::new("Teclado Rapido (VDJ)")
            .open(&mut open)
            .collapsible(true)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new("Tocá cualquier botón o usá el teclado (desactivado al escribir en Filter):")
                        .size(11.0)
                        .color(Color32::GRAY),
                );
                ui.add_space(4.0);

                ui.columns(2, |cols| {
                    cols[0].vertical(|ui| {
                        ui.label(egui::RichText::new("DECK A").strong().color(DECK_A_COLOR));
                        if ui.button("[F1 / Q] Play / Pause A").clicked() {
                            let _ = self.engine.send(AudioCommand::TogglePlay(DeckId::A));
                        }
                        if ui.button("[F2 / W] Cue Preview A").clicked() {
                            let _ = self.engine.send(AudioCommand::CuePress(DeckId::A));
                            let _ = self.engine.send(AudioCommand::CueRelease(DeckId::A));
                        }
                        if ui.button("[F3] Set Cue A").clicked() {
                            let _ = self.engine.send(AudioCommand::SetCueHere(DeckId::A));
                        }
                        if ui.button("[F4] Loop 4 Beats A").clicked() {
                            let _ = self.engine.send(AudioCommand::SetAutoLoop {
                                deck: DeckId::A,
                                beats: 4.0,
                            });
                        }
                        ui.horizontal(|ui| {
                            for slot in 0..4 {
                                if ui.button(format!("[{}] HC{}", slot + 1, slot + 1)).clicked() {
                                    let _ = self.engine.send(AudioCommand::HotCueTrigger {
                                        deck: DeckId::A,
                                        slot,
                                    });
                                }
                            }
                        });
                    });

                    cols[1].vertical(|ui| {
                        ui.label(egui::RichText::new("DECK B").strong().color(DECK_B_COLOR));
                        if ui.button("[F5 / O] Play / Pause B").clicked() {
                            let _ = self.engine.send(AudioCommand::TogglePlay(DeckId::B));
                        }
                        if ui.button("[F6 / P] Cue Preview B").clicked() {
                            let _ = self.engine.send(AudioCommand::CuePress(DeckId::B));
                            let _ = self.engine.send(AudioCommand::CueRelease(DeckId::B));
                        }
                        if ui.button("[F7] Set Cue B").clicked() {
                            let _ = self.engine.send(AudioCommand::SetCueHere(DeckId::B));
                        }
                        if ui.button("[F8] Loop 4 Beats B").clicked() {
                            let _ = self.engine.send(AudioCommand::SetAutoLoop {
                                deck: DeckId::B,
                                beats: 4.0,
                            });
                        }
                        ui.horizontal(|ui| {
                            for slot in 0..4 {
                                if ui.button(format!("[{}] HC{}", slot + 5, slot + 1)).clicked() {
                                    let _ = self.engine.send(AudioCommand::HotCueTrigger {
                                        deck: DeckId::B,
                                        slot,
                                    });
                                }
                            }
                        });
                    });
                });

                ui.separator();
                ui.label(egui::RichText::new("SAMPLER & MIXER").strong().color(CUE_COLOR));
                ui.horizontal_wrapped(|ui| {
                    for slot in 0..NUM_SAMPLER_PADS {
                        let f_hint = if slot < 4 {
                            format!(" / F{}", slot + 9)
                        } else {
                            String::new()
                        };
                        if ui
                            .button(format!("[{}{}] {}", PAD_KEY_HINTS[slot], f_hint, self.sampler_labels[slot]))
                            .clicked()
                        {
                            let _ = self.engine.send(AudioCommand::SamplerTrigger(slot));
                        }
                    }
                    if ui.button("[Esc] Stop Pads").clicked() {
                        let _ = self.engine.send(AudioCommand::SamplerStopAll);
                    }
                });
                ui.horizontal(|ui| {
                    if ui.button("[←] XF Izq").clicked() {
                        self.crossfader = (self.crossfader - 0.2).clamp(-1.0, 1.0);
                        let _ = self.engine.send(AudioCommand::SetCrossfader(self.crossfader));
                    }
                    if ui.button("[↓] XF Centro").clicked() {
                        self.crossfader = 0.0;
                        let _ = self.engine.send(AudioCommand::SetCrossfader(0.0));
                    }
                    if ui.button("[→] XF Der").clicked() {
                        self.crossfader = (self.crossfader + 0.2).clamp(-1.0, 1.0);
                        let _ = self.engine.send(AudioCommand::SetCrossfader(self.crossfader));
                    }
                    ui.label(egui::RichText::new("Shift+←/→: Corte rápido | Tab: Ocultar").size(10.5).color(Color32::GRAY));
                });
            });
        self.show_shortcuts_window = open;
    }

    fn render_external_window(&mut self, ctx: &egui::Context) {
        if !self.show_external_window {
            return;
        }
        let mut open = self.show_external_window;
        let mut port_changed = false;

        egui::Window::new("Control Externo (OSC / UDP)")
            .open(&mut open)
            .collapsible(true)
            .resizable(false)
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new("Conectá TouchOSC (celular/tablet), Stream Deck o scripts locales por red:")
                        .size(11.5),
                );
                ui.horizontal(|ui| {
                    ui.label("Puerto UDP:");
                    ui.add(egui::DragValue::new(&mut self.external_port_edit).range(1024..=65535));
                    if self.external.is_running() {
                        if ui.button("Detener").clicked() {
                            self.external.stop();
                        }
                        ui.label(
                            egui::RichText::new(format!("Escuchando en 0.0.0.0:{}", self.external.port()))
                                .color(Color32::from_rgb(75, 220, 110)),
                        );
                    } else {
                        if ui.button("Iniciar").clicked() {
                            self.external.start(self.external_port_edit);
                            port_changed = true;
                        }
                        ui.label(egui::RichText::new("Detenido").color(Color32::GRAY));
                    }
                });

                if let Some(err) = &self.external.last_error {
                    ui.label(egui::RichText::new(err).color(DECK_B_COLOR).size(11.0));
                }
                if let Some(last) = &self.external.last_message {
                    ui.label(
                        egui::RichText::new(format!("Último comando: {last}"))
                            .monospace()
                            .size(11.0)
                            .color(CUE_COLOR),
                    );
                }

                ui.separator();
                ui.label(egui::RichText::new("Rutas OSC 1.0 soportadas:").strong().size(11.0));
                ui.label(
                    egui::RichText::new(
                        "/deck/a/play, /deck/a/cue, /deck/b/play, /deck/b/cue\n\
                         /mixer/crossfader (-1..1), /deck/{a|b}/gain (0..2), /deck/{a|b}/filter (-1..1)\n\
                         /deck/{a|b}/vocal (0..1.5), /deck/{a|b}/inst (0..1.5)\n\
                         /sampler/pad/1..8, /sampler/stop",
                    )
                    .monospace()
                    .size(10.5),
                );
                ui.add_space(4.0);
                ui.label(egui::RichText::new("Comandos UDP texto plano:").strong().size(11.0));
                ui.label(
                    egui::RichText::new(
                        "play_a | cue_a | play_b | cue_b | crossfader -0.5 | vocal_a 0.0 | pad 1 | stop_pads",
                    )
                    .monospace()
                    .size(10.5),
                );
            });

        self.show_external_window = open;
        if port_changed {
            self.save_config();
        }
    }

    fn render_midi_window(&mut self, ctx: &egui::Context) {
        if !self.show_midi_window {
            return;
        }
        let mut open = self.show_midi_window;
        let mut bindings_dirty = false;

        egui::Window::new("Controladora MIDI (USB)")
            .open(&mut open)
            .collapsible(true)
            .resizable(true)
            .default_width(360.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Actualizar puertos").clicked() {
                        self.midi.refresh_ports();
                    }
                    if self.midi.connected_port.is_some() && ui.button("Desconectar").clicked() {
                        self.midi.disconnect();
                    }
                });

                if let Some(name) = &self.midi.connected_port {
                    ui.label(
                        egui::RichText::new(format!("Conectado: {name}"))
                            .color(Color32::from_rgb(75, 220, 110))
                            .size(11.5),
                    );
                } else if self.midi.available_ports.is_empty() {
                    ui.label(
                        egui::RichText::new("No se detectaron controladoras MIDI.")
                            .color(Color32::GRAY)
                            .size(11.0),
                    );
                } else {
                    let ports = self.midi.available_ports.clone();
                    for (idx, port_name) in ports.iter().enumerate() {
                        ui.horizontal(|ui| {
                            ui.label(port_name);
                            if ui.button("Conectar").clicked() {
                                self.midi.connect(idx);
                            }
                        });
                    }
                }

                if let Some(err) = &self.midi.last_error {
                    ui.label(egui::RichText::new(err).color(DECK_B_COLOR).size(11.0));
                }
                if let Some(ev) = self.midi.last_event {
                    let kind = if ev.is_cc { "CC" } else { "Note" };
                    ui.label(
                        egui::RichText::new(format!(
                            "Último: Ch{} {} #{} = {}",
                            ev.channel + 1,
                            kind,
                            ev.number,
                            ev.value
                        ))
                        .monospace()
                        .size(10.5)
                        .color(CUE_COLOR),
                    );
                }

                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        for (action, label) in MidiAction::all_learnable() {
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(label).size(11.0));
                                let assigned = self.midi.binding_for(action).map(|b| {
                                    format!(
                                        "Ch{} {}#{}",
                                        b.channel + 1,
                                        if b.is_cc { "CC" } else { "N" },
                                        b.number
                                    )
                                });
                                let learning_this = self.midi.learning == Some(action);
                                let learn_lbl = if learning_this {
                                    "Mové un control..."
                                } else {
                                    assigned.as_deref().unwrap_or("Learn")
                                };
                                if ui.button(learn_lbl).clicked() {
                                    self.midi.learning = if learning_this {
                                        None
                                    } else {
                                        Some(action)
                                    };
                                }
                                if assigned.is_some()
                                    && ui.button("x").clicked()
                                    && self.midi.clear_binding(action)
                                {
                                    bindings_dirty = true;
                                }
                            });
                        }
                    });
            });

        self.show_midi_window = open;
        if bindings_dirty {
            let saved = self.midi.to_saved_bindings();
            if let Some(db) = &mut self.db {
                let _ = db.save_midi_bindings(&saved);
            }
        }
    }

    fn render_automix_window(&mut self, ctx: &egui::Context) {
        if !self.show_automix_window {
            return;
        }
        let mut open = self.show_automix_window;
        let mut remove_idx = None;

        egui::Window::new("Automix")
            .open(&mut open)
            .collapsible(true)
            .resizable(true)
            .default_width(340.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let toggle_lbl = if self.automix.enabled {
                        "Pausar Automix"
                    } else {
                        "Activar Automix"
                    };
                    if ui
                        .add(egui::Button::new(toggle_lbl).fill(if self.automix.enabled {
                            Color32::from_rgb(45, 155, 85)
                        } else {
                            Color32::from_rgb(55, 62, 78)
                        }))
                        .clicked()
                    {
                        self.automix.set_enabled(!self.automix.enabled);
                    }
                    if ui.button("Vaciar cola").clicked() {
                        self.automix.clear();
                    }
                });

                ui.horizontal(|ui| {
                    ui.label("Transición (s):");
                    ui.add(egui::Slider::new(&mut self.automix.transition_secs, 3.0..=20.0));
                });
                ui.checkbox(&mut self.automix.skip_played, "Saltar temas ya reproducidos");
                ui.separator();

                if self.automix.queue.is_empty() {
                    ui.label(
                        egui::RichText::new("Cola vacía. Usá [+Q] en el explorador para agregar temas.")
                            .size(11.0)
                            .color(Color32::GRAY),
                    );
                } else {
                    egui::ScrollArea::vertical()
                        .max_height(200.0)
                        .show(ui, |ui| {
                            for (idx, path) in self.automix.queue.iter().enumerate() {
                                let name = path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("track");
                                ui.horizontal(|ui| {
                                    ui.label(format!("{}. {name}", idx + 1));
                                    if ui.button("x").clicked() {
                                        remove_idx = Some(idx);
                                    }
                                });
                            }
                        });
                }
            });

        if let Some(idx) = remove_idx {
            self.automix.remove(idx);
        }
        self.show_automix_window = open;
    }
}

impl Default for DjApp {
    fn default() -> Self {
        Self::new()
    }
}

impl eframe::App for DjApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        let dt_secs = now
            .duration_since(self.last_frame_time)
            .as_secs_f32()
            .min(0.5);
        self.last_frame_time = now;

        self.engine.collect_garbage();
        self.poll_loader();
        self.poll_stems();
        self.poll_midi();
        self.poll_external_commands();
        self.tick_automix(dt_secs);

        let telemetry = Arc::clone(self.engine.telemetry());
        let active_a = telemetry.is_active(DeckId::A);
        let active_b = telemetry.is_active(DeckId::B);

        if active_a {
            if let Some(track) = &self.deck_a.track {
                self.library.mark_played(&track.path);
            } else if let Some(meta) = &self.deck_a.stream_meta {
                self.library.mark_played(&meta.path);
            }
        }
        if active_b {
            if let Some(track) = &self.deck_b.track {
                self.library.mark_played(&track.path);
            } else if let Some(meta) = &self.deck_b.stream_meta {
                self.library.mark_played(&meta.path);
            }
        }

        self.handle_shortcuts(ctx);

        self.render_top_bar(ctx);
        self.render_parallel_waveforms(ctx);
        // Bottom panels stack upward: Library sits at the very bottom, Jingles strip directly above it.
        self.render_library_panel(ctx);
        self.render_sampler_strip(ctx);
        self.render_booth(ctx);

        self.render_floating_shortcuts(ctx);
        self.render_external_window(ctx);
        self.render_midi_window(ctx);
        self.render_automix_window(ctx);

        let interval = if active_a || active_b || self.deck_a.loading || self.deck_b.loading {
            Duration::from_millis(33)
        } else {
            Duration::from_millis(110)
        };
        ctx.request_repaint_after(interval);
    }
}
