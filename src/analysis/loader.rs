use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::DecoderOptions;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::analysis::bpm::detect_bpm;
use crate::analysis::stream::{StreamMetadata, StreamingTrack};
use crate::analysis::waveform::{compute_waveform, WaveformPeak, DEFAULT_WAVEFORM_BINS};
use crate::audio::deck::DeckId;

/// Maximum track length loaded completely into RAM (~150 MB stereo i16 at 44.1/48 kHz),
/// preserving headroom on 4 GB RAM laptops. Longer mixes will use streaming in Phase 2.
pub const MAX_RAM_TRACK_SECS: f64 = 15.0 * 60.0;

/// Immutable decoded track data shared lock-free with the audio thread.
#[derive(Debug)]
pub struct TrackData {
    pub samples: Arc<[i16]>,
    pub sample_rate: u32,
    pub total_frames: usize,
    pub duration_secs: f64,
    pub title: String,
    pub path: PathBuf,
    pub waveform: Vec<WaveformPeak>,
    pub bpm: Option<f32>,
    pub auto_gain: f32,
}

/// Computes an RMS-based auto-gain factor targeting ~`-14 dBFS` (`0.20` RMS).
/// Returns `1.0` for silence; clamped to `0.35..=2.5` to prevent extreme boosts/cuts.
pub fn compute_auto_gain(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 1.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let x = s as f64 * (1.0 / 32768.0);
            x * x
        })
        .sum();
    let rms = (sum_sq / samples.len() as f64).sqrt();
    if rms < 1e-4 {
        return 1.0;
    }
    (0.20 / rms).clamp(0.35, 2.5) as f32
}

/// Destination for asynchronous audio decoding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoadTarget {
    Deck(DeckId),
    SamplerPad(usize),
}

/// Result delivered asynchronously by `TrackLoader`.
pub enum LoadStatus {
    Loaded {
        target: LoadTarget,
        track: Arc<TrackData>,
    },
    LoadedStream {
        deck: DeckId,
        stream: Box<StreamingTrack>,
        meta: StreamMetadata,
    },
    Error {
        target: LoadTarget,
        message: String,
    },
}

/// Background worker that decodes one track at a time off the UI and audio threads.
pub struct TrackLoader {
    req_tx: SyncSender<(LoadTarget, PathBuf, u64)>,
    res_rx: Receiver<(u64, LoadStatus)>,
}

impl TrackLoader {
    pub fn new() -> Self {
        let (req_tx, req_rx) = mpsc::sync_channel::<(LoadTarget, PathBuf, u64)>(16);
        let (res_tx, res_rx) = mpsc::sync_channel::<(u64, LoadStatus)>(2);

        let _ = std::thread::Builder::new()
            .name("track-loader".to_string())
            .spawn(move || {
                while let Ok((target, path, generation)) = req_rx.recv() {
                    let status = match decode_track(&path) {
                        Ok(track) => LoadStatus::Loaded {
                            target,
                            track: Arc::new(track),
                        },
                        Err(message) => {
                            if let LoadTarget::Deck(deck) = target {
                                if message.contains("RAM limit") {
                                    match StreamingTrack::open(&path) {
                                        Ok((stream, meta)) => {
                                            LoadStatus::LoadedStream { deck, stream, meta }
                                        }
                                        Err(stream_err) => LoadStatus::Error {
                                            target,
                                            message: stream_err,
                                        },
                                    }
                                } else {
                                    LoadStatus::Error { target, message }
                                }
                            } else {
                                LoadStatus::Error { target, message }
                            }
                        }
                    };
                    if res_tx.send((generation, status)).is_err() {
                        break;
                    }
                }
            });

        Self { req_tx, res_rx }
    }

    pub fn request_load(&self, target: LoadTarget, path: PathBuf, generation: u64) -> Result<(), String> {
        self.req_tx
            .try_send((target, path, generation))
            .map_err(|_| "El cargador está ocupado o no está disponible".to_string())
    }

    pub fn try_recv(&self) -> Option<(u64, LoadStatus)> {
        self.res_rx.try_recv().ok()
    }
}

impl Default for TrackLoader {
    fn default() -> Self {
        Self::new()
    }
}

/// Decodes an audio file into interleaved stereo `i16` samples and computes its waveform.
pub fn decode_track(path: &Path) -> Result<TrackData, String> {
    let file = File::open(path).map_err(|e| format!("Failed to open file: {e}"))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());

    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|s| s.to_str()) {
        hint.with_extension(ext);
    }

    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| format!("Unsupported or unreadable audio format: {e}"))?;

    let mut format = probed.format;

    let (track_id, codec_params) = {
        let track = format
            .default_track()
            .ok_or_else(|| "No audio track found in file".to_string())?;
        (track.id, track.codec_params.clone())
    };

    let sample_rate = codec_params
        .sample_rate
        .ok_or_else(|| "Track has unknown sample rate".to_string())?;
    if sample_rate == 0 {
        return Err("Track has invalid 0 Hz sample rate".to_string());
    }

    if let Some(n_frames) = codec_params.n_frames {
        let est_secs = n_frames as f64 / sample_rate as f64;
        if est_secs > MAX_RAM_TRACK_SECS {
            return Err(format!(
                "Track exceeds {:.0} min RAM limit ({:.1} min); streaming arrives in Phase 2",
                MAX_RAM_TRACK_SECS / 60.0,
                est_secs / 60.0
            ));
        }
    }

    let max_frames = (sample_rate as f64 * MAX_RAM_TRACK_SECS) as usize;

    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|e| format!("Failed to initialize decoder: {e}"))?;

    let initial_cap = codec_params
        .n_frames
        .map(|n| (n as usize).min(max_frames) * 2)
        .unwrap_or(0);
    let mut pcm: Vec<i16> = Vec::with_capacity(initial_cap);
    let mut sample_buf: Option<SampleBuffer<i16>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(_) => break,
        };

        if packet.track_id() != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(decoded) => decoded,
            Err(SymphoniaError::DecodeError(_)) => {
                // Skip corrupt audio frames without crashing live playback.
                continue;
            }
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(e) => return Err(format!("Decode error: {e}")),
        };

        let spec = *decoded.spec();
        let channels = spec.channels.count();
        if channels == 0 {
            continue;
        }

        let frames = decoded.frames();
        if frames == 0 {
            continue;
        }

        if (pcm.len() / 2) + frames > max_frames {
            return Err(format!(
                "Track exceeds {:.0} min RAM limit; streaming arrives in Phase 2",
                MAX_RAM_TRACK_SECS / 60.0
            ));
        }

        let sbuf = sample_buf.get_or_insert_with(|| {
            SampleBuffer::<i16>::new(decoded.capacity() as u64, spec)
        });
        if sbuf.capacity() < decoded.capacity().saturating_mul(channels) {
            *sbuf = SampleBuffer::<i16>::new(decoded.capacity() as u64, spec);
        }
        sbuf.copy_interleaved_ref(decoded);

        let raw = sbuf.samples();
        if channels == 1 {
            pcm.reserve(frames * 2);
            for &s in raw.iter().take(frames) {
                pcm.push(s);
                pcm.push(s);
            }
        } else {
            pcm.reserve(frames * 2);
            for chunk in raw.chunks_exact(channels).take(frames) {
                pcm.push(chunk[0]);
                pcm.push(chunk[1]);
            }
        }
    }

    let total_frames = pcm.len() / 2;
    if total_frames == 0 {
        return Err("Decoded track contains no audio frames".to_string());
    }

    let duration_secs = total_frames as f64 / sample_rate as f64;
    let waveform = compute_waveform(&pcm, sample_rate, DEFAULT_WAVEFORM_BINS);
    let bpm = detect_bpm(&pcm, sample_rate);
    let auto_gain = compute_auto_gain(&pcm);
    let title = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Untitled")
        .to_string();

    Ok(TrackData {
        samples: Arc::from(pcm),
        sample_rate,
        total_frames,
        duration_secs,
        title,
        path: path.to_path_buf(),
        waveform,
        bpm,
        auto_gain,
    })
}
