use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, Receiver, SyncSender};
use std::sync::Arc;
use std::thread;

use directories::ProjectDirs;

use crate::analysis::loader::{compute_auto_gain, decode_track};
use crate::analysis::waveform::{compute_waveform, WaveformPeak, DEFAULT_WAVEFORM_BINS};
use crate::audio::deck::DeckId;

/// Dual-stem audio buffers (studio-separated vocals + instrumental) kept in RAM.
#[derive(Debug)]
pub struct StemTrackData {
    pub vocals: Arc<[i16]>,
    pub instrumental: Arc<[i16]>,
    pub sample_rate: u32,
    pub total_frames: usize,
    #[allow(dead_code)]
    pub duration_secs: f64,
    #[allow(dead_code)]
    pub title: String,
    pub path: PathBuf,
    #[allow(dead_code)]
    pub waveform: Vec<WaveformPeak>,
    pub bpm: Option<f32>,
    pub auto_gain: f32,
}

fn dir_is_writable(dir: &Path) -> bool {
    let probe = dir.join(".rustdj_stem_probe");
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Portable stems cache directory (`exe_dir/stems` if writable, else OS local data dir).
pub fn stems_cache_dir() -> PathBuf {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let portable = dir.join("stems");
            if portable.is_dir() || dir_is_writable(dir) {
                return portable;
            }
        }
    }
    if let Some(proj) = ProjectDirs::from("com", "rustdj", "RustDJ") {
        return proj.data_local_dir().join("stems");
    }
    PathBuf::from("stems")
}

fn find_pair_in_dir(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    const EXTS: &[&str] = &["wav", "mp3", "flac", "ogg"];
    for ext in EXTS {
        let v = dir.join(format!("vocals.{ext}"));
        let nv = dir.join(format!("no_vocals.{ext}"));
        if v.is_file() && nv.is_file() {
            return Some((v, nv));
        }
        let inst = dir.join(format!("instrumental.{ext}"));
        if v.is_file() && inst.is_file() {
            return Some((v, inst));
        }
    }
    None
}

/// Keep different recordings with the same filename in separate cache directories.
fn cache_key(path: &Path, len: u64, modified: std::time::SystemTime) -> String {
    use std::hash::{Hash, Hasher};
    let mut key = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut key);
    len.hash(&mut key);
    modified.hash(&mut key);
    format!("v2-{:016x}", key.finish())
}

fn track_cache_dir(path: &Path) -> Option<PathBuf> {
    let canonical = path.canonicalize().ok()?;
    let meta = canonical.metadata().ok()?;
    let key = cache_key(&canonical, meta.len(), meta.modified().ok()?);
    Some(stems_cache_dir().join(key))
}

pub fn find_cached_stems(track_path: &Path) -> Option<(PathBuf, PathBuf)> {
    let stem = track_path.file_stem()?.to_str()?;
    let cache = track_cache_dir(track_path)?;

    if let Some(pair) = find_pair_in_dir(&cache.join(stem)) {
        return Some(pair);
    }
    if let Some(pair) = find_pair_in_dir(&cache.join("htdemucs").join(stem)) {
        return Some(pair);
    }
    if let Some(pair) = find_pair_in_dir(&cache.join("mdx_extra").join(stem)) {
        return Some(pair);
    }

    if let Some(parent) = track_path.parent() {
        for ext in ["wav", "mp3", "flac"] {
            let v = parent.join(format!("{stem}_vocals.{ext}"));
            let i = parent.join(format!("{stem}_inst.{ext}"));
            if v.is_file() && i.is_file() {
                return Some((v, i));
            }
        }
    }
    None
}

/// Decodes a `(vocals, instrumental)` stem pair into aligned stereo buffers.
pub fn load_stem_pair(
    vocals_path: &Path,
    inst_path: &Path,
    orig_path: &Path,
    bpm: Option<f32>,
) -> Result<StemTrackData, String> {
    let v_track = decode_track(vocals_path)?;
    let i_track = decode_track(inst_path)?;

    if v_track.sample_rate != i_track.sample_rate {
        return Err(format!(
            "Stem sample rates do not match ({} Hz vs {} Hz)",
            v_track.sample_rate, i_track.sample_rate
        ));
    }

    let total_frames = v_track.total_frames.min(i_track.total_frames);
    if total_frames == 0 {
        return Err("Stem files contain no audio frames".to_string());
    }

    let needed = total_frames * 2;
    let vocals: Arc<[i16]> = v_track.samples;
    let instrumental: Arc<[i16]> = i_track.samples;

    let mut mix = Vec::with_capacity(needed);
    for idx in 0..needed {
        let sum = (vocals[idx] as i32 + instrumental[idx] as i32).clamp(-32768, 32767) as i16;
        mix.push(sum);
    }

    let sample_rate = v_track.sample_rate;
    let duration_secs = total_frames as f64 / sample_rate as f64;
    let waveform = compute_waveform(&mix, sample_rate, DEFAULT_WAVEFORM_BINS);
    let auto_gain = compute_auto_gain(&mix);
    let title = orig_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Untitled")
        .to_string();

    Ok(StemTrackData {
        vocals,
        instrumental,
        sample_rate,
        total_frames,
        duration_secs,
        title,
        path: orig_path.to_path_buf(),
        waveform,
        bpm: bpm.or(i_track.bpm),
        auto_gain,
    })
}

pub enum StemRequest {
    Auto {
        deck: DeckId,
        track_path: PathBuf,
        bpm: Option<f32>,
    },
    ManualPair {
        deck: DeckId,
        vocals_path: PathBuf,
        inst_path: PathBuf,
        orig_path: PathBuf,
        bpm: Option<f32>,
    },
}

pub enum StemJobStatus {
    Ready {
        deck: DeckId,
        stems: Arc<StemTrackData>,
    },
    Error {
        deck: DeckId,
        message: String,
    },
}

fn run_demucs(track_path: &Path, cache_dir: &Path) -> Result<(), String> {
    let _ = fs::create_dir_all(cache_dir);

    let direct = Command::new("demucs")
        .arg("--two-stems=vocals")
        .arg("-o")
        .arg(cache_dir)
        .arg(track_path)
        .status();

    match direct {
        Ok(st) if st.success() => return Ok(()),
        Ok(_) => return Err("Demucs exited with an error".to_string()),
        Err(_) => {}
    }

    for py in ["python", "python3"] {
        let res = Command::new(py)
            .args(["-m", "demucs", "--two-stems=vocals", "-o"])
            .arg(cache_dir)
            .arg(track_path)
            .status();
        if let Ok(st) = res {
            if st.success() {
                return Ok(());
            }
            return Err(format!("{py} -m demucs exited with an error"));
        }
    }

    Err(
        "Demucs no encontrado. Instalalo (pip install demucs) o clic derecho en STEMS IA para elegir vocals + instrumental."
            .to_string(),
    )
}

/// Background worker that loads cached stems or runs Demucs on demand off the UI/RT threads.
pub struct StemSeparatorWorker {
    req_tx: SyncSender<(u64, StemRequest)>,
    res_rx: Receiver<(u64, StemJobStatus)>,
}

impl Default for StemSeparatorWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl StemSeparatorWorker {
    pub fn new() -> Self {
        let (req_tx, req_rx) = mpsc::sync_channel::<(u64, StemRequest)>(2);
        let (res_tx, res_rx) = mpsc::sync_channel::<(u64, StemJobStatus)>(1);

        let _ = thread::Builder::new()
            .name("stem-separator".to_string())
            .spawn(move || {
                while let Ok((generation, req)) = req_rx.recv() {
                    let status = match req {
                        StemRequest::ManualPair {
                            deck,
                            vocals_path,
                            inst_path,
                            orig_path,
                            bpm,
                        } => match load_stem_pair(&vocals_path, &inst_path, &orig_path, bpm) {
                            Ok(stems) => StemJobStatus::Ready {
                                deck,
                                stems: Arc::new(stems),
                            },
                            Err(message) => StemJobStatus::Error { deck, message },
                        },
                        StemRequest::Auto {
                            deck,
                            track_path,
                            bpm,
                        } => {
                            if let Some((v, i)) = find_cached_stems(&track_path) {
                                match load_stem_pair(&v, &i, &track_path, bpm) {
                                    Ok(stems) => StemJobStatus::Ready {
                                        deck,
                                        stems: Arc::new(stems),
                                    },
                                    Err(message) => StemJobStatus::Error { deck, message },
                                }
                            } else {
                                let result = track_cache_dir(&track_path)
                                    .ok_or_else(|| "No se pudo identificar el archivo original".to_string())
                                    .and_then(|dir| run_demucs(&track_path, &dir));
                                match result {
                                    Ok(()) => match find_cached_stems(&track_path) {
                                        Some((v, i)) => {
                                            match load_stem_pair(&v, &i, &track_path, bpm) {
                                                Ok(stems) => StemJobStatus::Ready {
                                                    deck,
                                                    stems: Arc::new(stems),
                                                },
                                                Err(message) => {
                                                    StemJobStatus::Error { deck, message }
                                                }
                                            }
                                        }
                                        None => StemJobStatus::Error {
                                            deck,
                                            message:
                                                "Demucs terminó pero no se encontraron vocals/no_vocals en cache."
                                                    .to_string(),
                                        },
                                    },
                                    Err(message) => StemJobStatus::Error { deck, message },
                                }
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

    pub fn request_auto(&self, deck: DeckId, track_path: PathBuf, bpm: Option<f32>, generation: u64) -> bool {
        self.req_tx.try_send((generation, StemRequest::Auto {
            deck,
            track_path,
            bpm,
        })).is_ok()
    }

    pub fn request_manual_pair(
        &self,
        deck: DeckId,
        vocals_path: PathBuf,
        inst_path: PathBuf,
        orig_path: PathBuf,
        bpm: Option<f32>,
        generation: u64,
    ) -> bool {
        self.req_tx.try_send((generation, StemRequest::ManualPair {
            deck,
            vocals_path,
            inst_path,
            orig_path,
            bpm,
        })).is_ok()
    }

    pub fn try_recv(&self) -> Option<(u64, StemJobStatus)> {
        self.res_rx.try_recv().ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_distinguishes_same_name_and_replaced_tracks() {
        let a = Path::new("set-a/intro.wav");
        let b = Path::new("set-b/intro.wav");
        let time = std::time::UNIX_EPOCH;
        let key = cache_key(a, 100, time);
        assert_ne!(key, cache_key(b, 100, time));
        assert_ne!(key, cache_key(a, 101, time));
        assert_ne!(key, cache_key(a, 100, time + std::time::Duration::from_secs(1)));
    }
}
