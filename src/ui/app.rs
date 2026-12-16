use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{self, Color32, Key, Sense, Vec2};

use crate::analysis::loader::{LoadStatus, TrackData, TrackLoader};
use crate::audio::deck::DeckId;
use crate::audio::engine::{AudioCommand, AudioEngine};
use crate::library::LibraryBrowser;
use crate::ui::widgets::{
    eq_band_row, format_time, overview_waveform, parallel_waveform, vu_meter, BG_DARK, CUE_COLOR,
    DECK_A_COLOR, DECK_B_COLOR, PANEL_BG,
};

struct DeckUiState {
    track: Option<Arc<TrackData>>,
    loading: bool,
    error: Option<String>,
    pitch_pct: f32,
    gain: f32,
    eq_low: f32,
    eq_mid: f32,
    eq_high: f32,
    kill_low: bool,
    kill_mid: bool,
    kill_high: bool,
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
            gain: 1.0,
            eq_low: 1.0,
            eq_mid: 1.0,
            eq_high: 1.0,
            kill_low: false,
            kill_mid: false,
            kill_high: false,
            cue_key_held: false,
            cue_btn_held: false,
            bend_neg_held: false,
            bend_pos_held: false,
        }
    }
}

/// Main VirtualDJ 8-inspired 4-zone application state.
pub struct DjApp {
    engine: AudioEngine,
    loader: TrackLoader,
    deck_a: DeckUiState,
    deck_b: DeckUiState,
    crossfader: f32,
    master_gain: f32,
    library: LibraryBrowser,
}

impl DjApp {
    pub fn new() -> Self {
        Self {
            engine: AudioEngine::new(),
            loader: TrackLoader::new(),
            deck_a: DeckUiState::default(),
            deck_b: DeckUiState::default(),
            crossfader: 0.0,
            master_gain: 1.0,
            library: LibraryBrowser::new(),
        }
    }

    fn deck_state_mut(&mut self, deck: DeckId) -> &mut DeckUiState {
        match deck {
            DeckId::A => &mut self.deck_a,
            DeckId::B => &mut self.deck_b,
        }
    }

    fn request_load_track(&mut self, deck: DeckId, path: PathBuf) {
        {
            let state = self.deck_state_mut(deck);
            state.loading = true;
            state.error = None;
        }
        if let Err(err) = self.loader.request_load(deck, path) {
            let state = self.deck_state_mut(deck);
            state.loading = false;
            state.error = Some(err);
        }
    }

    fn poll_loader(&mut self) {
        while let Some(status) = self.loader.try_recv() {
            match status {
                LoadStatus::Loaded { deck, track } => {
                    let state = self.deck_state_mut(deck);
                    state.track = Some(Arc::clone(&track));
                    state.loading = false;
                    state.error = None;
                    let _ = self.engine.send(AudioCommand::LoadTrack { deck, track });
                }
                LoadStatus::Error { deck, message } => {
                    let state = self.deck_state_mut(deck);
                    state.loading = false;
                    state.error = Some(message);
                }
            }
        }
    }

    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.wants_keyboard_input() {
            // Release any held keyboard CUE cleanly so focus shifts don't stick preview.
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
                    ui.label(
                        egui::RichText::new("Shortcuts: Q/W Deck A   O/P Deck B")
                            .size(11.0)
                            .color(Color32::from_rgb(145, 152, 168)),
                    );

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
        let pos_b = telemetry.position(DeckId::B);
        let cue_b = telemetry.cue_point(DeckId::B);

        egui::TopBottomPanel::top("parallel_waveforms")
            .frame(egui::Frame::none().fill(BG_DARK).inner_margin(egui::Margin::symmetric(8.0, 4.0)))
            .show(ctx, |ui| {
                if let Some(target) = parallel_waveform(
                    ui,
                    self.deck_a.track.as_deref(),
                    pos_a,
                    cue_a,
                    DECK_A_COLOR,
                    54.0,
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
                    DECK_B_COLOR,
                    54.0,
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
            .default_height(210.0)
            .min_height(130.0)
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
                    self.request_load_track(deck, path);
                }
            });
    }

    fn render_booth(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG_DARK).inner_margin(egui::Margin::same(8.0)))
            .show(ctx, |ui| {
                let total_w = ui.available_width();
                let total_h = ui.available_height();
                let mixer_w = (total_w * 0.28).clamp(245.0, 340.0);
                let deck_w = ((total_w - mixer_w - 16.0) * 0.5).max(220.0);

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

        let mut picked_file: Option<PathBuf> = None;

        egui::Frame::none()
            .fill(PANEL_BG)
            .rounding(6.0)
            .stroke(egui::Stroke::new(1.0_f32, color.gamma_multiply(0.45)))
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

                // Time & Pitch readout
                let (elapsed, remaining) = if let Some(track) = &state.track {
                    let sr = track.sample_rate as f64;
                    let el = pos_frame / sr;
                    let rem = (track.duration_secs - el).max(0.0);
                    (el, rem)
                } else {
                    (0.0, 0.0)
                };

                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(format_time(elapsed))
                            .monospace()
                            .size(14.0)
                            .color(Color32::WHITE),
                    );
                    ui.label(
                        egui::RichText::new(format!("-{}", format_time(remaining)))
                            .monospace()
                            .size(13.0)
                            .color(Color32::from_rgb(175, 182, 198)),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(
                            egui::RichText::new(format!("{:+.1}%", state.pitch_pct))
                                .monospace()
                                .size(13.0)
                                .color(color),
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
                    color,
                    34.0,
                ) {
                    let _ = self.engine.send(AudioCommand::Seek {
                        deck,
                        frame: target_frame,
                    });
                }

                ui.add_space(8.0);

                // Transport controls (left) + Vertical Pitch fader (right)
                ui.horizontal(|ui| {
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
                                            .size(13.0)
                                            .color(Color32::WHITE),
                                    )
                                    .fill(play_fill)
                                    .min_size(Vec2::new(72.0, 34.0)),
                                )
                                .clicked()
                            {
                                let _ = self.engine.send(AudioCommand::TogglePlay(deck));
                            }

                            // Momentary CUE button with pointer-down tracking separate from keyboard.
                            let cue_resp = ui.add(
                                egui::Button::new(
                                    egui::RichText::new("CUE")
                                        .strong()
                                        .size(13.0)
                                        .color(Color32::BLACK),
                                )
                                .fill(CUE_COLOR)
                                .min_size(Vec2::new(62.0, 34.0))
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
                                    egui::Button::new(egui::RichText::new("SET CUE").size(11.5))
                                        .min_size(Vec2::new(64.0, 34.0)),
                                )
                                .clicked()
                            {
                                let _ = self.engine.send(AudioCommand::SetCueHere(deck));
                            }
                        });

                        ui.add_space(6.0);

                        ui.horizontal(|ui| {
                            let neg_resp = ui.add(
                                egui::Button::new("BEND -")
                                    .min_size(Vec2::new(66.0, 26.0))
                                    .sense(Sense::click_and_drag()),
                            );
                            let pos_resp = ui.add(
                                egui::Button::new("BEND +")
                                    .min_size(Vec2::new(66.0, 26.0))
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
                                    egui::Button::new("PITCH 0%")
                                        .min_size(Vec2::new(68.0, 26.0)),
                                )
                                .clicked()
                            {
                                state.pitch_pct = 0.0;
                                let _ = self.engine.send(AudioCommand::SetPitch {
                                    deck,
                                    ratio: 1.0,
                                });
                            }
                        });
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new("PITCH").size(10.5));
                            let pitch_resp = ui.add(
                                egui::Slider::new(&mut state.pitch_pct, -16.0..=16.0)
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
            });

        if let Some(path) = picked_file {
            self.request_load_track(deck, path);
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
                    // EQ A
                    cols[0].vertical(|ui| {
                        ui.label(egui::RichText::new("EQ A").size(11.0).color(DECK_A_COLOR));
                        let mut changed_gain = false;
                        let mut changed_kill = false;
                        if eq_band_row(
                            ui,
                            "HI",
                            &mut self.deck_a.eq_high,
                            &mut self.deck_a.kill_high,
                        ) {
                            changed_gain = true;
                            changed_kill = true;
                        }
                        if eq_band_row(
                            ui,
                            "MID",
                            &mut self.deck_a.eq_mid,
                            &mut self.deck_a.kill_mid,
                        ) {
                            changed_gain = true;
                            changed_kill = true;
                        }
                        if eq_band_row(
                            ui,
                            "LOW",
                            &mut self.deck_a.eq_low,
                            &mut self.deck_a.kill_low,
                        ) {
                            changed_gain = true;
                            changed_kill = true;
                        }
                        if changed_gain {
                            let _ = self.engine.send(AudioCommand::SetEq {
                                deck: DeckId::A,
                                low: self.deck_a.eq_low,
                                mid: self.deck_a.eq_mid,
                                high: self.deck_a.eq_high,
                            });
                        }
                        if changed_kill {
                            let _ = self.engine.send(AudioCommand::SetEqKill {
                                deck: DeckId::A,
                                low: self.deck_a.kill_low,
                                mid: self.deck_a.kill_mid,
                                high: self.deck_a.kill_high,
                            });
                        }
                    });

                    // EQ B
                    cols[1].vertical(|ui| {
                        ui.label(egui::RichText::new("EQ B").size(11.0).color(DECK_B_COLOR));
                        let mut changed_gain = false;
                        let mut changed_kill = false;
                        if eq_band_row(
                            ui,
                            "HI",
                            &mut self.deck_b.eq_high,
                            &mut self.deck_b.kill_high,
                        ) {
                            changed_gain = true;
                            changed_kill = true;
                        }
                        if eq_band_row(
                            ui,
                            "MID",
                            &mut self.deck_b.eq_mid,
                            &mut self.deck_b.kill_mid,
                        ) {
                            changed_gain = true;
                            changed_kill = true;
                        }
                        if eq_band_row(
                            ui,
                            "LOW",
                            &mut self.deck_b.eq_low,
                            &mut self.deck_b.kill_low,
                        ) {
                            changed_gain = true;
                            changed_kill = true;
                        }
                        if changed_gain {
                            let _ = self.engine.send(AudioCommand::SetEq {
                                deck: DeckId::B,
                                low: self.deck_b.eq_low,
                                mid: self.deck_b.eq_mid,
                                high: self.deck_b.eq_high,
                            });
                        }
                        if changed_kill {
                            let _ = self.engine.send(AudioCommand::SetEqKill {
                                deck: DeckId::B,
                                low: self.deck_b.kill_low,
                                mid: self.deck_b.kill_mid,
                                high: self.deck_b.kill_high,
                            });
                        }
                    });
                });

                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);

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

                    vu_meter(ui, peak_a, Vec2::new(14.0, 96.0));
                    vu_meter(ui, peak_m, Vec2::new(14.0, 96.0));
                    vu_meter(ui, peak_b, Vec2::new(14.0, 96.0));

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

                ui.add_space(8.0);
                ui.label(egui::RichText::new("CROSSFADER").size(10.5));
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
        // Free replaced Arc<TrackData> returned from the real-time audio thread.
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
        self.render_library_panel(ctx);
        self.render_booth(ctx);

        // Adaptive repaint: ~30 FPS while playing, ~9 FPS while idle.
        let interval = if active_a || active_b || self.deck_a.loading || self.deck_b.loading {
            Duration::from_millis(33)
        } else {
            Duration::from_millis(110)
        };
        ctx.request_repaint_after(interval);
    }
}
