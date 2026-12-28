use std::sync::Arc;

use crate::analysis::loader::TrackData;
use crate::analysis::stems::StemTrackData;
use crate::analysis::stream::StreamingTrack;
use crate::audio::dsp::{BipolarFilter, OnePoleSmoother, ThreeBandEq, VocalIsolator};
use crate::audio::fx::{DeckFx, FxKind};
use crate::audio::keylock::KeylockState;

/// Number of Hot Cue slots per deck.
pub const NUM_HOT_CUES: usize = 8;

/// Frame distance threshold for Pioneer/VDJ CUE point placement vs preview.
pub const CUE_THRESHOLD_FRAMES: f64 = 2048.0;

/// Selectable pitch fader range options.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PitchRange {
    Pct8,
    Pct16,
    Pct50,
}

impl PitchRange {
    pub fn max_pct(self) -> f32 {
        match self {
            Self::Pct8 => 8.0,
            Self::Pct16 => 16.0,
            Self::Pct50 => 50.0,
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Pct8 => Self::Pct16,
            Self::Pct16 => Self::Pct50,
            Self::Pct50 => Self::Pct8,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pct8 => "±8%",
            Self::Pct16 => "±16%",
            Self::Pct50 => "±50%",
        }
    }
}

/// Active BPM-quantized auto-loop state for a deck.
#[derive(Clone, Copy, Debug, Default)]
pub struct LoopState {
    pub active: bool,
    pub start_frame: f64,
    pub end_frame: f64,
    pub beats: f32,
}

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

/// Decoupled playback source abstraction (RAM, bounded-RAM streaming, or studio dual-stems).
pub enum AudioSource {
    InMemory(Arc<TrackData>),
    Streaming(Box<StreamingTrack>),
    Stems(Arc<StemTrackData>),
}

impl AudioSource {
    #[inline]
    fn sample_rate(&self) -> u32 {
        match self {
            Self::InMemory(track) => track.sample_rate,
            Self::Streaming(stream) => stream.sample_rate(),
            Self::Stems(stems) => stems.sample_rate,
        }
    }

    #[inline]
    fn total_frames(&self) -> usize {
        match self {
            Self::InMemory(track) => track.total_frames,
            Self::Streaming(stream) => stream.total_frames(),
            Self::Stems(stems) => stems.total_frames,
        }
    }

    #[inline]
    fn bpm(&self) -> Option<f32> {
        match self {
            Self::InMemory(track) => track.bpm,
            Self::Streaming(_) => None,
            Self::Stems(stems) => stems.bpm,
        }
    }

    #[inline]
    fn auto_gain(&self) -> f32 {
        match self {
            Self::InMemory(track) => track.auto_gain,
            Self::Streaming(_) => 1.0,
            Self::Stems(stems) => stems.auto_gain,
        }
    }

    #[inline]
    fn is_stems(&self) -> bool {
        matches!(self, Self::Stems(_))
    }

    #[inline]
    fn path_eq(&self, target: &std::path::Path) -> bool {
        match self {
            Self::InMemory(t) => t.path == target,
            Self::Stems(s) => s.path == target,
            Self::Streaming(_) => false,
        }
    }

    #[inline]
    fn prepare_buffers(&mut self, pos_frame: f64, drop_chunk: &mut impl FnMut(Arc<[i16]>)) {
        if let Self::Streaming(stream) = self {
            stream.prepare_buffers(pos_frame, drop_chunk);
        }
    }

    #[inline]
    fn request_seek(&mut self, frame: usize, drop_chunk: &mut impl FnMut(Arc<[i16]>)) {
        if let Self::Streaming(stream) = self {
            stream.request_seek(frame, drop_chunk);
        }
    }

    #[inline]
    fn frame_stereo(&self, idx: isize, stem_vocal: f32, stem_inst: f32) -> (f32, f32) {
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
            Self::Streaming(stream) => stream.frame_stereo(idx),
            Self::Stems(stems) => {
                if idx < 0 || (idx as usize) >= stems.total_frames {
                    return (0.0, 0.0);
                }
                let base = (idx as usize) * 2;
                let inv = 1.0 / 32768.0;
                let vl = stems.vocals[base] as f32 * inv;
                let vr = stems.vocals[base + 1] as f32 * inv;
                let il = stems.instrumental[base] as f32 * inv;
                let ir = stems.instrumental[base + 1] as f32 * inv;
                (vl * stem_vocal + il * stem_inst, vr * stem_vocal + ir * stem_inst)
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
    auto_gain_enabled: bool,
    auto_gain_smoother: OnePoleSmoother,
    eq: ThreeBandEq,
    vocal_iso: VocalIsolator,
    stem_vocal_gain: OnePoleSmoother,
    stem_inst_gain: OnePoleSmoother,
    filter: BipolarFilter,
    keylock_enabled: bool,
    keylock: KeylockState,
    fx: DeckFx,
    brake_active: bool,
    brake_factor: f64,
    env: OnePoleSmoother,
    output_sample_rate: f64,
    peak_meter: f32,
    peak_decay: f32,
    hot_cues: [Option<f64>; NUM_HOT_CUES],
    loop_state: LoopState,
    pfl: bool,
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
            auto_gain_enabled: true,
            auto_gain_smoother: OnePoleSmoother::new(1.0, GAIN_SMOOTH_MS, fs),
            eq: ThreeBandEq::new(fs),
            vocal_iso: VocalIsolator::new(fs),
            stem_vocal_gain: OnePoleSmoother::new(1.0, GAIN_SMOOTH_MS, fs),
            stem_inst_gain: OnePoleSmoother::new(1.0, GAIN_SMOOTH_MS, fs),
            filter: BipolarFilter::new(fs),
            keylock_enabled: false,
            keylock: KeylockState::new(),
            fx: DeckFx::new(fs),
            brake_active: false,
            brake_factor: 1.0,
            env: OnePoleSmoother::new(0.0, TRANSPORT_ENV_MS, fs),
            output_sample_rate: fs,
            peak_meter: 0.0,
            peak_decay: (-1.0 / (0.15 * fs)).exp() as f32,
            hot_cues: [None; NUM_HOT_CUES],
            loop_state: LoopState::default(),
            pfl: false,
        }
    }

    pub fn set_output_sample_rate(&mut self, sample_rate: f64) {
        let fs = sample_rate.max(1.0);
        self.output_sample_rate = fs;
        self.gain.set_time_ms(GAIN_SMOOTH_MS, fs);
        self.auto_gain_smoother.set_time_ms(GAIN_SMOOTH_MS, fs);
        self.env.set_time_ms(TRANSPORT_ENV_MS, fs);
        self.eq.set_sample_rate(fs);
        self.vocal_iso.set_sample_rate(fs);
        self.stem_vocal_gain.set_time_ms(GAIN_SMOOTH_MS, fs);
        self.stem_inst_gain.set_time_ms(GAIN_SMOOTH_MS, fs);
        self.filter.set_sample_rate(fs);
        self.fx.set_sample_rate(fs);
        self.peak_decay = (-1.0 / (0.15 * fs)).exp() as f32;
    }

    /// Replaces the current source with an in-memory track, returning the old source for off-RT disposal.
    pub fn load_track(&mut self, track: Arc<TrackData>) -> Option<AudioSource> {
        let ag = track.auto_gain;
        let old = self.source.replace(AudioSource::InMemory(track));
        self.reset_after_load(ag);
        old
    }

    /// Replaces the current source with a streaming track, returning the old source for off-RT disposal.
    pub fn load_stream(&mut self, stream: Box<StreamingTrack>) -> Option<AudioSource> {
        let old = self.source.replace(AudioSource::Streaming(stream));
        self.reset_after_load(1.0);
        old
    }

    /// Loads studio-separated dual stems; preserves position/cues/play state if hot-swapping the same track.
    pub fn load_stems(&mut self, stems: Arc<StemTrackData>) -> Option<AudioSource> {
        let same_track = self
            .source
            .as_ref()
            .map(|s| s.path_eq(&stems.path))
            .unwrap_or(false);
        let max_frame = stems.total_frames.saturating_sub(1) as f64;
        let ag = stems.auto_gain;
        let old = self.source.replace(AudioSource::Stems(stems));

        if same_track {
            self.position = self.position.clamp(0.0, max_frame);
            self.cue_point = self.cue_point.clamp(0.0, max_frame);
            self.keylock.reset(self.position);
        } else {
            self.reset_after_load(ag);
        }
        old
    }

    /// Restores persisted cue point and hot cues (stored in seconds) onto the current track.
    pub fn restore_cues_secs(
        &mut self,
        cue_secs: Option<f64>,
        hot_cues_secs: [Option<f64>; NUM_HOT_CUES],
    ) {
        let Some(src) = &self.source else {
            return;
        };
        let sr = src.sample_rate() as f64;
        let max_frame = src.total_frames().saturating_sub(1) as f64;
        if let Some(cs) = cue_secs {
            if cs.is_finite() && cs >= 0.0 {
                self.cue_point = (cs * sr).clamp(0.0, max_frame);
            }
        }
        for (slot, maybe_secs) in hot_cues_secs.iter().enumerate() {
            if let Some(s) = maybe_secs {
                if s.is_finite() && *s >= 0.0 {
                    self.hot_cues[slot] = Some((s * sr).clamp(0.0, max_frame));
                }
            }
        }
    }

    fn reset_after_load(&mut self, auto_gain: f32) {
        self.position = 0.0;
        self.cue_point = 0.0;
        self.playing = false;
        self.cue_previewing = false;
        self.env.snap(0.0);
        self.auto_gain_smoother
            .snap(if self.auto_gain_enabled { auto_gain } else { 1.0 });
        self.eq.reset();
        self.vocal_iso.reset();
        self.filter.reset();
        self.fx.reset();
        self.brake_active = false;
        self.brake_factor = 1.0;
        self.keylock.reset(0.0);
        self.peak_meter = 0.0;
        self.hot_cues = [None; NUM_HOT_CUES];
        self.loop_state = LoopState::default();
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

    pub fn seek_rt(&mut self, frame: f64, drop_chunk: &mut impl FnMut(Arc<[i16]>)) {
        let max_frame = self
            .source
            .as_ref()
            .map(|s| s.total_frames().saturating_sub(1) as f64)
            .unwrap_or(0.0);
        let target = frame.clamp(0.0, max_frame);
        self.position = target;
        if let Some(src) = &mut self.source {
            src.request_seek(target as usize, drop_chunk);
        }
        self.keylock.reset(self.position);
    }

    #[cfg(test)]
    pub fn seek(&mut self, frame: f64) {
        self.seek_rt(frame, &mut |_| {});
    }

    pub fn set_cue_here(&mut self) {
        if self.source.is_some() {
            self.cue_point = self.position;
        }
    }

    /// Pioneer / VirtualDJ CUE press transition.
    pub fn cue_press_rt(&mut self, drop_chunk: &mut impl FnMut(Arc<[i16]>)) {
        if self.source.is_none() {
            return;
        }
        if self.playing {
            self.playing = false;
            self.cue_previewing = false;
            self.position = self.cue_point;
            if let Some(src) = &mut self.source {
                src.request_seek(self.position as usize, drop_chunk);
            }
            self.keylock.reset(self.position);
        } else if (self.position - self.cue_point).abs() > CUE_THRESHOLD_FRAMES {
            self.cue_point = self.position;
        } else {
            self.position = self.cue_point;
            self.cue_previewing = true;
            self.keylock.reset(self.position);
        }
        self.sync_env_target();
    }

    #[cfg(test)]
    pub fn cue_press(&mut self) {
        self.cue_press_rt(&mut |_| {});
    }

    /// Pioneer / VirtualDJ CUE release transition.
    pub fn cue_release_rt(&mut self, drop_chunk: &mut impl FnMut(Arc<[i16]>)) {
        if self.cue_previewing {
            self.cue_previewing = false;
            if !self.playing {
                self.position = self.cue_point;
                if let Some(src) = &mut self.source {
                    src.request_seek(self.position as usize, drop_chunk);
                }
                self.keylock.reset(self.position);
            }
            self.sync_env_target();
        }
    }

    #[cfg(test)]
    pub fn cue_release(&mut self) {
        self.cue_release_rt(&mut |_| {});
    }

    pub fn set_pitch(&mut self, ratio: f64) {
        self.pitch_ratio = ratio.clamp(0.50, 1.50);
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

    pub fn set_filter(&mut self, value: f32) {
        self.filter.set_value(value);
    }

    pub fn set_vocal_inst(&mut self, vocal: f32, inst: f32) {
        let v = vocal.clamp(0.0, 1.5);
        let i = inst.clamp(0.0, 1.5);
        self.vocal_iso.set_gains(v, i);
        self.stem_vocal_gain.set_target(v);
        self.stem_inst_gain.set_target(i);
    }

    pub fn set_keylock(&mut self, enabled: bool) {
        self.keylock_enabled = enabled;
        self.keylock.reset(self.position);
    }

    pub fn set_auto_gain(&mut self, enabled: bool) {
        self.auto_gain_enabled = enabled;
        let target = if enabled {
            self.source.as_ref().map(|s| s.auto_gain()).unwrap_or(1.0)
        } else {
            1.0
        };
        self.auto_gain_smoother.set_target(target);
    }

    pub fn set_fx(&mut self, kind: FxKind, wet: f32) {
        self.fx.set_params(kind, wet);
    }

    pub fn set_vinyl_brake(&mut self, active: bool) {
        self.brake_active = active;
    }

    pub fn set_pfl(&mut self, enabled: bool) {
        self.pfl = enabled;
    }

    #[inline]
    pub fn is_pfl(&self) -> bool {
        self.pfl
    }

    pub fn trigger_hot_cue_rt(&mut self, slot: usize, drop_chunk: &mut impl FnMut(Arc<[i16]>)) {
        if slot >= NUM_HOT_CUES || self.source.is_none() {
            return;
        }
        if let Some(frame) = self.hot_cues[slot] {
            self.position = frame;
            self.playing = true;
            self.cue_previewing = false;
            if let Some(src) = &mut self.source {
                src.request_seek(frame as usize, drop_chunk);
            }
            self.keylock.reset(frame);
            self.sync_env_target();
        } else {
            self.hot_cues[slot] = Some(self.position);
        }
    }

    #[cfg(test)]
    pub fn trigger_hot_cue(&mut self, slot: usize) {
        self.trigger_hot_cue_rt(slot, &mut |_| {});
    }

    pub fn clear_hot_cue(&mut self, slot: usize) {
        if slot < NUM_HOT_CUES {
            self.hot_cues[slot] = None;
        }
    }

    #[inline]
    pub fn hot_cue(&self, slot: usize) -> Option<f64> {
        self.hot_cues.get(slot).copied().flatten()
    }

    pub fn set_auto_loop(&mut self, beats: f32) {
        let Some(src) = &self.source else {
            return;
        };
        if self.loop_state.active && (self.loop_state.beats - beats).abs() < 1e-3 {
            self.loop_state.active = false;
            return;
        }
        let bpm = src.bpm().unwrap_or(120.0).max(40.0) as f64;
        let frames = (60.0 / bpm) * (beats as f64) * (src.sample_rate() as f64);
        let max_frame = src.total_frames().saturating_sub(1) as f64;
        let start = self.position.clamp(0.0, max_frame);
        let end = (start + frames).min(max_frame);
        if end - start >= 64.0 {
            self.loop_state = LoopState {
                active: true,
                start_frame: start,
                end_frame: end,
                beats,
            };
        }
    }

    pub fn halve_loop(&mut self) {
        if !self.loop_state.active {
            return;
        }
        let new_beats = (self.loop_state.beats * 0.5).max(0.25);
        let len = (self.loop_state.end_frame - self.loop_state.start_frame) * 0.5;
        if len >= 64.0 {
            self.loop_state.beats = new_beats;
            self.loop_state.end_frame = self.loop_state.start_frame + len;
            if self.position >= self.loop_state.end_frame {
                self.position = self.loop_state.start_frame;
            }
        }
    }

    pub fn double_loop(&mut self) {
        let Some(src) = &self.source else {
            return;
        };
        if !self.loop_state.active {
            return;
        }
        let new_beats = (self.loop_state.beats * 2.0).min(32.0);
        if (new_beats - self.loop_state.beats).abs() < 1e-3 {
            return;
        }
        let len = (self.loop_state.end_frame - self.loop_state.start_frame) * 2.0;
        let max_frame = src.total_frames().saturating_sub(1) as f64;
        let new_end = (self.loop_state.start_frame + len).min(max_frame);
        if new_end - self.loop_state.start_frame >= 64.0 {
            self.loop_state.beats = new_beats;
            self.loop_state.end_frame = new_end;
        }
    }

    pub fn exit_loop(&mut self) {
        self.loop_state.active = false;
    }

    #[inline]
    pub fn loop_state(&self) -> LoopState {
        self.loop_state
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

    #[cfg(test)]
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
    pub fn next_frame_rt(&mut self, can_retire: bool, drop_chunk: &mut impl FnMut(Arc<[i16]>)) -> (f32, f32) {
        if self.brake_active {
            let dec = 1.0 / (0.75 * self.output_sample_rate);
            self.brake_factor = (self.brake_factor - dec).max(0.0);
        } else if self.brake_factor < 1.0 {
            let inc = 1.0 / (0.25 * self.output_sample_rate);
            self.brake_factor = (self.brake_factor + inc).min(1.0);
        }

        let env = self.env.next();
        let gain = self.gain.next() * self.auto_gain_smoother.next();
        let live_bpm = self
            .source
            .as_ref()
            .and_then(|s| s.bpm())
            .unwrap_or(120.0) as f64
            * (self.pitch_ratio + self.pitch_bend).max(0.5);

        if can_retire {
            if let Some(src) = &mut self.source {
                src.prepare_buffers(self.position, drop_chunk);
            }
        }

        let is_active = self.is_active();
        let step = self.step_per_output_frame() * self.brake_factor;
        let stem_v = self.stem_vocal_gain.next();
        let stem_i = self.stem_inst_gain.next();
        let mut reached_end = false;
        let mut is_stems = false;

        let (raw_l, raw_r) = if let Some(src) = &self.source {
            is_stems = src.is_stems();
            let total = src.total_frames();
            if total == 0 {
                (0.0, 0.0)
            } else if is_active || env > 1e-5 {
                let use_keylock = self.keylock_enabled
                    && self.brake_factor >= 0.999
                    && (self.pitch_ratio + self.pitch_bend - 1.0).abs() > 0.002;
                let (sl, sr) = if use_keylock {
                    let base_step = src.sample_rate() as f64 / self.output_sample_rate;
                    let (kl, kr) = self
                        .keylock
                        .next_stereo(self.position, base_step, total, |i| {
                            src.frame_stereo(i, stem_v, stem_i)
                        });
                    (kl * env, kr * env)
                } else {
                    let idx = self.position.floor() as isize;
                    let frac = (self.position - idx as f64) as f32;

                    let (l0, r0) = src.frame_stereo(idx - 1, stem_v, stem_i);
                    let (l1, r1) = src.frame_stereo(idx, stem_v, stem_i);
                    let (l2, r2) = src.frame_stereo(idx + 1, stem_v, stem_i);
                    let (l3, r3) = src.frame_stereo(idx + 2, stem_v, stem_i);

                    (
                        hermite4(l0, l1, l2, l3, frac) * env,
                        hermite4(r0, r1, r2, r3, frac) * env,
                    )
                };

                if is_active {
                    let next_pos = self.position + step;
                    let max_pos = (total.saturating_sub(1)) as f64;
                    if self.loop_state.active && next_pos >= self.loop_state.end_frame {
                        let loop_len = (self.loop_state.end_frame - self.loop_state.start_frame).max(1.0);
                        let overshoot = (next_pos - self.loop_state.end_frame) % loop_len;
                        self.position = self.loop_state.start_frame + overshoot;
                        self.keylock.reset(self.position);
                    } else if next_pos >= max_pos {
                        self.position = max_pos;
                        self.playing = false;
                        self.cue_previewing = false;
                        reached_end = true;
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
        if reached_end {
            self.sync_env_target();
        }

        let (eq_l, eq_r) = self.eq.process_stereo(raw_l, raw_r);
        let (iso_l, iso_r) = if is_stems {
            (eq_l, eq_r)
        } else {
            self.vocal_iso.process_stereo(eq_l, eq_r)
        };
        let (flt_l, flt_r) = self.filter.process_stereo(iso_l, iso_r);
        let (fx_l, fx_r) = self.fx.process_stereo(flt_l, flt_r, live_bpm);
        let out_l = fx_l * gain;
        let out_r = fx_r * gain;

        let level = out_l.abs().max(out_r.abs());
        if level > self.peak_meter {
            self.peak_meter = level;
        } else {
            self.peak_meter *= self.peak_decay;
        }

        (out_l, out_r)
    }

    #[cfg(test)]
    pub fn next_frame(&mut self) -> (f32, f32) {
        self.next_frame_rt(true, &mut |_| {})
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
            bpm: Some(120.0),
            auto_gain: 1.0,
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

    #[test]
    fn test_hot_cues_set_jump_and_clear() {
        let mut deck = Deck::new(48_000.0);
        deck.load_track(dummy_track(48_000, 48_000));

        deck.seek(8000.0);
        deck.trigger_hot_cue(0);
        assert_eq!(deck.hot_cue(0), Some(8000.0));
        assert!(!deck.is_playing());

        deck.seek(20_000.0);
        deck.trigger_hot_cue(0);
        assert!(deck.is_playing());
        assert!((deck.position() - 8000.0).abs() < 1e-6);

        deck.clear_hot_cue(0);
        assert_eq!(deck.hot_cue(0), None);
    }

    #[test]
    fn test_auto_loop_wraps_and_halve_double() {
        let mut deck = Deck::new(48_000.0);
        deck.load_track(dummy_track(48_000, 240_000));

        // 120 BPM -> 1 beat = 0.5 s = 24,000 frames.
        deck.seek(10_000.0);
        deck.set_auto_loop(1.0);
        let st = deck.loop_state();
        assert!(st.active);
        assert!((st.start_frame - 10_000.0).abs() < 1e-6);
        assert!((st.end_frame - 34_000.0).abs() < 1e-6);

        deck.toggle_play();
        for _ in 0..24_005 {
            deck.next_frame();
        }
        assert!(
            deck.position() >= 10_000.0 && deck.position() < 10_010.0,
            "expected loop wrap near 10_000, got {}",
            deck.position()
        );

        deck.halve_loop();
        assert!((deck.loop_state().beats - 0.5).abs() < 1e-6);
        assert!((deck.loop_state().end_frame - 22_000.0).abs() < 1e-6);

        deck.double_loop();
        assert!((deck.loop_state().beats - 1.0).abs() < 1e-6);
        assert!((deck.loop_state().end_frame - 34_000.0).abs() < 1e-6);

        deck.exit_loop();
        assert!(!deck.loop_state().active);
    }

    #[test]
    fn test_vinyl_brake_slows_playback() {
        let mut deck = Deck::new(48_000.0);
        deck.load_track(dummy_track(48_000, 120_000));
        deck.toggle_play();
        deck.set_vinyl_brake(true);

        let pos_before = deck.position();
        for _ in 0..48_000 {
            deck.next_frame();
        }
        let pos_after_stop = deck.position();
        // Should have slowed to a halt (~18,000 frames over 0.75 s ramp rather than 48,000).
        assert!(pos_after_stop - pos_before < 25_000.0);

        for _ in 0..2048 {
            deck.next_frame();
        }
        assert!(
            (deck.position() - pos_after_stop).abs() < 1e-6,
            "deck should remain stopped at end of brake ramp"
        );

        deck.set_vinyl_brake(false);
        for _ in 0..16_000 {
            deck.next_frame();
        }
        assert!(deck.position() > pos_after_stop + 5_000.0);
    }

    #[test]
    fn test_stem_track_studio_separation() {
        use std::f32::consts::TAU;

        let fs = 48_000u32;
        let frames = 24_000usize;
        let mut vocals = Vec::with_capacity(frames * 2);
        let mut inst = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let t = i as f32 / fs as f32;
            let v = ((TAU * 440.0 * t).sin() * 18_000.0) as i16;
            let b = ((TAU * 100.0 * t).sin() * 18_000.0) as i16;
            vocals.push(v);
            vocals.push(v);
            inst.push(b);
            inst.push(b);
        }

        let stems = Arc::new(StemTrackData {
            vocals: Arc::from(vocals),
            instrumental: Arc::from(inst),
            sample_rate: fs,
            total_frames: frames,
            duration_secs: frames as f64 / fs as f64,
            title: "Stem Test".to_string(),
            path: PathBuf::from("stem_test.mp3"),
            waveform: Vec::new(),
            bpm: Some(120.0),
            auto_gain: 1.0,
        });

        let mut deck = Deck::new(fs as f64);
        deck.load_stems(Arc::clone(&stems));
        deck.toggle_play();

        // Solo instrumental (vocal = 0.0, inst = 1.0) -> 440 Hz vocal vanishes completely.
        deck.set_vocal_inst(0.0, 1.0);
        let mut energy = 0.0f64;
        for n in 0..12_000 {
            let (l, _) = deck.next_frame();
            if n > 4096 {
                energy += (l as f64) * (l as f64);
            }
        }
        assert!(energy > 10.0, "instrumental stem should play cleanly");

        // Compare silent vocal stem with vocal=0.0, inst=0.0 -> drops to exact silence (< 1e-6).
        deck.set_vocal_inst(0.0, 0.0);
        let mut silent_energy = 0.0f64;
        for n in 0..12_000 {
            let (l, _) = deck.next_frame();
            if n > 4096 {
                silent_energy += (l as f64) * (l as f64);
            }
        }
        let atten_db = 10.0 * (energy / silent_energy.max(1e-12)).log10();
        assert!(atten_db >= 40.0, "dual-stem cut should be >= 40 dB, got {atten_db:.2} dB");
    }
}
