use std::f64::consts::TAU;

use crate::audio::dsp::OnePoleSmoother;

const FX_SMOOTH_MS: f64 = 10.0;
const SUBNORMAL_FLUSH: f32 = 1e-24;

/// Selectable BPM-synced deck effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FxKind {
    Off,
    Echo,
    Flanger,
    Reverb,
}

#[derive(Clone, Debug)]
struct CombFilter {
    buf: Vec<f32>,
    idx: usize,
    store: f32,
    feedback: f32,
    damp: f32,
}

impl CombFilter {
    fn new(len: usize, feedback: f32, damp: f32) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            idx: 0,
            store: 0.0,
            feedback,
            damp,
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.idx = 0;
        self.store = 0.0;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let out = self.buf[self.idx];
        let mut s = out * (1.0 - self.damp) + self.store * self.damp;
        if s.abs() < SUBNORMAL_FLUSH {
            s = 0.0;
        }
        self.store = s;
        let mut next = x + s * self.feedback;
        if next.abs() < SUBNORMAL_FLUSH {
            next = 0.0;
        }
        self.buf[self.idx] = next;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

#[derive(Clone, Debug)]
struct AllPassDelay {
    buf: Vec<f32>,
    idx: usize,
    feedback: f32,
}

impl AllPassDelay {
    fn new(len: usize, feedback: f32) -> Self {
        Self {
            buf: vec![0.0; len.max(1)],
            idx: 0,
            feedback,
        }
    }

    fn reset(&mut self) {
        self.buf.fill(0.0);
        self.idx = 0;
    }

    #[inline]
    fn process(&mut self, x: f32) -> f32 {
        let buf_out = self.buf[self.idx];
        let out = -x + buf_out;
        let mut next = x + buf_out * self.feedback;
        if next.abs() < SUBNORMAL_FLUSH {
            next = 0.0;
        }
        self.buf[self.idx] = next;
        self.idx += 1;
        if self.idx >= self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

/// Pre-allocated, zero-allocation RT-safe deck FX processor (Echo, Flanger, Reverb).
pub struct DeckFx {
    sample_rate: f64,
    kind: FxKind,
    wet_target: f32,
    wet: OnePoleSmoother,

    // BPM-synced Echo (2.0 s max stereo ringbuffer + feedback LP damping)
    echo_l: Vec<f32>,
    echo_r: Vec<f32>,
    echo_idx: usize,
    echo_lp_l: f32,
    echo_lp_r: f32,
    echo_lp_alpha: f32,

    // Flanger (12 ms stereo ringbuffer + 0.35 Hz sine LFO)
    flg_l: Vec<f32>,
    flg_r: Vec<f32>,
    flg_idx: usize,
    flg_phase: f64,

    // Stereo Schroeder Reverb (4 parallel combs + 2 series allpasses per side)
    combs_l: [CombFilter; 4],
    combs_r: [CombFilter; 4],
    ap_l: [AllPassDelay; 2],
    ap_r: [AllPassDelay; 2],
}

impl DeckFx {
    pub fn new(sample_rate: f64) -> Self {
        let fs = sample_rate.max(1.0);
        let echo_len = (fs * 2.0).ceil() as usize;
        let flg_len = (fs * 0.012).ceil().max(16.0) as usize;
        let lp_alpha = (1.0 - (-TAU * 3500.0 / fs).exp()) as f32;

        let comb_secs = [0.0297, 0.0371, 0.0411, 0.0437];
        let ap_secs = [0.0050, 0.0017];

        Self {
            sample_rate: fs,
            kind: FxKind::Off,
            wet_target: 0.45,
            wet: OnePoleSmoother::new(0.0, FX_SMOOTH_MS, fs),
            echo_l: vec![0.0; echo_len.max(16)],
            echo_r: vec![0.0; echo_len.max(16)],
            echo_idx: 0,
            echo_lp_l: 0.0,
            echo_lp_r: 0.0,
            echo_lp_alpha: lp_alpha,
            flg_l: vec![0.0; flg_len],
            flg_r: vec![0.0; flg_len],
            flg_idx: 0,
            flg_phase: 0.0,
            combs_l: std::array::from_fn(|i| {
                CombFilter::new((comb_secs[i] * fs) as usize, 0.78, 0.25)
            }),
            combs_r: std::array::from_fn(|i| {
                CombFilter::new(((comb_secs[i] + 0.0005) * fs) as usize, 0.78, 0.25)
            }),
            ap_l: std::array::from_fn(|i| AllPassDelay::new((ap_secs[i] * fs) as usize, 0.5)),
            ap_r: std::array::from_fn(|i| {
                AllPassDelay::new(((ap_secs[i] + 0.0002) * fs) as usize, 0.5)
            }),
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        let kind = self.kind;
        let wet = self.wet_target;
        *self = Self::new(sample_rate);
        self.set_params(kind, wet);
    }

    pub fn set_params(&mut self, kind: FxKind, wet: f32) {
        if kind != self.kind && kind != FxKind::Off {
            self.reset();
        }
        self.kind = kind;
        self.wet_target = wet.clamp(0.0, 1.0);
        self.wet.set_target(if kind == FxKind::Off {
            0.0
        } else {
            self.wet_target
        });
    }

    pub fn reset(&mut self) {
        self.echo_l.fill(0.0);
        self.echo_r.fill(0.0);
        self.echo_idx = 0;
        self.echo_lp_l = 0.0;
        self.echo_lp_r = 0.0;

        self.flg_l.fill(0.0);
        self.flg_r.fill(0.0);
        self.flg_idx = 0;
        self.flg_phase = 0.0;

        for c in &mut self.combs_l {
            c.reset();
        }
        for c in &mut self.combs_r {
            c.reset();
        }
        for a in &mut self.ap_l {
            a.reset();
        }
        for a in &mut self.ap_r {
            a.reset();
        }
    }

    #[inline]
    pub fn process_stereo(&mut self, left: f32, right: f32, bpm: f64) -> (f32, f32) {
        let wet = self.wet.next();
        if self.kind == FxKind::Off && wet < 1e-4 {
            return (left, right);
        }

        let (wet_l, wet_r) = match self.kind {
            FxKind::Off => (0.0, 0.0),
            FxKind::Echo => self.process_echo(left, right, bpm),
            FxKind::Flanger => self.process_flanger(left, right),
            FxKind::Reverb => self.process_reverb(left, right),
        };

        let dry = 1.0 - wet * 0.5;
        (left * dry + wet_l * wet, right * dry + wet_r * wet)
    }

    #[inline]
    fn process_echo(&mut self, left: f32, right: f32, bpm: f64) -> (f32, f32) {
        let len = self.echo_l.len();
        let safe_bpm = bpm.clamp(60.0, 200.0);
        // Dotted 3/4 beat echo delay synced to deck tempo.
        let delay_samples = ((60.0 / safe_bpm) * 0.75 * self.sample_rate)
            .round()
            .clamp(1.0, (len.saturating_sub(1)) as f64) as usize;

        let read_idx = (self.echo_idx + len - delay_samples) % len;
        let dl = self.echo_l[read_idx];
        let dr = self.echo_r[read_idx];

        self.echo_lp_l += self.echo_lp_alpha * (dl - self.echo_lp_l);
        self.echo_lp_r += self.echo_lp_alpha * (dr - self.echo_lp_r);
        if self.echo_lp_l.abs() < SUBNORMAL_FLUSH {
            self.echo_lp_l = 0.0;
        }
        if self.echo_lp_r.abs() < SUBNORMAL_FLUSH {
            self.echo_lp_r = 0.0;
        }

        self.echo_l[self.echo_idx] = (left + self.echo_lp_l * 0.48).clamp(-2.0, 2.0);
        self.echo_r[self.echo_idx] = (right + self.echo_lp_r * 0.48).clamp(-2.0, 2.0);
        self.echo_idx += 1;
        if self.echo_idx >= len {
            self.echo_idx = 0;
        }

        (dl, dr)
    }

    #[inline]
    fn process_flanger(&mut self, left: f32, right: f32) -> (f32, f32) {
        let len = self.flg_l.len();
        let lfo = (self.flg_phase * TAU).sin() * 0.5 + 0.5;
        let delay_ms = 0.6 + lfo * 6.4;
        let delay_f = (delay_ms * 0.001 * self.sample_rate).clamp(1.0, (len - 2) as f64);

        let read_pos = (self.flg_idx as f64 + len as f64 - delay_f) % len as f64;
        let i0 = read_pos.floor() as usize;
        let i1 = (i0 + 1) % len;
        let frac = (read_pos - i0 as f64) as f32;

        let dl = self.flg_l[i0] * (1.0 - frac) + self.flg_l[i1] * frac;
        let dr = self.flg_r[i0] * (1.0 - frac) + self.flg_r[i1] * frac;

        let mut nl = left + dl * 0.55;
        let mut nr = right + dr * 0.55;
        if nl.abs() < SUBNORMAL_FLUSH {
            nl = 0.0;
        }
        if nr.abs() < SUBNORMAL_FLUSH {
            nr = 0.0;
        }
        self.flg_l[self.flg_idx] = nl.clamp(-2.0, 2.0);
        self.flg_r[self.flg_idx] = nr.clamp(-2.0, 2.0);

        self.flg_idx += 1;
        if self.flg_idx >= len {
            self.flg_idx = 0;
        }
        self.flg_phase += 0.35 / self.sample_rate;
        if self.flg_phase >= 1.0 {
            self.flg_phase -= 1.0;
        }

        (dl, dr)
    }

    #[inline]
    fn process_reverb(&mut self, left: f32, right: f32) -> (f32, f32) {
        let input = (left + right) * 0.25;
        let mut out_l = 0.0f32;
        let mut out_r = 0.0f32;
        for c in &mut self.combs_l {
            out_l += c.process(input);
        }
        for c in &mut self.combs_r {
            out_r += c.process(input);
        }
        for a in &mut self.ap_l {
            out_l = a.process(out_l);
        }
        for a in &mut self.ap_r {
            out_r = a.process(out_r);
        }
        (out_l * 0.5, out_r * 0.5)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_deck_fx_echo_flanger_reverb() {
        let fs = 48_000.0;

        // Echo tail test at 120 BPM (dotted 3/4 beat = 0.375 s = 18,000 samples)
        let mut echo = DeckFx::new(fs);
        echo.set_params(FxKind::Echo, 0.8);
        let mut tail_energy = 0.0f32;
        for n in 0..24_000 {
            let x = if n == 0 { 1.0 } else { 0.0 };
            let (l, r) = echo.process_stereo(x, x, 120.0);
            assert!(l.is_finite() && r.is_finite());
            if (17_900..18_200).contains(&n) {
                tail_energy += l * l + r * r;
            }
        }
        assert!(
            tail_energy > 0.05,
            "echo should produce a delayed tail, got energy {tail_energy}"
        );

        // Flanger and Reverb finite non-zero wet output tests
        for kind in [FxKind::Flanger, FxKind::Reverb] {
            let mut fx = DeckFx::new(fs);
            fx.set_params(kind, 0.7);
            let mut energy = 0.0f32;
            for n in 0..4096 {
                let x = ((TAU * 440.0 * n as f64 / fs).sin() * 0.4) as f32;
                let (l, r) = fx.process_stereo(x, x, 128.0);
                assert!(l.is_finite() && r.is_finite());
                if n > 1024 {
                    energy += l * l + r * r;
                }
            }
            assert!(energy > 1.0, "{kind:?} should produce non-zero output");
        }
    }
}
