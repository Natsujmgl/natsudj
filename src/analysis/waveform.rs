use std::f32::consts::PI;

/// Number of waveform summary bins computed per track.
pub const DEFAULT_WAVEFORM_BINS: usize = 2000;

/// Single waveform bin storing peak amplitude and relative 3-band energy weights.
#[derive(Clone, Copy, Debug, Default)]
pub struct WaveformPeak {
    pub peak: f32,
    pub low: f32,
    pub mid: f32,
    pub high: f32,
}

/// Computes ~`num_bins` waveform peaks with 3-band relative energy weights in a single linear pass.
///
/// Expects interleaved stereo `i16` samples `[L, R, L, R, ...]`.
pub fn compute_waveform(samples: &[i16], sample_rate: u32, num_bins: usize) -> Vec<WaveformPeak> {
    let total_frames = samples.len() / 2;
    if total_frames == 0 || num_bins == 0 {
        return Vec::new();
    }

    let bins = num_bins.min(total_frames);
    let mut out = vec![WaveformPeak::default(); bins];

    let fs = (sample_rate.max(1)) as f32;
    let alpha_low = 1.0 - (-2.0 * PI * 250.0 / fs).exp();
    let alpha_mid = 1.0 - (-2.0 * PI * 2500.0 / fs).exp();

    let mut lp_low = 0.0f32;
    let mut lp_mid = 0.0f32;

    let mut bin_idx = 0usize;
    let mut peak = 0.0f32;
    let mut e_low = 0.0f32;
    let mut e_mid = 0.0f32;
    let mut e_high = 0.0f32;

    for frame in 0..total_frames {
        let target_bin = (frame * bins) / total_frames;
        if target_bin != bin_idx {
            out[bin_idx] = finalize_bin(peak, e_low, e_mid, e_high);
            bin_idx = target_bin;
            peak = 0.0;
            e_low = 0.0;
            e_mid = 0.0;
            e_high = 0.0;
        }

        let l = samples[frame * 2] as f32 * (1.0 / 32768.0);
        let r = samples[frame * 2 + 1] as f32 * (1.0 / 32768.0);
        let mono = (l + r) * 0.5;

        let abs_max = l.abs().max(r.abs()).min(1.0);
        if abs_max > peak {
            peak = abs_max;
        }

        lp_low += alpha_low * (mono - lp_low);
        lp_mid += alpha_mid * (mono - lp_mid);

        let low = lp_low;
        let mid = lp_mid - lp_low;
        let high = mono - lp_mid;

        e_low += low * low;
        e_mid += mid * mid;
        e_high += high * high;
    }

    out[bin_idx] = finalize_bin(peak, e_low, e_mid, e_high);
    out
}

fn finalize_bin(peak: f32, e_low: f32, e_mid: f32, e_high: f32) -> WaveformPeak {
    let total = e_low + e_mid + e_high;
    if total <= 1e-12 {
        return WaveformPeak {
            peak,
            low: 0.34,
            mid: 0.33,
            high: 0.33,
        };
    }
    let inv = 1.0 / total;
    WaveformPeak {
        peak,
        low: e_low * inv,
        mid: e_mid * inv,
        high: e_high * inv,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_waveform_bins_and_energy_distribution() {
        let fs = 48_000u32;
        let frames = 48_000usize;
        let mut samples = Vec::with_capacity(frames * 2);
        for n in 0..frames {
            let t = n as f32 / fs as f32;
            let s = ((2.0 * PI * 80.0 * t).sin() * 20000.0) as i16;
            samples.push(s);
            samples.push(s);
        }

        let peaks = compute_waveform(&samples, fs, 200);
        assert_eq!(peaks.len(), 200);
        let mid_bin = peaks[100];
        assert!(mid_bin.peak > 0.5);
        assert!(
            mid_bin.low > mid_bin.high,
            "80 Hz sine should have mostly low energy: {mid_bin:?}"
        );
    }
}
