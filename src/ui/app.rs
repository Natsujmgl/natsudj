use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Color32, Key, Sense, Vec2};

use crate::analysis::loader::{LoadStatus, LoadTarget, TrackData, TrackLoader};
use crate::audio::deck::{DeckId, PitchRange, NUM_HOT_CUES};
use crate::audio::engine::{AudioCommand, AudioEngine, CrossfaderCurve, OutputRoutingMode};
use crate::audio::sampler::{builtin_starter_pads, NUM_SAMPLER_PADS};
use crate::library::LibraryBrowser;
use crate::ui::widgets::{
    eq_band_row, format_time, jog_wheel, overview_waveform, parallel_waveform, vu_meter, BG_DARK,
    CUE_COLOR, DECK_A_COLOR, DECK_B_COLOR, HOT_CUE_COLORS, PANEL_BG,
};

struct DeckUiState {
    track: Option<Arc<TrackData>>,
    loading: bool,
    error: Option<String>,
    pitch_pct: f32,
    pitch_range: PitchRange,
    gain: f32,
    eq_low: f32,
    eq_mid: f32,
    eq_high: f32,
    kill_low: bool,
    kill_mid: bool,
    kill_high: bool,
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
            loading: false,
            error: None,
            pitch_pct: 0.0,
            pitch_range: PitchRange::Pct16,
            gain: 1.0,
            eq_low: 1.0,
            eq_mid: 1.0,
            eq_high: 1.0,
            kill_low: false,
            kill_mid: false,
            kill_high: false,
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
    sampler_labels: [String; NUM_SAMPLER_PADS],
    sampler_volume: f32,
    library: LibraryBrowser,
}

impl DjApp {
    pub fn new() -> Self {
        let mut engine = AudioEngine::new();
        let mut sampler_labels: [String; NUM_SAMPLER_PADS] =
            std::array::from_fn(|i| format!("Pad {}", i + 1));

        for (slot, track) in builtin_starter_pads() {
            if slot < NUM_SAMPLER_PADS {
                sampler_labels[slot] = track.title.clone();
                let _ = engine.send(AudioCommand::SamplerLoad { slot, track });
            }
        }

        Self {
            engine,
            loader: TrackLoader::new(),
            deck_a: DeckUiState::default(),
            deck_b: DeckUiState::default(),
            crossfader: 0.0,
            crossfader_curve: CrossfaderCurve::ConstantPower,
            master_gain: 1.0,
            routing_mode: OutputRoutingMode::StereoMaster,
            cue_mix: 0.0,
            sampler_labels,
            sampler_volume: 0.85,
            library: LibraryBrowser::new(),
        }
    }

    fn deck_state_mut(&mut self, deck: DeckId) -> &mut DeckUiState {
        match deck {
            DeckId::A => &mut self.deck_a,
            DeckId::B => &mut self.deck_b,
        }
    }

    fn request_load_target(&mut self, target: LoadTarget, path: PathBuf) {
        if let LoadTarget::Deck(deck) = target {
            let state = self.deck_state_mut(deck);
            state.loading = true;
            state.error = None;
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
                        let state = self.deck_state_mut(deck);
                        state.track = Some(Arc::clone(&track));
                        state.loading = false;
                        state.error = None;
                        let _ = self.engine.send(AudioCommand::LoadTrack { deck, track });
                    }
                    LoadTarget::SamplerPad(slot) => {
                        if slot < NUM_SAMPLER_PADS {
                            self.sampler_labels[slot] = track.title.clone();
                            let _ = self.engine.send(AudioCommand::SamplerLoad { slot, track });
                        }
                    }
                },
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

        let (play_a, play_b, w_down, p_down) = ctx.input(|i| {
            (
                i.key_pressed(Key::Q),
                i.key_pressed(Key::O),
                i.key_down(Key::W),
                i.key_down(Key::P),
            )
        });

        if play_a {
            let _ = self.engine.send(AudioCommand::TogglePlay(DeckId::A));
        }
        if play_b {
            let _ = self.engine.send(AudioCommand::TogglePlay(DeckId::B));
        }

        Self::sync_cue_key(&mut self.engine, DeckId::A, &mut self.deck_a, w_down);
        Self::sync_cue_key(&mut self.engine, DeckId::B, &mut self.deck_b, p_down);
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
                    50.0,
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
                    50.0,
                ) {
                    let _ = self.engine.send(AudioCommand::Seek {
                        deck: DeckId::B,
                        frame: target,
                    });
                }
            });
    }

    fn render_library_panel(&mut self, ctx: &egui::Context) {
        egui::TopBottomPanel::bottom("library_panel")
            .resizable(true)
            .default_height(185.0)
            .min_height(110.0)
            .frame(egui::Frame::none().fill(PANEL_BG).inner_margin(egui::Margin::same(8.0)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    if ui.button("Up").clicked() {
                        self.library.go_up();
                    }
                    if ui.button("Choose Folder").clicked() {
                        if let Some(folder) = rfd::FileDialog::new()
                            .set_directory(&self.library.current_dir)
                            .pick_folder()
                        {
                            self.library.set_dir(folder);
                        }
                    }
                    if ui.button("Refresh").clicked() {
                        self.library.refresh();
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
                                .desired_width(220.0),
                        );
                        ui.label("Filter:");
                    });
                });

                if let Some(err) = &self.library.last_error {
                    ui.label(egui::RichText::new(err).color(DECK_B_COLOR).size(11.5));
                }

                ui.separator();

                let mut nav_dir: Option<PathBuf> = None;
                let mut load_req: Option<(DeckId, PathBuf)> = None;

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
                                            .min_size(Vec2::new(24.0, 20.0)),
                                        )
                                        .clicked()
                                    {
                                        load_req = Some((DeckId::A, entry.path.clone()));
                                    }

                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("B")
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(DECK_B_COLOR.gamma_multiply(0.75))
                                            .min_size(Vec2::new(24.0, 20.0)),
                                        )
                                        .clicked()
                                    {
                                        load_req = Some((DeckId::B, entry.path.clone()));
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

                if let Some(dir) = nav_dir {
                    self.library.set_dir(dir);
                }
                if let Some((deck, path)) = load_req {
                    self.request_load_target(LoadTarget::Deck(deck), path);
                }
            });
    }

    fn render_sampler_strip(&mut self, ctx: &egui::Context) {
        let mut load_pad_req: Option<(usize, PathBuf)> = None;

        egui::TopBottomPanel::bottom("sampler_strip")
            .exact_height(38.0)
            .frame(egui::Frame::none().fill(Color32::from_rgb(22, 25, 33)).inner_margin(egui::Margin::symmetric(10.0, 5.0)))
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.label(
                        egui::RichText::new("SAMPLER")
                            .strong()
                            .size(11.5)
                            .color(CUE_COLOR),
                    );

                    for slot in 0..NUM_SAMPLER_PADS {
                        let label = format!("{}: {}", slot + 1, self.sampler_labels[slot]);
                        let btn = egui::Button::new(egui::RichText::new(label).size(11.0))
                            .min_size(Vec2::new(78.0, 24.0))
                            .fill(Color32::from_rgb(44, 49, 62));
                        let resp = ui
                            .add(btn)
                            .on_hover_text("Left-click: Trigger | Right-click: Load custom SFX/jingle");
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
                    }

                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("STOP").size(11.0).strong())
                                .fill(Color32::from_rgb(175, 55, 55))
                                .min_size(Vec2::new(46.0, 24.0)),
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
                        ui.label(egui::RichText::new("VOL").size(10.5));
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
                let mixer_w = (total_w * 0.28).clamp(255.0, 345.0);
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

        let mut picked_file: Option<PathBuf> = None;

        let (elapsed, remaining, end_warning) = {
            let state = match deck {
                DeckId::A => &self.deck_a,
                DeckId::B => &self.deck_b,
            };
            if let Some(track) = &state.track {
                let sr = track.sample_rate as f64;
                let el = pos_frame / sr;
                let rem = (track.duration_secs - el).max(0.0);
                (el, rem, is_active && rem < 30.0 && rem > 0.0)
            } else {
                (0.0, 0.0, false)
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

                // Overview waveform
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
                        if let Some(track) = &state.track {
                            let max_frame = track.total_frames.saturating_sub(1) as f64;
                            let target = (pos_frame + delta_secs * track.sample_rate as f64)
                                .clamp(0.0, max_frame);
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
                        } else if resp.secondary_clicked() {
                            let _ = self.engine.send(AudioCommand::HotCueClear { deck, slot });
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
            });

        if let Some(path) = picked_file {
            self.request_load_target(LoadTarget::Deck(deck), path);
        }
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
            .inner_margin(egui::Margin::same(10.0))
            .show(ui, |ui| {
                ui.label(egui::RichText::new("MIXER").strong().size(13.0));
                ui.add_space(4.0);

                ui.columns(2, |cols| {
                    // Channel A EQ + Filter + PFL
                    cols[0].vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("EQ A").size(11.0).color(DECK_A_COLOR));
                            if ui
                                .add(
                                    egui::Button::new(egui::RichText::new("PFL").size(10.0).strong())
                                        .fill(if self.deck_a.pfl {
                                            DECK_A_COLOR
                                        } else {
                                            Color32::from_rgb(40, 44, 54)
                                        })
                                        .min_size(Vec2::new(32.0, 16.0)),
                                )
                                .clicked()
                            {
                                self.deck_a.pfl = !self.deck_a.pfl;
                                let _ = self.engine.send(AudioCommand::SetDeckPfl {
                                    deck: DeckId::A,
                                    enabled: self.deck_a.pfl,
                                });
                            }
                        });
                        let mut changed_eq = false;
                        changed_eq |= eq_band_row(
                            ui,
                            "HI",
                            &mut self.deck_a.eq_high,
                            &mut self.deck_a.kill_high,
                        );
                        changed_eq |= eq_band_row(
                            ui,
                            "MID",
                            &mut self.deck_a.eq_mid,
                            &mut self.deck_a.kill_mid,
                        );
                        changed_eq |= eq_band_row(
                            ui,
                            "LOW",
                            &mut self.deck_a.eq_low,
                            &mut self.deck_a.kill_low,
                        );
                        if changed_eq {
                            let _ = self.engine.send(AudioCommand::SetEq {
                                deck: DeckId::A,
                                low: self.deck_a.eq_low,
                                mid: self.deck_a.eq_mid,
                                high: self.deck_a.eq_high,
                            });
                            let _ = self.engine.send(AudioCommand::SetEqKill {
                                deck: DeckId::A,
                                low: self.deck_a.kill_low,
                                mid: self.deck_a.kill_mid,
                                high: self.deck_a.kill_high,
                            });
                        }

                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("FLT").size(10.0));
                            let flt_resp = ui.add(
                                egui::Slider::new(&mut self.deck_a.filter, -1.0..=1.0)
                                    .show_value(false),
                            );
                            if flt_resp.double_clicked() {
                                self.deck_a.filter = 0.0;
                                let _ = self.engine.send(AudioCommand::SetFilter {
                                    deck: DeckId::A,
                                    value: 0.0,
                                });
                            } else if flt_resp.changed() {
                                let _ = self.engine.send(AudioCommand::SetFilter {
                                    deck: DeckId::A,
                                    value: self.deck_a.filter,
                                });
                            }
                        });
                    });

                    // Channel B EQ + Filter + PFL
                    cols[1].vertical(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("EQ B").size(11.0).color(DECK_B_COLOR));
                            if ui
                                .add(
                                    egui::Button::new(egui::RichText::new("PFL").size(10.0).strong())
                                        .fill(if self.deck_b.pfl {
                                            DECK_B_COLOR
                                        } else {
                                            Color32::from_rgb(40, 44, 54)
                                        })
                                        .min_size(Vec2::new(32.0, 16.0)),
                                )
                                .clicked()
                            {
                                self.deck_b.pfl = !self.deck_b.pfl;
                                let _ = self.engine.send(AudioCommand::SetDeckPfl {
                                    deck: DeckId::B,
                                    enabled: self.deck_b.pfl,
                                });
                            }
                        });
                        let mut changed_eq = false;
                        changed_eq |= eq_band_row(
                            ui,
                            "HI",
                            &mut self.deck_b.eq_high,
                            &mut self.deck_b.kill_high,
                        );
                        changed_eq |= eq_band_row(
                            ui,
                            "MID",
                            &mut self.deck_b.eq_mid,
                            &mut self.deck_b.kill_mid,
                        );
                        changed_eq |= eq_band_row(
                            ui,
                            "LOW",
                            &mut self.deck_b.eq_low,
                            &mut self.deck_b.kill_low,
                        );
                        if changed_eq {
                            let _ = self.engine.send(AudioCommand::SetEq {
                                deck: DeckId::B,
                                low: self.deck_b.eq_low,
                                mid: self.deck_b.eq_mid,
                                high: self.deck_b.eq_high,
                            });
                            let _ = self.engine.send(AudioCommand::SetEqKill {
                                deck: DeckId::B,
                                low: self.deck_b.kill_low,
                                mid: self.deck_b.kill_mid,
                                high: self.deck_b.kill_high,
                            });
                        }

                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new("FLT").size(10.0));
                            let flt_resp = ui.add(
                                egui::Slider::new(&mut self.deck_b.filter, -1.0..=1.0)
                                    .show_value(false),
                            );
                            if flt_resp.double_clicked() {
                                self.deck_b.filter = 0.0;
                                let _ = self.engine.send(AudioCommand::SetFilter {
                                    deck: DeckId::B,
                                    value: 0.0,
                                });
                            } else if flt_resp.changed() {
                                let _ = self.engine.send(AudioCommand::SetFilter {
                                    deck: DeckId::B,
                                    value: self.deck_b.filter,
                                });
                            }
                        });
                    });
                });

                ui.add_space(6.0);
                ui.separator();
                ui.add_space(4.0);

                // Channel Gain Faders + Segmented VU Meters
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("CH A").size(10.5));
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

                    vu_meter(ui, peak_a, Vec2::new(14.0, 86.0));
                    vu_meter(ui, peak_m, Vec2::new(14.0, 86.0));
                    vu_meter(ui, peak_b, Vec2::new(14.0, 86.0));

                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("CH B").size(10.5));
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

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(egui::RichText::new("CROSSFADER").size(10.5));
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
}

impl Default for DjApp {
    fn default() -> Self {
        Self::new()
    }
}

impl eframe::App for DjApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.engine.collect_garbage();
        self.poll_loader();

        let telemetry = Arc::clone(self.engine.telemetry());
        let active_a = telemetry.is_active(DeckId::A);
        let active_b = telemetry.is_active(DeckId::B);

        if active_a {
            if let Some(track) = &self.deck_a.track {
                self.library.mark_played(&track.path);
            }
        }
        if active_b {
            if let Some(track) = &self.deck_b.track {
                self.library.mark_played(&track.path);
            }
        }

        self.handle_shortcuts(ctx);

        self.render_top_bar(ctx);
        self.render_parallel_waveforms(ctx);
        // Bottom panels stack upward: Library sits at the very bottom, Sampler strip directly above it.
        self.render_library_panel(ctx);
        self.render_sampler_strip(ctx);
        self.render_booth(ctx);

        let interval = if active_a || active_b || self.deck_a.loading || self.deck_b.loading {
            Duration::from_millis(33)
        } else {
            Duration::from_millis(110)
        };
        ctx.request_repaint_after(interval);
    }
}
