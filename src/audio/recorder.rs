use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};

const REC_RING_CAPACITY: usize = 32_768;
// RIFF includes 36 bytes before the data payload. Keep stereo frames whole.
const MAX_DATA_BYTES: u64 = (u32::MAX as u64 - 36) & !3;
type StereoFrame = [u8; 4];

/// Summary returned when a recording session finishes and its WAV header is finalized.
#[derive(Clone, Debug)]
pub struct RecordingSummary {
    pub path: PathBuf,
    pub duration_secs: f64,
    pub dropped_samples: u64,
}

/// Real-time-safe tap owned by the audio callback thread.
pub struct RecorderTap {
    tx: Producer<StereoFrame>,
    active: Arc<AtomicBool>,
    frames_written: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
}

impl RecorderTap {
    #[inline]
    pub fn push_stereo(&mut self, left: f32, right: f32) {
        if !self.active.load(Ordering::Relaxed) {
            return;
        }
        let l = (left.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;
        let r = (right.clamp(-1.0, 1.0) * i16::MAX as f32) as i16;

        let [l0, l1] = l.to_le_bytes();
        let [r0, r1] = r.to_le_bytes();
        if self.tx.push([l0, l1, r0, r1]).is_ok() {
            self.frames_written.fetch_add(1, Ordering::Relaxed);
        } else {
            self.dropped.fetch_add(2, Ordering::Relaxed);
        }
    }
}

type WorkerOutput = Option<(Consumer<StereoFrame>, Result<RecordingSummary, String>)>;

/// Background WAV session recorder controlled from the UI thread.
pub struct MasterRecorder {
    rx: Option<Consumer<StereoFrame>>,
    active: Arc<AtomicBool>,
    frames_written: Arc<AtomicU64>,
    dropped: Arc<AtomicU64>,
    sample_rate: u32,
    worker: Option<JoinHandle<WorkerOutput>>,
}

impl MasterRecorder {
    pub fn new_pair(sample_rate: u32) -> (RecorderTap, Self) {
        let (tx, rx) = RingBuffer::<StereoFrame>::new(REC_RING_CAPACITY);
        let active = Arc::new(AtomicBool::new(false));
        let frames_written = Arc::new(AtomicU64::new(0));
        let dropped = Arc::new(AtomicU64::new(0));

        let tap = RecorderTap {
            tx,
            active: Arc::clone(&active),
            frames_written: Arc::clone(&frames_written),
            dropped: Arc::clone(&dropped),
        };
        let recorder = Self {
            rx: Some(rx),
            active,
            frames_written,
            dropped,
            sample_rate: sample_rate.max(1),
            worker: None,
        };
        (tap, recorder)
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        self.sample_rate = sample_rate.max(1);
    }

    pub fn is_recording(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }

    pub fn elapsed_secs(&self) -> f64 {
        self.frames_written.load(Ordering::Relaxed) as f64 / self.sample_rate.max(1) as f64
    }

    pub fn start(&mut self, path: PathBuf) -> Result<(), String> {
        if self.is_recording() {
            return Err("Recording is already active".to_string());
        }
        let mut rx = self
            .rx
            .take()
            .ok_or_else(|| "Recorder consumer is unavailable".to_string())?;

        // Drain any stale samples before starting a fresh take.
        while rx.pop().is_ok() {}

        let file = match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => file,
            Err(err) => {
                self.rx = Some(rx);
                if err.kind() == std::io::ErrorKind::AlreadyExists {
                    return Err("El archivo ya existe. Elegí otro nombre para conservarlo.".into());
                }
                return Err(format!("No se pudo crear {}: {err}", path.display()));
            }
        };
        let mut writer = BufWriter::new(file);
        if let Err(err) = write_wav_header(&mut writer, self.sample_rate, 0).and_then(|_| writer.flush()) {
            self.rx = Some(rx);
            return Err(format!("Failed to write WAV header: {err}"));
        }

        self.frames_written.store(0, Ordering::Relaxed);
        self.dropped.store(0, Ordering::Relaxed);
        // Transfer the consumer only after spawn succeeds, so a rejected
        // thread creation cannot permanently disable recording.
        let (send_rx, receive_rx) = std::sync::mpsc::sync_channel::<Consumer<StereoFrame>>(1);

        let active = Arc::clone(&self.active);
        let dropped = Arc::clone(&self.dropped);
        let sr = self.sample_rate;

        let spawned = thread::Builder::new()
            .name("master-wav-recorder".to_string())
            .spawn(move || {
                let mut rx = receive_rx.recv().ok()?;
                let mut data_bytes: u64 = 0;
                let mut write_err: Option<String> = None;

                'record: while active.load(Ordering::Acquire) || !rx.is_empty() {
                    let mut wrote_any = false;
                    while let Ok(frame) = rx.pop() {
                        wrote_any = true;
                        if data_bytes >= MAX_DATA_BYTES {
                            write_err = Some("Se alcanzó el límite de WAV. Continuá en otro archivo.".into());
                            break 'record;
                        }
                        if let Err(e) = writer.write_all(&frame) {
                            write_err = Some(format!("Error al escribir la grabación: {e}"));
                            break 'record;
                        }
                        data_bytes += 4;
                    }
                    if !wrote_any && active.load(Ordering::Relaxed) {
                        thread::sleep(Duration::from_millis(4));
                    }
                }

                let finalize_res = finalize_wav_file(&mut writer, sr, data_bytes);
                let result = if let Some(err) = write_err {
                    Err(err)
                } else if let Err(err) = finalize_res {
                    Err(format!("Failed to finalize WAV header: {err}"))
                } else {
                    let total_frames = data_bytes / 4;
                    Ok(RecordingSummary {
                        path,
                        duration_secs: total_frames as f64 / sr.max(1) as f64,
                        dropped_samples: dropped.load(Ordering::Relaxed),
                    })
                };

                Some((rx, result))
            });

        match spawned {
            Ok(handle) => {
                self.active.store(true, Ordering::Release);
                if let Err(err) = send_rx.send(rx) {
                    self.active.store(false, Ordering::Release);
                    self.rx = Some(err.0);
                    return Err("No se pudo iniciar la grabación".into());
                }
                self.worker = Some(handle);
                Ok(())
            }
            Err(err) => {
                self.rx = Some(rx);
                self.active.store(false, Ordering::Release);
                Err(format!("Failed to start recorder thread: {err}"))
            }
        }
    }

    pub fn finished(&self) -> bool {
        self.worker.as_ref().is_some_and(|worker| worker.is_finished())
    }

    pub fn stop(&mut self) -> Result<RecordingSummary, String> {
        self.active.store(false, Ordering::Release);
        let handle = self
            .worker
            .take()
            .ok_or_else(|| "No active recording to stop".to_string())?;
        let (rx, result) = handle
            .join()
            .map_err(|_| "Recorder worker thread panicked".to_string())?
            .ok_or_else(|| "No se pudo iniciar la grabación".to_string())?;
        self.rx = Some(rx);
        result
    }
}

impl Drop for MasterRecorder {
    fn drop(&mut self) {
        if self.worker.is_some() {
            let _ = self.stop();
        }
    }
}

fn write_wav_header(
    writer: &mut BufWriter<File>,
    sample_rate: u32,
    data_bytes: u32,
) -> std::io::Result<()> {
    let byte_rate = sample_rate * 4;
    writer.write_all(b"RIFF")?;
    writer.write_all(&(36u32.saturating_add(data_bytes)).to_le_bytes())?;
    writer.write_all(b"WAVE")?;
    writer.write_all(b"fmt ")?;
    writer.write_all(&16u32.to_le_bytes())?;
    writer.write_all(&1u16.to_le_bytes())?; // PCM
    writer.write_all(&2u16.to_le_bytes())?; // Stereo
    writer.write_all(&sample_rate.to_le_bytes())?;
    writer.write_all(&byte_rate.to_le_bytes())?;
    writer.write_all(&4u16.to_le_bytes())?; // Block align
    writer.write_all(&16u16.to_le_bytes())?; // Bits per sample
    writer.write_all(b"data")?;
    writer.write_all(&data_bytes.to_le_bytes())?;
    Ok(())
}

fn finalize_wav_file(
    writer: &mut BufWriter<File>,
    sample_rate: u32,
    data_bytes: u64,
) -> std::io::Result<()> {
    if data_bytes > MAX_DATA_BYTES || data_bytes % 4 != 0 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "Invalid stereo WAV length"));
    }
    writer.flush()?;
    writer.seek(SeekFrom::Start(0))?;
    write_wav_header(writer, sample_rate, data_bytes as u32)?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;

    #[test]
    fn stereo_queue_never_accepts_half_a_frame() {
        let (mut tap, mut rec) = MasterRecorder::new_pair(48_000);
        rec.active.store(true, Ordering::Release);
        for _ in 0..=REC_RING_CAPACITY {
            tap.push_stereo(1.0, -1.0);
        }
        assert_eq!(rec.dropped.load(Ordering::Relaxed), 2);
        let rx = rec.rx.as_mut().expect("consumer");
        assert_eq!(rx.slots(), REC_RING_CAPACITY);
        assert_eq!(rx.pop().ok(), Some([255, 127, 1, 128]));
    }

    #[test]
    fn test_wav_recorder_writes_valid_riff_header_and_samples() {
        let nonce = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).expect("clock").as_nanos();
        let path1 = std::env::temp_dir().join(format!("rustdj_rec_{nonce}_1.wav"));
        let path2 = std::env::temp_dir().join(format!("rustdj_rec_{nonce}_2.wav"));
        let fs = 48_000u32;

        let (mut tap, mut rec) = MasterRecorder::new_pair(fs);
        // Opening a directory as a file fails. A retry must still work.
        assert!(rec.start(std::env::temp_dir()).is_err());
        assert!(rec.start(path1.clone()).is_ok());
        assert!(rec.is_recording());

        for i in 0..1024 {
            let s = (2.0 * PI * 440.0 * i as f32 / fs as f32).sin() * 0.5;
            tap.push_stereo(s, s);
        }
        let summary1 = rec.stop().expect("stop recording 1");
        assert_eq!(summary1.dropped_samples, 0);

        let bytes = std::fs::read(&path1).expect("read wav 1");
        assert_eq!(&bytes[0..4], b"RIFF");
        assert_eq!(&bytes[8..12], b"WAVE");
        assert_eq!(&bytes[36..40], b"data");
        assert_eq!(bytes.len(), 44 + 1024 * 4);
        let data_sz = u32::from_le_bytes([bytes[40], bytes[41], bytes[42], bytes[43]]);
        assert_eq!(data_sz, 1024 * 4);

        assert!(rec.start(path1.clone()).is_err());
        assert_eq!(std::fs::read(&path1).expect("original preserved"), bytes);
        assert_eq!(bytes.len() % 4, 0);

        // Verify recorder can be reused cleanly for a second take.
        assert!(rec.start(path2.clone()).is_ok());
        for _ in 0..256 {
            tap.push_stereo(0.25, -0.25);
        }
        let summary2 = rec.stop().expect("stop recording 2");
        assert_eq!(summary2.dropped_samples, 0);
        let bytes2 = std::fs::read(&path2).expect("read wav 2");
        assert_eq!(bytes2.len(), 44 + 256 * 4);

        let _ = std::fs::remove_file(&path1);
        let _ = std::fs::remove_file(&path2);
    }
}
