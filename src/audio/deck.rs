use std::sync::Arc;

use crate::analysis::loader::TrackData;
use crate::audio::dsp::{OnePoleSmoother, ThreeBandEq};

/// Frame distance threshold for Pioneer/VDJ CUE point placement vs preview.
pub const CUE_THRESHOLD_FRAMES: f64 = 2048.0;

/// Anti-click ramp time constant (ms) on transport start/stop transitions.
const TRANSPORT_ENV_MS: f64 = 3.0;

/// Channel gain smoothing time constant (ms).
const GAIN_SMOOTH_MS: f64 = 8.0;

/// Identifier for one of the two mixing decks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeckId {
    A,
    B,
}

/// Decoupled playback source abstraction (Phase 2 adds a streaming variant).
pub enum AudioSource {
    InMemory(Arc<TrackData>),
}

impl AudioSource {
    #[inline]
    fn sample_rate(&self) -> u32 {
        match self {
            Self::InMemory(track) => track.sample_rate,
        }
    }

    #[inline]
    fn total_frames(&self) -> usize {
        match self {
            Self::InMemory(track) => track.total_frames,
        }
    }

    #[inline]
    fn frame_stereo(&self, idx: isize) -> (f32, f32) {
        match self {
            Self::InMemory(track) => {
                if idx < 0 || (idx as usize) >= track.total_frames {
                    return (0.0, 0.0);
                }
                let base = (idx as usize) * 2;
                let l = track.samples[base] as f32 * (1.0 / 32768.0);
                let r = track.samples[base + 1] as f32 * (1.0 / 32768.0);
                (l, r)
            }
        }
    }
}

/// Real-time audio playback state for a single DJ deck.
pub struct Deck {
    source: Option<AudioSource>,
    position: f64,
    cue_point: f64,
    playing: bool,
    cue_previewing: bool,
    pitch_ratio: f64,
    pitch_bend: f64,
    gain: OnePoleSmoother,
    eq: ThreeBandEq,
    env: OnePoleSmoother,
    output_sample_rate: f64,
    peak_meter: f32,
    peak_decay: f32,
}

impl Deck {
    pub fn new(output_sample_rate: f64) -> Self {
        let fs = output_sample_rate.max(1.0);
        Self {
            source: None,
            position: 0.0,
            cue_point: 0.0,
            playing: false,
            cue_previewing: false,
            pitch_ratio: 1.0,
            pitch_bend: 0.0,
            gain: OnePoleSmoother::new(1.0, GAIN_SMOOTH_MS, fs),
            eq: ThreeBandEq::new(fs),
            env: OnePoleSmoother::new(0.0, TRANSPORT_ENV_MS, fs),
            output_sample_rate: fs,
            peak_meter: 0.0,
            peak_decay: (-1.0 / (0.15 * fs)).exp() as f32,
        }
    }

    pub fn set_output_sample_rate(&mut self, sample_rate: f64) {
        let fs = sample_rate.max(1.0);
        self.output_sample_rate = fs;
        self.gain.set_time_ms(GAIN_SMOOTH_MS, fs);
        self.env.set_time_ms(TRANSPORT_ENV_MS, fs);
        self.eq.set_sample_rate(fs);
        self.peak_decay = (-1.0 / (0.15 * fs)).exp() as f32;
    }

    /// Replaces the current track and returns the old `Arc<TrackData>` for off-RT disposal.
    pub fn load_track(&mut self, track: Arc<TrackData>) -> Option<Arc<TrackData>> {
        let old = match self.source.take() {
            Some(AudioSource::InMemory(prev)) => Some(prev),
            None => None,
        };
        self.source = Some(AudioSource::InMemory(track));
        self.position = 0.0;
        self.cue_point = 0.0;
        self.playing = false;
        self.cue_previewing = false;
        self.env.snap(0.0);
        self.eq.reset();
        self.peak_meter = 0.0;
        old
    }

    pub fn toggle_play(&mut self) {
        if self.source.is_none() {
            return;
        }
        if self.playing {
            self.playing = false;
        } else {
            // If playback starts at the end of the track, rewind to start or cue.
            if let Some(src) = &self.source {
                if self.position >= (src.total_frames().saturating_sub(1)) as f64 {
                    self.position = 0.0;
                }
            }
            self.playing = true;
            self.cue_previewing = false;
        }
        self.sync_env_target();
    }

    pub fn seek(&mut self, frame: f64) {
        let max_frame = self
            .source
            .as_ref()
            .map(|s| s.total_frames().saturating_sub(1) as f64)
            .unwrap_or(0.0);
        self.position = frame.clamp(0.0, max_frame);
    }

    pub fn set_cue_here(&mut self) {
        if self.source.is_some() {
            self.cue_point = self.position;
        }
    }

    /// Pioneer / VirtualDJ CUE press transition.
    pub fn cue_press(&mut self) {
        if self.source.is_none() {
            return;
        }
        if self.playing {
            self.playing = false;
            self.cue_previewing = false;
            self.position = self.cue_point;
        } else if (self.position - self.cue_point).abs() > CUE_THRESHOLD_FRAMES {
            self.cue_point = self.position;
        } else {
            self.position = self.cue_point;
            self.cue_previewing = true;
        }
        self.sync_env_target();
    }

    /// Pioneer / VirtualDJ CUE release transition.
    pub fn cue_release(&mut self) {
        if self.cue_previewing {
            self.cue_previewing = false;
            if !self.playing {
                self.position = self.cue_point;
            }
            self.sync_env_target();
        }
    }

    pub fn set_pitch(&mut self, ratio: f64) {
        self.pitch_ratio = ratio.clamp(0.84, 1.16);
    }

    pub fn set_pitch_bend(&mut self, bend: f64) {
        self.pitch_bend = bend.clamp(-0.08, 0.08);
    }

    pub fn set_gain(&mut self, gain: f32) {
        self.gain.set_target(gain.clamp(0.0, 2.0));
    }

    pub fn set_eq(&mut self, low: f32, mid: f32, high: f32) {
        self.eq.set_gains(low, mid, high);
    }

    pub fn set_eq_kills(&mut self, low: bool, mid: bool, high: bool) {
        self.eq.set_kills(low, mid, high);
    }

    #[inline]
    pub fn position(&self) -> f64 {
        self.position
    }

    #[inline]
    pub fn cue_point(&self) -> f64 {
        self.cue_point
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.playing || self.cue_previewing
    }

    #[inline]
    pub fn is_playing(&self) -> bool {
        self.playing
    }

    #[inline]
    pub fn is_cue_previewing(&self) -> bool {
        self.cue_previewing
    }

    #[inline]
    pub fn peak_meter(&self) -> f32 {
        self.peak_meter
    }

    #[inline]
    pub fn step_per_output_frame(&self) -> f64 {
        let track_sr = self
            .source
            .as_ref()
            .map(|s| s.sample_rate() as f64)
            .unwrap_or(self.output_sample_rate);
        (track_sr / self.output_sample_rate) * (self.pitch_ratio + self.pitch_bend)
    }

    fn sync_env_target(&mut self) {
        self.env.set_target(if self.is_active() { 1.0 } else { 0.0 });
    }

    /// Produces the next stereo frame on the real-time audio thread (zero allocs/locks/drops).
    #[inline]
    pub fn next_frame(&mut self) -> (f32, f32) {
        let env = self.env.next();
        let gain = self.gain.next();

        let (raw_l, raw_r) = if let Some(src) = &self.source {
            let total = src.total_frames();
            if total == 0 {
                (0.0, 0.0)
            } else if self.is_active() || env > 1e-5 {
                let idx = self.position.floor() as isize;
                let frac = (self.position - idx as f64) as f32;

                let (l0, r0) = src.frame_stereo(idx - 1);
                let (l1, r1) = src.frame_stereo(idx);
                let (l2, r2) = src.frame_stereo(idx + 1);
                let (l3, r3) = src.frame_stereo(idx + 2);

                let sl = hermite4(l0, l1, l2, l3, frac) * env;
                let sr = hermite4(r0, r1, r2, r3, frac) * env;

                if self.is_active() {
                    let step = self.step_per_output_frame();
                    let next_pos = self.position + step;
                    let max_pos = (total.saturating_sub(1)) as f64;
                    if next_pos >= max_pos {
                        self.position = max_pos;
                        self.playing = false;
                        self.cue_previewing = false;
                        self.sync_env_target();
                    } else if next_pos < 0.0 {
                        self.position = 0.0;
                    } else {
                        self.position = next_pos;
                    }
                }

                (sl, sr)
            } else {
                (0.0, 0.0)
            }
        } else {
            (0.0, 0.0)
        };

        let (eq_l, eq_r) = self.eq.process_stereo(raw_l, raw_r);
        let out_l = eq_l * gain;
        let out_r = eq_r * gain;

        let level = out_l.abs().max(out_r.abs());
        if level > self.peak_meter {
            self.peak_meter = level;
        } else {
            self.peak_meter *= self.peak_decay;
        }

        (out_l, out_r)
    }
}

/// 4-point cubic Hermite interpolation (Catmull-Rom / audio varispeed).
#[inline]
pub fn hermite4(y0: f32, y1: f32, y2: f32, y3: f32, t: f32) -> f32 {
    let c0 = y1;
    let c1 = 0.5 * (y2 - y0);
    let c2 = y0 - 2.5 * y1 + 2.0 * y2 - 0.5 * y3;
    let c3 = 0.5 * (y3 - y0) + 1.5 * (y1 - y2);
    ((c3 * t + c2) * t + c1) * t + c0
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn dummy_track(sample_rate: u32, frames: usize) -> Arc<TrackData> {
        let mut samples = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let v = ((i as f32 * 0.05).sin() * 16000.0) as i16;
            samples.push(v);
            samples.push(v);
        }
        Arc::new(TrackData {
            samples: Arc::from(samples),
            sample_rate,
            total_frames: frames,
            duration_secs: frames as f64 / sample_rate as f64,
            title: "Test Track".to_string(),
            path: PathBuf::from("test.wav"),
            waveform: Vec::new(),
        })
    }

    #[test]
    fn test_hermite_and_pitch_step() {
        // Exact endpoints for Hermite interpolation.
        assert!((hermite4(0.1, 0.4, 0.8, 0.2, 0.0) - 0.4).abs() < 1e-6);
        assert!((hermite4(0.1, 0.4, 0.8, 0.2, 1.0) - 0.8).abs() < 1e-6);

        // Same sample rate, pitch 1.0 -> exact 1.0 frame per output sample.
        let mut deck_same = Deck::new(44_100.0);
        deck_same.load_track(dummy_track(44_100, 10_000));
        assert!((deck_same.step_per_output_frame() - 1.0).abs() < 1e-12);

        deck_same.toggle_play();
        for _ in 0..100 {
            deck_same.next_frame();
        }
        assert!((deck_same.position() - 100.0).abs() < 1e-9);

        // 44100 Hz track on 48000 Hz output -> step = 44100 / 48000.
        let mut deck_resamp = Deck::new(48_000.0);
        deck_resamp.load_track(dummy_track(44_100, 10_000));
        let expected_step = 44_100.0 / 48_000.0;
        assert!((deck_resamp.step_per_output_frame() - expected_step).abs() < 1e-12);

        deck_resamp.set_pitch(1.08);
        assert!((deck_resamp.step_per_output_frame() - expected_step * 1.08).abs() < 1e-12);
    }

    #[test]
    fn test_cue_state_machine() {
        let mut deck = Deck::new(48_000.0);
        deck.load_track(dummy_track(48_000, 48_000));

        // 1. Paused far from CUE (> 2048 frames) + CuePress -> sets cue_point = position.
        deck.seek(5000.0);
        deck.cue_press();
        assert!(!deck.is_playing());
        assert!(!deck.is_cue_previewing());
        assert!((deck.cue_point() - 5000.0).abs() < 1e-6);

        // 2. Paused at CUE + CuePress -> preview while held; CueRelease -> stops and returns to CUE.
        deck.cue_press();
        assert!(deck.is_cue_previewing());
        assert!(!deck.is_playing());
        for _ in 0..200 {
            deck.next_frame();
        }
        assert!(deck.position() > 5000.0);
        deck.cue_release();
        assert!(!deck.is_cue_previewing());
        assert!((deck.position() - 5000.0).abs() < 1e-6);

        // 3. Play while holding Cue -> latches playback even after CueRelease.
        deck.cue_press();
        assert!(deck.is_cue_previewing());
        deck.toggle_play();
        assert!(deck.is_playing());
        assert!(!deck.is_cue_previewing());
        deck.cue_release();
        assert!(deck.is_playing());

        // 4. Playing + CuePress -> stops and snaps back to cue_point.
        for _ in 0..300 {
            deck.next_frame();
        }
        assert!(deck.position() > 5000.0);
        deck.cue_press();
        assert!(!deck.is_playing());
        assert!((deck.position() - 5000.0).abs() < 1e-6);

        // 5. SET CUE updates cue_point explicitly.
        deck.seek(12_345.0);
        deck.set_cue_here();
        assert!((deck.cue_point() - 12_345.0).abs() < 1e-6);
    }
}
