use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtrb::{Consumer, Producer, RingBuffer};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{Decoder, DecoderOptions};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// ~10 seconds of stereo `i16` PCM per chunk (~1.7 MB at 44.1 kHz).
pub const STREAM_CHUNK_FRAMES: usize = 44_100 * 10;
const CHUNK_QUEUE_CAP: usize = 4;
/// Current, lookahead and one snapshot of the decoder queue.
pub const MAX_RETIRED_CHUNKS: usize = 2 + CHUNK_QUEUE_CAP;
const SEEK_QUEUE_CAP: usize = 8;

/// Decoded interleaved stereo chunk delivered by the streaming decoder thread.
pub struct StreamChunk {
    generation: u64,
    pub start_frame: usize,
    pub samples: Arc<[i16]>,
    pub frames: usize,
}

/// Lightweight metadata for a streamed long track (`> 15 min`).
#[derive(Clone, Debug)]
pub struct StreamMetadata {
    pub sample_rate: u32,
    pub total_frames: usize,
    pub duration_secs: f64,
    pub title: String,
    pub path: PathBuf,
}

/// Bounded-RAM streaming audio source (~7 MB max buffered) for long mixes and sets.
pub struct StreamingTrack {
    meta: StreamMetadata,
    chunk_rx: Consumer<StreamChunk>,
    seek_tx: Producer<(u64, usize)>,
    generation: u64,
    pending_seek: Option<usize>,
    last_position: usize,
    stop_flag: Arc<AtomicBool>,
    current: Option<StreamChunk>,
    next: Option<StreamChunk>,
    handle: Option<JoinHandle<()>>,
}

struct OpenedDecoder {
    format: Box<dyn FormatReader>,
    track_id: u32,
    decoder: Box<dyn Decoder>,
    sample_rate: u32,
    total_frames: usize,
}

fn open_decoder(path: &Path) -> Result<OpenedDecoder, String> {
    let file = File::open(path).map_err(|e| format!("Failed to open stream file: {e}"))?;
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
        .map_err(|e| format!("Unsupported stream format: {e}"))?;

    let format = probed.format;
    let (track_id, codec_params) = {
        let track = format
            .default_track()
            .ok_or_else(|| "No audio track found in stream".to_string())?;
        (track.id, track.codec_params.clone())
    };

    let sample_rate = codec_params
        .sample_rate
        .ok_or_else(|| "Stream has unknown sample rate".to_string())?;
    if sample_rate == 0 {
        return Err("Stream has invalid 0 Hz sample rate".to_string());
    }

    // Fallback to 1 hour placeholder if container header lacks frame count.
    let total_frames = codec_params
        .n_frames
        .map(|n| n as usize)
        .unwrap_or((sample_rate as usize) * 3600);

    let decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|e| format!("Failed to create stream decoder: {e}"))?;

    Ok(OpenedDecoder {
        format,
        track_id,
        decoder,
        sample_rate,
        total_frames,
    })
}

fn decode_next_packet_to_pcm(
    opened: &mut OpenedDecoder,
    sample_buf: &mut Option<SampleBuffer<i16>>,
    pcm: &mut Vec<i16>,
) -> PacketResult {
    loop {
        let packet = match opened.format.next_packet() {
            Ok(p) => p,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                return PacketResult::Eof;
            }
            Err(SymphoniaError::ResetRequired) => {
                opened.decoder.reset();
                continue;
            }
            Err(_) => return PacketResult::Eof,
        };

        if packet.track_id() != opened.track_id {
            continue;
        }

        let decoded = match opened.decoder.decode(&packet) {
            Ok(d) => d,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                return PacketResult::Eof;
            }
            Err(SymphoniaError::ResetRequired) => {
                opened.decoder.reset();
                continue;
            }
            Err(_) => return PacketResult::Eof,
        };

        let spec = *decoded.spec();
        let channels = spec.channels.count();
        let frames = decoded.frames();
        if channels == 0 || frames == 0 {
            continue;
        }

        let sbuf = sample_buf
            .get_or_insert_with(|| SampleBuffer::<i16>::new(decoded.capacity() as u64, spec));
        if sbuf.capacity() < decoded.capacity().saturating_mul(channels) {
            *sbuf = SampleBuffer::<i16>::new(decoded.capacity() as u64, spec);
        }
        sbuf.copy_interleaved_ref(decoded);

        let raw = sbuf.samples();
        pcm.reserve(frames * 2);
        if channels == 1 {
            for &s in raw.iter().take(frames) {
                pcm.push(s);
                pcm.push(s);
            }
        } else {
            for chunk in raw.chunks_exact(channels).take(frames) {
                pcm.push(chunk[0]);
                pcm.push(chunk[1]);
            }
        }
        return PacketResult::Frames(frames);
    }
}

enum PacketResult {
    Frames(usize),
    Eof,
}

fn push_chunk_wait(
    chunk_tx: &mut Producer<StreamChunk>,
    stop_flag: &AtomicBool,
    seek_rx: &Consumer<(u64, usize)>,
    chunk: StreamChunk,
) -> bool {
    let mut pending = Some(chunk);
    while let Some(c) = pending.take() {
        if stop_flag.load(Ordering::Relaxed) || !seek_rx.is_empty() {
            return false;
        }
        match chunk_tx.push(c) {
            Ok(()) => return true,
            Err(rtrb::PushError::Full(returned)) => {
                pending = Some(returned);
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
    true
}

impl StreamingTrack {
    /// Opens an audio file for bounded-RAM streaming playback.
    pub fn open(path: &Path) -> Result<(Box<Self>, StreamMetadata), String> {
        let mut opened = open_decoder(path)?;
        let title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Untitled")
            .to_string();

        let meta = StreamMetadata {
            sample_rate: opened.sample_rate,
            total_frames: opened.total_frames,
            duration_secs: opened.total_frames as f64 / opened.sample_rate as f64,
            title,
            path: path.to_path_buf(),
        };

        let (mut chunk_tx, chunk_rx) = RingBuffer::<StreamChunk>::new(CHUNK_QUEUE_CAP);
        let (seek_tx, mut seek_rx) = RingBuffer::<(u64, usize)>::new(SEEK_QUEUE_CAP);
        let stop_flag = Arc::new(AtomicBool::new(false));
        let thread_stop = Arc::clone(&stop_flag);
        let stream_path = path.to_path_buf();

        let handle = thread::Builder::new()
            .name("stream-decoder".to_string())
            .spawn(move || {
                let mut sample_buf: Option<SampleBuffer<i16>> = None;
                let mut pcm: Vec<i16> = Vec::with_capacity(STREAM_CHUNK_FRAMES * 2);
                let mut chunk_start_frame = 0usize;
                let mut at_eof = false;
                let mut generation = 0;

                while !thread_stop.load(Ordering::Relaxed) {
                    // Drain any queued seeks and jump to the latest requested frame.
                    let mut latest_seek = None;
                    while let Ok(target) = seek_rx.pop() {
                        latest_seek = Some(target);
                    }
                    if let Some((id, target_frame)) = latest_seek {
                        generation = id;
                        pcm.clear();
                        at_eof = false;
                        chunk_start_frame = target_frame;
                        let seek_ok = opened
                            .format
                            .seek(
                                SeekMode::Coarse,
                                SeekTo::TimeStamp {
                                    ts: target_frame as u64,
                                    track_id: opened.track_id,
                                },
                            )
                            .is_ok();
                        if seek_ok {
                            opened.decoder.reset();
                        } else if let Ok(reopened) = open_decoder(&stream_path) {
                            opened = reopened;
                            sample_buf = None;
                            let mut skipped = 0usize;
                            let mut scratch = Vec::new();
                            while skipped < target_frame && !thread_stop.load(Ordering::Relaxed) {
                                scratch.clear();
                                match decode_next_packet_to_pcm(
                                    &mut opened,
                                    &mut sample_buf,
                                    &mut scratch,
                                ) {
                                    PacketResult::Frames(f) => skipped += f,
                                    PacketResult::Eof => break,
                                }
                            }
                            chunk_start_frame = skipped;
                        }
                    }

                    if at_eof {
                        thread::sleep(Duration::from_millis(20));
                        continue;
                    }

                    let mut need_flush = false;
                    while pcm.len() / 2 < STREAM_CHUNK_FRAMES
                        && !thread_stop.load(Ordering::Relaxed)
                        && seek_rx.is_empty()
                    {
                        match decode_next_packet_to_pcm(&mut opened, &mut sample_buf, &mut pcm) {
                            PacketResult::Frames(_) => {}
                            PacketResult::Eof => {
                                at_eof = true;
                                need_flush = true;
                                break;
                            }
                        }
                    }

                    if !seek_rx.is_empty() {
                        pcm.clear();
                        continue;
                    }

                    let frames = pcm.len() / 2;
                    if frames > 0 && (frames >= STREAM_CHUNK_FRAMES || need_flush) {
                        let out_vec = std::mem::take(&mut pcm);
                        let chunk = StreamChunk {
                            generation,
                            start_frame: chunk_start_frame,
                            samples: Arc::from(out_vec),
                            frames,
                        };
                        if push_chunk_wait(&mut chunk_tx, &thread_stop, &seek_rx, chunk) {
                            chunk_start_frame += frames;
                        }
                    }
                }
            })
            .map_err(|e| format!("Failed to spawn stream decoder thread: {e}"))?;

        let stream = Box::new(Self {
            meta: meta.clone(),
            chunk_rx,
            seek_tx,
            generation: 0,
            pending_seek: None,
            last_position: 0,
            stop_flag,
            current: None,
            next: None,
            handle: Some(handle),
        });
        Ok((stream, meta))
    }

    #[inline]
    pub fn sample_rate(&self) -> u32 {
        self.meta.sample_rate
    }

    #[inline]
    pub fn total_frames(&self) -> usize {
        self.meta.total_frames
    }

    /// RT-safe buffer rotation: pulls decoded chunks and retires old ones via `drop_chunk`.
    pub fn prepare_buffers(&mut self, pos_frame: f64, drop_chunk: &mut impl FnMut(Arc<[i16]>)) {
        if let Some(target) = self.pending_seek {
            self.request_seek(target, drop_chunk);
            return;
        }
        let pos = pos_frame.max(0.0) as usize;
        // Loop wraps and play-after-EOF can rewind without an explicit seek.
        // Reuse the current PCM block whenever it still contains the target.
        if pos < self.last_position && !self.contains_frame(pos) {
            self.request_seek(pos, drop_chunk);
            return;
        }
        self.last_position = pos;
        // A decoder can publish an old chunk between flushing and seeking.
        let id = self.generation;
        let mut take_chunk = || {
            let chunk = self.chunk_rx.pop().ok()?;
            if chunk.generation == id {
                Some(chunk)
            } else {
                drop_chunk(chunk.samples);
                None
            }
        };
        if self.current.is_none() {
            self.current = take_chunk();
        }
        if self.current.is_some() && self.next.is_none() {
            self.next = take_chunk();
        }

        // Advance current -> next when playback leaves the current chunk.
        if let Some(cur) = &self.current {
            if pos >= cur.start_frame + cur.frames {
                if let Some(old) = self.current.take() {
                    drop_chunk(old.samples);
                }
                self.current = self.next.take();
                // Refill lookahead on the next frame, keeping this pass bounded.
            }
        }
    }

    #[inline]
    fn contains_frame(&self, pos: usize) -> bool {
        [&self.current, &self.next].into_iter().flatten().any(|chunk| {
            pos >= chunk.start_frame && pos - chunk.start_frame < chunk.frames
        })
    }

    /// RT-safe read across `current` and `next` chunks without blocking or dropping.
    #[inline]
    pub fn frame_stereo(&self, idx: isize) -> (f32, f32) {
        if idx < 0 {
            return (0.0, 0.0);
        }
        let u = idx as usize;
        for chunk in [&self.current, &self.next].into_iter().flatten() {
            if u >= chunk.start_frame && u < chunk.start_frame + chunk.frames {
                let rel = (u - chunk.start_frame) * 2;
                let l = chunk.samples[rel] as f32 * (1.0 / 32768.0);
                let r = chunk.samples[rel + 1] as f32 * (1.0 / 32768.0);
                return (l, r);
            }
        }
        (0.0, 0.0)
    }

    /// RT-safe non-blocking seek: flushes buffered chunks to `drop_chunk` and signals decoder.
    pub fn request_seek(&mut self, frame: usize, drop_chunk: &mut impl FnMut(Arc<[i16]>)) {
        self.last_position = frame;
        if let Some(old) = self.current.take() {
            drop_chunk(old.samples);
        }
        if let Some(old) = self.next.take() {
            drop_chunk(old.samples);
        }
        for _ in 0..CHUNK_QUEUE_CAP {
            let Ok(stale) = self.chunk_rx.pop() else { break };
            drop_chunk(stale.samples);
        }
        self.generation = self.generation.wrapping_add(1);
        self.pending_seek = self.seek_tx.push((self.generation, frame)).is_err().then_some(frame);
    }
}

impl Drop for StreamingTrack {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::PI;
    use std::io::Write;

    fn write_test_wav(path: &Path, sample_rate: u32, frames: usize) -> std::io::Result<()> {
        let mut f = File::create(path)?;
        let data_bytes = (frames * 4) as u32;
        f.write_all(b"RIFF")?;
        f.write_all(&(36 + data_bytes).to_le_bytes())?;
        f.write_all(b"WAVE")?;
        f.write_all(b"fmt ")?;
        f.write_all(&16u32.to_le_bytes())?;
        f.write_all(&1u16.to_le_bytes())?; // PCM
        f.write_all(&2u16.to_le_bytes())?; // Stereo
        f.write_all(&sample_rate.to_le_bytes())?;
        f.write_all(&(sample_rate * 4).to_le_bytes())?;
        f.write_all(&4u16.to_le_bytes())?;
        f.write_all(&16u16.to_le_bytes())?;
        f.write_all(b"data")?;
        f.write_all(&data_bytes.to_le_bytes())?;
        for i in 0..frames {
            let s = ((2.0 * PI * 440.0 * i as f32 / sample_rate as f32).sin() * 20000.0) as i16;
            f.write_all(&s.to_le_bytes())?;
            f.write_all(&s.to_le_bytes())?;
        }
        Ok(())
    }

    #[test]
    fn test_streaming_wav_playback_and_seek() {
        let path = std::env::temp_dir().join("rustdj_stream_test.wav");
        let fs = 44_100u32;
        let frames = 22_050usize;
        assert!(write_test_wav(&path, fs, frames).is_ok());

        let (mut stream, meta) = StreamingTrack::open(&path).expect("open test wav stream");
        assert_eq!(meta.sample_rate, fs);

        let mut discarded = Vec::new();
        let mut ready = false;
        for _ in 0..100 {
            stream.prepare_buffers(0.0, &mut |b| discarded.push(b));
            let (l, r) = stream.frame_stereo(125);
            if l.abs() > 0.1 || r.abs() > 0.1 {
                ready = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(ready, "stream should decode non-zero audio frames");

        stream.request_seek(8000, &mut |b| discarded.push(b));
        let mut seek_ready = false;
        for _ in 0..100 {
            stream.prepare_buffers(8000.0, &mut |b| discarded.push(b));
            let (l, r) = stream.frame_stereo(8075);
            if l.abs() > 0.1 || r.abs() > 0.1 {
                seek_ready = true;
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(seek_ready, "stream should deliver audio after seek");

        let before = stream.generation;
        stream.prepare_buffers(0.0, &mut |b| discarded.push(b));
        assert_ne!(stream.generation, before, "rewinding beyond the cached block requests fresh PCM");
        for _ in 0..100 {
            stream.prepare_buffers(0.0, &mut |b| discarded.push(b));
            if stream.contains_frame(125) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(stream.contains_frame(125));
        drop(stream);
        let _ = std::fs::remove_file(&path);
    }
}
