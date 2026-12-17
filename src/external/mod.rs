use std::net::UdpSocket;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rtrb::{Consumer, RingBuffer};

use crate::audio::sampler::NUM_SAMPLER_PADS;

const EXT_QUEUE_CAPACITY: usize = 256;

/// Commands received from an external OSC or UDP controller (TouchOSC, Stream Deck, scripts).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ExternalCommand {
    PlayA,
    CueA,
    PlayB,
    CueB,
    Crossfader(f32),
    GainA(f32),
    GainB(f32),
    FilterA(f32),
    FilterB(f32),
    VocalA(f32),
    InstA(f32),
    VocalB(f32),
    InstB(f32),
    SamplerPad(usize),
    SamplerStopAll,
}

fn read_osc_padded_str(bytes: &[u8], offset: usize) -> Option<(&str, usize)> {
    let slice = bytes.get(offset..)?;
    let nul_pos = slice.iter().position(|&b| b == 0)?;
    let s = std::str::from_utf8(&slice[..nul_pos]).ok()?;
    let padded_len = ((nul_pos + 1) + 3) & !3;
    let next = offset.checked_add(padded_len)?;
    if next > bytes.len() {
        return None;
    }
    Some((s, next))
}

/// Parses an OSC 1.0 message address and its optional first `f` or `i` argument.
pub fn parse_osc_packet(bytes: &[u8]) -> Option<(String, Option<f32>)> {
    if bytes.first() != Some(&b'/') {
        return None;
    }
    let (addr, mut cursor) = read_osc_padded_str(bytes, 0)?;
    if cursor >= bytes.len() {
        return Some((addr.to_string(), None));
    }

    let (tags, next_cursor) = read_osc_padded_str(bytes, cursor)?;
    cursor = next_cursor;
    let first_tag = tags.strip_prefix(',').and_then(|t| t.chars().next());

    let arg = match first_tag {
        Some('f') => {
            let chunk = bytes.get(cursor..cursor + 4)?;
            let arr: [u8; 4] = chunk.try_into().ok()?;
            let val = f32::from_be_bytes(arr);
            val.is_finite().then_some(val)
        }
        Some('i') => {
            let chunk = bytes.get(cursor..cursor + 4)?;
            let arr: [u8; 4] = chunk.try_into().ok()?;
            Some(i32::from_be_bytes(arr) as f32)
        }
        _ => None,
    };

    Some((addr.to_string(), arg))
}

/// Parses either a binary OSC 1.0 packet or a plain-text UDP command.
pub fn parse_external_packet(bytes: &[u8]) -> Option<ExternalCommand> {
    if bytes.first() == Some(&b'/') {
        let (addr, arg) = parse_osc_packet(bytes)?;
        let trigger = arg.map(|v| v > 0.0).unwrap_or(true);
        return match addr.as_str() {
            "/deck/a/play" if trigger => Some(ExternalCommand::PlayA),
            "/deck/a/cue" if trigger => Some(ExternalCommand::CueA),
            "/deck/b/play" if trigger => Some(ExternalCommand::PlayB),
            "/deck/b/cue" if trigger => Some(ExternalCommand::CueB),
            "/mixer/crossfader" => Some(ExternalCommand::Crossfader(arg?.clamp(-1.0, 1.0))),
            "/deck/a/gain" => Some(ExternalCommand::GainA(arg?.clamp(0.0, 2.0))),
            "/deck/b/gain" => Some(ExternalCommand::GainB(arg?.clamp(0.0, 2.0))),
            "/deck/a/filter" => Some(ExternalCommand::FilterA(arg?.clamp(-1.0, 1.0))),
            "/deck/b/filter" => Some(ExternalCommand::FilterB(arg?.clamp(-1.0, 1.0))),
            "/deck/a/vocal" => Some(ExternalCommand::VocalA(arg?.clamp(0.0, 1.5))),
            "/deck/a/inst" => Some(ExternalCommand::InstA(arg?.clamp(0.0, 1.5))),
            "/deck/b/vocal" => Some(ExternalCommand::VocalB(arg?.clamp(0.0, 1.5))),
            "/deck/b/inst" => Some(ExternalCommand::InstB(arg?.clamp(0.0, 1.5))),
            "/sampler/stop" if trigger => Some(ExternalCommand::SamplerStopAll),
            _ => {
                let slot_str = addr.strip_prefix("/sampler/pad/")?;
                let pad_num = slot_str.parse::<usize>().ok()?;
                if trigger && (1..=NUM_SAMPLER_PADS).contains(&pad_num) {
                    Some(ExternalCommand::SamplerPad(pad_num - 1))
                } else {
                    None
                }
            }
        };
    }

    let text = std::str::from_utf8(bytes).ok()?.trim();
    if text.is_empty() {
        return None;
    }
    let mut parts = text.split_whitespace();
    let cmd = parts.next()?.to_ascii_lowercase();
    let arg_str = parts.next();

    match cmd.as_str() {
        "play_a" => Some(ExternalCommand::PlayA),
        "cue_a" => Some(ExternalCommand::CueA),
        "play_b" => Some(ExternalCommand::PlayB),
        "cue_b" => Some(ExternalCommand::CueB),
        "stop_pads" => Some(ExternalCommand::SamplerStopAll),
        "crossfader" => {
            let v: f32 = arg_str?.parse().ok()?;
            v.is_finite().then_some(ExternalCommand::Crossfader(v.clamp(-1.0, 1.0)))
        }
        "gain_a" => {
            let v: f32 = arg_str?.parse().ok()?;
            v.is_finite().then_some(ExternalCommand::GainA(v.clamp(0.0, 2.0)))
        }
        "gain_b" => {
            let v: f32 = arg_str?.parse().ok()?;
            v.is_finite().then_some(ExternalCommand::GainB(v.clamp(0.0, 2.0)))
        }
        "filter_a" => {
            let v: f32 = arg_str?.parse().ok()?;
            v.is_finite().then_some(ExternalCommand::FilterA(v.clamp(-1.0, 1.0)))
        }
        "filter_b" => {
            let v: f32 = arg_str?.parse().ok()?;
            v.is_finite().then_some(ExternalCommand::FilterB(v.clamp(-1.0, 1.0)))
        }
        "vocal_a" => {
            let v: f32 = arg_str?.parse().ok()?;
            v.is_finite().then_some(ExternalCommand::VocalA(v.clamp(0.0, 1.5)))
        }
        "inst_a" => {
            let v: f32 = arg_str?.parse().ok()?;
            v.is_finite().then_some(ExternalCommand::InstA(v.clamp(0.0, 1.5)))
        }
        "vocal_b" => {
            let v: f32 = arg_str?.parse().ok()?;
            v.is_finite().then_some(ExternalCommand::VocalB(v.clamp(0.0, 1.5)))
        }
        "inst_b" => {
            let v: f32 = arg_str?.parse().ok()?;
            v.is_finite().then_some(ExternalCommand::InstB(v.clamp(0.0, 1.5)))
        }
        "pad" => {
            let n: usize = arg_str?.parse().ok()?;
            if (1..=NUM_SAMPLER_PADS).contains(&n) {
                Some(ExternalCommand::SamplerPad(n - 1))
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Lock-free UDP / OSC 1.0 listener for external controllers (TouchOSC, Stream Deck, scripts).
pub struct ExternalControlServer {
    port: u16,
    running: Arc<AtomicBool>,
    rx: Option<Consumer<ExternalCommand>>,
    handle: Option<JoinHandle<()>>,
    pub last_message: Option<String>,
    pub last_error: Option<String>,
}

impl ExternalControlServer {
    pub fn new(port: u16) -> Self {
        Self {
            port,
            running: Arc::new(AtomicBool::new(false)),
            rx: None,
            handle: None,
            last_message: None,
            last_error: None,
        }
    }

    pub fn start(&mut self, port: u16) {
        self.stop();
        self.port = port;
        self.last_error = None;

        let addr = format!("0.0.0.0:{port}");
        let socket = match UdpSocket::bind(&addr) {
            Ok(sock) => sock,
            Err(err) => {
                self.last_error = Some(format!("Cannot bind UDP {addr}: {err}"));
                return;
            }
        };
        if let Err(err) = socket.set_read_timeout(Some(Duration::from_millis(100))) {
            self.last_error = Some(format!("Failed to set UDP timeout: {err}"));
            return;
        }

        let (mut tx, rx) = RingBuffer::<ExternalCommand>::new(EXT_QUEUE_CAPACITY);
        let running = Arc::new(AtomicBool::new(true));
        let thread_flag = Arc::clone(&running);

        let spawned = thread::Builder::new()
            .name("rustdj-external-udp".to_string())
            .spawn(move || {
                let mut buf = [0u8; 1024];
                while thread_flag.load(Ordering::Relaxed) {
                    match socket.recv_from(&mut buf) {
                        Ok((len, _peer)) => {
                            if let Some(cmd) = parse_external_packet(&buf[..len]) {
                                let _ = tx.push(cmd);
                            }
                        }
                        Err(err)
                            if err.kind() == std::io::ErrorKind::WouldBlock
                                || err.kind() == std::io::ErrorKind::TimedOut => {}
                        Err(_) => break,
                    }
                }
            });

        match spawned {
            Ok(handle) => {
                self.running = running;
                self.rx = Some(rx);
                self.handle = Some(handle);
            }
            Err(err) => {
                self.last_error = Some(format!("Failed to start listener thread: {err}"));
            }
        }
    }

    pub fn stop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
        self.rx = None;
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed) && self.handle.is_some()
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn poll_commands(&mut self) -> Vec<ExternalCommand> {
        let mut out = Vec::new();
        let Some(rx) = &mut self.rx else {
            return out;
        };
        while let Ok(cmd) = rx.pop() {
            self.last_message = Some(format!("{cmd:?}"));
            out.push(cmd);
        }
        out
    }
}

impl Drop for ExternalControlServer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn osc_packet(addr: &str, tag: &str, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(addr.as_bytes());
        out.push(0);
        while out.len() % 4 != 0 {
            out.push(0);
        }
        out.extend_from_slice(tag.as_bytes());
        out.push(0);
        while out.len() % 4 != 0 {
            out.push(0);
        }
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn test_parse_text_and_osc_commands() {
        assert_eq!(parse_external_packet(b"play_a"), Some(ExternalCommand::PlayA));
        assert_eq!(
            parse_external_packet(b"crossfader -0.5"),
            Some(ExternalCommand::Crossfader(-0.5))
        );
        assert_eq!(
            parse_external_packet(b"pad 3"),
            Some(ExternalCommand::SamplerPad(2))
        );
        assert_eq!(
            parse_external_packet(b"vocal_a 0.0"),
            Some(ExternalCommand::VocalA(0.0))
        );
        assert_eq!(parse_external_packet(b"pad 99"), None);

        let xf_osc = osc_packet("/mixer/crossfader", ",f", &0.25f32.to_be_bytes());
        assert_eq!(
            parse_external_packet(&xf_osc),
            Some(ExternalCommand::Crossfader(0.25))
        );

        let pad_osc = osc_packet("/sampler/pad/2", ",i", &1i32.to_be_bytes());
        assert_eq!(
            parse_external_packet(&pad_osc),
            Some(ExternalCommand::SamplerPad(1))
        );

        let play_osc = osc_packet("/deck/a/play", ",f", &1.0f32.to_be_bytes());
        assert_eq!(
            parse_external_packet(&play_osc),
            Some(ExternalCommand::PlayA)
        );
    }
}
