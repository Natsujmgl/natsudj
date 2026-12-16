use std::f32::consts::FRAC_PI_4;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream};
use rtrb::{Consumer, Producer, RingBuffer};

use crate::analysis::loader::TrackData;
use crate::audio::deck::{Deck, DeckId};
use crate::audio::dsp::OnePoleSmoother;

const CMD_QUEUE_CAPACITY: usize = 256;
const TRASH_QUEUE_CAPACITY: usize = 32;
const CROSSFADER_SMOOTH_MS: f64 = 6.0;
const MASTER_SMOOTH_MS: f64 = 6.0;

/// Lock-free commands sent from the UI thread to the real-time audio callback.
pub enum AudioCommand {
    LoadTrack {
        deck: DeckId,
        track: Arc<TrackData>,
    },
    TogglePlay(DeckId),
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
    SetCrossfader(f32),
    SetMasterGain(f32),
}

/// Wait-free atomic telemetry published by the audio thread for the UI thread.
#[derive(Debug, Default)]
pub struct SharedTelemetry {
    pos_a: AtomicU64,
    pos_b: AtomicU64,
    cue_a: AtomicU64,
    cue_b: AtomicU64,
    playing_a: AtomicBool,
    playing_b: AtomicBool,
    peak_a: AtomicU32,
    peak_b: AtomicU32,
    peak_master: AtomicU32,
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

    #[inline]
    fn store(
        &self,
        deck_a: &Deck,
        deck_b: &Deck,
        peak_master: f32,
    ) {
        self.pos_a
            .store(deck_a.position().to_bits(), Ordering::Relaxed);
        self.pos_b
            .store(deck_b.position().to_bits(), Ordering::Relaxed);
        self.cue_a
            .store(deck_a.cue_point().to_bits(), Ordering::Relaxed);
        self.cue_b
            .store(deck_b.cue_point().to_bits(), Ordering::Relaxed);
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
#[inline]
pub fn crossfader_gains(x: f32) -> (f32, f32) {
    crossfader_gains_with_curve(x, CrossfaderCurve::ConstantPower)
}

/// Real-time mixer state owned exclusively by the `cpal` audio callback thread.
struct RtMixerState {
    deck_a: Deck,
    deck_b: Deck,
    crossfader: OnePoleSmoother,
    master_gain: OnePoleSmoother,
    master_peak: f32,
    peak_decay: f32,
    cmd_rx: Consumer<AudioCommand>,
    trash_tx: Producer<Arc<TrackData>>,
    telemetry: Arc<SharedTelemetry>,
}

impl RtMixerState {
    fn new(
        sample_rate: f64,
        cmd_rx: Consumer<AudioCommand>,
        trash_tx: Producer<Arc<TrackData>>,
        telemetry: Arc<SharedTelemetry>,
    ) -> Self {
        let fs = sample_rate.max(1.0);
        Self {
            deck_a: Deck::new(fs),
            deck_b: Deck::new(fs),
            crossfader: OnePoleSmoother::new(0.0, CROSSFADER_SMOOTH_MS, fs),
            master_gain: OnePoleSmoother::new(1.0, MASTER_SMOOTH_MS, fs),
            master_peak: 0.0,
            peak_decay: (-1.0 / (0.15 * fs)).exp() as f32,
            cmd_rx,
            trash_tx,
            telemetry,
        }
    }

    #[inline]
    fn drain_commands(&mut self) {
        while let Ok(cmd) = self.cmd_rx.pop() {
            match cmd {
                AudioCommand::LoadTrack { deck, track } => {
                    let old = match deck {
                        DeckId::A => self.deck_a.load_track(track),
                        DeckId::B => self.deck_b.load_track(track),
                    };
                    if let Some(old_track) = old {
                        // Send old track back to UI thread so Arc<TrackData> never drops on RT thread.
                        let _ = self.trash_tx.push(old_track);
                    }
                }
                AudioCommand::TogglePlay(deck) => self.deck_mut(deck).toggle_play(),
                AudioCommand::Seek { deck, frame } => self.deck_mut(deck).seek(frame),
                AudioCommand::SetCueHere(deck) => self.deck_mut(deck).set_cue_here(),
                AudioCommand::CuePress(deck) => self.deck_mut(deck).cue_press(),
                AudioCommand::CueRelease(deck) => self.deck_mut(deck).cue_release(),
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
                AudioCommand::SetCrossfader(x) => self.crossfader.set_target(x.clamp(-1.0, 1.0)),
                AudioCommand::SetMasterGain(g) => self.master_gain.set_target(g.clamp(0.0, 1.5)),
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
    fn next_master_frame(&mut self) -> (f32, f32) {
        let (la, ra) = self.deck_a.next_frame();
        let (lb, rb) = self.deck_b.next_frame();

        let xf = self.crossfader.next();
        let (ga, gb) = crossfader_gains(xf);
        let mg = self.master_gain.next();

        let out_l = ((la * ga + lb * gb) * mg).tanh();
        let out_r = ((ra * ga + rb * gb) * mg).tanh();

        let level = out_l.abs().max(out_r.abs());
        if level > self.master_peak {
            self.master_peak = level;
        } else {
            self.master_peak *= self.peak_decay;
        }

        (out_l, out_r)
    }

    fn process_buffer<T: OutputSample>(&mut self, output: &mut [T], channels: usize) {
        self.drain_commands();
        let ch = channels.max(1);
        for frame in output.chunks_mut(ch) {
            let (l, r) = self.next_master_frame();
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
    trash_rx: Consumer<Arc<TrackData>>,
    telemetry: Arc<SharedTelemetry>,
    device_info: AudioDeviceInfo,
    _stream: Option<Stream>,
}

impl AudioEngine {
    /// Initializes the default OS audio output stream without panicking if unavailable.
    pub fn new() -> Self {
        let (cmd_tx, cmd_rx) = RingBuffer::<AudioCommand>::new(CMD_QUEUE_CAPACITY);
        let (trash_tx, trash_rx) = RingBuffer::<Arc<TrackData>>::new(TRASH_QUEUE_CAPACITY);
        let telemetry = Arc::new(SharedTelemetry::default());

        match Self::start_default_stream(cmd_rx, trash_tx, Arc::clone(&telemetry)) {
            Ok((stream, device_info)) => Self {
                cmd_tx,
                trash_rx,
                telemetry,
                device_info,
                _stream: Some(stream),
            },
            Err(reason) => Self {
                cmd_tx,
                trash_rx,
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
        trash_tx: Producer<Arc<TrackData>>,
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

        let mut rt_state = RtMixerState::new(sample_rate as f64, cmd_rx, trash_tx, telemetry);
        rt_state.deck_a.set_output_sample_rate(sample_rate as f64);
        rt_state.deck_b.set_output_sample_rate(sample_rate as f64);

        let err_fn = |_err: cpal::StreamError| {
            // Avoid stderr locking or allocations from audio error callbacks.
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
        self.cmd_tx.push(cmd).is_ok()
    }

    /// Drops any replaced `Arc<TrackData>` returned by the audio thread on the UI thread.
    pub fn collect_garbage(&mut self) {
        while let Ok(old_track) = self.trash_rx.pop() {
            drop(old_track);
        }
    }

    pub fn telemetry(&self) -> &Arc<SharedTelemetry> {
        &self.telemetry
    }

    pub fn device_info(&self) -> &AudioDeviceInfo {
        &self.device_info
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
}
