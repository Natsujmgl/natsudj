use std::collections::{BTreeMap, VecDeque};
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
use crate::library::catalog::Catalog;
use crate::library::db::LibraryDb;
use crate::library::vdj_import::{default_vdj_database_path, import_vdj_database_file};
use crate::library::{is_supported_audio_file, LibraryBrowser};
use crate::midi::{MidiAction, MidiManager};
use crate::ui::widgets::{
    eq_band_row, format_time, jog_wheel, overview_waveform, parallel_waveform, vu_meter, BG_DARK,
    CUE_COLOR, DECK_A_COLOR, DECK_B_COLOR, HOT_CUE_COLORS, PANEL_BG,
};

// Decorative icons come from egui's bundled font, with text as the fallback.
fn icon_label(ui: &egui::Ui, icon: char, label: &str) -> String {
    let font = egui::TextStyle::Button.resolve(ui.style());
    if ui.fonts(|fonts| fonts.has_glyph(&font, icon)) {
        format!("{icon} {label}")
    } else {
        label.to_owned()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoothLayout {
    Wide,
    TwoDecks,
    Stacked,
}

impl BoothLayout {
    fn for_width(width: f32) -> Self {
        if width >= 1080.0 {
            Self::Wide
        } else if width >= 760.0 {
            Self::TwoDecks
        } else {
            Self::Stacked
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShortcutAction {
    PlayA = 0,
    CueA,
    SetCueA,
    Loop4A,
    HotCueA1,
    HotCueA2,
    HotCueA3,
    HotCueA4,
    PlayB,
    CueB,
    SetCueB,
    Loop4B,
    HotCueB1,
    HotCueB2,
    HotCueB3,
    HotCueB4,
    Pad1,
    Pad2,
    Pad3,
    Pad4,
    Pad5,
    Pad6,
    Pad7,
    Pad8,
    StopPads,
    XfLeft,
    XfCenter,
    XfRight,
    ToggleKeyboard,
}

impl ShortcutAction {
    const COUNT: usize = 29;

    const ALL: [ShortcutAction; Self::COUNT] = [
        Self::PlayA,
        Self::CueA,
        Self::SetCueA,
        Self::Loop4A,
        Self::HotCueA1,
        Self::HotCueA2,
        Self::HotCueA3,
        Self::HotCueA4,
        Self::PlayB,
        Self::CueB,
        Self::SetCueB,
        Self::Loop4B,
        Self::HotCueB1,
        Self::HotCueB2,
        Self::HotCueB3,
        Self::HotCueB4,
        Self::Pad1,
        Self::Pad2,
        Self::Pad3,
        Self::Pad4,
        Self::Pad5,
        Self::Pad6,
        Self::Pad7,
        Self::Pad8,
        Self::StopPads,
        Self::XfLeft,
        Self::XfCenter,
        Self::XfRight,
        Self::ToggleKeyboard,
    ];

    fn pad(slot: usize) -> Option<Self> {
        match slot {
            0 => Some(Self::Pad1),
            1 => Some(Self::Pad2),
            2 => Some(Self::Pad3),
            3 => Some(Self::Pad4),
            4 => Some(Self::Pad5),
            5 => Some(Self::Pad6),
            6 => Some(Self::Pad7),
            7 => Some(Self::Pad8),
            _ => None,
        }
    }

    fn hot_cue(deck: DeckId, slot: usize) -> Option<Self> {
        match (deck, slot) {
            (DeckId::A, 0) => Some(Self::HotCueA1),
            (DeckId::A, 1) => Some(Self::HotCueA2),
            (DeckId::A, 2) => Some(Self::HotCueA3),
            (DeckId::A, 3) => Some(Self::HotCueA4),
            (DeckId::B, 0) => Some(Self::HotCueB1),
            (DeckId::B, 1) => Some(Self::HotCueB2),
            (DeckId::B, 2) => Some(Self::HotCueB3),
            (DeckId::B, 3) => Some(Self::HotCueB4),
            _ => None,
        }
    }

    fn config_id(self) -> &'static str {
        match self {
            Self::PlayA => "play_a",
            Self::CueA => "cue_a",
            Self::SetCueA => "set_cue_a",
            Self::Loop4A => "loop4_a",
            Self::HotCueA1 => "hc_a_1",
            Self::HotCueA2 => "hc_a_2",
            Self::HotCueA3 => "hc_a_3",
            Self::HotCueA4 => "hc_a_4",
            Self::PlayB => "play_b",
            Self::CueB => "cue_b",
            Self::SetCueB => "set_cue_b",
            Self::Loop4B => "loop4_b",
            Self::HotCueB1 => "hc_b_1",
            Self::HotCueB2 => "hc_b_2",
            Self::HotCueB3 => "hc_b_3",
            Self::HotCueB4 => "hc_b_4",
            Self::Pad1 => "pad_1",
            Self::Pad2 => "pad_2",
            Self::Pad3 => "pad_3",
            Self::Pad4 => "pad_4",
            Self::Pad5 => "pad_5",
            Self::Pad6 => "pad_6",
            Self::Pad7 => "pad_7",
            Self::Pad8 => "pad_8",
            Self::StopPads => "stop_pads",
            Self::XfLeft => "xf_left",
            Self::XfCenter => "xf_center",
            Self::XfRight => "xf_right",
            Self::ToggleKeyboard => "toggle_keyboard",
        }
    }

    fn display_name(self) -> &'static str {
        match self {
            Self::PlayA => "Reproducir / Pausar plato A",
            Self::CueA => "Volver a la marca del plato A",
            Self::SetCueA => "Marcar inicio en plato A",
            Self::Loop4A => "Repetir 4 tiempos en plato A",
            Self::HotCueA1 => "Punto rápido 1 (plato A)",
            Self::HotCueA2 => "Punto rápido 2 (plato A)",
            Self::HotCueA3 => "Punto rápido 3 (plato A)",
            Self::HotCueA4 => "Punto rápido 4 (plato A)",
            Self::PlayB => "Reproducir / Pausar plato B",
            Self::CueB => "Volver a la marca del plato B",
            Self::SetCueB => "Marcar inicio en plato B",
            Self::Loop4B => "Repetir 4 tiempos en plato B",
            Self::HotCueB1 => "Punto rápido 1 (plato B)",
            Self::HotCueB2 => "Punto rápido 2 (plato B)",
            Self::HotCueB3 => "Punto rápido 3 (plato B)",
            Self::HotCueB4 => "Punto rápido 4 (plato B)",
            Self::Pad1 => "Efecto 1",
            Self::Pad2 => "Efecto 2",
            Self::Pad3 => "Efecto 3",
            Self::Pad4 => "Efecto 4",
            Self::Pad5 => "Efecto 5",
            Self::Pad6 => "Efecto 6",
            Self::Pad7 => "Efecto 7",
            Self::Pad8 => "Efecto 8",
            Self::StopPads => "Detener todos los efectos",
            Self::XfLeft => "Mezcla a la izquierda (A)",
            Self::XfCenter => "Mezcla al centro",
            Self::XfRight => "Mezcla a la derecha (B)",
            Self::ToggleKeyboard => "Mostrar / Ocultar Teclado",
        }
    }

    fn default_key(self) -> Key {
        match self {
            Self::PlayA => Key::F1,
            Self::CueA => Key::F2,
            Self::SetCueA => Key::F3,
            Self::Loop4A => Key::F4,
            Self::HotCueA1 => Key::Num1,
            Self::HotCueA2 => Key::Num2,
            Self::HotCueA3 => Key::Num3,
            Self::HotCueA4 => Key::Num4,
            Self::PlayB => Key::F5,
            Self::CueB => Key::F6,
            Self::SetCueB => Key::F7,
            Self::Loop4B => Key::F8,
            Self::HotCueB1 => Key::Num5,
            Self::HotCueB2 => Key::Num6,
            Self::HotCueB3 => Key::Num7,
            Self::HotCueB4 => Key::Num8,
            Self::Pad1 => Key::Z,
            Self::Pad2 => Key::X,
            Self::Pad3 => Key::C,
            Self::Pad4 => Key::V,
            Self::Pad5 => Key::B,
            Self::Pad6 => Key::N,
            Self::Pad7 => Key::M,
            Self::Pad8 => Key::Comma,
            Self::StopPads => Key::Escape,
            Self::XfLeft => Key::ArrowLeft,
            Self::XfCenter => Key::ArrowDown,
            Self::XfRight => Key::ArrowRight,
            Self::ToggleKeyboard => Key::Tab,
        }
    }
}

fn key_to_config_str(key: Key) -> Option<&'static str> {
    Some(match key {
        Key::A => "A",
        Key::B => "B",
        Key::C => "C",
        Key::D => "D",
        Key::E => "E",
        Key::F => "F",
        Key::G => "G",
        Key::H => "H",
        Key::I => "I",
        Key::J => "J",
        Key::K => "K",
        Key::L => "L",
        Key::M => "M",
        Key::N => "N",
        Key::O => "O",
        Key::P => "P",
        Key::Q => "Q",
        Key::R => "R",
        Key::S => "S",
        Key::T => "T",
        Key::U => "U",
        Key::V => "V",
        Key::W => "W",
        Key::X => "X",
        Key::Y => "Y",
        Key::Z => "Z",
        Key::Num0 => "Num0",
        Key::Num1 => "Num1",
        Key::Num2 => "Num2",
        Key::Num3 => "Num3",
        Key::Num4 => "Num4",
        Key::Num5 => "Num5",
        Key::Num6 => "Num6",
        Key::Num7 => "Num7",
        Key::Num8 => "Num8",
        Key::Num9 => "Num9",
        Key::F1 => "F1",
        Key::F2 => "F2",
        Key::F3 => "F3",
        Key::F4 => "F4",
        Key::F5 => "F5",
        Key::F6 => "F6",
        Key::F7 => "F7",
        Key::F8 => "F8",
        Key::F9 => "F9",
        Key::F10 => "F10",
        Key::F11 => "F11",
        Key::F12 => "F12",
        Key::Space => "Space",
        Key::Tab => "Tab",
        Key::Escape => "Escape",
        Key::Enter => "Enter",
        Key::Backspace => "Backspace",
        Key::Insert => "Insert",
        Key::Delete => "Delete",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        Key::ArrowUp => "ArrowUp",
        Key::ArrowDown => "ArrowDown",
        Key::ArrowLeft => "ArrowLeft",
        Key::ArrowRight => "ArrowRight",
        Key::Comma => "Comma",
        Key::Period => "Period",
        Key::Minus => "Minus",
        Key::Plus => "Plus",
        Key::Slash => "Slash",
        Key::Semicolon => "Semicolon",
        _ => return None,
    })
}

fn str_to_key(s: &str) -> Option<Key> {
    Some(match s {
        "A" => Key::A,
        "B" => Key::B,
        "C" => Key::C,
        "D" => Key::D,
        "E" => Key::E,
        "F" => Key::F,
        "G" => Key::G,
        "H" => Key::H,
        "I" => Key::I,
        "J" => Key::J,
        "K" => Key::K,
        "L" => Key::L,
        "M" => Key::M,
        "N" => Key::N,
        "O" => Key::O,
        "P" => Key::P,
        "Q" => Key::Q,
        "R" => Key::R,
        "S" => Key::S,
        "T" => Key::T,
        "U" => Key::U,
        "V" => Key::V,
        "W" => Key::W,
        "X" => Key::X,
        "Y" => Key::Y,
        "Z" => Key::Z,
        "Num0" => Key::Num0,
        "Num1" => Key::Num1,
        "Num2" => Key::Num2,
        "Num3" => Key::Num3,
        "Num4" => Key::Num4,
        "Num5" => Key::Num5,
        "Num6" => Key::Num6,
        "Num7" => Key::Num7,
        "Num8" => Key::Num8,
        "Num9" => Key::Num9,
        "F1" => Key::F1,
        "F2" => Key::F2,
        "F3" => Key::F3,
        "F4" => Key::F4,
        "F5" => Key::F5,
        "F6" => Key::F6,
        "F7" => Key::F7,
        "F8" => Key::F8,
        "F9" => Key::F9,
        "F10" => Key::F10,
        "F11" => Key::F11,
        "F12" => Key::F12,
        "Space" => Key::Space,
        "Tab" => Key::Tab,
        "Escape" => Key::Escape,
        "Enter" => Key::Enter,
        "Backspace" => Key::Backspace,
        "Insert" => Key::Insert,
        "Delete" => Key::Delete,
        "Home" => Key::Home,
        "End" => Key::End,
        "PageUp" => Key::PageUp,
        "PageDown" => Key::PageDown,
        "ArrowUp" => Key::ArrowUp,
        "ArrowDown" => Key::ArrowDown,
        "ArrowLeft" => Key::ArrowLeft,
        "ArrowRight" => Key::ArrowRight,
        "Comma" => Key::Comma,
        "Period" => Key::Period,
        "Minus" => Key::Minus,
        "Plus" => Key::Plus,
        "Slash" => Key::Slash,
        "Semicolon" => Key::Semicolon,
        _ => return None,
    })
}

fn key_display(key: Key) -> &'static str {
    match key {
        Key::Num0 => "0",
        Key::Num1 => "1",
        Key::Num2 => "2",
        Key::Num3 => "3",
        Key::Num4 => "4",
        Key::Num5 => "5",
        Key::Num6 => "6",
        Key::Num7 => "7",
        Key::Num8 => "8",
        Key::Num9 => "9",
        Key::Space => "Espacio",
        Key::Escape => "Esc",
        Key::ArrowLeft => "←",
        Key::ArrowRight => "→",
        Key::ArrowUp => "↑",
        Key::ArrowDown => "↓",
        Key::Comma => ",",
        Key::Period => ".",
        Key::Minus => "-",
        Key::Plus => "+",
        Key::Slash => "/",
        Key::Semicolon => ";",
        Key::Backspace => "Borrar",
        Key::Delete => "Supr",
        Key::Home => "Inicio",
        Key::End => "Fin",
        Key::PageUp => "RePág",
        Key::PageDown => "AvPág",
        other => key_to_config_str(other).unwrap_or("?"),
    }
}

struct ShortcutMap {
    keys: [Key; ShortcutAction::COUNT],
}

impl ShortcutMap {
    fn defaults() -> Self {
        let mut keys = [Key::F1; ShortcutAction::COUNT];
        for action in ShortcutAction::ALL {
            keys[action as usize] = action.default_key();
        }
        Self { keys }
    }

    fn from_config(map: &BTreeMap<String, String>) -> Self {
        let mut out = Self::defaults();
        for action in ShortcutAction::ALL {
            if let Some(name) = map.get(action.config_id()) {
                if let Some(k) = str_to_key(name) {
                    out.keys[action as usize] = k;
                }
            }
        }
        out
    }

    fn to_config(&self) -> BTreeMap<String, String> {
        let mut map = BTreeMap::new();
        for action in ShortcutAction::ALL {
            let k = self.keys[action as usize];
            if k != action.default_key() {
                if let Some(s) = key_to_config_str(k) {
                    map.insert(action.config_id().to_string(), s.to_string());
                }
            }
        }
        map
    }

    fn get(&self, action: ShortcutAction) -> Key {
        self.keys[action as usize]
    }

    fn set(&mut self, action: ShortcutAction, key: Key) {
        self.keys[action as usize] = key;
    }

    fn reset_defaults(&mut self) {
        *self = Self::defaults();
    }

    fn label(&self, action: ShortcutAction) -> &'static str {
        key_display(self.get(action))
    }
}

struct DeckUiState {
    generation: u64,
    counted: bool,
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

impl DeckUiState {
    fn path(&self) -> Option<&PathBuf> {
        self.track.as_ref().map(|t| &t.path)
            .or_else(|| self.stream_meta.as_ref().map(|m| &m.path))
    }

    fn accepts_stems(&self, generation: u64) -> bool {
        self.generation == generation && !self.loading && self.stems_loading
    }
}

impl Default for DeckUiState {
    fn default() -> Self {
        Self {
            track: None,
            stream_meta: None,
            generation: 0,
            counted: false,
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
    catalog: Catalog,
    show_catalog: bool,
    db: Option<LibraryDb>,
    automix: AutomixEngine,
    midi: MidiManager,
    stem_worker: StemSeparatorWorker,
    external: ExternalControlServer,
    external_port_edit: u16,
    shortcuts: ShortcutMap,
    listening_shortcut: Option<ShortcutAction>,
    show_shortcuts_window: bool,
    show_guide_window: bool,
    show_external_window: bool,
    show_midi_window: bool,
    show_automix_window: bool,
    vdj_import_status: Option<String>,
    dropped_audio: VecDeque<PathBuf>,
    rejected_drops: usize,
    last_frame_time: Instant,
    last_config_error: Option<String>,
    retry_audio_at: Instant,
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
            std::array::from_fn(|i| format!("Efecto {}", i + 1));

        for (slot, track) in builtin_starter_pads() {
            if slot < NUM_SAMPLER_PADS {
                sampler_labels[slot] = track.title.clone();
                let _ = engine.send(AudioCommand::SamplerLoad { slot, track });
            }
        }

        for (slot, maybe_path) in cfg.sampler_paths.iter().enumerate() {
            if let Some(path) = maybe_path {
                if path.is_file() {
                    let _ = loader.request_load(LoadTarget::SamplerPad(slot), path.clone(), 0);
                }
            }
        }

        let mut library = LibraryBrowser::new();
        if let Some(dir) = &cfg.last_dir {
            if dir.is_dir() {
                library.set_dir(dir.clone());
            }
        }

        let mut catalog = Catalog::default();
        if let Some(root) = cfg.library_root {
            catalog.set_root(root);
        }
        let show_catalog = catalog.root.is_some();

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
            catalog,
            show_catalog,
            db,
            automix: AutomixEngine::new(),
            midi: MidiManager::new(&saved_midi),
            stem_worker: StemSeparatorWorker::new(),
            external: ExternalControlServer::new(cfg.external_port),
            external_port_edit: cfg.external_port,
            shortcuts: ShortcutMap::from_config(&cfg.key_bindings),
            listening_shortcut: None,
            show_shortcuts_window: false,
            show_guide_window: false,
            show_external_window: false,
            show_midi_window: false,
            show_automix_window: false,
            vdj_import_status: None,
            dropped_audio: VecDeque::new(),
            rejected_drops: 0,
            last_frame_time: Instant::now(),
            last_config_error: None,
            retry_audio_at: Instant::now() + Duration::from_secs(5),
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
            library_root: self.catalog.root.clone(),
            sampler_paths: self.sampler_paths.clone(),
            external_port: self.external.port(),
            key_bindings: self.shortcuts.to_config(),
        };
        if let Err(err) = cfg.save() {
            self.last_config_error = Some(err);
        } else {
            self.last_config_error = None;
        }
    }

    fn reconnect_audio(&mut self) {
        self.retry_audio_at = Instant::now() + Duration::from_secs(5);
        if self.engine.is_recording() {
            return;
        }
        let mut replacement = AudioEngine::new();
        if !replacement.device_info().active {
            return;
        }
        // Restore the physical routing before any track can play. Never
        // autoplay through a newly selected default device.
        self.automix.set_enabled(false);
        let _ = replacement.send(AudioCommand::SetRoutingMode(self.routing_mode));
        let _ = replacement.send(AudioCommand::SetCueMix(self.cue_mix));
        let _ = replacement.send(AudioCommand::SetCrossfader(self.crossfader));
        let _ = replacement.send(AudioCommand::SetCrossfaderCurve(self.crossfader_curve));
        let _ = replacement.send(AudioCommand::SetAutoGain(self.auto_gain_enabled));
        let _ = replacement.send(AudioCommand::SetMasterGain(self.master_gain));
        let _ = replacement.send(AudioCommand::SamplerSetVolume(self.sampler_volume));
        for (slot, track) in builtin_starter_pads() {
            let _ = replacement.send(AudioCommand::SamplerLoad { slot, track });
        }
        self.engine = replacement;
        for (slot, path) in self.sampler_paths.iter().enumerate() {
            if let Some(path) = path {
                let _ = self.loader.request_load(LoadTarget::SamplerPad(slot), path.clone(), 0);
            }
        }
        for deck in [DeckId::A, DeckId::B] {
            let state = self.deck_state_mut(deck);
            let path = state.path().cloned();
            let generation = state.generation.wrapping_add(1);
            *state = DeckUiState { generation, ..Default::default() };
            if let Some(path) = path {
                self.request_load_target(LoadTarget::Deck(deck), path);
            }
        }
    }

    fn request_load_target(&mut self, target: LoadTarget, path: PathBuf) {
        let mut generation = 0;
        match target {
            LoadTarget::Deck(deck) => {
                if self.engine.telemetry().is_active(deck) {
                    self.load_failed(deck, "Pausá el plato antes de reemplazar el tema".into());
                    return;
                }
                let state = self.deck_state_mut(deck);
                state.generation = state.generation.wrapping_add(1);
                generation = state.generation;
                state.stems_loading = false;
                state.loading = true;
                state.error = None;
            }
            LoadTarget::SamplerPad(_) => {}
        }
        if let Err(err) = self.loader.request_load(target, path, generation) {
            if let LoadTarget::Deck(deck) = target {
                self.load_failed(deck, err);
            }
        }
    }

    fn render_audio_drop(&mut self, ctx: &egui::Context) {
        let (hovering, dropped) = ctx.input(|i| {
            (!i.raw.hovered_files.is_empty(), i.raw.dropped_files.clone())
        });
        if !dropped.is_empty() {
            let (paths, rejected) = classify_dropped_audio(dropped);
            self.rejected_drops += rejected;
            for path in paths {
                if !self.dropped_audio.contains(&path) {
                    self.dropped_audio.push_back(path);
                }
            }
        }

        if hovering {
            egui::Area::new(egui::Id::new("native_audio_drop_hint"))
                .order(egui::Order::Tooltip)
                .interactable(false)
                .anchor(egui::Align2::CENTER_TOP, [0.0, 12.0])
                .show(ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.label("Soltá el audio y elegí un plato");
                    });
                });
        }

        if self.dropped_audio.is_empty() && self.rejected_drops == 0 {
            return;
        }

        // Native file-drop events do not consistently carry the pointer position.
        // Choose a deck explicitly rather than guessing which track to replace.
        let mut open = true;
        let mut target = None;
        let mut skip = false;
        egui::Window::new("Cargar audio arrastrado")
            .id(egui::Id::new("native_audio_drop"))
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| {
                if self.rejected_drops > 0 {
                    ui.label(format!(
                        "Archivos omitidos: {}. Formatos: MP3, WAV, FLAC, OGG, AAC y M4A.",
                        self.rejected_drops
                    ));
                }
                if let Some(path) = self.dropped_audio.front() {
                    let name = path.file_name().unwrap_or_else(|| path.as_os_str());
                    ui.add_sized(
                        [260.0, 20.0],
                        egui::Label::new(name.to_string_lossy()).truncate(),
                    ).on_hover_text(name.to_string_lossy());
                    if self.dropped_audio.len() > 1 {
                        ui.label(format!("{} archivos pendientes", self.dropped_audio.len()));
                    }
                    ui.horizontal_wrapped(|ui| {
                        if ui.add_enabled(!self.deck_a.loading && !self.engine.telemetry().is_active(DeckId::A), egui::Button::new("Cargar en plato A")).clicked() {
                            target = Some(DeckId::A);
                        }
                        if ui.add_enabled(!self.deck_b.loading && !self.engine.telemetry().is_active(DeckId::B), egui::Button::new("Cargar en plato B")).clicked() {
                            target = Some(DeckId::B);
                        }
                        skip = ui.button("Omitir").clicked();
                    });
                } else if ui.button("Cerrar").clicked() {
                    skip = true;
                }
            });

        if !open {
            self.dropped_audio.clear();
            self.rejected_drops = 0;
        } else if let Some(deck) = target {
            if let Some(path) = self.dropped_audio.pop_front() {
                self.request_load_target(LoadTarget::Deck(deck), path);
            }
            self.rejected_drops = 0;
        } else if skip {
            self.dropped_audio.pop_front();
            self.rejected_drops = 0;
        }
    }

    fn load_failed(&mut self, deck: DeckId, message: String) {
        self.automix.load_failed(deck);
        let state = self.deck_state_mut(deck);
        state.loading = false;
        state.error = Some(message);
    }

    fn poll_loader(&mut self) {
        while let Some((generation, status)) = self.loader.try_recv() {
            let target = match &status {
                LoadStatus::Loaded { target, .. } | LoadStatus::Error { target, .. } => *target,
                LoadStatus::LoadedStream { deck, .. } => LoadTarget::Deck(*deck),
            };
            if let LoadTarget::Deck(deck) = target {
                if self.deck_state_mut(deck).generation != generation {
                    continue;
                }
                if self.engine.telemetry().is_active(deck) {
                    self.load_failed(deck, "Se conservó el tema que está sonando".into());
                    continue;
                }
            }
            match status {
                LoadStatus::Loaded { target, track } => match target {
                    LoadTarget::Deck(deck) => {
                        if !self.engine.send(AudioCommand::LoadTrack { deck, track: Arc::clone(&track) }) {
                            self.load_failed(deck, "No se pudo enviar la pista al motor".into());
                            continue;
                        }
                        let track_path = track.path.clone();
                        let detected_bpm = track.bpm;
                        let saved_rec = self.db.as_ref().and_then(|d| d.get_track(&track_path));
                        if let Some(db) = &self.db {
                            if let Some(bpm) = detected_bpm {
                                db.upsert_bpm(&track_path, bpm);
                            }
                        }
                        let state = self.deck_state_mut(deck);
                        state.counted = false;
                        state.track = Some(track);
                        state.stream_meta = None;
                        state.ai_stems_active = false;
                        state.stems_loading = false;
                        state.stems_error = None;
                        state.loading = false;
                        state.error = None;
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
                            let path = track.path.clone();
                            let label = track.title.clone();
                            if self.engine.send(AudioCommand::SamplerLoad { slot, track }) {
                                self.sampler_labels[slot] = label;
                                if self.sampler_paths[slot].as_ref() != Some(&path) {
                                    self.sampler_paths[slot] = Some(path);
                                    self.save_config();
                                }
                            }
                        }
                    }
                },
                LoadStatus::LoadedStream { deck, stream, meta } => {
                    if !self.engine.send(AudioCommand::LoadStream { deck, stream }) {
                        self.load_failed(deck, "No se pudo enviar la pista al motor".into());
                        continue;
                    }
                    let state = self.deck_state_mut(deck);
                    state.track = None;
                    state.counted = false;
                    state.stream_meta = Some(meta);
                    state.ai_stems_active = false;
                    state.stems_error = None;
                    state.loading = false;
                    state.error = None;
                }
                LoadStatus::Error { target, message } => {
                    if let LoadTarget::Deck(deck) = target {
                        self.load_failed(deck, message);
                    }
                }
            }
        }
    }

    fn poll_stems(&mut self) {
        while let Some((generation, status)) = self.stem_worker.try_recv() {
            let deck = match &status {
                StemJobStatus::Ready { deck, .. } | StemJobStatus::Error { deck, .. } => *deck,
            };
            let state = self.deck_state_mut(deck);
            if !state.accepts_stems(generation) {
                continue;
            }
            match status {
                StemJobStatus::Ready { deck, stems } => {
                    let state = self.deck_state_mut(deck);
                    state.stems_loading = false;
                    let Some(track) = &state.track else { continue };
                    if track.path != stems.path {
                        continue;
                    }
                    // The UI, stored cues and deck all share the original frame clock.
                    if track.sample_rate != stems.sample_rate
                        || track.total_frames.abs_diff(stems.total_frames) > track.sample_rate as usize / 4
                    {
                        state.stems_error = Some(format!(
                            "La separación debe coincidir con la duración y frecuencia original ({} Hz)",
                            track.sample_rate
                        ));
                        continue;
                    }
                    if !self.engine.send(AudioCommand::LoadStems { deck, stems }) {
                        self.deck_state_mut(deck).stems_error = Some("Motor ocupado".into());
                        continue;
                    }
                    let state = self.deck_state_mut(deck);
                    state.ai_stems_active = true;
                    state.stems_error = None;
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
        let playing = tel.is_playing(deck);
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
            loading: state.loading || (tel.is_active(deck) && !playing),
            playing,
            remaining_secs,
        }
    }

    fn tick_automix(&mut self, dt_secs: f32) {
        if !self.automix.enabled || !self.engine.device_info().active {
            return;
        }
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
                    if !self.engine.send(AudioCommand::StartPlay(deck)) {
                        self.automix.set_enabled(false);
                    }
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
        if let Some(target_action) = self.listening_shortcut {
            let captured = ctx.input(|i| {
                for ev in &i.events {
                    if let egui::Event::Key {
                        key, pressed: true, ..
                    } = ev
                    {
                        return Some(*key);
                    }
                }
                None
            });
            if let Some(key) = captured {
                if key == Key::Escape {
                    self.listening_shortcut = None;
                } else if key_to_config_str(key).is_some() {
                    self.shortcuts.set(target_action, key);
                    self.listening_shortcut = None;
                    self.save_config();
                }
            }
            return;
        }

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

        let sc = &self.shortcuts;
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
                (i.key_pressed(sc.get(ShortcutAction::HotCueA1)), DeckId::A, 0usize),
                (i.key_pressed(sc.get(ShortcutAction::HotCueA2)), DeckId::A, 1usize),
                (i.key_pressed(sc.get(ShortcutAction::HotCueA3)), DeckId::A, 2usize),
                (i.key_pressed(sc.get(ShortcutAction::HotCueA4)), DeckId::A, 3usize),
                (i.key_pressed(sc.get(ShortcutAction::HotCueB1)), DeckId::B, 0usize),
                (i.key_pressed(sc.get(ShortcutAction::HotCueB2)), DeckId::B, 1usize),
                (i.key_pressed(sc.get(ShortcutAction::HotCueB3)), DeckId::B, 2usize),
                (i.key_pressed(sc.get(ShortcutAction::HotCueB4)), DeckId::B, 3usize),
            ];
            let pads = [
                i.key_pressed(sc.get(ShortcutAction::Pad1)),
                i.key_pressed(sc.get(ShortcutAction::Pad2)),
                i.key_pressed(sc.get(ShortcutAction::Pad3)),
                i.key_pressed(sc.get(ShortcutAction::Pad4)),
                i.key_pressed(sc.get(ShortcutAction::Pad5)),
                i.key_pressed(sc.get(ShortcutAction::Pad6)),
                i.key_pressed(sc.get(ShortcutAction::Pad7)),
                i.key_pressed(sc.get(ShortcutAction::Pad8)),
            ];
            (
                i.key_pressed(sc.get(ShortcutAction::ToggleKeyboard)),
                i.key_pressed(sc.get(ShortcutAction::PlayA)),
                i.key_down(sc.get(ShortcutAction::CueA)),
                i.key_pressed(sc.get(ShortcutAction::SetCueA)),
                i.key_pressed(sc.get(ShortcutAction::Loop4A)),
                i.key_pressed(sc.get(ShortcutAction::PlayB)),
                i.key_down(sc.get(ShortcutAction::CueB)),
                i.key_pressed(sc.get(ShortcutAction::SetCueB)),
                i.key_pressed(sc.get(ShortcutAction::Loop4B)),
                hc,
                pads,
                i.key_pressed(sc.get(ShortcutAction::StopPads)),
                i.key_pressed(sc.get(ShortcutAction::XfLeft)),
                i.key_pressed(sc.get(ShortcutAction::XfRight)),
                i.key_pressed(sc.get(ShortcutAction::XfCenter)),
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
            .frame(egui::Frame::none().fill(BG_DARK).inner_margin(egui::Margin::symmetric(10.0, 6.0)))
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new("NatsuDJ")
                            .size(18.0)
                            .strong()
                            .color(DECK_A_COLOR),
                    );
                    ui.separator();

                    let (audio_status, status_color) = if self.engine.overloaded {
                        ("Motor saturado: verificá los controles".to_owned(), Color32::LIGHT_RED)
                    } else if info.active && info.status_message.is_some() {
                        ("Revisá la salida de audio".to_owned(), Color32::LIGHT_RED)
                    } else if info.active {
                        (
                            format!("{} | {} Hz | {} canales", info.name, info.sample_rate, info.channels),
                            Color32::from_rgb(160, 210, 165),
                        )
                    } else {
                        ("Audio no disponible".to_owned(), Color32::from_rgb(245, 185, 70))
                    };
                    ui.allocate_ui_with_layout(
                        Vec2::new(ui.available_width().min(210.0).max(80.0), 20.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add(egui::Label::new(
                                egui::RichText::new(&audio_status).size(12.0).color(status_color),
                            ).truncate()).on_hover_text(info.status_message.as_deref().unwrap_or(&audio_status));
                        },
                    );

                    ui.separator();
                    if (!info.active || info.status_message.is_some()) && ui
                        .add_enabled(!self.engine.is_recording(), egui::Button::new("Reconectar audio"))
                        .on_hover_text("Reabre la salida y recarga los platos en pausa desde el inicio. Se reinician los efectos y ajustes de cada plato.")
                        .clicked()
                    {
                        self.reconnect_audio();
                    }
                    let split_active = self.routing_mode == OutputRoutingMode::SplitMono;
                    let route_label = if split_active {
                        "Mono dividido"
                    } else {
                        "Estéreo"
                    };
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new(route_label).size(12.5))
                                .min_size(Vec2::new(66.0, 30.0))
                                .fill(if split_active {
                                    Color32::from_rgb(45, 120, 170)
                                } else {
                                    Color32::from_rgb(42, 46, 56)
                                }),
                        )
                        .on_hover_text("Cambiar entre salida estéreo y salida dividida para auriculares")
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
                        ui.label(egui::RichText::new("Mezcla en auriculares").size(11.5));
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

                    let kb_hint = self.shortcuts.label(ShortcutAction::ToggleKeyboard);
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(format!("Teclado [{kb_hint}]")).size(12.5),
                            )
                            .min_size(Vec2::new(98.0, 30.0))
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

                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("? GUÍA")
                                    .size(13.0)
                                    .strong()
                                    .color(Color32::BLACK),
                            )
                            .min_size(Vec2::new(72.0, 30.0))
                            .fill(if self.show_guide_window {
                                Color32::from_rgb(255, 200, 75)
                            } else {
                                CUE_COLOR
                            }),
                        )
                        .on_hover_text("Abrir la guía paso a paso de uso")
                        .clicked()
                    {
                        self.show_guide_window = !self.show_guide_window;
                    }

                    let ext_running = self.external.is_running();
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("Control externo").size(12.0))
                                .min_size(Vec2::new(66.0, 30.0))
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
                            egui::Button::new(egui::RichText::new("MIDI").size(12.0))
                                .min_size(Vec2::new(52.0, 30.0))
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
                            egui::Button::new(egui::RichText::new("AUTOMIX").size(12.0))
                                .min_size(Vec2::new(76.0, 30.0))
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
                            egui::Button::new(egui::RichText::new("Nivel automático").size(12.0))
                                .min_size(Vec2::new(84.0, 30.0))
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

                    if self.engine.recording_finished() {
                        if let Err(err) = self.engine.stop_recording() {
                            self.rec_status_msg = Some(format!("Grabación interrumpida: {err}"));
                        }
                    }
                    let is_rec = self.engine.is_recording();
                    let rec_label = if is_rec {
                        icon_label(ui, '⏹', &format!("Detener {}", format_time(self.engine.recording_elapsed_secs())))
                    } else {
                        icon_label(ui, '🔴', "Grabar")
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(rec_label)
                                    .size(12.5)
                                    .strong()
                                    .color(Color32::WHITE),
                            )
                            .min_size(Vec2::new(56.0, 30.0))
                            .fill(if is_rec {
                                Color32::from_rgb(205, 45, 45)
                            } else {
                                Color32::from_rgb(95, 42, 46)
                            }),
                        )
                        .on_hover_text("Grabar la mezcla en WAV estéreo de 16 bits")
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
                                            "Grabado: {} ({}, {} muestras perdidas)",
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
                                    self.rec_status_msg = Some(format!("No se pudo grabar: {err}"));
                                }
                            }
                        } else if let Some(path) = rfd::FileDialog::new()
                            .set_title("Guardar la grabación")
                            .add_filter("Audio WAV", &["wav"])
                            .set_file_name(format!("NatsuDJ_{}.wav", std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs()))
                            .save_file()
                        {
                            if let Err(err) = self.engine.start_recording(path) {
                                self.rec_status_msg = Some(format!("No se pudo grabar: {err}"));
                            } else {
                                self.rec_status_msg = None;
                            }
                        }
                    }

                    if let Some(msg) = &self.rec_status_msg {
                        ui.label(
                            egui::RichText::new(msg)
                                .size(10.5)
                                .color(if msg.starts_with("Grabado:") {
                                    Color32::from_rgb(160, 220, 175)
                                } else {
                                    Color32::LIGHT_RED
                                }),
                        );
                    }

                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Volumen general").size(11.5).strong());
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

        let wave_height = (ctx.screen_rect().height() * 0.065).clamp(26.0, 48.0);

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
                    wave_height,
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
                    wave_height,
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

        let max_height = (ctx.screen_rect().height() * 0.34).max(132.0);
        egui::TopBottomPanel::bottom("library_panel")
            .resizable(true)
            .default_height(170.0_f32.min(max_height))
            .height_range(100.0..=max_height)
            .frame(egui::Frame::none().fill(PANEL_BG).inner_margin(egui::Margin::same(8.0)))
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.selectable_value(&mut self.show_catalog, true, "Biblioteca");
                    ui.selectable_value(&mut self.show_catalog, false, "Explorar");
                    if !self.show_catalog && ui.button("Subir").clicked() {
                        self.library.go_up();
                        dir_changed = true;
                    }
                    let choose_label = icon_label(ui, '📁', "Elegir carpeta");
                    if ui.button(choose_label).clicked() {
                        let start = self.catalog.root.as_ref()
                            .filter(|root| root.is_dir())
                            .unwrap_or(&self.library.current_dir);
                        if let Some(folder) = rfd::FileDialog::new()
                            .set_title("Elegir carpeta de música")
                            .set_directory(start)
                            .pick_folder()
                        {
                            self.library.set_dir(folder.clone());
                            self.catalog.set_root(folder);
                            self.show_catalog = true;
                            dir_changed = true;
                        }
                    }
                    let refresh_label = icon_label(ui, '↻', "Actualizar");
                    if ui.button(refresh_label).clicked() {
                        if self.show_catalog {
                            self.catalog.refresh();
                        } else {
                            self.library.refresh();
                        }
                    }

                    let search_hint = if self.show_catalog {
                        "Título, artista o archivo…"
                    } else {
                        "Buscar en esta carpeta…"
                    };
                    ui.add(
                        egui::TextEdit::singleline(&mut self.library.search_query)
                            .hint_text(search_hint)
                            .desired_width(152.0),
                    );
                    if !self.library.search_query.is_empty() && ui.small_button("Borrar").clicked() {
                        self.library.search_query.clear();
                    }
                    ui.menu_button("Más opciones", |ui| {
                        if ui
                            .button(format!("Efecto N.º {}", self.selected_pad_slot + 1))
                            .on_hover_text("Elegir en qué botón cargar un efecto desde la biblioteca")
                            .clicked()
                        {
                            self.selected_pad_slot = (self.selected_pad_slot + 1) % NUM_SAMPLER_PADS;
                        }

                        if ui
                            .button("Importar VDJ")
                            .on_hover_text("Importar BPM y marcas desde VirtualDJ, sin modificar su archivo")
                            .clicked()
                        {
                            let chosen = default_vdj_database_path().or_else(|| {
                                rfd::FileDialog::new()
                                    .add_filter("Base de VirtualDJ", &["xml"])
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
                                                        Some(format!("Error al importar de VirtualDJ: {err}"));
                                                }
                                            }
                                        }
                                    }
                                    Err(err) => {
                                        self.vdj_import_status = Some(format!("Error al importar de VirtualDJ: {err}"));
                                    }
                                }
                            }
                        }
                    });
                });

                if let Some(status) = &self.vdj_import_status {
                    ui.label(
                        egui::RichText::new(status)
                            .size(11.0)
                            .color(Color32::from_rgb(130, 220, 155)),
                    );
                }

                let path = if self.show_catalog {
                    self.catalog.root.as_deref()
                } else {
                    Some(self.library.current_dir.as_path())
                };
                if let Some(path) = path {
                    let path = path.to_string_lossy();
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(path.as_ref())
                                .size(11.5)
                                .color(Color32::from_rgb(160, 168, 184)),
                        ).truncate(),
                    ).on_hover_text(path.as_ref());
                }

                if self.show_catalog {
                    if self.catalog.root.is_none() {
                        ui.label("Elegí la carpeta donde guardás tu música. También se incluyen las subcarpetas.");
                    } else if self.catalog.is_scanning() {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label("Buscando canciones…");
                        });
                    } else if let Some(err) = &self.catalog.error {
                        ui.colored_label(DECK_B_COLOR, err);
                    } else {
                        let count = self.catalog.matching(&self.library.search_query).len();
                        let total = self.catalog.tracks.len();
                        let skipped = self.catalog.unreadable;
                        let status = if total == 0 {
                            "No hay audio compatible en esta carpeta.".to_owned()
                        } else if count == 0 {
                            format!("Sin resultados · {total} temas en la biblioteca")
                        } else {
                            format!("{count} de {total} temas")
                        };
                        ui.label(if skipped > 0 {
                            format!("{status} · {skipped} elementos no se pudieron leer")
                        } else {
                            status
                        });
                    }
                } else if let Some(err) = &self.library.last_error {
                    ui.label(egui::RichText::new(err).color(DECK_B_COLOR).size(11.5));
                }
                if let Some(cfg_err) = &self.last_config_error {
                    ui.label(egui::RichText::new("No se pudieron guardar los ajustes").color(CUE_COLOR).size(11.0))
                        .on_hover_text(cfg_err);
                }

                ui.separator();

                let folder_entries = if self.show_catalog {
                    Vec::new()
                } else {
                    self.library.filtered_entries()
                };
                let count = if self.show_catalog { self.catalog.results().len() } else { folder_entries.len() };
                // Render only visible rows even when the indexed folder has thousands of songs.
                egui::ScrollArea::vertical()
                    .id_salt(if self.show_catalog { "catalog" } else { "browse" })
                    .auto_shrink([false, false])
                    .show_rows(ui, 26.0, count, |ui, rows| {
                        for idx in rows {
                            let (path, name, is_dir) = if self.show_catalog {
                                let track = &self.catalog.tracks[self.catalog.results()[idx]];
                                (&track.path, track.label.as_str(), false)
                            } else {
                                let entry = folder_entries[idx];
                                (&entry.path, entry.name.as_str(), entry.is_dir)
                            };
                            ui.horizontal(|ui| {
                                if is_dir {
                                    if ui
                                        .add(egui::Button::new(icon_label(ui, '📁', name)).min_size(Vec2::new(0.0, 26.0)).truncate())
                                        .on_hover_text(name)
                                        .clicked()
                                    {
                                        nav_dir = Some(path.clone());
                                    }
                                } else {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("Cargar A")
                                                    .size(13.0)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(DECK_A_COLOR.gamma_multiply(0.75))
                                            .min_size(Vec2::new(30.0, 26.0)),
                                        )
                                        .clicked()
                                    {
                                        load_req =
                                            Some((LoadTarget::Deck(DeckId::A), path.clone()));
                                    }

                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("Cargar B")
                                                    .size(13.0)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(DECK_B_COLOR.gamma_multiply(0.75))
                                            .min_size(Vec2::new(30.0, 26.0)),
                                        )
                                        .clicked()
                                    {
                                        load_req =
                                            Some((LoadTarget::Deck(DeckId::B), path.clone()));
                                    }

                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("+ Efecto")
                                                    .size(12.0)
                                                    .strong()
                                                    .color(Color32::BLACK),
                                            )
                                            .fill(CUE_COLOR.gamma_multiply(0.85))
                                            .min_size(Vec2::new(34.0, 26.0)),
                                        )
                                        .on_hover_text("Cargar este sonido como efecto")
                                        .clicked()
                                    {
                                        load_req = Some((
                                            LoadTarget::SamplerPad(self.selected_pad_slot),
                                            path.clone(),
                                        ));
                                    }

                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("+ Cola")
                                                    .size(12.0)
                                                    .strong()
                                                    .color(Color32::WHITE),
                                            )
                                            .fill(Color32::from_rgb(80, 95, 130))
                                            .min_size(Vec2::new(34.0, 26.0)),
                                        )
                                        .on_hover_text("Agregar este tema a la cola de Automix")
                                        .clicked()
                                    {
                                        self.automix.enqueue(path.clone());
                                    }

                                    if self.library.is_played(path) {
                                        ui.label(
                                            egui::RichText::new("✓")
                                                .size(14.0)
                                                .strong()
                                                .color(Color32::from_rgb(75, 220, 110)),
                                        );
                                    } else {
                                        ui.add_space(16.0);
                                    }

                                    ui.add(egui::Label::new(egui::RichText::new(name).size(13.0)).truncate())
                                        .on_hover_text(path.to_string_lossy());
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
            .frame(egui::Frame::none().fill(Color32::from_rgb(22, 25, 33)).inner_margin(egui::Margin::symmetric(8.0, 6.0)))
            .show(ctx, |ui| {
                egui::ScrollArea::horizontal().auto_shrink([false, true]).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("EFECTOS DE SONIDO")
                            .strong()
                            .size(12.5)
                            .color(CUE_COLOR),
                    );

                    for slot in 0..NUM_SAMPLER_PADS {
                        let key_lbl = ShortcutAction::pad(slot)
                            .map(|a| self.shortcuts.label(a))
                            .unwrap_or("?");
                        let label = format!(
                            "{}: {} [{}]",
                            slot + 1,
                            self.sampler_labels[slot],
                            key_lbl
                        );
                        let btn = egui::Button::new(egui::RichText::new(label).size(12.0))
                            .min_size(Vec2::new(92.0, 32.0))
                            .fill(Color32::from_rgb(44, 49, 62));
                        let resp = ui
                            .add(btn)
                            .on_hover_text("Clic: reproducir el efecto. Botón + o clic derecho: elegir un audio.");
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
                                egui::Button::new(egui::RichText::new("+").size(13.0).strong())
                                    .min_size(Vec2::new(26.0, 32.0))
                                    .fill(Color32::from_rgb(56, 64, 82)),
                            )
                            .on_hover_text("Elegir un audio para este efecto")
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
                            egui::Button::new(egui::RichText::new("Detener").size(12.5).strong())
                                .fill(Color32::from_rgb(175, 55, 55))
                                .min_size(Vec2::new(56.0, 32.0)),
                        )
                        .clicked()
                    {
                        let _ = self.engine.send(AudioCommand::SamplerStopAll);
                    }

                    ui.horizontal(|ui| {
                        ui.label(egui::RichText::new("Vol.").size(10.0));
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
                    });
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
                let layout = BoothLayout::for_width(ui.available_width());
                egui::ScrollArea::vertical()
                    .id_salt("booth_scroll")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let width = ui.available_width();
                        let gap = ui.spacing().item_spacing.x;
                        let panel = |ui: &mut egui::Ui, width: f32, content: &mut dyn FnMut(&mut egui::Ui)| {
                            ui.allocate_ui_with_layout(
                                Vec2::new(width.max(0.0), 0.0),
                                egui::Layout::top_down(egui::Align::Min),
                                |ui| {
                                    ui.set_width(width.max(0.0));
                                    content(ui);
                                },
                            );
                        };

                        match layout {
                            BoothLayout::Wide => {
                                let mixer_width = (width * 0.30).clamp(290.0, 380.0);
                                let deck_width = (width - mixer_width - 2.0 * gap) / 2.0;
                                ui.horizontal_top(|ui| {
                                    panel(ui, deck_width, &mut |ui| self.render_deck_panel(ui, DeckId::A));
                                    panel(ui, mixer_width, &mut |ui| self.render_mixer_panel(ui));
                                    panel(ui, deck_width, &mut |ui| self.render_deck_panel(ui, DeckId::B));
                                });
                            }
                            BoothLayout::TwoDecks => {
                                let deck_width = (width - gap) / 2.0;
                                ui.horizontal_top(|ui| {
                                    panel(ui, deck_width, &mut |ui| self.render_deck_panel(ui, DeckId::A));
                                    panel(ui, deck_width, &mut |ui| self.render_deck_panel(ui, DeckId::B));
                                });
                                self.render_mixer_panel(ui);
                            }
                            BoothLayout::Stacked => {
                                self.render_deck_panel(ui, DeckId::A);
                                self.render_deck_panel(ui, DeckId::B);
                                self.render_mixer_panel(ui);
                            }
                        }
                    });
            });
    }

    fn render_deck_panel(&mut self, ui: &mut egui::Ui, deck: DeckId) {
        let color = match deck {
            DeckId::A => DECK_A_COLOR,
            DeckId::B => DECK_B_COLOR,
        };
        let label = match deck {
            DeckId::A => "PLATO A",
            DeckId::B => "PLATO B",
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
                    let load_label = icon_label(ui, '📁', "Cargar tema");
                    if ui.button(load_label).clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .set_title("Elegir canción")
                            .add_filter("Audio", &["mp3", "wav", "flac", "ogg", "aac", "m4a"])
                            .set_directory(&self.library.current_dir)
                            .pick_file()
                        {
                            picked_file = Some(path);
                        }
                    }

                    if state.loading {
                        ui.label(
                            egui::RichText::new("Cargando…")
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
                            egui::RichText::new("ARCHIVO LARGO")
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
                            egui::RichText::new("Sin canción")
                                .size(12.0)
                                .color(Color32::GRAY),
                        );
                    }
                });

                if let Some(err) = &state.error {
                    ui.label(egui::RichText::new(err.as_str()).color(DECK_B_COLOR).size(11.0))
                        .on_hover_text(err);
                }

                // Time, live BPM & Pitch readout
                let live_bpm = state
                    .track
                    .as_ref()
                    .and_then(|t| t.bpm)
                    .map(|b| b * (1.0 + state.pitch_pct / 100.0));

                ui.horizontal_wrapped(|ui| {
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

                    ui.horizontal(|ui| {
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
                ui.horizontal_wrapped(|ui| {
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
                        ui.set_max_width((ui.available_width() - 52.0).max(180.0));
                        ui.horizontal_wrapped(|ui| {
                            let play_text = if is_active {
                                icon_label(ui, '⏸', "Pausar")
                            } else {
                                icon_label(ui, '▶', "Reproducir")
                            };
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
                                            .size(15.0)
                                            .color(Color32::WHITE),
                                    )
                                    .fill(play_fill)
                                    .min_size(Vec2::new(82.0, 38.0)),
                                )
                                .clicked()
                            {
                                let _ = self.engine.send(AudioCommand::TogglePlay(deck));
                            }

                            let cue_resp = ui.add(
                                egui::Button::new(
                                    egui::RichText::new("Volver")
                                        .strong()
                                        .size(15.0)
                                        .color(Color32::BLACK),
                                )
                                .fill(CUE_COLOR)
                                .min_size(Vec2::new(68.0, 38.0))
                                .sense(Sense::click_and_drag()),
                            ).on_hover_text("Mantené pulsado para escuchar desde la marca de inicio");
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
                                    egui::Button::new(
                                        egui::RichText::new("Marcar inicio").size(12.5).strong(),
                                    )
                                    .min_size(Vec2::new(76.0, 38.0)),
                                )
                                .clicked()
                            {
                                let _ = self.engine.send(AudioCommand::SetCueHere(deck));
                                persist_cue = true;
                            }
                        });

                        ui.add_space(5.0);

                        ui.horizontal_wrapped(|ui| {
                            let neg_resp = ui.add(
                                egui::Button::new(egui::RichText::new("Ralentizar").size(12.0))
                                    .min_size(Vec2::new(60.0, 30.0))
                                    .sense(Sense::click_and_drag()),
                            );
                            let pos_resp = ui.add(
                                egui::Button::new(egui::RichText::new("Acelerar").size(12.0))
                                    .min_size(Vec2::new(60.0, 30.0))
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
                                    egui::Button::new(egui::RichText::new("0%").size(12.0))
                                        .min_size(Vec2::new(38.0, 30.0)),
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
                                        egui::RichText::new(state.pitch_range.label()).size(11.5),
                                    )
                                    .min_size(Vec2::new(48.0, 30.0)),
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
                                        egui::RichText::new("Fijar tono").size(12.0).strong(),
                                    )
                                    .fill(if state.keylock {
                                        Color32::from_rgb(45, 145, 185)
                                    } else {
                                        Color32::from_rgb(42, 46, 56)
                                    })
                                    .min_size(Vec2::new(38.0, 30.0)),
                                )
                                .on_hover_text("Mantiene el tono de la voz al cambiar la velocidad")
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
                                        egui::RichText::new("Igualar BPM").size(12.0).strong(),
                                    )
                                    .fill(Color32::from_rgb(52, 62, 82))
                                    .min_size(Vec2::new(50.0, 30.0)),
                                )
                                .on_hover_text("Iguala la velocidad con el BPM del otro plato")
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

                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new("VELOCIDAD").size(10.0));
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
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("MARCAS").size(10.0).color(Color32::GRAY));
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
                                        .size(12.5)
                                        .strong()
                                        .color(text_color),
                                )
                                .fill(fill)
                                .min_size(Vec2::new(32.0, 28.0)),
                            )
                            .on_hover_text("Clic: marcar o saltar a la marca. Clic derecho: borrar.");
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
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("BUCLE").size(11.0).color(Color32::GRAY));
                    for (lbl, beats) in [("1", 1.0f32), ("2", 2.0), ("4", 4.0), ("8", 8.0)] {
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new(lbl).size(12.0))
                                    .min_size(Vec2::new(32.0, 28.0)),
                            )
                            .clicked()
                        {
                            let _ = self.engine.send(AudioCommand::SetAutoLoop { deck, beats });
                        }
                    }
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("/2").size(12.0))
                                .min_size(Vec2::new(32.0, 28.0)),
                        )
                        .clicked()
                    {
                        let _ = self.engine.send(AudioCommand::LoopHalve(deck));
                    }
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("x2").size(12.0))
                                .min_size(Vec2::new(32.0, 28.0)),
                        )
                        .clicked()
                    {
                        let _ = self.engine.send(AudioCommand::LoopDouble(deck));
                    }
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new("Salir").size(11.5).strong())
                                .fill(if loop_st.active {
                                    Color32::from_rgb(55, 175, 95)
                                } else {
                                    Color32::from_rgb(38, 42, 52)
                                })
                                .min_size(Vec2::new(48.0, 28.0)),
                        )
                        .clicked()
                    {
                        let _ = self.engine.send(AudioCommand::ExitLoop(deck));
                    }
                });

                ui.add_space(4.0);

                // BPM-synced Deck FX + momentary Vinyl Brake
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("Efectos").size(11.0).color(Color32::GRAY));
                    let mut fx_changed = false;
                    for (lbl, kind) in [
                        ("Sin efecto", FxKind::Off),
                        ("Eco", FxKind::Echo),
                        ("Flanger", FxKind::Flanger),
                        ("Reverberación", FxKind::Reverb),
                    ] {
                        let active = state.fx_kind == kind;
                        if ui
                            .add(
                                egui::Button::new(egui::RichText::new(lbl).size(11.5).strong())
                                    .fill(if active && kind != FxKind::Off {
                                        color.gamma_multiply(0.85)
                                    } else {
                                        Color32::from_rgb(38, 42, 52)
                                    })
                                    .min_size(Vec2::new(44.0, 28.0)),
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
                        egui::Button::new(egui::RichText::new("Frenar").size(11.5).strong())
                            .fill(if state.brake_held {
                                Color32::from_rgb(205, 70, 55)
                            } else {
                                Color32::from_rgb(48, 42, 46)
                            })
                            .min_size(Vec2::new(56.0, 28.0))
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
                        "IA activa"
                    } else {
                        "Separar pistas"
                    };
                    let stems_resp = ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new(stems_label).size(11.5).strong(),
                            )
                            .fill(if state.ai_stems_active {
                                Color32::from_rgb(135, 70, 200)
                            } else {
                                Color32::from_rgb(48, 44, 62)
                            })
                            .min_size(Vec2::new(58.0, 28.0)),
                        )
                        .on_hover_text(
                            "Clic: separar voz y base con IA. Clic derecho: elegir archivos separados.",
                        );
                    if stems_resp.clicked() && !state.stems_loading && !state.loading {
                        if let Some(track) = &state.track {
                            state.stems_loading = true;
                            state.stems_error = None;
                            if !self.stem_worker.request_auto(deck, track.path.clone(), track.bpm, state.generation) {
                                state.stems_loading = false;
                                state.stems_error = Some("Separador ocupado o no disponible".into());
                            }
                        }
                    } else if stems_resp.secondary_clicked() && !state.stems_loading && !state.loading {
                        if let Some(track) = &state.track {
                            if let Some(v_path) = rfd::FileDialog::new()
                                .set_title("Seleccionar archivo de voz")
                                .add_filter("Audio", &["wav", "mp3", "flac", "ogg"])
                                .set_directory(&self.library.current_dir)
                                .pick_file()
                            {
                                if let Some(i_path) = rfd::FileDialog::new()
                                    .set_title("Seleccionar archivo de la base instrumental")
                                    .add_filter("Audio", &["wav", "mp3", "flac", "ogg"])
                                    .set_directory(&self.library.current_dir)
                                    .pick_file()
                                {
                                    state.stems_loading = true;
                                    state.stems_error = None;
                                    if !self.stem_worker.request_manual_pair(
                                        deck,
                                        v_path,
                                        i_path,
                                        track.path.clone(),
                                        track.bpm,
                                        state.generation,
                                    ) {
                                        state.stems_loading = false;
                                        state.stems_error = Some("Separador ocupado o no disponible".into());
                                    }
                                }
                            }
                        }
                    }
                });

                if let Some(stem_err) = &state.stems_error {
                    ui.label(egui::RichText::new("No se pudo separar la voz y la base").color(CUE_COLOR).size(10.0))
                        .on_hover_text(stem_err);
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
                        egui::Button::new(egui::RichText::new("Escuchar").size(11.5).strong())
                            .fill(if state.pfl {
                                color
                            } else {
                                Color32::from_rgb(40, 44, 54)
                            })
                            .min_size(Vec2::new(40.0, 24.0)),
                    )
                    .on_hover_text("Preescuchar este plato por los auriculares en modo mono dividido")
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
            changed_eq |= eq_band_row(ui, "Agudos", &mut state.eq_high, &mut state.kill_high);
            changed_eq |= eq_band_row(ui, "Medios", &mut state.eq_mid, &mut state.kill_mid);
            changed_eq |= eq_band_row(ui, "Graves", &mut state.eq_low, &mut state.kill_low);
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
                ui.label(egui::RichText::new("Filtro").size(9.5));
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
                ui.label(egui::RichText::new("Voz").size(9.5));
                let r = ui.add(egui::Slider::new(&mut state.vocal, 0.0..=1.5).show_value(false));
                if r.double_clicked() {
                    state.vocal = 1.0;
                    changed_iso = true;
                } else if r.changed() {
                    changed_iso = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Base").size(9.5));
                let r = ui.add(egui::Slider::new(&mut state.inst, 0.0..=1.5).show_value(false));
                if r.double_clicked() {
                    state.inst = 1.0;
                    changed_iso = true;
                } else if r.changed() {
                    changed_iso = true;
                }
            });
            ui.horizontal_wrapped(|ui| {
                let acap_active = state.vocal > 0.8 && state.inst < 0.15;
                let inst_active = state.inst > 0.8 && state.vocal < 0.15;
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("Solo voz").size(10.5).strong())
                            .fill(if acap_active {
                                Color32::from_rgb(45, 130, 185)
                            } else {
                                Color32::from_rgb(40, 44, 54)
                            })
                            .min_size(Vec2::new(44.0, 24.0)),
                    )
                    .clicked()
                {
                    state.vocal = 1.0;
                    state.inst = 0.0;
                    changed_iso = true;
                }
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("Solo base").size(10.5).strong())
                            .fill(if inst_active {
                                Color32::from_rgb(175, 115, 45)
                            } else {
                                Color32::from_rgb(40, 44, 54)
                            })
                            .min_size(Vec2::new(44.0, 24.0)),
                    )
                    .clicked()
                {
                    state.vocal = 0.0;
                    state.inst = 1.0;
                    changed_iso = true;
                }
                if ui
                    .add(
                        egui::Button::new(egui::RichText::new("Normal").size(10.5).strong())
                            .min_size(Vec2::new(42.0, 24.0)),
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
                ui.spacing_mut().slider_width = ((ui.available_width() - 16.0) * 0.5 - 70.0).clamp(48.0, 100.0);
                ui.label(egui::RichText::new("MEZCLADOR").strong().size(12.5));
                ui.add_space(2.0);

                ui.columns(2, |cols| {
                    Self::render_channel_strip(
                        &mut cols[0],
                        &mut self.engine,
                        DeckId::A,
                        &mut self.deck_a,
                        DECK_A_COLOR,
                        "Ecualizador A",
                    );
                    Self::render_channel_strip(
                        &mut cols[1],
                        &mut self.engine,
                        DeckId::B,
                        &mut self.deck_b,
                        DECK_B_COLOR,
                        "Ecualizador B",
                    );
                });

                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);

                // Channel Gain Faders + Segmented VU Meters
                ui.horizontal(|ui| {
                    ui.add_space(8.0);
                    ui.vertical(|ui| {
                        ui.label(egui::RichText::new("Vol. A").size(10.0));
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
                        ui.label(egui::RichText::new("Vol. B").size(10.0));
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
                ui.horizontal_wrapped(|ui| {
                    ui.label(egui::RichText::new("MEZCLA A / B").size(10.0))
                        .on_hover_text("Izquierda: plato A. Centro: ambos. Derecha: plato B.");
                    let curve_lbl = match self.crossfader_curve {
                        CrossfaderCurve::ConstantPower => "Potencia",
                        CrossfaderCurve::Smooth => "Suave",
                        CrossfaderCurve::Cut => "Corte",
                    };
                    if ui
                        .add(
                            egui::Button::new(egui::RichText::new(curve_lbl).size(11.5).strong())
                                .min_size(Vec2::new(64.0, 24.0)),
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

    fn render_shortcut_row(
        ui: &mut egui::Ui,
        shortcuts: &ShortcutMap,
        listening: &mut Option<ShortcutAction>,
        action: ShortcutAction,
        btn_label: &str,
        accent: Color32,
    ) -> bool {
        let is_listening = *listening == Some(action);
        let mut triggered = false;
        ui.horizontal(|ui| {
            let key_text = if is_listening {
                "Presioná una tecla...".to_string()
            } else {
                format!("[ {} ]", shortcuts.label(action))
            };
            let key_fill = if is_listening {
                Color32::from_rgb(215, 130, 30)
            } else {
                Color32::from_rgb(56, 62, 78)
            };
            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(key_text)
                            .size(13.0)
                            .strong()
                            .color(Color32::WHITE),
                    )
                    .fill(key_fill)
                    .min_size(Vec2::new(72.0, 30.0)),
                )
                .on_hover_text("Hacé clic aquí para cambiar esta tecla")
                .clicked()
            {
                *listening = if is_listening { None } else { Some(action) };
            }

            if ui
                .add(
                    egui::Button::new(
                        egui::RichText::new(btn_label)
                            .size(13.0)
                            .color(Color32::WHITE),
                    )
                    .fill(accent)
                    .min_size(Vec2::new(150.0, 30.0)),
                )
                .clicked()
            {
                triggered = true;
            }
        });
        triggered
    }

    fn render_floating_shortcuts(&mut self, ctx: &egui::Context) {
        if !self.show_shortcuts_window {
            self.listening_shortcut = None;
            return;
        }
        let mut open = self.show_shortcuts_window;
        let mut reset_defaults = false;

        egui::Window::new("Teclado Rápido (Clic en la tecla para cambiarla)")
            .open(&mut open)
            .collapsible(true)
            .resizable(true)
            .default_width(620.0)
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new(
                        "Para cambiar una tecla: hacé clic en su recuadro (por ejemplo [ F1 ]) y después presioná la nueva tecla en tu teclado.",
                    )
                    .size(13.5)
                    .color(Color32::from_rgb(220, 228, 240)),
                );
                ui.label(
                    egui::RichText::new(
                        "Hacé clic en el nombre de la función para probarla con el mouse. Los cambios se guardan solos.",
                    )
                    .size(12.0)
                    .color(Color32::LIGHT_GRAY),
                );

                if let Some(target) = self.listening_shortcut {
                    ui.add_space(6.0);
                    egui::Frame::none()
                        .fill(Color32::from_rgb(130, 80, 20))
                        .rounding(6.0)
                        .inner_margin(egui::Margin::same(8.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "Esperando tecla nueva para: {}  (Esc para cancelar)",
                                        target.display_name()
                                    ))
                                    .size(13.5)
                                    .strong()
                                    .color(Color32::WHITE),
                                );
                                if ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new("Cancelar").size(12.5).strong(),
                                        )
                                        .min_size(Vec2::new(80.0, 28.0)),
                                    )
                                    .clicked()
                                {
                                    self.listening_shortcut = None;
                                }
                            });
                        });
                }

                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .max_height(460.0)
                    .show(ui, |ui| {
                        ui.columns(2, |cols| {
                            cols[0].vertical(|ui| {
                                ui.label(
                                    egui::RichText::new("PLATO A (izquierda)")
                                        .size(14.5)
                                        .strong()
                                        .color(DECK_A_COLOR),
                                );
                                ui.add_space(4.0);
                                let accent_a = DECK_A_COLOR.gamma_multiply(0.45);
                                if Self::render_shortcut_row(
                                    ui,
                                    &self.shortcuts,
                                    &mut self.listening_shortcut,
                                    ShortcutAction::PlayA,
                                    "Reproducir / Pausar A",
                                    accent_a,
                                ) {
                                    let _ = self.engine.send(AudioCommand::TogglePlay(DeckId::A));
                                }
                                if Self::render_shortcut_row(
                                    ui,
                                    &self.shortcuts,
                                    &mut self.listening_shortcut,
                                    ShortcutAction::CueA,
                                    "Volver a la marca A",
                                    accent_a,
                                ) {
                                    let _ = self.engine.send(AudioCommand::CuePress(DeckId::A));
                                    let _ = self.engine.send(AudioCommand::CueRelease(DeckId::A));
                                }
                                if Self::render_shortcut_row(
                                    ui,
                                    &self.shortcuts,
                                    &mut self.listening_shortcut,
                                    ShortcutAction::SetCueA,
                                    "Marcar inicio A",
                                    accent_a,
                                ) {
                                    let _ = self.engine.send(AudioCommand::SetCueHere(DeckId::A));
                                }
                                if Self::render_shortcut_row(
                                    ui,
                                    &self.shortcuts,
                                    &mut self.listening_shortcut,
                                    ShortcutAction::Loop4A,
                                    "Repetir 4 tiempos A",
                                    accent_a,
                                ) {
                                    let _ = self.engine.send(AudioCommand::SetAutoLoop {
                                        deck: DeckId::A,
                                        beats: 4.0,
                                    });
                                }
                                for slot in 0..4 {
                                    if let Some(act) = ShortcutAction::hot_cue(DeckId::A, slot) {
                                        if Self::render_shortcut_row(
                                            ui,
                                            &self.shortcuts,
                                            &mut self.listening_shortcut,
                                            act,
                                            &format!("Punto rápido {} (A)", slot + 1),
                                            Color32::from_rgb(44, 52, 68),
                                        ) {
                                            let _ = self.engine.send(AudioCommand::HotCueTrigger {
                                                deck: DeckId::A,
                                                slot,
                                            });
                                        }
                                    }
                                }
                            });

                            cols[1].vertical(|ui| {
                                ui.label(
                                    egui::RichText::new("PLATO B (derecha)")
                                        .size(14.5)
                                        .strong()
                                        .color(DECK_B_COLOR),
                                );
                                ui.add_space(4.0);
                                let accent_b = DECK_B_COLOR.gamma_multiply(0.45);
                                if Self::render_shortcut_row(
                                    ui,
                                    &self.shortcuts,
                                    &mut self.listening_shortcut,
                                    ShortcutAction::PlayB,
                                    "Reproducir / Pausar B",
                                    accent_b,
                                ) {
                                    let _ = self.engine.send(AudioCommand::TogglePlay(DeckId::B));
                                }
                                if Self::render_shortcut_row(
                                    ui,
                                    &self.shortcuts,
                                    &mut self.listening_shortcut,
                                    ShortcutAction::CueB,
                                    "Volver a la marca B",
                                    accent_b,
                                ) {
                                    let _ = self.engine.send(AudioCommand::CuePress(DeckId::B));
                                    let _ = self.engine.send(AudioCommand::CueRelease(DeckId::B));
                                }
                                if Self::render_shortcut_row(
                                    ui,
                                    &self.shortcuts,
                                    &mut self.listening_shortcut,
                                    ShortcutAction::SetCueB,
                                    "Marcar inicio B",
                                    accent_b,
                                ) {
                                    let _ = self.engine.send(AudioCommand::SetCueHere(DeckId::B));
                                }
                                if Self::render_shortcut_row(
                                    ui,
                                    &self.shortcuts,
                                    &mut self.listening_shortcut,
                                    ShortcutAction::Loop4B,
                                    "Repetir 4 tiempos B",
                                    accent_b,
                                ) {
                                    let _ = self.engine.send(AudioCommand::SetAutoLoop {
                                        deck: DeckId::B,
                                        beats: 4.0,
                                    });
                                }
                                for slot in 0..4 {
                                    if let Some(act) = ShortcutAction::hot_cue(DeckId::B, slot) {
                                        if Self::render_shortcut_row(
                                            ui,
                                            &self.shortcuts,
                                            &mut self.listening_shortcut,
                                            act,
                                            &format!("Punto rápido {} (B)", slot + 1),
                                            Color32::from_rgb(44, 52, 68),
                                        ) {
                                            let _ = self.engine.send(AudioCommand::HotCueTrigger {
                                                deck: DeckId::B,
                                                slot,
                                            });
                                        }
                                    }
                                }
                            });
                        });

                        ui.add_space(8.0);
                        ui.separator();
                        ui.label(
                            egui::RichText::new("EFECTOS DE SONIDO")
                                .size(14.0)
                                .strong()
                                .color(CUE_COLOR),
                        );
                        ui.add_space(4.0);
                        ui.columns(2, |cols| {
                            for slot in 0..NUM_SAMPLER_PADS {
                                let col_idx = if slot < 4 { 0 } else { 1 };
                                if let Some(act) = ShortcutAction::pad(slot) {
                                    let lbl = format!("Efecto {}: {}", slot + 1, self.sampler_labels[slot]);
                                    if Self::render_shortcut_row(
                                        &mut cols[col_idx],
                                        &self.shortcuts,
                                        &mut self.listening_shortcut,
                                        act,
                                        &lbl,
                                        Color32::from_rgb(56, 52, 42),
                                    ) {
                                        let _ = self.engine.send(AudioCommand::SamplerTrigger(slot));
                                    }
                                }
                            }
                        });

                        ui.add_space(6.0);
                        ui.separator();
                        ui.label(
                            egui::RichText::new("MEZCLADOR Y VENTANA")
                                .size(14.0)
                                .strong()
                                .color(Color32::from_rgb(150, 210, 255)),
                        );
                        ui.add_space(4.0);
                        ui.columns(2, |cols| {
                            if Self::render_shortcut_row(
                                &mut cols[0],
                                &self.shortcuts,
                                &mut self.listening_shortcut,
                                ShortcutAction::StopPads,
                                "Detener efectos",
                                Color32::from_rgb(135, 45, 45),
                            ) {
                                let _ = self.engine.send(AudioCommand::SamplerStopAll);
                            }
                            if Self::render_shortcut_row(
                                &mut cols[0],
                                &self.shortcuts,
                                &mut self.listening_shortcut,
                                ShortcutAction::XfLeft,
                                "Mezcla a la izquierda",
                                Color32::from_rgb(44, 52, 68),
                            ) {
                                self.crossfader = (self.crossfader - 0.2).clamp(-1.0, 1.0);
                                let _ = self.engine.send(AudioCommand::SetCrossfader(self.crossfader));
                            }
                            if Self::render_shortcut_row(
                                &mut cols[1],
                                &self.shortcuts,
                                &mut self.listening_shortcut,
                                ShortcutAction::XfCenter,
                                "Mezcla al centro",
                                Color32::from_rgb(44, 52, 68),
                            ) {
                                self.crossfader = 0.0;
                                let _ = self.engine.send(AudioCommand::SetCrossfader(0.0));
                            }
                            if Self::render_shortcut_row(
                                &mut cols[1],
                                &self.shortcuts,
                                &mut self.listening_shortcut,
                                ShortcutAction::XfRight,
                                "Mezcla a la derecha",
                                Color32::from_rgb(44, 52, 68),
                            ) {
                                self.crossfader = (self.crossfader + 0.2).clamp(-1.0, 1.0);
                                let _ = self.engine.send(AudioCommand::SetCrossfader(self.crossfader));
                            }
                        });
                    });

                ui.add_space(6.0);
                ui.separator();
                ui.horizontal(|ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                egui::RichText::new("Restaurar teclas por defecto")
                                    .size(13.0)
                                    .strong(),
                            )
                            .min_size(Vec2::new(210.0, 32.0)),
                        )
                        .clicked()
                    {
                        reset_defaults = true;
                    }
                    ui.label(
                        egui::RichText::new("Shift + ←/→ hace corte rápido al otro plato.")
                            .size(12.0)
                            .color(Color32::GRAY),
                    );
                });
            });

        if reset_defaults {
            self.shortcuts.reset_defaults();
            self.listening_shortcut = None;
            self.save_config();
        }
        self.show_shortcuts_window = open;
    }

    fn render_guide_window(&mut self, ctx: &egui::Context) {
        if !self.show_guide_window {
            return;
        }
        let mut open = self.show_guide_window;
        egui::Window::new("Guía de uso de NatsuDJ")
            .open(&mut open)
            .collapsible(true)
            .resizable(true)
            .default_width(680.0)
            .default_height(560.0)
            .show(ctx, |ui| {
                ui.label(
                    egui::RichText::new("Manual paso a paso para mezclar sin complicaciones")
                        .size(16.5)
                        .strong()
                        .color(CUE_COLOR),
                );
                ui.add_space(6.0);

                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        let section_title = |ui: &mut egui::Ui, title: &str, color: Color32| {
                            ui.add_space(10.0);
                            ui.label(egui::RichText::new(title).size(15.5).strong().color(color));
                            ui.separator();
                        };
                        let bullet = |ui: &mut egui::Ui, text: &str| {
                            ui.label(
                                egui::RichText::new(format!("• {text}"))
                                    .size(14.0)
                                    .color(Color32::from_rgb(232, 236, 244)),
                            );
                            ui.add_space(3.0);
                        };

                        section_title(ui, "1. Cómo cargar y reproducir una canción", DECK_A_COLOR);
                        bullet(
                            ui,
                            "Abajo, hacé clic en «Elegir carpeta». «Biblioteca» incluye subcarpetas y busca por título, artista o archivo. «Explorar» muestra una carpeta a la vez.",
                        );
                        bullet(
                            ui,
                            "Al lado de cada canción, tocá «Cargar A» (plato izquierdo) o «Cargar B» (derecho). También podés arrastrar un archivo a la ventana y elegir un plato.",
                        );
                        bullet(
                            ui,
                            "Tocá «Reproducir» para que suene el tema y «Pausar» para hacer una pausa.",
                        );

                        section_title(ui, "2. Pasar de una canción a otra (Mezclar)", Color32::from_rgb(100, 220, 145));
                        bullet(
                            ui,
                            "En el mezclador, mové «MEZCLA A / B»: a la izquierda suena el plato A, en el medio suenan ambos y a la derecha suena el plato B.",
                        );
                        bullet(
                            ui,
                            "Usá «Vol. A» y «Vol. B» para cada plato, y «Volumen general» arriba para toda la salida.",
                        );
                        bullet(
                            ui,
                            "Si dejás encendido «Nivel automático» (arriba), el programa nivela solo el volumen entre temas grabados fuerte y despacio.",
                        );
                        bullet(
                            ui,
                            "Doble clic en cualquier deslizador o perilla lo vuelve al centro automáticamente.",
                        );

                        section_title(ui, "3. Igualar velocidad y cuidar la voz (Igualar BPM y Fijar tono)", DECK_B_COLOR);
                        bullet(
                            ui,
                            "«Igualar BPM» ajusta la velocidad para que ambos platos tengan el mismo ritmo. No alinea por sí solo los golpes.",
                        );
                        bullet(
                            ui,
                            "«Fijar tono» mantiene el tono natural de la voz aunque aceleres o frenes una canción.",
                        );

                        section_title(ui, "4. Ecualizador, Voz e Instrumental (Enganchados)", Color32::from_rgb(190, 140, 255));
                        bullet(
                            ui,
                            "En el mezclador podés ajustar agudos, medios y graves para cada plato. «Cortar» silencia esa banda de golpe.",
                        );
                        bullet(
                            ui,
                            "Más abajo, usá «Voz» y «Base» o los botones «Solo voz», «Solo base» y «Normal».",
                        );
                        bullet(
                            ui,
                            "«Separar pistas» busca o genera las pistas separadas con IA (Demucs). Con clic derecho podés elegir tus propios archivos de voz y base.",
                        );

                        section_title(ui, "5. Marcar puntos y repetir partes (marcas y bucles)", CUE_COLOR);
                        bullet(
                            ui,
                            "«Marcar inicio» guarda un punto. Mantené apretado «Volver» para escuchar desde ese punto.",
                        );
                        bullet(
                            ui,
                            "MARCAS (1 al 8): clic izquierdo guarda un punto o salta a él; clic derecho lo borra. Se guardan solos para la próxima vez.",
                        );
                        bullet(
                            ui,
                            "«Bucle» repite 1, 2, 4 u 8 tiempos. Tocá «Salir» para continuar normalmente.",
                        );

                        section_title(ui, "6. Efectos de sonido", Color32::from_rgb(255, 170, 90));
                        bullet(
                            ui,
                            "En la barra de efectos de sonido (justo arriba de la biblioteca) tenés 8 botones para disparar bocinas, drops o tus propios audios.",
                        );
                        bullet(
                            ui,
                            "Para poner tu propio sonido en cualquier botón: hacé clic en el botón [+] al lado del efecto (o clic derecho sobre el efecto) y elegí tu archivo MP3/WAV.",
                        );
                        bullet(
                            ui,
                            "En cada plato también tenés Eco, Flanger y Reverberación. Mantené pulsado «Frenar» para simular el frenado de un disco.",
                        );

                        section_title(ui, "7. Automix (Música automática)", Color32::from_rgb(100, 220, 145));
                        bullet(
                            ui,
                            "En la biblioteca tocá el botón «+ Cola» en los temas que quieras poner en fila.",
                        );
                        bullet(
                            ui,
                            "Abrí el botón AUTOMIX arriba, elegí cuántos segundos querés que dure la mezcla y activalo. El programa cambia de tema solo.",
                        );

                        section_title(ui, "8. Grabar tu mezcla", Color32::from_rgb(235, 95, 95));
                        bullet(
                            ui,
                            "Tocá «Grabar», elegí dónde guardar el archivo WAV y empezá a mezclar. Tocá «Detener» para terminar la grabación.",
                        );

                        section_title(ui, "9. Teclado rápido y cómo cambiar las teclas", DECK_A_COLOR);
                        bullet(
                            ui,
                            "Apretá el botón 'Teclado' arriba (o la tecla Tab) para abrir el panel con todas las teclas rápidas.",
                        );
                        bullet(
                            ui,
                            "Para cambiar cualquier tecla a tu gusto: hacé clic en el recuadro de la tecla (ej. [ F1 ]) y luego presioná la nueva tecla en tu teclado. Se guarda automáticamente.",
                        );
                        bullet(
                            ui,
                            "Si querés volver a las teclas originales, tocá 'Restaurar teclas por defecto' abajo de esa ventana.",
                        );

                        section_title(ui, "10. Auriculares (mono dividido) y Controladora USB", Color32::from_rgb(150, 210, 255));
                        bullet(
                            ui,
                            "Si usás un cable divisor estéreo a dos mono, tocá «Estéreo» para activar «Mono dividido». Un canal va a los parlantes y el otro a tus auriculares. Elegí qué plato preescuchar con «Escuchar».",
                        );
                        bullet(
                            ui,
                            "Si conectás una controladora DJ por USB, abrí el botón MIDI arriba para elegirla y asignar botones con 1 clic.",
                        );
                        ui.add_space(8.0);
                    });
            });
        self.show_guide_window = open;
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
                    ui.label(egui::RichText::new("No se pudo iniciar el control externo").color(DECK_B_COLOR).size(11.0))
                        .on_hover_text(err);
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
                    ui.label(egui::RichText::new("No se pudo conectar la controladora MIDI").color(DECK_B_COLOR).size(11.0))
                        .on_hover_text(err);
                }
                if let Some(ev) = self.midi.last_event {
                    let kind = if ev.is_cc { "CC" } else { "Nota" };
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
        let mut movement = None;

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
                                    if ui.add_enabled(idx > 0, egui::Button::new("Subir")).clicked() {
                                        movement = Some((idx, idx.saturating_sub(1)));
                                    }
                                    if ui.add_enabled(idx + 1 < self.automix.queue.len(), egui::Button::new("Bajar")).clicked() {
                                        movement = Some((idx, idx + 1));
                                    }
                                    if ui.button("Quitar").clicked() {
                                        remove_idx = Some(idx);
                                    }
                                    ui.add(egui::Label::new(format!("{}. {name}", idx + 1)).truncate())
                                        .on_hover_text(path.to_string_lossy());
                                });
                            }
                        });
                }
            });

        if let Some(idx) = remove_idx {
            self.automix.remove(idx);
        } else if let Some((from, to)) = movement {
            self.automix.move_song(from, to);
        }
        self.show_automix_window = open;
    }
}

fn classify_dropped_audio(files: Vec<egui::DroppedFile>) -> (Vec<PathBuf>, usize) {
    let count = files.len();
    let paths: Vec<_> = files
        .into_iter()
        .filter_map(|file| file.path)
        .filter(|path| is_supported_audio_file(path) && path.is_file())
        .collect();
    let rejected = count - paths.len();
    (paths, rejected)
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
        if !self.engine.device_info().active {
            self.automix.set_enabled(false);
            if self.engine.is_recording() {
                self.rec_status_msg = Some(match self.engine.stop_recording() {
                    Ok(summary) => format!("Audio desconectado. Grabación guardada en {}", summary.path.display()),
                    Err(err) => format!("Grabación interrumpida: {err}"),
                });
            }
            if now >= self.retry_audio_at {
                self.reconnect_audio();
            }
        }
        self.poll_loader();
        self.catalog.poll();
        self.poll_stems();
        self.poll_midi();
        self.poll_external_commands();
        self.tick_automix(dt_secs);

        let telemetry = Arc::clone(self.engine.telemetry());
        let active_a = telemetry.is_active(DeckId::A);
        let active_b = telemetry.is_active(DeckId::B);

        let connected = self.engine.device_info().active;
        for (deck, state) in [(DeckId::A, &mut self.deck_a), (DeckId::B, &mut self.deck_b)] {
            if connected && telemetry.is_playing(deck) && !state.counted {
                if let Some(path) = state.path() {
                    self.library.mark_played(path);
                    if let Some(db) = &self.db {
                        db.increment_play_count(path);
                    }
                    state.counted = true;
                }
            }
        }

        self.handle_shortcuts(ctx);

        self.render_top_bar(ctx);
        self.render_parallel_waveforms(ctx);
        // Bottom panels stack upward: Library sits at the very bottom, Jingles strip directly above it.
        self.render_library_panel(ctx);
        self.render_sampler_strip(ctx);
        self.render_booth(ctx);

        self.render_audio_drop(ctx);
        self.render_floating_shortcuts(ctx);
        self.render_guide_window(ctx);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems_must_belong_to_the_current_load_even_when_reopening_the_same_file() {
        let mut state = DeckUiState { generation: 2, stems_loading: true, ..Default::default() };
        assert!(!state.accepts_stems(1));
        assert!(state.accepts_stems(2));
        state.loading = true;
        assert!(!state.accepts_stems(2));
    }

    #[test]
    fn primary_icons_render_with_bundled_fonts_and_fall_back_to_text() {
        let ctx = egui::Context::default();
        let _ = ctx.run(Default::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                for (icon, label) in [('📁', "Elegir carpeta"), ('▶', "Reproducir"), ('🔴', "Grabar"), ('⏸', "Pausar")] {
                    assert_eq!(icon_label(ui, icon, label), format!("{icon} {label}"));
                }
                assert_eq!(icon_label(ui, '\u{10FFFF}', "Sin ícono"), "Sin ícono");
            });
        });
    }

    #[test]
    fn booth_reflows_at_width_breakpoints() {
        for (width, expected) in [
            (523.0, BoothLayout::Stacked),
            (759.0, BoothLayout::Stacked),
            (760.0, BoothLayout::TwoDecks),
            (1079.0, BoothLayout::TwoDecks),
            (1080.0, BoothLayout::Wide),
            (1904.0, BoothLayout::Wide),
        ] {
            assert_eq!(BoothLayout::for_width(width), expected, "width {width}");
        }
    }

    #[test]
    fn filters_native_drops_without_losing_valid_paths() {
        let dir = std::env::temp_dir().join(format!("natsudj-drop-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("grabación 1.WAV");
        let second = dir.join("grabación 2.flac");
        let other = dir.join("notes.txt");
        let folder = dir.join("folder.mp3");
        std::fs::create_dir_all(&folder).unwrap();
        for path in [&first, &second, &other] {
            std::fs::write(path, []).unwrap();
        }
        let file = |path| egui::DroppedFile { path: Some(path), ..Default::default() };
        let drops = vec![
            file(first.clone()),
            file(other),
            egui::DroppedFile::default(),
            file(folder),
            file(dir.join("missing.wav")),
            file(second.clone()),
        ];
        let result = classify_dropped_audio(drops);
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(result, (vec![first, second], 4));
    }

    #[test]
    fn test_shortcut_map_remap_and_config_roundtrip() {
        let mut map = ShortcutMap::defaults();
        assert_eq!(map.get(ShortcutAction::PlayA), Key::F1);
        assert_eq!(map.label(ShortcutAction::Pad1), "Z");

        map.set(ShortcutAction::PlayA, Key::Space);
        map.set(ShortcutAction::Pad1, Key::F9);

        let cfg = map.to_config();
        assert_eq!(cfg.get("play_a").map(String::as_str), Some("Space"));
        assert_eq!(cfg.get("pad_1").map(String::as_str), Some("F9"));

        let restored = ShortcutMap::from_config(&cfg);
        assert_eq!(restored.get(ShortcutAction::PlayA), Key::Space);
        assert_eq!(restored.get(ShortcutAction::Pad1), Key::F9);
        assert_eq!(restored.get(ShortcutAction::PlayB), Key::F5);
    }
}
