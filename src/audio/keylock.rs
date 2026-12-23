use std::f64::consts::PI;

use crate::audio::deck::hermite4;

const GRAIN_LEN: f64 = 2048.0;
const SEARCH_RADIUS: isize = 96;
const CORR_SAMPLES: isize = 32;

/// Real-time-safe WSOLA dual-grain Hann overlap-add reader for pitch-preserving Master Tempo.
#[derive(Clone, Debug)]
pub struct KeylockState {
    pos_a: f64,
    pos_b: f64,
    phase: f64,
    initialized: bool,
}

impl Default for KeylockState {
    fn default() -> Self {
        Self::new()
    }
}

impl KeylockState {
    pub fn new() -> Self {
        Self {
            pos_a: 0.0,
            pos_b: 0.0,
            phase: 0.0,
            initialized: false,
        }
    }

    pub fn reset(&mut self, pos: f64) {
        let p = pos.max(0.0);
        self.pos_a = p;
        self.pos_b = p;
        self.phase = 0.0;
        self.initialized = true;
    }

    #[inline]
    fn sample_hermite(
        pos: f64,
        total_frames: usize,
        read_frame: &impl Fn(isize) -> (f32, f32),
    ) -> (f32, f32) {
        if total_frames == 0 {
            return (0.0, 0.0);
        }
        let idx = pos.floor() as isize;
        let frac = (pos - idx as f64) as f32;
        let (l0, r0) = read_frame(idx - 1);
        let (l1, r1) = read_frame(idx);
        let (l2, r2) = read_frame(idx + 1);
        let (l3, r3) = read_frame(idx + 2);
        (
            hermite4(l0, l1, l2, l3, frac),
            hermite4(r0, r1, r2, r3, frac),
        )
    }

    fn find_best_match(
        target_pos: f64,
        ref_pos: f64,
        total_frames: usize,
        read_frame: &impl Fn(isize) -> (f32, f32),
    ) -> f64 {
        let max_frame = total_frames.saturating_sub(1) as f64;
        let base_target = target_pos.floor() as isize;
        let base_ref = ref_pos.floor() as isize;

        let mut best_offset: isize = 0;
        let mut best_score = f32::NEG_INFINITY;

        let mut offset = -SEARCH_RADIUS;
        while offset <= SEARCH_RADIUS {
            let cand = base_target + offset;
            if cand >= 0 && (cand + CORR_SAMPLES) < total_frames as isize {
                let mut dot = 0.0f32;
                let mut energy_cand = 1e-6f32;
                let mut k = 0isize;
                while k < CORR_SAMPLES {
                    let (rl, rr) = read_frame(base_ref + k);
                    let (cl, cr) = read_frame(cand + k);
                    let rm = (rl + rr) * 0.5;
                    let cm = (cl + cr) * 0.5;
                    dot += rm * cm;
                    energy_cand += cm * cm;
                    k += 2;
                }
                let score = dot / energy_cand.sqrt();
                if score > best_score {
                    best_score = score;
                    best_offset = offset;
                }
            }
            offset += 4;
        }

        (target_pos + best_offset as f64).clamp(0.0, max_frame)
    }

    /// Reads the next pitch-preserved stereo frame while the deck head advances at `tempo_step`.
    #[inline]
    pub fn next_stereo(
        &mut self,
        deck_pos: f64,
        base_step: f64,
        total_frames: usize,
        read_frame: impl Fn(isize) -> (f32, f32),
    ) -> (f32, f32) {
        if total_frames == 0 {
            return (0.0, 0.0);
        }
        if !self.initialized {
            self.reset(deck_pos);
        }

        let (la, ra) = Self::sample_hermite(self.pos_a, total_frames, &read_frame);
        let (lb, rb) = Self::sample_hermite(self.pos_b, total_frames, &read_frame);

        let sin_val = (PI * self.phase).sin();
        let w_a = (sin_val * sin_val) as f32;
        let w_b = 1.0 - w_a;

        let out_l = la * w_a + lb * w_b;
        let out_r = ra * w_a + rb * w_b;

        let max_frame = total_frames.saturating_sub(1) as f64;
        self.pos_a = (self.pos_a + base_step).clamp(0.0, max_frame);
        self.pos_b = (self.pos_b + base_step).clamp(0.0, max_frame);

        let prev_phase = self.phase;
        self.phase += base_step / GRAIN_LEN;

        if self.phase >= 1.0 {
            self.phase -= 1.0;
            self.pos_a = Self::find_best_match(deck_pos, self.pos_b, total_frames, &read_frame);
        } else if prev_phase < 0.5 && self.phase >= 0.5 {
            self.pos_b = Self::find_best_match(deck_pos, self.pos_a, total_frames, &read_frame);
        }

        (out_l, out_r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_keylock_preserves_pitch_at_faster_tempo() {
        let fs = 48_000.0;
        let total_frames = 96_000usize;
        let target_freq = 440.0;
        let mut samples = Vec::with_capacity(total_frames * 2);
        for i in 0..total_frames {
            let s = (2.0 * PI * target_freq * i as f64 / fs).sin() as f32;
            samples.push(s);
            samples.push(s);
        }

        let tempo_ratio = 1.16;
        let mut deck_pos = 0.0f64;
        let mut keylock = KeylockState::new();
        let read_frame = |idx: isize| {
            if idx < 0 || idx as usize >= total_frames {
                (0.0, 0.0)
            } else {
                let b = (idx as usize) * 2;
                (samples[b], samples[b + 1])
            }
        };

        let out_frames = 24_000usize;
        let mut prev = 0.0f32;
        let mut rising_crossings = 0usize;
        for i in 0..out_frames {
            let (l, _) = keylock.next_stereo(deck_pos, 1.0, total_frames, read_frame);
            if i >= 4096 && prev <= 0.0 && l > 0.0 {
                rising_crossings += 1;
            }
            prev = l;
            deck_pos += tempo_ratio;
        }

        // Track head advanced ~1.16x faster than output frames.
        assert!((deck_pos - out_frames as f64 * tempo_ratio).abs() < 1e-6);

        let measured_secs = (out_frames - 4096) as f64 / fs;
        let measured_freq = rising_crossings as f64 / measured_secs;
        assert!(
            (measured_freq - target_freq).abs() <= 18.0,
            "expected ~{target_freq} Hz with keylock on, got {measured_freq:.2} Hz"
        );
    }
}
