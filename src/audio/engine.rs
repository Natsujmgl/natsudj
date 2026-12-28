use std::f32::consts::FRAC_PI_4;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream};
use rtrb::{Consumer, Producer, RingBuffer};

use std::path::PathBuf;
use crate::analysis::loader::TrackData;
use crate::analysis::stems::StemTrackData;
use crate::analysis::stream::{StreamingTrack, MAX_RETIRED_CHUNKS};
use crate::audio::deck::{AudioSource, Deck, DeckId, LoopState, NUM_HOT_CUES};
use crate::audio::dsp::OnePoleSmoother;
use crate::audio::fx::FxKind;
use crate::audio::recorder::{MasterRecorder, RecorderTap, RecordingSummary};
use crate::audio::sampler::Sampler;

const CMD_QUEUE_CAPACITY: usize = 256;
const TRASH_QUEUE_CAPACITY: usize = 64;
const CROSSFADER_SMOOTH_MS: f64 = 6.0;
const MASTER_SMOOTH_MS: f64 = 6.0;
const CUE_MIX_SMOOTH_MS: f64 = 6.0;

/// Items retired from the real-time audio thread to be dropped safely on the UI thread.
pub enum TrashItem {
    Source(AudioSource),
    Buffer(Arc<[i16]>),
}

/// Output routing mode (supports headphone pre-cueing on single stereo output via splitter).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputRoutingMode {
    StereoMaster,
    SplitMono,
}

/// Lock-free commands sent from the UI thread to the real-time audio callback.
pub enum AudioCommand {
    LoadTrack {
        deck: DeckId,
        track: Arc<TrackData>,
    },
    LoadStream {
        deck: DeckId,
        stream: Box<StreamingTrack>,
    },
    LoadStems {
        deck: DeckId,
        stems: Arc<StemTrackData>,
    },
    RestoreCues {
        deck: DeckId,
        cue_secs: Option<f64>,
        hot_cues_secs: [Option<f64>; NUM_HOT_CUES],
    },
    TogglePlay(DeckId),
    StartPlay(DeckId),
    Seek {
        deck: DeckId,
        frame: f64,
    },
    SetCueHere(DeckId),
    CuePress(DeckId),
    CueRelease(DeckId),
    SetPitch {
        deck: DeckId,
        ratio: f64,
    },
    SetPitchBend {
        deck: DeckId,
        bend: f64,
    },
    SetGain {
        deck: DeckId,
        gain: f32,
    },
    SetEq {
        deck: DeckId,
        low: f32,
        mid: f32,
        high: f32,
    },
    SetEqKill {
        deck: DeckId,
        low: bool,
        mid: bool,
        high: bool,
    },
    SetFilter {
        deck: DeckId,
        value: f32,
    },
    SetVocalInst {
        deck: DeckId,
        vocal: f32,
        inst: f32,
    },
    SetKeylock {
        deck: DeckId,
        enabled: bool,
    },
    SetAutoGain(bool),
    SetFx {
        deck: DeckId,
        kind: FxKind,
        wet: f32,
    },
    SetVinylBrake {
        deck: DeckId,
        active: bool,
    },
    SetCrossfader(f32),
    SetCrossfaderCurve(CrossfaderCurve),
    SetMasterGain(f32),
    SetRoutingMode(OutputRoutingMode),
    SetDeckPfl {
        deck: DeckId,
        enabled: bool,
    },
    SetCueMix(f32),
    HotCueTrigger {
        deck: DeckId,
        slot: usize,
    },
    HotCueClear {
        deck: DeckId,
        slot: usize,
    },
    SetAutoLoop {
        deck: DeckId,
        beats: f32,
    },
    LoopHalve(DeckId),
    LoopDouble(DeckId),
    ExitLoop(DeckId),
    SamplerLoad {
        slot: usize,
        track: Arc<TrackData>,
    },
    SamplerTrigger(usize),
    SamplerStopAll,
    SamplerSetVolume(f32),
}

/// Wait-free atomic telemetry published by the audio thread for the UI thread.
#[derive(Debug)]
pub struct SharedTelemetry {
    stream_error: AtomicBool,
    disconnected: AtomicBool,
    transport: [AtomicBool; 2],
    pos_a: AtomicU64,
    pos_b: AtomicU64,
    cue_a: AtomicU64,
    cue_b: AtomicU64,
    playing_a: AtomicBool,
    playing_b: AtomicBool,
    peak_a: AtomicU32,
    peak_b: AtomicU32,
    peak_master: AtomicU32,
    loop_active_a: AtomicBool,
    loop_active_b: AtomicBool,
    loop_start_a: AtomicU64,
    loop_start_b: AtomicU64,
    loop_end_a: AtomicU64,
    loop_end_b: AtomicU64,
    hot_cues_a: [AtomicU64; NUM_HOT_CUES],
    hot_cues_b: [AtomicU64; NUM_HOT_CUES],
}

impl Default for SharedTelemetry {
    fn default() -> Self {
        let nan_bits = f64::NAN.to_bits();
        Self {
            stream_error: AtomicBool::new(false),
            disconnected: AtomicBool::new(false),
            transport: std::array::from_fn(|_| AtomicBool::new(false)),
            pos_a: AtomicU64::new(0),
            pos_b: AtomicU64::new(0),
            cue_a: AtomicU64::new(0),
            cue_b: AtomicU64::new(0),
            playing_a: AtomicBool::new(false),
            playing_b: AtomicBool::new(false),
            peak_a: AtomicU32::new(0),
            peak_b: AtomicU32::new(0),
            peak_master: AtomicU32::new(0),
            loop_active_a: AtomicBool::new(false),
            loop_active_b: AtomicBool::new(false),
            loop_start_a: AtomicU64::new(0),
            loop_start_b: AtomicU64::new(0),
            loop_end_a: AtomicU64::new(0),
            loop_end_b: AtomicU64::new(0),
            hot_cues_a: std::array::from_fn(|_| AtomicU64::new(nan_bits)),
            hot_cues_b: std::array::from_fn(|_| AtomicU64::new(nan_bits)),
        }
    }
}

impl SharedTelemetry {
    pub fn position(&self, deck: DeckId) -> f64 {
        let bits = match deck {
            DeckId::A => self.pos_a.load(Ordering::Relaxed),
            DeckId::B => self.pos_b.load(Ordering::Relaxed),
        };
        f64::from_bits(bits)
    }

    pub fn cue_point(&self, deck: DeckId) -> f64 {
        let bits = match deck {
            DeckId::A => self.cue_a.load(Ordering::Relaxed),
            DeckId::B => self.cue_b.load(Ordering::Relaxed),
        };
        f64::from_bits(bits)
    }

    /// Playing excludes momentary CUE preview.
    pub fn is_playing(&self, deck: DeckId) -> bool {
        self.transport[deck as usize].load(Ordering::Relaxed)
    }

    pub fn is_active(&self, deck: DeckId) -> bool {
        match deck {
            DeckId::A => self.playing_a.load(Ordering::Relaxed),
            DeckId::B => self.playing_b.load(Ordering::Relaxed),
        }
    }

    pub fn peak_a(&self) -> f32 {
        f32::from_bits(self.peak_a.load(Ordering::Relaxed))
    }

    pub fn peak_b(&self) -> f32 {
        f32::from_bits(self.peak_b.load(Ordering::Relaxed))
    }

    pub fn peak_master(&self) -> f32 {
        f32::from_bits(self.peak_master.load(Ordering::Relaxed))
    }

    pub fn loop_state(&self, deck: DeckId) -> LoopState {
        match deck {
            DeckId::A => LoopState {
                active: self.loop_active_a.load(Ordering::Relaxed),
                start_frame: f64::from_bits(self.loop_start_a.load(Ordering::Relaxed)),
                end_frame: f64::from_bits(self.loop_end_a.load(Ordering::Relaxed)),
                beats: 0.0,
            },
            DeckId::B => LoopState {
                active: self.loop_active_b.load(Ordering::Relaxed),
                start_frame: f64::from_bits(self.loop_start_b.load(Ordering::Relaxed)),
                end_frame: f64::from_bits(self.loop_end_b.load(Ordering::Relaxed)),
                beats: 0.0,
            },
        }
    }

    pub fn hot_cues(&self, deck: DeckId) -> [Option<f64>; NUM_HOT_CUES] {
        let slots = match deck {
            DeckId::A => &self.hot_cues_a,
            DeckId::B => &self.hot_cues_b,
        };
        std::array::from_fn(|i| {
            let val = f64::from_bits(slots[i].load(Ordering::Relaxed));
            if val.is_finite() {
                Some(val)
            } else {
                None
            }
        })
    }

    #[inline]
    fn store(&self, deck_a: &Deck, deck_b: &Deck, peak_master: f32) {
        self.pos_a
            .store(deck_a.position().to_bits(), Ordering::Relaxed);
        self.pos_b
            .store(deck_b.position().to_bits(), Ordering::Relaxed);
        self.cue_a
            .store(deck_a.cue_point().to_bits(), Ordering::Relaxed);
        self.cue_b
            .store(deck_b.cue_point().to_bits(), Ordering::Relaxed);
        self.transport[DeckId::A as usize].store(deck_a.is_playing(), Ordering::Relaxed);
        self.transport[DeckId::B as usize].store(deck_b.is_playing(), Ordering::Relaxed);
        self.playing_a
            .store(deck_a.is_active(), Ordering::Relaxed);
        self.playing_b
            .store(deck_b.is_active(), Ordering::Relaxed);
        self.peak_a
            .store(deck_a.peak_meter().to_bits(), Ordering::Relaxed);
        self.peak_b
            .store(deck_b.peak_meter().to_bits(), Ordering::Relaxed);
        self.peak_master
            .store(peak_master.to_bits(), Ordering::Relaxed);

        let la = deck_a.loop_state();
        self.loop_active_a.store(la.active, Ordering::Relaxed);
        self.loop_start_a
            .store(la.start_frame.to_bits(), Ordering::Relaxed);
        self.loop_end_a
            .store(la.end_frame.to_bits(), Ordering::Relaxed);

        let lb = deck_b.loop_state();
        self.loop_active_b.store(lb.active, Ordering::Relaxed);
        self.loop_start_b
            .store(lb.start_frame.to_bits(), Ordering::Relaxed);
        self.loop_end_b
            .store(lb.end_frame.to_bits(), Ordering::Relaxed);

        for i in 0..NUM_HOT_CUES {
            let va = deck_a.hot_cue(i).unwrap_or(f64::NAN).to_bits();
            let vb = deck_b.hot_cue(i).unwrap_or(f64::NAN).to_bits();
            self.hot_cues_a[i].store(va, Ordering::Relaxed);
            self.hot_cues_b[i].store(vb, Ordering::Relaxed);
        }
    }
}

/// Metadata describing the currently opened audio output stream.
#[derive(Clone, Debug)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub active: bool,
    pub status_message: Option<String>,
}

/// Selectable crossfader response curves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrossfaderCurve {
    ConstantPower,
    Smooth,
    Cut,
}

/// Computes deck `(gain_a, gain_b)` for `x` in `[-1.0, 1.0]` using the selected curve.
#[inline]
pub fn crossfader_gains_with_curve(x: f32, curve: CrossfaderCurve) -> (f32, f32) {
    let clamped = x.clamp(-1.0, 1.0);
    match curve {
        CrossfaderCurve::ConstantPower => {
            let theta = (clamped + 1.0) * FRAC_PI_4;
            let ga = if clamped >= 1.0 { 0.0 } else { theta.cos() };
            let gb = if clamped <= -1.0 { 0.0 } else { theta.sin() };
            (ga, gb)
        }
        CrossfaderCurve::Smooth => {
            let t = (clamped + 1.0) * 0.5;
            (1.0 - t, t)
        }
        CrossfaderCurve::Cut => {
            let ga = if clamped > 0.85 {
                ((1.0 - clamped) / 0.15).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let gb = if clamped < -0.85 {
                ((clamped + 1.0) / 0.15).clamp(0.0, 1.0)
            } else {
                1.0
            };
            (ga, gb)
        }
    }
}

/// Constant-power crossfader curve for `x` in `[-1.0, 1.0]`.
#[cfg(test)]
#[inline]
pub fn crossfader_gains(x: f32) -> (f32, f32) {
    crossfader_gains_with_curve(x, CrossfaderCurve::ConstantPower)
}

/// Real-time mixer state owned exclusively by the `cpal` audio callback thread.
struct RtMixerState {
    deck_a: Deck,
    deck_b: Deck,
    sampler: Sampler,
    crossfader: OnePoleSmoother,
    crossfader_curve: CrossfaderCurve,
    master_gain: OnePoleSmoother,
    routing_mode: OutputRoutingMode,
    cue_mix: OnePoleSmoother,
    master_peak: f32,
    peak_decay: f32,
    cmd_rx: Consumer<AudioCommand>,
    trash_tx: Producer<TrashItem>,
    rec_tap: RecorderTap,
    telemetry: Arc<SharedTelemetry>,
}

impl RtMixerState {
    fn new(
        sample_rate: f64,
        cmd_rx: Consumer<AudioCommand>,
        trash_tx: Producer<TrashItem>,
        rec_tap: RecorderTap,
        telemetry: Arc<SharedTelemetry>,
    ) -> Self {
        let fs = sample_rate.max(1.0);
        Self {
            deck_a: Deck::new(fs),
            deck_b: Deck::new(fs),
            sampler: Sampler::new(fs),
            crossfader: OnePoleSmoother::new(0.0, CROSSFADER_SMOOTH_MS, fs),
            crossfader_curve: CrossfaderCurve::ConstantPower,
            master_gain: OnePoleSmoother::new(1.0, MASTER_SMOOTH_MS, fs),
            routing_mode: OutputRoutingMode::StereoMaster,
            cue_mix: OnePoleSmoother::new(0.0, CUE_MIX_SMOOTH_MS, fs),
            master_peak: 0.0,
            peak_decay: (-1.0 / (0.15 * fs)).exp() as f32,
            cmd_rx,
            trash_tx,
            rec_tap,
            telemetry,
        }
    }

    #[inline]
    fn drain_commands(&mut self) {
        // Only this producer can consume free slots. Reserve enough for a
        // whole seek before taking ownership of a command. Dropping a full
        // queue error here could otherwise join a decoder on the audio thread.
        for _ in 0..self.cmd_rx.slots().min(64) {
            if self.trash_tx.slots() < MAX_RETIRED_CHUNKS {
                break;
            }
            let Ok(cmd) = self.cmd_rx.pop() else { break };
            match cmd {
                AudioCommand::LoadTrack { deck, track } => {
                    let old = match deck {
                        DeckId::A => self.deck_a.load_track(track),
                        DeckId::B => self.deck_b.load_track(track),
                    };
                    if let Some(old_src) = old {
                        let _ = self.trash_tx.push(TrashItem::Source(old_src));
                    }
                }
                AudioCommand::LoadStream { deck, stream } => {
                    let old = match deck {
                        DeckId::A => self.deck_a.load_stream(stream),
                        DeckId::B => self.deck_b.load_stream(stream),
                    };
                    if let Some(old_src) = old {
                        let _ = self.trash_tx.push(TrashItem::Source(old_src));
                    }
                }
                AudioCommand::LoadStems { deck, stems } => {
                    let old = match deck {
                        DeckId::A => self.deck_a.load_stems(stems),
                        DeckId::B => self.deck_b.load_stems(stems),
                    };
                    if let Some(old_src) = old {
                        let _ = self.trash_tx.push(TrashItem::Source(old_src));
                    }
                }
                AudioCommand::RestoreCues {
                    deck,
                    cue_secs,
                    hot_cues_secs,
                } => self.deck_mut(deck).restore_cues_secs(cue_secs, hot_cues_secs),
                AudioCommand::TogglePlay(deck) => self.deck_mut(deck).toggle_play(),
                AudioCommand::StartPlay(deck) => {
                    let target = self.deck_mut(deck);
                    if !target.is_playing() {
                        target.toggle_play();
                    }
                }
                AudioCommand::Seek { deck, frame } => {
                    let trash = &mut self.trash_tx;
                    let target_deck = match deck {
                        DeckId::A => &mut self.deck_a,
                        DeckId::B => &mut self.deck_b,
                    };
                    target_deck.seek_rt(frame, &mut |b| {
                        let _ = trash.push(TrashItem::Buffer(b));
                    });
                }
                AudioCommand::SetCueHere(deck) => self.deck_mut(deck).set_cue_here(),
                AudioCommand::CuePress(deck) => {
                    let trash = &mut self.trash_tx;
                    let target_deck = match deck {
                        DeckId::A => &mut self.deck_a,
                        DeckId::B => &mut self.deck_b,
                    };
                    target_deck.cue_press_rt(&mut |b| {
                        let _ = trash.push(TrashItem::Buffer(b));
                    });
                }
                AudioCommand::CueRelease(deck) => {
                    let trash = &mut self.trash_tx;
                    let target_deck = match deck {
                        DeckId::A => &mut self.deck_a,
                        DeckId::B => &mut self.deck_b,
                    };
                    target_deck.cue_release_rt(&mut |b| {
                        let _ = trash.push(TrashItem::Buffer(b));
                    });
                }
                AudioCommand::SetPitch { deck, ratio } => self.deck_mut(deck).set_pitch(ratio),
                AudioCommand::SetPitchBend { deck, bend } => {
                    self.deck_mut(deck).set_pitch_bend(bend);
                }
                AudioCommand::SetGain { deck, gain } => self.deck_mut(deck).set_gain(gain),
                AudioCommand::SetEq {
                    deck,
                    low,
                    mid,
                    high,
                } => self.deck_mut(deck).set_eq(low, mid, high),
                AudioCommand::SetEqKill {
                    deck,
                    low,
                    mid,
                    high,
                } => self.deck_mut(deck).set_eq_kills(low, mid, high),
                AudioCommand::SetFilter { deck, value } => self.deck_mut(deck).set_filter(value),
                AudioCommand::SetVocalInst { deck, vocal, inst } => {
                    self.deck_mut(deck).set_vocal_inst(vocal, inst);
                }
                AudioCommand::SetKeylock { deck, enabled } => {
                    self.deck_mut(deck).set_keylock(enabled);
                }
                AudioCommand::SetAutoGain(enabled) => {
                    self.deck_a.set_auto_gain(enabled);
                    self.deck_b.set_auto_gain(enabled);
                }
                AudioCommand::SetFx { deck, kind, wet } => {
                    self.deck_mut(deck).set_fx(kind, wet);
                }
                AudioCommand::SetVinylBrake { deck, active } => {
                    self.deck_mut(deck).set_vinyl_brake(active);
                }
                AudioCommand::SetCrossfader(x) => self.crossfader.set_target(x.clamp(-1.0, 1.0)),
                AudioCommand::SetCrossfaderCurve(curve) => self.crossfader_curve = curve,
                AudioCommand::SetMasterGain(g) => self.master_gain.set_target(g.clamp(0.0, 1.5)),
                AudioCommand::SetRoutingMode(mode) => self.routing_mode = mode,
                AudioCommand::SetDeckPfl { deck, enabled } => self.deck_mut(deck).set_pfl(enabled),
                AudioCommand::SetCueMix(mix) => self.cue_mix.set_target(mix.clamp(0.0, 1.0)),
                AudioCommand::HotCueTrigger { deck, slot } => {
                    let trash = &mut self.trash_tx;
                    let target_deck = match deck {
                        DeckId::A => &mut self.deck_a,
                        DeckId::B => &mut self.deck_b,
                    };
                    target_deck.trigger_hot_cue_rt(slot, &mut |b| {
                        let _ = trash.push(TrashItem::Buffer(b));
                    });
                }
                AudioCommand::HotCueClear { deck, slot } => {
                    self.deck_mut(deck).clear_hot_cue(slot);
                }
                AudioCommand::SetAutoLoop { deck, beats } => {
                    self.deck_mut(deck).set_auto_loop(beats);
                }
                AudioCommand::LoopHalve(deck) => self.deck_mut(deck).halve_loop(),
                AudioCommand::LoopDouble(deck) => self.deck_mut(deck).double_loop(),
                AudioCommand::ExitLoop(deck) => self.deck_mut(deck).exit_loop(),
                AudioCommand::SamplerLoad { slot, track } => {
                    if let Some(old_track) = self.sampler.load_pad(slot, track) {
                        let _ = self
                            .trash_tx
                            .push(TrashItem::Source(AudioSource::InMemory(old_track)));
                    }
                }
                AudioCommand::SamplerTrigger(slot) => self.sampler.trigger_pad(slot),
                AudioCommand::SamplerStopAll => self.sampler.stop_all(),
                AudioCommand::SamplerSetVolume(vol) => self.sampler.set_volume(vol),
            }
        }
    }

    #[inline]
    fn deck_mut(&mut self, deck: DeckId) -> &mut Deck {
        match deck {
            DeckId::A => &mut self.deck_a,
            DeckId::B => &mut self.deck_b,
        }
    }

    #[inline]
    fn next_output_frame(&mut self) -> (f32, f32) {
        let trash = &mut self.trash_tx;
        let (la, ra) = self.deck_a.next_frame_rt(trash.slots() >= MAX_RETIRED_CHUNKS, &mut |b| {
            let _ = trash.push(TrashItem::Buffer(b));
        });
        let (lb, rb) = self.deck_b.next_frame_rt(trash.slots() >= MAX_RETIRED_CHUNKS, &mut |b| {
            let _ = trash.push(TrashItem::Buffer(b));
        });
        let (sl, sr) = self.sampler.next_frame();

        let xf = self.crossfader.next();
        let (ga, gb) = crossfader_gains_with_curve(xf, self.crossfader_curve);
        let mg = self.master_gain.next();

        let master_l = ((la * ga + lb * gb + sl) * mg).tanh();
        let master_r = ((ra * ga + rb * gb + sr) * mg).tanh();
        self.rec_tap.push_stereo(master_l, master_r);

        let level = master_l.abs().max(master_r.abs());
        if level > self.master_peak {
            self.master_peak = level;
        } else {
            self.master_peak *= self.peak_decay;
        }

        match self.routing_mode {
            OutputRoutingMode::StereoMaster => (master_l, master_r),
            OutputRoutingMode::SplitMono => {
                let master_mono = (master_l + master_r) * 0.5;
                let pfl_a = if self.deck_a.is_pfl() {
                    (la + ra) * 0.5
                } else {
                    0.0
                };
                let pfl_b = if self.deck_b.is_pfl() {
                    (lb + rb) * 0.5
                } else {
                    0.0
                };
                let cue_bus = (pfl_a + pfl_b).tanh();
                let mix = self.cue_mix.next();
                let headphones = (cue_bus * (1.0 - mix) + master_mono * mix).tanh();
                (master_mono, headphones)
            }
        }
    }

    fn process_buffer<T: OutputSample>(&mut self, output: &mut [T], channels: usize) {
        self.drain_commands();
        let ch = channels.max(1);
        for frame in output.chunks_mut(ch) {
            let (l, r) = self.next_output_frame();
            if ch == 1 {
                frame[0] = T::from_f32((l + r) * 0.5);
            } else {
                frame[0] = T::from_f32(l);
                frame[1] = T::from_f32(r);
                for extra in frame.iter_mut().skip(2) {
                    *extra = T::from_f32(0.0);
                }
            }
        }
        self.telemetry
            .store(&self.deck_a, &self.deck_b, self.master_peak);
    }
}

trait OutputSample: Copy {
    fn from_f32(sample: f32) -> Self;
}

impl OutputSample for f32 {
    #[inline]
    fn from_f32(sample: f32) -> Self {
        sample.clamp(-1.0, 1.0)
    }
}

impl OutputSample for i16 {
    #[inline]
    fn from_f32(sample: f32) -> Self {
        (sample.clamp(-1.0, 1.0) * i16::MAX as f32) as i16
    }
}

impl OutputSample for u16 {
    #[inline]
    fn from_f32(sample: f32) -> Self {
        ((sample.clamp(-1.0, 1.0) * 0.5 + 0.5) * u16::MAX as f32) as u16
    }
}

/// UI-facing handle to the lock-free real-time audio engine.
pub struct AudioEngine {
    cmd_tx: Producer<AudioCommand>,
    pending: std::collections::VecDeque<AudioCommand>,
    pub overloaded: bool,
    trash_rx: Consumer<TrashItem>,
    recorder: MasterRecorder,
    telemetry: Arc<SharedTelemetry>,
    device_info: AudioDeviceInfo,
    _stream: Option<Stream>,
}

impl AudioEngine {
    /// Initializes the default OS audio output stream without panicking if unavailable.
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(CMD_QUEUE_CAPACITY);
        let (trash_tx, trash_rx) = RingBuffer::<TrashItem>::new(TRASH_QUEUE_CAPACITY);
        let (rec_tap, mut recorder) = MasterRecorder::new_pair(48_000);
        let telemetry = Arc::new(SharedTelemetry::default());

        match Self::start_default_stream(cmd_rx, trash_tx, rec_tap, Arc::clone(&telemetry)) {
            Ok((stream, device_info)) => {
                recorder.set_sample_rate(device_info.sample_rate);
                Self {
                    cmd_tx,
                    pending: Default::default(),
                    overloaded: false,
                    trash_rx,
                    recorder,
                    telemetry,
                    device_info,
                    _stream: Some(stream),
                }
            }
            Err(reason) => Self {
                cmd_tx,
                pending: Default::default(),
                overloaded: false,
                trash_rx,
                recorder,
                telemetry,
                device_info: AudioDeviceInfo {
                    name: "No audio output".to_string(),
                    sample_rate: 48_000,
                    channels: 2,
                    active: false,
                    status_message: Some(reason),
                },
                _stream: None,
            },
        }
    }

    fn start_default_stream(
        cmd_rx: Consumer<AudioCommand>,
        trash_tx: Producer<TrashItem>,
        rec_tap: RecorderTap,
        telemetry: Arc<SharedTelemetry>,
    ) -> Result<(Stream, AudioDeviceInfo), String> {
        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| "No default audio output device found".to_string())?;

        let name = device
            .name()
            .unwrap_or_else(|_| "Default Audio Output".to_string());
        let supported = device
            .default_output_config()
            .map_err(|e| format!("Failed to query default output config: {e}"))?;

        let sample_rate = supported.sample_rate().0;
        let channels = supported.channels() as usize;
        let sample_format = supported.sample_format();
        let config = supported.config();

        let mut rt_state = RtMixerState::new(sample_rate as f64, cmd_rx, trash_tx, rec_tap, telemetry);
        rt_state.deck_a.set_output_sample_rate(sample_rate as f64);
        rt_state.deck_b.set_output_sample_rate(sample_rate as f64);
        rt_state.sampler.set_output_sample_rate(sample_rate as f64);

        let errors = Arc::clone(&rt_state.telemetry);
        let err_fn = move |err: cpal::StreamError| {
            if matches!(err, cpal::StreamError::DeviceNotAvailable) {
                errors.disconnected.store(true, Ordering::Release);
            }
            errors.stream_error.store(true, Ordering::Relaxed);
        };

        let stream = match sample_format {
            SampleFormat::F32 => device.build_output_stream(
                &config,
                move |data: &mut [f32], _| rt_state.process_buffer(data, channels),
                err_fn,
                None,
            ),
            SampleFormat::I16 => device.build_output_stream(
                &config,
                move |data: &mut [i16], _| rt_state.process_buffer(data, channels),
                err_fn,
                None,
            ),
            SampleFormat::U16 => device.build_output_stream(
                &config,
                move |data: &mut [u16], _| rt_state.process_buffer(data, channels),
                err_fn,
                None,
            ),
            other => return Err(format!("Unsupported output sample format: {other:?}")),
        }
        .map_err(|e| format!("Failed to build output stream: {e}"))?;

        stream
            .play()
            .map_err(|e| format!("Failed to start audio stream: {e}"))?;

        let info = AudioDeviceInfo {
            name,
            sample_rate,
            channels: channels as u16,
            active: true,
            status_message: None,
        };
        Ok((stream, info))
    }

    pub fn send(&mut self, cmd: AudioCommand) -> bool {
        if !self.device_info.active {
            return false;
        }
        if self.pending.is_empty() && self.cmd_tx.slots() > 0 {
            return self.cmd_tx.push(cmd).is_ok();
        }
        // Keep the FIFO on the UI thread. Never spin waiting for a callback.
        if self.pending.len() >= CMD_QUEUE_CAPACITY {
            self.overloaded = true;
            return false;
        }
        self.pending.push_back(cmd);
        true
    }

    /// Drops any replaced audio sources or streaming chunk buffers on the UI thread.
    pub fn collect_garbage(&mut self) {
        if self.telemetry.disconnected.swap(false, Ordering::Acquire) {
            self.device_info.active = false;
        }
        if self.telemetry.stream_error.swap(false, Ordering::Relaxed) {
            self.device_info.status_message = Some("Error de salida. Revisá el dispositivo de audio.".into());
        }
        while self.cmd_tx.slots() > 0 {
            let Some(cmd) = self.pending.pop_front() else { break };
            // Single producer, so the free slot cannot disappear.
            let _ = self.cmd_tx.push(cmd);
        }
        while let Ok(item) = self.trash_rx.pop() {
            match item {
                TrashItem::Source(src) => drop(src),
                TrashItem::Buffer(buf) => drop(buf),
            }
        }
    }

    pub fn telemetry(&self) -> &Arc<SharedTelemetry> {
        &self.telemetry
    }

    pub fn device_info(&self) -> &AudioDeviceInfo {
        &self.device_info
    }

    pub fn start_recording(&mut self, path: PathBuf) -> Result<(), String> {
        if !self.device_info.active {
            return Err("No hay salida de audio disponible".into());
        }
        self.recorder.start(path)
    }

    pub fn recording_finished(&self) -> bool {
        self.recorder.finished()
    }

    pub fn stop_recording(&mut self) -> Result<RecordingSummary, String> {
        self.recorder.stop()
    }

    pub fn is_recording(&self) -> bool {
        self.recorder.is_recording()
    }

    pub fn recording_elapsed_secs(&self) -> f64 {
        self.recorder.elapsed_secs()
    }
}

impl Default for AudioEngine {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retirement_pressure_defers_commands_without_losing_them() {
        let (mut tx, rx) = RingBuffer::new(8);
        let (mut trash, mut retired) = RingBuffer::new(MAX_RETIRED_CHUNKS);
        assert!(trash.push(TrashItem::Buffer(Arc::from(vec![0i16; 2]))).is_ok());
        let (tap, _recorder) = MasterRecorder::new_pair(48_000);
        let mut rt = RtMixerState::new(48_000.0, rx, trash, tap, Arc::default());
        assert!(tx.push(AudioCommand::SetDeckPfl { deck: DeckId::A, enabled: true }).is_ok());
        rt.drain_commands();
        assert!(!rt.deck_a.is_pfl());
        assert!(retired.pop().is_ok());
        rt.drain_commands();
        assert!(rt.deck_a.is_pfl());
    }

    #[test]
    fn test_crossfader_constant_power() {
        let (la, lb) = crossfader_gains(-1.0);
        assert!((la - 1.0).abs() < 1e-6);
        assert!(lb.abs() < 1e-6);

        let (ra, rb) = crossfader_gains(1.0);
        assert!(ra.abs() < 1e-6);
        assert!((rb - 1.0).abs() < 1e-6);

        for x in [-0.75, -0.5, 0.0, 0.5, 0.75] {
            let (ga, gb) = crossfader_gains(x);
            let power = ga * ga + gb * gb;
            assert!(
                (power - 1.0).abs() < 1e-5,
                "constant power violated at x={x}: {power}"
            );
        }
    }

    #[test]
    fn test_crossfader_curves() {
        assert_eq!(crossfader_gains_with_curve(-1.0, CrossfaderCurve::Smooth), (1.0, 0.0));
        assert_eq!(crossfader_gains_with_curve(0.0, CrossfaderCurve::Smooth), (0.5, 0.5));
        assert_eq!(crossfader_gains_with_curve(1.0, CrossfaderCurve::Smooth), (0.0, 1.0));

        assert_eq!(crossfader_gains_with_curve(-1.0, CrossfaderCurve::Cut), (1.0, 0.0));
        assert_eq!(crossfader_gains_with_curve(0.0, CrossfaderCurve::Cut), (1.0, 1.0));
        assert_eq!(crossfader_gains_with_curve(1.0, CrossfaderCurve::Cut), (0.0, 1.0));
    }

    #[test]
    fn test_split_mono_routing_isolates_master_and_cue() {
        use std::f32::consts::PI;
        use std::path::PathBuf;

        let fs = 48_000u32;
        let frames = 4096usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = ((2.0 * PI * 440.0 * i as f32 / fs as f32).sin() * 20000.0) as i16;
            samples.push(s);
            samples.push(s);
        }
        let track = Arc::new(TrackData {
            samples: Arc::from(samples),
            sample_rate: fs,
            total_frames: frames,
            duration_secs: frames as f64 / fs as f64,
            title: "Tone".to_string(),
            path: PathBuf::new(),
            waveform: Vec::new(),
            bpm: Some(120.0),
            auto_gain: 1.0,
        });

        let (mut cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(32);
        let (trash_tx, _trash_rx) = RingBuffer::<TrashItem>::new(8);
        let (rec_tap, _recorder) = MasterRecorder::new_pair(fs);
        let telemetry = Arc::new(SharedTelemetry::default());
        let mut rt = RtMixerState::new(fs as f64, cmd_rx, trash_tx, rec_tap, telemetry);

        // Load and play Deck B, keep crossfader hard left (-1.0) so Deck B is muted in Master,
        // enable PFL on Deck B, and enable SplitMono with cue_mix = 0.0 (pure cue in headphones).
        assert!(cmd_tx.push(AudioCommand::LoadTrack { deck: DeckId::B, track }).is_ok());
        assert!(cmd_tx.push(AudioCommand::TogglePlay(DeckId::B)).is_ok());
        assert!(cmd_tx.push(AudioCommand::SetCrossfader(-1.0)).is_ok());
        assert!(cmd_tx.push(AudioCommand::SetDeckPfl { deck: DeckId::B, enabled: true }).is_ok());
        assert!(cmd_tx.push(AudioCommand::SetRoutingMode(OutputRoutingMode::SplitMono)).is_ok());
        assert!(cmd_tx.push(AudioCommand::SetCueMix(0.0)).is_ok());

        let mut buf = vec![0.0f32; 4096 * 2];
        rt.process_buffer(&mut buf, 2);

        let mut l_energy = 0.0f32;
        let mut r_energy = 0.0f32;
        for ch in buf.as_chunks::<2>().0.iter().skip(3072) {
            l_energy += ch[0] * ch[0];
            r_energy += ch[1] * ch[1];
        }

        assert!(l_energy < 1e-4, "Master L should be silent when crossfader is left, got {l_energy}");
        assert!(r_energy > 1.0, "Headphone R should carry PFL Deck B, got {r_energy}");
    }
}
