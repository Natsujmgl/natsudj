use std::f32::consts::PI;

const MIN_BPM: f64 = 70.0;
const MAX_BPM: f64 = 180.0;
const TARGET_ENV_HZ: usize = 200;
const MAX_ANALYSIS_SECS: usize = 180;

/// Estimates track tempo in BPM using a bass-weighted onset flux envelope and autocorrelation.
///
/// Expects interleaved stereo `i16` samples `[L, R, L, R, ...]`.
pub fn detect_bpm(samples: &[i16], sample_rate: u32) -> Option<f32> {
    if sample_rate == 0 {
        return None;
    }
    let total_frames = samples.len() / 2;
    if total_frames < (sample_rate as usize) * 3 {
        return None;
    }

    let hop = (sample_rate as usize / TARGET_ENV_HZ).max(1);
    let env_hz = sample_rate as f64 / hop as f64;

    let max_frames = total_frames.min((sample_rate as usize) * MAX_ANALYSIS_SECS);
    let start_frame = if total_frames > (sample_rate as usize) * 40 {
        // Skip quiet intros when the track is long enough.
        ((sample_rate as usize) * 8).min(total_frames.saturating_sub(max_frames))
    } else {
        0
    };
    let end_frame = (start_frame + max_frames).min(total_frames);

    // 1-pole lowpass at ~200 Hz to emphasize kick/bass transients.
    let alpha = 1.0 - (-2.0 * PI * 200.0 / sample_rate as f32).exp();
    let mut lp = 0.0f32;
    let mut prev_energy = 0.0f32;
    let mut onset = Vec::with_capacity((end_frame - start_frame) / hop + 1);

    let mut acc_energy = 0.0f32;
    let mut count = 0usize;
    let mut total_signal_energy = 0.0f64;

    for frame in start_frame..end_frame {
        let l = samples[frame * 2] as f32 * (1.0 / 32768.0);
        let r = samples[frame * 2 + 1] as f32 * (1.0 / 32768.0);
        let mono = (l + r) * 0.5;
        total_signal_energy += (mono * mono) as f64;

        lp += alpha * (mono - lp);
        acc_energy += lp * lp;
        count += 1;

        if count == hop {
            let energy = (acc_energy / count as f32).sqrt();
            let diff = (energy - prev_energy).max(0.0);
            onset.push(diff);
            prev_energy = energy;
            acc_energy = 0.0;
            count = 0;
        }
    }

    if total_signal_energy < 1e-6 || onset.len() < 32 {
        return None;
    }

    // Subtract mean to center onset signal for cleaner autocorrelation.
    let mean = onset.iter().sum::<f32>() / onset.len() as f32;
    for v in &mut onset {
        *v -= mean;
    }

    let min_lag = ((60.0 * env_hz) / MAX_BPM).floor().max(2.0) as usize;
    let max_lag = ((60.0 * env_hz) / MIN_BPM).ceil() as usize;
    if max_lag + 1 >= onset.len() {
        return None;
    }

    let mut corr = vec![0.0f64; max_lag + 2];
    let mut best_lag = min_lag;
    let mut best_weighted = f64::NEG_INFINITY;

    for lag in min_lag..=max_lag {
        let valid = onset.len() - lag;
        let mut sum = 0.0f64;
        for i in 0..valid {
            sum += (onset[i] as f64) * (onset[i + lag] as f64);
        }
        let norm_corr = sum / valid as f64;
        corr[lag] = norm_corr;

        let bpm = (60.0 * env_hz) / lag as f64;
        let octave_bias = (-0.5 * ((bpm - 124.0) / 38.0).powi(2)).exp();
        let weighted = norm_corr * octave_bias;
        if weighted > best_weighted {
            best_weighted = weighted;
            best_lag = lag;
        }
    }

    if best_weighted <= 0.0 {
        return None;
    }

    // Parabolic refinement on unweighted autocorrelation around `best_lag`.
    let refined_lag = if best_lag > min_lag && best_lag < max_lag {
        let y0 = corr[best_lag - 1];
        let y1 = corr[best_lag];
        let y2 = corr[best_lag + 1];
        let denom = 2.0 * (y0 - 2.0 * y1 + y2);
        if denom.abs() > 1e-12 {
            let delta = ((y0 - y2) / denom).clamp(-0.5, 0.5);
            best_lag as f64 + delta
        } else {
            best_lag as f64
        }
    } else {
        best_lag as f64
    };

    let bpm = (60.0 * env_hz) / refined_lag;
    if bpm.is_finite() && (MIN_BPM..=MAX_BPM).contains(&bpm) {
        Some((bpm * 10.0).round() as f32 / 10.0)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_kick_track(bpm: f64, secs: f64, fs: u32) -> Vec<i16> {
        let total_frames = (secs * fs as f64) as usize;
        let beat_frames = (60.0 / bpm) * fs as f64;
        let mut samples = vec![0i16; total_frames * 2];

        let mut next_beat = 0.0f64;
        while (next_beat as usize) < total_frames {
            let start = next_beat as usize;
            let len = ((0.08 * fs as f64) as usize).min(total_frames - start);
            for i in 0..len {
                let t = i as f32 / fs as f32;
                let env = (-t * 32.0).exp();
                let freq = 55.0 + 95.0 * (-t * 45.0).exp();
                let s = ((2.0 * PI * freq * t).sin() * env * 24000.0) as i16;
                let idx = (start + i) * 2;
                samples[idx] = s;
                samples[idx + 1] = s;
            }
            next_beat += beat_frames;
        }
        samples
    }

    #[test]
    fn test_bpm_detection_synthetic_kick() {
        let fs = 44_100u32;

        let track_128 = synth_kick_track(128.0, 16.0, fs);
        let bpm_128 = detect_bpm(&track_128, fs).expect("128 BPM track should yield BPM");
        assert!(
            (bpm_128 - 128.0).abs() <= 1.5,
            "expected ~128.0 BPM, got {bpm_128}"
        );

        let track_96 = synth_kick_track(96.0, 16.0, fs);
        let bpm_96 = detect_bpm(&track_96, fs).expect("96 BPM track should yield BPM");
        assert!(
            (bpm_96 - 96.0).abs() <= 1.5,
            "expected ~96.0 BPM, got {bpm_96}"
        );
    }
}
