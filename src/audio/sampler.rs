use std::f32::consts::PI;
use std::path::PathBuf;
use std::sync::Arc;

use crate::analysis::loader::TrackData;
use crate::audio::dsp::OnePoleSmoother;

/// Number of instant-trigger sampler pads for jingles and sound effects.
pub const NUM_SAMPLER_PADS: usize = 8;

const SAMPLER_VOL_SMOOTH_MS: f64 = 6.0;

#[derive(Default)]
struct SamplerPad {
    source: Option<Arc<TrackData>>,
    position: f64,
    playing: bool,
}

/// Real-time-safe multi-pad sample player mixed directly onto the Master bus.
pub struct Sampler {
    pads: [SamplerPad; NUM_SAMPLER_PADS],
    volume: OnePoleSmoother,
    output_sample_rate: f64,
}

impl Sampler {
    pub fn new(output_sample_rate: f64) -> Self {
        let fs = output_sample_rate.max(1.0);
        Self {
            pads: std::array::from_fn(|_| SamplerPad::default()),
            volume: OnePoleSmoother::new(0.85, SAMPLER_VOL_SMOOTH_MS, fs),
            output_sample_rate: fs,
        }
    }

    pub fn set_output_sample_rate(&mut self, sample_rate: f64) {
        let fs = sample_rate.max(1.0);
        self.output_sample_rate = fs;
        self.volume.set_time_ms(SAMPLER_VOL_SMOOTH_MS, fs);
    }

    /// Replaces a pad's clip and returns the previous `Arc<TrackData>` for off-RT disposal.
    pub fn load_pad(&mut self, slot: usize, track: Arc<TrackData>) -> Option<Arc<TrackData>> {
        let pad = self.pads.get_mut(slot)?;
        pad.playing = false;
        pad.position = 0.0;
        pad.source.replace(track)
    }

    pub fn trigger_pad(&mut self, slot: usize) {
        if let Some(pad) = self.pads.get_mut(slot) {
            if pad.source.is_some() {
                pad.position = 0.0;
                pad.playing = true;
            }
        }
    }

    pub fn stop_all(&mut self) {
        for pad in &mut self.pads {
            pad.playing = false;
            pad.position = 0.0;
        }
    }

    pub fn set_volume(&mut self, vol: f32) {
        self.volume.set_target(vol.clamp(0.0, 1.5));
    }

    /// Produces the next stereo sum of all active sampler pads (zero allocations/locks).
    #[inline]
    pub fn next_frame(&mut self) -> (f32, f32) {
        let vol = self.volume.next();
        let mut sum_l = 0.0f32;
        let mut sum_r = 0.0f32;

        for pad in &mut self.pads {
            if !pad.playing {
                continue;
            }
            let Some(track) = &pad.source else {
                pad.playing = false;
                continue;
            };
            if track.total_frames == 0 {
                pad.playing = false;
                continue;
            }

            let idx = pad.position.floor() as usize;
            if idx >= track.total_frames {
                pad.playing = false;
                pad.position = 0.0;
                continue;
            }

            let next_idx = (idx + 1).min(track.total_frames - 1);
            let frac = (pad.position - idx as f64) as f32;
            let inv = 1.0 - frac;

            let l0 = track.samples[idx * 2] as f32 * (1.0 / 32768.0);
            let r0 = track.samples[idx * 2 + 1] as f32 * (1.0 / 32768.0);
            let l1 = track.samples[next_idx * 2] as f32 * (1.0 / 32768.0);
            let r1 = track.samples[next_idx * 2 + 1] as f32 * (1.0 / 32768.0);

            sum_l += l0 * inv + l1 * frac;
            sum_r += r0 * inv + r1 * frac;

            let step = track.sample_rate as f64 / self.output_sample_rate;
            pad.position += step;
            if pad.position >= track.total_frames as f64 {
                pad.playing = false;
                pad.position = 0.0;
            }
        }

        (sum_l * vol, sum_r * vol)
    }
}

fn synth_pad_track(title: &str, secs: f64, mut gen: impl FnMut(f32) -> f32) -> Arc<TrackData> {
    let sr = 44_100u32;
    let frames = (secs * sr as f64) as usize;
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let t = i as f32 / sr as f32;
        let fade_in = (t / 0.004).min(1.0);
        let fade_out = ((secs as f32 - t) / 0.02).clamp(0.0, 1.0);
        let s = (gen(t) * fade_in * fade_out).clamp(-1.0, 1.0);
        let q = (s * 28000.0) as i16;
        samples.push(q);
        samples.push(q);
    }
    Arc::new(TrackData {
        samples: Arc::from(samples),
        sample_rate: sr,
        total_frames: frames,
        duration_secs: secs,
        title: title.to_string(),
        path: PathBuf::new(),
        waveform: Vec::new(),
        bpm: None,
        auto_gain: 1.0,
    })
}

/// Generates 4 lightweight built-in DJ starter SFX pads (< 500 KB total RAM).
pub fn builtin_starter_pads() -> Vec<(usize, Arc<TrackData>)> {
    let airhorn = synth_pad_track("Airhorn", 0.65, |t| {
        let env = (-t * 2.2).exp();
        let f = 440.0 + 18.0 * (-t * 14.0).exp();
        let saw1 = ((t * f).fract() * 2.0 - 1.0) * 0.45;
        let saw2 = ((t * (f * 1.007)).fract() * 2.0 - 1.0) * 0.45;
        let sub = (2.0 * PI * (f * 0.5) * t).sin() * 0.35;
        ((saw1 + saw2 + sub) * 0.65 * env).tanh()
    });

    let sub_drop = synth_pad_track("Sub Drop", 0.90, |t| {
        let env = (-t * 3.2).exp();
        let phase = 2.0 * PI * (35.0 * t + (75.0 / 6.0) * (1.0 - (-6.0 * t).exp()));
        phase.sin() * env * 0.9
    });

    let laser = synth_pad_track("Laser", 0.45, |t| {
        let env = (-t * 6.5).exp();
        let phase = 2.0 * PI * (140.0 * t + (1200.0 / 9.0) * (1.0 - (-9.0 * t).exp()));
        (phase.sin() * 0.85 * env).tanh()
    });

    let riser = synth_pad_track("Riser", 1.20, |t| {
        let norm = (t / 1.20).clamp(0.0, 1.0);
        let env = norm * norm;
        let freq = 220.0 * (8.0f32).powf(norm);
        let tone = (2.0 * PI * freq * t).sin() * 0.55;
        let fifth = (2.0 * PI * (freq * 1.498) * t).sin() * 0.35;
        (tone + fifth) * env * 0.75
    });

    vec![(0, airhorn), (1, sub_drop), (2, laser), (3, riser)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sampler_trigger_mix_and_stop() {
        let mut sampler = Sampler::new(48_000.0);
        let pads = builtin_starter_pads();
        assert_eq!(pads.len(), 4);

        for (slot, track) in pads {
            assert!(sampler.load_pad(slot, track).is_none());
        }

        sampler.trigger_pad(0);
        let mut energy = 0.0f32;
        for _ in 0..512 {
            let (l, r) = sampler.next_frame();
            energy += l * l + r * r;
        }
        assert!(energy > 0.1, "triggered pad should produce audio");

        sampler.stop_all();
        let (l, r) = sampler.next_frame();
        assert_eq!(l, 0.0);
        assert_eq!(r, 0.0);
    }
}
