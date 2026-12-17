use std::f64::consts::{FRAC_1_SQRT_2, PI};

/// Subnormal threshold for flushing tiny filter states to zero on x86 CPUs.
const SUBNORMAL_THRESHOLD: f64 = 1e-24;

/// Crossover frequencies for the 3-band LR4 isolator.
pub const LOW_MID_CROSSOVER_HZ: f64 = 250.0;
pub const MID_HIGH_CROSSOVER_HZ: f64 = 2500.0;

/// Smoothing time constant (ms) for EQ band gains.
const EQ_SMOOTH_MS: f64 = 8.0;

/// Direct Form II Transposed 2nd-order Biquad filter with anti-subnormal flushing.
#[derive(Clone, Debug)]
pub struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    /// Creates a biquad from normalized RBJ coefficients (already divided by a0).
    fn from_raw(b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) -> Self {
        let inv_a0 = 1.0 / a0;
        Self {
            b0: b0 * inv_a0,
            b1: b1 * inv_a0,
            b2: b2 * inv_a0,
            a1: a1 * inv_a0,
            a2: a2 * inv_a0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    /// 2nd-order low-pass filter (RBJ Audio EQ Cookbook).
    pub fn lowpass(sample_rate: f64, freq: f64, q: f64) -> Self {
        let mut bq = Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        };
        bq.update_lowpass(sample_rate, freq, q);
        bq
    }

    /// Updates low-pass coefficients in-place while preserving filter delay state.
    pub fn update_lowpass(&mut self, sample_rate: f64, freq: f64, q: f64) {
        let fs = sample_rate.max(1.0);
        let fc = freq.clamp(1.0, fs * 0.49);
        let w0 = 2.0 * PI * fc / fs;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);

        let b0 = (1.0 - cos_w0) * 0.5;
        let b1 = 1.0 - cos_w0;
        let b2 = b0;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        self.set_raw(b0, b1, b2, a0, a1, a2);
    }

    /// 2nd-order high-pass filter (RBJ Audio EQ Cookbook).
    pub fn highpass(sample_rate: f64, freq: f64, q: f64) -> Self {
        let mut bq = Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        };
        bq.update_highpass(sample_rate, freq, q);
        bq
    }

    /// Updates high-pass coefficients in-place while preserving filter delay state.
    pub fn update_highpass(&mut self, sample_rate: f64, freq: f64, q: f64) {
        let fs = sample_rate.max(1.0);
        let fc = freq.clamp(1.0, fs * 0.49);
        let w0 = 2.0 * PI * fc / fs;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);

        let b0 = (1.0 + cos_w0) * 0.5;
        let b1 = -(1.0 + cos_w0);
        let b2 = b0;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        self.set_raw(b0, b1, b2, a0, a1, a2);
    }

    #[inline]
    fn set_raw(&mut self, b0: f64, b1: f64, b2: f64, a0: f64, a1: f64, a2: f64) {
        let inv_a0 = 1.0 / a0;
        self.b0 = b0 * inv_a0;
        self.b1 = b1 * inv_a0;
        self.b2 = b2 * inv_a0;
        self.a1 = a1 * inv_a0;
        self.a2 = a2 * inv_a0;
    }

    /// 2nd-order all-pass filter for crossover phase alignment.
    pub fn allpass(sample_rate: f64, freq: f64, q: f64) -> Self {
        let fs = sample_rate.max(1.0);
        let fc = freq.clamp(1.0, fs * 0.49);
        let w0 = 2.0 * PI * fc / fs;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);

        let b0 = 1.0 - alpha;
        let b1 = -2.0 * cos_w0;
        let b2 = 1.0 + alpha;
        let a0 = 1.0 + alpha;
        let a1 = -2.0 * cos_w0;
        let a2 = 1.0 - alpha;

        Self::from_raw(b0, b1, b2, a0, a1, a2)
    }

    /// Processes a single sample and flushes subnormal delay states to exact zero.
    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        let mut z1 = self.b1 * x - self.a1 * y + self.z2;
        let mut z2 = self.b2 * x - self.a2 * y;

        if z1.abs() < SUBNORMAL_THRESHOLD {
            z1 = 0.0;
        }
        if z2.abs() < SUBNORMAL_THRESHOLD {
            z2 = 0.0;
        }

        self.z1 = z1;
        self.z2 = z2;
        y
    }

    /// Clears internal filter state.
    pub fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }

    #[cfg(test)]
    fn states(&self) -> (f64, f64) {
        (self.z1, self.z2)
    }
}

/// Linkwitz-Riley 4th-order stage (two cascaded 2nd-order Butterworth biquads).
#[derive(Clone, Debug)]
pub struct Lr4Stage {
    s1: Biquad,
    s2: Biquad,
}

impl Lr4Stage {
    pub fn lowpass(sample_rate: f64, freq: f64) -> Self {
        Self {
            s1: Biquad::lowpass(sample_rate, freq, FRAC_1_SQRT_2),
            s2: Biquad::lowpass(sample_rate, freq, FRAC_1_SQRT_2),
        }
    }

    pub fn highpass(sample_rate: f64, freq: f64) -> Self {
        Self {
            s1: Biquad::highpass(sample_rate, freq, FRAC_1_SQRT_2),
            s2: Biquad::highpass(sample_rate, freq, FRAC_1_SQRT_2),
        }
    }

    #[inline]
    pub fn process(&mut self, x: f64) -> f64 {
        let y = self.s1.process(x);
        self.s2.process(y)
    }

    pub fn reset(&mut self) {
        self.s1.reset();
        self.s2.reset();
    }
}

/// Exponential one-pole parameter smoother for click-free control changes.
#[derive(Clone, Debug)]
pub struct OnePoleSmoother {
    current: f32,
    target: f32,
    coeff: f32,
}

impl OnePoleSmoother {
    pub fn new(initial: f32, time_ms: f64, sample_rate: f64) -> Self {
        let mut s = Self {
            current: initial,
            target: initial,
            coeff: 1.0,
        };
        s.set_time_ms(time_ms, sample_rate);
        s
    }

    pub fn set_time_ms(&mut self, time_ms: f64, sample_rate: f64) {
        let samples = (time_ms.max(0.01) * 0.001) * sample_rate.max(1.0);
        self.coeff = (1.0 - (-1.0 / samples).exp()) as f32;
    }

    #[inline]
    pub fn set_target(&mut self, target: f32) {
        self.target = target;
    }

    #[inline]
    pub fn snap(&mut self, value: f32) {
        self.current = value;
        self.target = value;
    }

    #[inline]
    pub fn next(&mut self) -> f32 {
        let diff = self.target - self.current;
        if diff.abs() < 1e-7 {
            self.current = self.target;
        } else {
            self.current += diff * self.coeff;
        }
        self.current
    }
}

/// Mono 3-band LR4 crossover + phase-aligning all-pass filter.
#[derive(Clone, Debug)]
struct CrossoverChannel {
    lp_low: Lr4Stage,
    hp_low: Lr4Stage,
    ap_low: Biquad,
    lp_mid: Lr4Stage,
    hp_high: Lr4Stage,
}

impl CrossoverChannel {
    fn new(sample_rate: f64) -> Self {
        Self {
            lp_low: Lr4Stage::lowpass(sample_rate, LOW_MID_CROSSOVER_HZ),
            hp_low: Lr4Stage::highpass(sample_rate, LOW_MID_CROSSOVER_HZ),
            ap_low: Biquad::allpass(sample_rate, MID_HIGH_CROSSOVER_HZ, FRAC_1_SQRT_2),
            lp_mid: Lr4Stage::lowpass(sample_rate, MID_HIGH_CROSSOVER_HZ),
            hp_high: Lr4Stage::highpass(sample_rate, MID_HIGH_CROSSOVER_HZ),
        }
    }

    #[inline]
    fn split(&mut self, x: f64) -> (f64, f64, f64) {
        let low_raw = self.lp_low.process(x);
        let mid_high = self.hp_low.process(x);
        let low = self.ap_low.process(low_raw);
        let mid = self.lp_mid.process(mid_high);
        let high = self.hp_high.process(mid_high);
        (low, mid, high)
    }

    fn reset(&mut self) {
        self.lp_low.reset();
        self.hp_low.reset();
        self.ap_low.reset();
        self.lp_mid.reset();
        self.hp_high.reset();
    }
}

/// Stereo 3-band Linkwitz-Riley 4th-order Isolator EQ with per-band kills and smoothing.
#[derive(Clone, Debug)]
pub struct ThreeBandEq {
    left: CrossoverChannel,
    right: CrossoverChannel,
    low_gain: f32,
    mid_gain: f32,
    high_gain: f32,
    kill_low: bool,
    kill_mid: bool,
    kill_high: bool,
    smooth_low: OnePoleSmoother,
    smooth_mid: OnePoleSmoother,
    smooth_high: OnePoleSmoother,
}

impl ThreeBandEq {
    pub fn new(sample_rate: f64) -> Self {
        Self {
            left: CrossoverChannel::new(sample_rate),
            right: CrossoverChannel::new(sample_rate),
            low_gain: 1.0,
            mid_gain: 1.0,
            high_gain: 1.0,
            kill_low: false,
            kill_mid: false,
            kill_high: false,
            smooth_low: OnePoleSmoother::new(1.0, EQ_SMOOTH_MS, sample_rate),
            smooth_mid: OnePoleSmoother::new(1.0, EQ_SMOOTH_MS, sample_rate),
            smooth_high: OnePoleSmoother::new(1.0, EQ_SMOOTH_MS, sample_rate),
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        self.left = CrossoverChannel::new(sample_rate);
        self.right = CrossoverChannel::new(sample_rate);
        self.smooth_low.set_time_ms(EQ_SMOOTH_MS, sample_rate);
        self.smooth_mid.set_time_ms(EQ_SMOOTH_MS, sample_rate);
        self.smooth_high.set_time_ms(EQ_SMOOTH_MS, sample_rate);
    }

    pub fn set_gains(&mut self, low: f32, mid: f32, high: f32) {
        self.low_gain = low.clamp(0.0, 2.0);
        self.mid_gain = mid.clamp(0.0, 2.0);
        self.high_gain = high.clamp(0.0, 2.0);
        self.sync_targets();
    }

    pub fn set_kills(&mut self, low: bool, mid: bool, high: bool) {
        self.kill_low = low;
        self.kill_mid = mid;
        self.kill_high = high;
        self.sync_targets();
    }

    fn sync_targets(&mut self) {
        self.smooth_low
            .set_target(if self.kill_low { 0.0 } else { self.low_gain });
        self.smooth_mid
            .set_target(if self.kill_mid { 0.0 } else { self.mid_gain });
        self.smooth_high
            .set_target(if self.kill_high { 0.0 } else { self.high_gain });
    }

    #[inline]
    pub fn process_stereo(&mut self, left: f32, right: f32) -> (f32, f32) {
        let gl = self.smooth_low.next() as f64;
        let gm = self.smooth_mid.next() as f64;
        let gh = self.smooth_high.next() as f64;

        let (ll, lm, lh) = self.left.split(left as f64);
        let (rl, rm, rh) = self.right.split(right as f64);

        let out_l = (ll * gl + lm * gm + lh * gh) as f32;
        let out_r = (rl * gl + rm * gm + rh * gh) as f32;
        (out_l, out_r)
    }

    pub fn reset(&mut self) {
        self.left.reset();
        self.right.reset();
    }
}

const FILTER_SMOOTH_MS: f64 = 10.0;
const FILTER_Q: f64 = 0.9;
const FILTER_DEADZONE: f32 = 0.015;
const FILTER_WET_END: f32 = 0.04;

/// Stereo Color-FX bipolar resonant filter (`-1.0` = LPF, `0.0` = bypass, `+1.0` = HPF).
#[derive(Clone, Debug)]
pub struct BipolarFilter {
    left: Biquad,
    right: Biquad,
    sample_rate: f64,
    value: OnePoleSmoother,
    last_applied: f32,
}

impl BipolarFilter {
    pub fn new(sample_rate: f64) -> Self {
        let fs = sample_rate.max(1.0);
        Self {
            left: Biquad::lowpass(fs, 20_000.0, FILTER_Q),
            right: Biquad::lowpass(fs, 20_000.0, FILTER_Q),
            sample_rate: fs,
            value: OnePoleSmoother::new(0.0, FILTER_SMOOTH_MS, fs),
            last_applied: 0.0,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        let fs = sample_rate.max(1.0);
        self.sample_rate = fs;
        self.value.set_time_ms(FILTER_SMOOTH_MS, fs);
        self.last_applied = f32::NAN;
        self.reset();
    }

    pub fn set_value(&mut self, value: f32) {
        self.value.set_target(value.clamp(-1.0, 1.0));
    }

    pub fn reset(&mut self) {
        self.left.reset();
        self.right.reset();
    }

    fn update_coeffs(&mut self, v: f32) {
        if v < 0.0 {
            let t = (-v).clamp(0.0, 1.0) as f64;
            let fc = 20_000.0 * (80.0 / 20_000.0_f64).powf(t);
            self.left.update_lowpass(self.sample_rate, fc, FILTER_Q);
            self.right.update_lowpass(self.sample_rate, fc, FILTER_Q);
        } else {
            let t = v.clamp(0.0, 1.0) as f64;
            let fc = 20.0 * (12_000.0 / 20.0_f64).powf(t);
            self.left.update_highpass(self.sample_rate, fc, FILTER_Q);
            self.right.update_highpass(self.sample_rate, fc, FILTER_Q);
        }
        self.last_applied = v;
    }

    #[inline]
    pub fn process_stereo(&mut self, left: f32, right: f32) -> (f32, f32) {
        let v = self.value.next();
        let abs_v = v.abs();
        if abs_v < FILTER_DEADZONE {
            // Keep delay states clean while bypassed so re-engaging is click-free.
            if self.last_applied != 0.0 {
                self.reset();
                self.last_applied = 0.0;
            }
            return (left, right);
        }

        if self.last_applied == 0.0
            || self.last_applied.is_nan()
            || (v.signum() != self.last_applied.signum())
            || (v - self.last_applied).abs() > 0.002
        {
            if v.signum() != self.last_applied.signum() {
                self.reset();
            }
            self.update_coeffs(v);
        }

        let wet_l = self.left.process(left as f64) as f32;
        let wet_r = self.right.process(right as f64) as f32;
        let mix = ((abs_v - FILTER_DEADZONE) / (FILTER_WET_END - FILTER_DEADZONE)).clamp(0.0, 1.0);
        let dry = 1.0 - mix;
        (left * dry + wet_l * mix, right * dry + wet_r * mix)
    }
}

const VOCAL_LOW_HZ: f64 = 250.0;
const VOCAL_HIGH_HZ: f64 = 4000.0;
const VOCAL_SMOOTH_MS: f64 = 8.0;

/// Phase-aligned Mid/Side vocal (250 Hz - 4000 Hz center) vs instrumental isolator.
#[derive(Clone, Debug)]
pub struct VocalIsolator {
    lp_low: Lr4Stage,
    hp_low: Lr4Stage,
    ap_low: Biquad,
    lp_vocal: Lr4Stage,
    hp_air: Lr4Stage,
    side_ap_low: Biquad,
    side_ap_high: Biquad,
    vocal_gain: OnePoleSmoother,
    inst_gain: OnePoleSmoother,
}

impl VocalIsolator {
    pub fn new(sample_rate: f64) -> Self {
        let fs = sample_rate.max(1.0);
        Self {
            lp_low: Lr4Stage::lowpass(fs, VOCAL_LOW_HZ),
            hp_low: Lr4Stage::highpass(fs, VOCAL_LOW_HZ),
            ap_low: Biquad::allpass(fs, VOCAL_HIGH_HZ, FRAC_1_SQRT_2),
            lp_vocal: Lr4Stage::lowpass(fs, VOCAL_HIGH_HZ),
            hp_air: Lr4Stage::highpass(fs, VOCAL_HIGH_HZ),
            side_ap_low: Biquad::allpass(fs, VOCAL_LOW_HZ, FRAC_1_SQRT_2),
            side_ap_high: Biquad::allpass(fs, VOCAL_HIGH_HZ, FRAC_1_SQRT_2),
            vocal_gain: OnePoleSmoother::new(1.0, VOCAL_SMOOTH_MS, fs),
            inst_gain: OnePoleSmoother::new(1.0, VOCAL_SMOOTH_MS, fs),
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f64) {
        let fs = sample_rate.max(1.0);
        self.lp_low = Lr4Stage::lowpass(fs, VOCAL_LOW_HZ);
        self.hp_low = Lr4Stage::highpass(fs, VOCAL_LOW_HZ);
        self.ap_low = Biquad::allpass(fs, VOCAL_HIGH_HZ, FRAC_1_SQRT_2);
        self.lp_vocal = Lr4Stage::lowpass(fs, VOCAL_HIGH_HZ);
        self.hp_air = Lr4Stage::highpass(fs, VOCAL_HIGH_HZ);
        self.side_ap_low = Biquad::allpass(fs, VOCAL_LOW_HZ, FRAC_1_SQRT_2);
        self.side_ap_high = Biquad::allpass(fs, VOCAL_HIGH_HZ, FRAC_1_SQRT_2);
        self.vocal_gain.set_time_ms(VOCAL_SMOOTH_MS, fs);
        self.inst_gain.set_time_ms(VOCAL_SMOOTH_MS, fs);
    }

    pub fn set_gains(&mut self, vocal: f32, inst: f32) {
        self.vocal_gain.set_target(vocal.clamp(0.0, 1.5));
        self.inst_gain.set_target(inst.clamp(0.0, 1.5));
    }

    pub fn reset(&mut self) {
        self.lp_low.reset();
        self.hp_low.reset();
        self.ap_low.reset();
        self.lp_vocal.reset();
        self.hp_air.reset();
        self.side_ap_low.reset();
        self.side_ap_high.reset();
    }

    #[inline]
    pub fn process_stereo(&mut self, left: f32, right: f32) -> (f32, f32) {
        let mid = 0.5 * (left as f64 + right as f64);
        let side = 0.5 * (left as f64 - right as f64);

        let low_raw = self.lp_low.process(mid);
        let mid_hi = self.hp_low.process(mid);
        let mid_low = self.ap_low.process(low_raw);
        let mid_vocal = self.lp_vocal.process(mid_hi);
        let mid_air = self.hp_air.process(mid_hi);

        let side_aligned = self.side_ap_high.process(self.side_ap_low.process(side));

        let gv = self.vocal_gain.next() as f64;
        let gi = self.inst_gain.next() as f64;

        let out_mid = (mid_low + mid_air) * gi + mid_vocal * gv;
        let out_side = side_aligned * gi;

        ((out_mid + out_side) as f32, (out_mid - out_side) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(samples: &[f32]) -> f64 {
        let sum_sq: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
        (sum_sq / samples.len() as f64).sqrt()
    }

    fn db_diff(out_rms: f64, in_rms: f64) -> f64 {
        20.0 * (out_rms / in_rms.max(1e-12)).log10()
    }

    #[test]
    fn test_eq_flat_response() {
        let fs = 48_000.0;
        let total = 48_000;
        let settle = 12_000;

        // Composite signal (100 Hz + 1000 Hz + 6000 Hz) and crossover boundary tests.
        let mut eq = ThreeBandEq::new(fs);
        let mut input = Vec::with_capacity(total);
        let mut output = Vec::with_capacity(total);

        for n in 0..total {
            let t = n as f64 / fs;
            let x = (0.3 * (2.0 * PI * 100.0 * t).sin()
                + 0.3 * (2.0 * PI * 1000.0 * t).sin()
                + 0.3 * (2.0 * PI * 6000.0 * t).sin()) as f32;
            input.push(x);
            let (y, _) = eq.process_stereo(x, x);
            output.push(y);
        }

        let diff = db_diff(rms(&output[settle..]), rms(&input[settle..]));
        assert!(
            diff.abs() <= 0.5,
            "composite flat response out of bounds: {diff:.4} dB"
        );

        for freq in [100.0, 250.0, 1000.0, 2500.0, 6000.0] {
            let mut eq_tone = ThreeBandEq::new(fs);
            let mut in_tone = Vec::with_capacity(total);
            let mut out_tone = Vec::with_capacity(total);
            for n in 0..total {
                let t = n as f64 / fs;
                let x = (0.5 * (2.0 * PI * freq * t).sin()) as f32;
                in_tone.push(x);
                let (y, _) = eq_tone.process_stereo(x, x);
                out_tone.push(y);
            }
            let tone_diff = db_diff(rms(&out_tone[settle..]), rms(&in_tone[settle..]));
            assert!(
                tone_diff.abs() <= 0.5,
                "tone {freq} Hz flat response out of bounds: {tone_diff:.4} dB"
            );
        }
    }

    #[test]
    fn test_eq_kill_isolation() {
        let fs = 48_000.0;
        let total = 48_000;
        let settle = 12_000;

        // Low kill via gain = 0.0 and via kill_low = true at 80 Hz.
        for use_kill_switch in [false, true] {
            let mut eq = ThreeBandEq::new(fs);
            if use_kill_switch {
                eq.set_kills(true, false, false);
            } else {
                eq.set_gains(0.0, 1.0, 1.0);
            }
            let mut in_sig = Vec::with_capacity(total);
            let mut out_sig = Vec::with_capacity(total);
            for n in 0..total {
                let t = n as f64 / fs;
                let x = (0.8 * (2.0 * PI * 80.0 * t).sin()) as f32;
                in_sig.push(x);
                let (y, _) = eq.process_stereo(x, x);
                out_sig.push(y);
            }
            let atten_db = -db_diff(rms(&out_sig[settle..]), rms(&in_sig[settle..]));
            assert!(
                atten_db >= 24.0,
                "low kill (switch={use_kill_switch}) attenuation too low: {atten_db:.2} dB"
            );
        }

        // High kill via gain = 0.0 and via kill_high = true at 8000 Hz.
        for use_kill_switch in [false, true] {
            let mut eq = ThreeBandEq::new(fs);
            if use_kill_switch {
                eq.set_kills(false, false, true);
            } else {
                eq.set_gains(1.0, 1.0, 0.0);
            }
            let mut in_sig = Vec::with_capacity(total);
            let mut out_sig = Vec::with_capacity(total);
            for n in 0..total {
                let t = n as f64 / fs;
                let x = (0.8 * (2.0 * PI * 8000.0 * t).sin()) as f32;
                in_sig.push(x);
                let (y, _) = eq.process_stereo(x, x);
                out_sig.push(y);
            }
            let atten_db = -db_diff(rms(&out_sig[settle..]), rms(&in_sig[settle..]));
            assert!(
                atten_db >= 24.0,
                "high kill (switch={use_kill_switch}) attenuation too low: {atten_db:.2} dB"
            );
        }
    }

    #[test]
    fn test_biquad_anti_subnormal() {
        let mut biquad = Biquad::lowpass(48_000.0, 250.0, FRAC_1_SQRT_2);
        for n in 0..1024 {
            let x = (2.0 * PI * 100.0 * n as f64 / 48_000.0).sin();
            let y = biquad.process(x);
            assert!(y.is_finite());
        }

        for _ in 0..200_000 {
            let y = biquad.process(0.0);
            assert!(y.is_finite());
        }

        let (z1, z2) = biquad.states();
        assert_eq!(z1, 0.0, "z1 should flush exactly to 0.0, got {z1:e}");
        assert_eq!(z2, 0.0, "z2 should flush exactly to 0.0, got {z2:e}");
    }

    #[test]
    fn test_bipolar_filter_lpf_and_hpf() {
        let fs = 48_000.0;
        let total = 48_000;
        let settle = 12_000;

        let mut neutral = BipolarFilter::new(fs);
        let mut in_comp = Vec::with_capacity(total);
        let mut out_comp = Vec::with_capacity(total);
        for n in 0..total {
            let t = n as f64 / fs;
            let x = (0.4 * (2.0 * PI * 100.0 * t).sin()
                + 0.4 * (2.0 * PI * 8000.0 * t).sin()) as f32;
            in_comp.push(x);
            let (y, _) = neutral.process_stereo(x, x);
            out_comp.push(y);
        }
        let neutral_diff = db_diff(rms(&out_comp[settle..]), rms(&in_comp[settle..]));
        assert!(
            neutral_diff.abs() <= 0.2,
            "neutral bipolar filter altered gain: {neutral_diff:.4} dB"
        );

        let mut lpf = BipolarFilter::new(fs);
        lpf.set_value(-0.8);
        let mut in_hi = Vec::with_capacity(total);
        let mut out_hi = Vec::with_capacity(total);
        for n in 0..total {
            let t = n as f64 / fs;
            let x = (0.6 * (2.0 * PI * 8000.0 * t).sin()) as f32;
            in_hi.push(x);
            let (y, _) = lpf.process_stereo(x, x);
            out_hi.push(y);
        }
        let lpf_atten = -db_diff(rms(&out_hi[settle..]), rms(&in_hi[settle..]));
        assert!(
            lpf_atten >= 18.0,
            "LPF at -0.8 attenuation too low: {lpf_atten:.2} dB"
        );

        let mut hpf = BipolarFilter::new(fs);
        hpf.set_value(0.8);
        let mut in_lo = Vec::with_capacity(total);
        let mut out_lo = Vec::with_capacity(total);
        for n in 0..total {
            let t = n as f64 / fs;
            let x = (0.6 * (2.0 * PI * 80.0 * t).sin()) as f32;
            in_lo.push(x);
            let (y, _) = hpf.process_stereo(x, x);
            out_lo.push(y);
        }
        let hpf_atten = -db_diff(rms(&out_lo[settle..]), rms(&in_lo[settle..]));
        assert!(
            hpf_atten >= 18.0,
            "HPF at +0.8 attenuation too low: {hpf_atten:.2} dB"
        );
    }

    #[test]
    fn test_vocal_isolator_flat_and_separation() {
        let fs = 48_000.0;
        let total = 48_000;
        let settle = 12_000;

        // 1. Neutral (1.0, 1.0): asymmetric composite stereo signal stays flat within ±0.5 dB.
        let mut neutral = VocalIsolator::new(fs);
        let mut in_l = Vec::with_capacity(total);
        let mut in_r = Vec::with_capacity(total);
        let mut out_l = Vec::with_capacity(total);
        let mut out_r = Vec::with_capacity(total);

        for n in 0..total {
            let t = n as f64 / fs;
            let bass = 0.25 * (2.0 * PI * 80.0 * t).sin();
            let center_vox = 0.25 * (2.0 * PI * 1000.0 * t).sin();
            let left_only = 0.25 * (2.0 * PI * 1000.0 * t).sin();
            let air = 0.25 * (2.0 * PI * 6000.0 * t).sin();
            let xl = (bass + center_vox + left_only + air) as f32;
            let xr = (bass + center_vox + air) as f32;
            in_l.push(xl);
            in_r.push(xr);
            let (yl, yr) = neutral.process_stereo(xl, xr);
            out_l.push(yl);
            out_r.push(yr);
        }
        let diff_l = db_diff(rms(&out_l[settle..]), rms(&in_l[settle..]));
        let diff_r = db_diff(rms(&out_r[settle..]), rms(&in_r[settle..]));
        assert!(diff_l.abs() <= 0.5, "neutral L out of bounds: {diff_l:.4} dB");
        assert!(diff_r.abs() <= 0.5, "neutral R out of bounds: {diff_r:.4} dB");

        // 2. Instrumental mode (0.0, 1.0): cuts center 1000 Hz >= 20 dB, preserves 80 Hz center & pure-Side 1000 Hz.
        let mut inst_only = VocalIsolator::new(fs);
        inst_only.set_gains(0.0, 1.0);
        let (mut in_c, mut out_c) = (Vec::with_capacity(total), Vec::with_capacity(total));
        let (mut in_b, mut out_b) = (Vec::with_capacity(total), Vec::with_capacity(total));
        let (mut in_s, mut out_s) = (Vec::with_capacity(total), Vec::with_capacity(total));
        for n in 0..total {
            let t = n as f64 / fs;
            let c1k = (0.5 * (2.0 * PI * 1000.0 * t).sin()) as f32;
            in_c.push(c1k);
            out_c.push(inst_only.process_stereo(c1k, c1k).0);
        }
        assert!(
            -db_diff(rms(&out_c[settle..]), rms(&in_c[settle..])) >= 20.0,
            "center 1 kHz not cut in instrumental mode"
        );

        let mut inst_bass = VocalIsolator::new(fs);
        inst_bass.set_gains(0.0, 1.0);
        let mut inst_side = VocalIsolator::new(fs);
        inst_side.set_gains(0.0, 1.0);
        for n in 0..total {
            let t = n as f64 / fs;
            let bass = (0.5 * (2.0 * PI * 80.0 * t).sin()) as f32;
            in_b.push(bass);
            out_b.push(inst_bass.process_stereo(bass, bass).0);

            let side = (0.5 * (2.0 * PI * 1000.0 * t).sin()) as f32;
            in_s.push(side);
            out_s.push(inst_side.process_stereo(side, -side).0);
        }
        assert!(db_diff(rms(&out_b[settle..]), rms(&in_b[settle..])).abs() <= 1.0);
        assert!(db_diff(rms(&out_s[settle..]), rms(&in_s[settle..])).abs() <= 1.0);

        // 3. Vocal solo mode (1.0, 0.0): preserves center 1000 Hz within ±1.0 dB, cuts 80 Hz & pure-Side 1000 Hz >= 20 dB.
        let mut vox_c = VocalIsolator::new(fs);
        vox_c.set_gains(1.0, 0.0);
        let mut vox_b = VocalIsolator::new(fs);
        vox_b.set_gains(1.0, 0.0);
        let mut vox_s = VocalIsolator::new(fs);
        vox_s.set_gains(1.0, 0.0);
        let (mut vc_out, mut vb_out, mut vs_out) = (Vec::new(), Vec::new(), Vec::new());
        for n in 0..total {
            let t = n as f64 / fs;
            let c1k = (0.5 * (2.0 * PI * 1000.0 * t).sin()) as f32;
            let bass = (0.5 * (2.0 * PI * 80.0 * t).sin()) as f32;
            vc_out.push(vox_c.process_stereo(c1k, c1k).0);
            vb_out.push(vox_b.process_stereo(bass, bass).0);
            vs_out.push(vox_s.process_stereo(c1k, -c1k).0);
        }
        assert!(db_diff(rms(&vc_out[settle..]), rms(&in_c[settle..])).abs() <= 1.0);
        assert!(-db_diff(rms(&vb_out[settle..]), rms(&in_b[settle..])) >= 20.0);
        assert!(-db_diff(rms(&vs_out[settle..]), rms(&in_s[settle..])) >= 20.0);
    }
}
