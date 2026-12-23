use midir::{Ignore, MidiInput, MidiInputConnection};
use rtrb::{Consumer, RingBuffer};

use crate::audio::sampler::NUM_SAMPLER_PADS;
use crate::library::db::SavedMidiBinding;

const MIDI_QUEUE_CAPACITY: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MidiAction {
    PlayA,
    CueA,
    PlayB,
    CueB,
    Crossfader,
    GainA,
    GainB,
    FilterA,
    FilterB,
    VocalA,
    InstA,
    VocalB,
    InstB,
    SamplerPad(usize),
}

impl MidiAction {
    pub fn all_learnable() -> Vec<(MidiAction, &'static str)> {
        let mut list = vec![
            (Self::PlayA, "Deck A: Play/Pause"),
            (Self::CueA, "Deck A: Cue"),
            (Self::PlayB, "Deck B: Play/Pause"),
            (Self::CueB, "Deck B: Cue"),
            (Self::Crossfader, "Mixer: Crossfader"),
            (Self::GainA, "Deck A: Gain"),
            (Self::GainB, "Deck B: Gain"),
            (Self::FilterA, "Deck A: Filter"),
            (Self::FilterB, "Deck B: Filter"),
            (Self::VocalA, "Deck A: Vocal"),
            (Self::InstA, "Deck A: Instrumental"),
            (Self::VocalB, "Deck B: Vocal"),
            (Self::InstB, "Deck B: Instrumental"),
        ];
        for i in 0..NUM_SAMPLER_PADS {
            let label = match i {
                0 => "Sampler Pad 1",
                1 => "Sampler Pad 2",
                2 => "Sampler Pad 3",
                3 => "Sampler Pad 4",
                4 => "Sampler Pad 5",
                5 => "Sampler Pad 6",
                6 => "Sampler Pad 7",
                _ => "Sampler Pad 8",
            };
            list.push((Self::SamplerPad(i), label));
        }
        list
    }

    pub fn to_key(self) -> String {
        match self {
            Self::PlayA => "PlayA".to_string(),
            Self::CueA => "CueA".to_string(),
            Self::PlayB => "PlayB".to_string(),
            Self::CueB => "CueB".to_string(),
            Self::Crossfader => "Crossfader".to_string(),
            Self::GainA => "GainA".to_string(),
            Self::GainB => "GainB".to_string(),
            Self::FilterA => "FilterA".to_string(),
            Self::FilterB => "FilterB".to_string(),
            Self::VocalA => "VocalA".to_string(),
            Self::InstA => "InstA".to_string(),
            Self::VocalB => "VocalB".to_string(),
            Self::InstB => "InstB".to_string(),
            Self::SamplerPad(slot) => format!("SamplerPad_{slot}"),
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        match s {
            "PlayA" => Some(Self::PlayA),
            "CueA" => Some(Self::CueA),
            "PlayB" => Some(Self::PlayB),
            "CueB" => Some(Self::CueB),
            "Crossfader" => Some(Self::Crossfader),
            "GainA" => Some(Self::GainA),
            "GainB" => Some(Self::GainB),
            "FilterA" => Some(Self::FilterA),
            "FilterB" => Some(Self::FilterB),
            "VocalA" => Some(Self::VocalA),
            "InstA" => Some(Self::InstA),
            "VocalB" => Some(Self::VocalB),
            "InstB" => Some(Self::InstB),
            _ => s
                .strip_prefix("SamplerPad_")
                .and_then(|n| n.parse::<usize>().ok())
                .filter(|&slot| slot < NUM_SAMPLER_PADS)
                .map(Self::SamplerPad),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiBinding {
    pub channel: u8,
    pub is_cc: bool,
    pub number: u8,
    pub action: MidiAction,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RawMidiEvent {
    pub channel: u8,
    pub is_cc: bool,
    pub number: u8,
    pub value: u8,
}

/// Parses standard 3-byte MIDI Note On (`0x90..=0x9F`, vel > 0) and CC (`0xB0..=0xBF`) messages.
pub fn parse_midi_bytes(msg: &[u8]) -> Option<RawMidiEvent> {
    if msg.len() < 3 {
        return None;
    }
    let status = msg[0];
    let kind = status & 0xF0;
    let channel = status & 0x0F;
    let number = msg[1] & 0x7F;
    let value = msg[2] & 0x7F;

    match kind {
        0x90 if value > 0 => Some(RawMidiEvent {
            channel,
            is_cc: false,
            number,
            value,
        }),
        0xB0 => Some(RawMidiEvent {
            channel,
            is_cc: true,
            number,
            value,
        }),
        _ => None,
    }
}

/// Lock-free USB MIDI controller manager with 1-click MIDI Learn.
pub struct MidiManager {
    pub available_ports: Vec<String>,
    pub connected_port: Option<String>,
    conn: Option<MidiInputConnection<()>>,
    rx: Option<Consumer<RawMidiEvent>>,
    pub bindings: Vec<MidiBinding>,
    pub learning: Option<MidiAction>,
    pub last_event: Option<RawMidiEvent>,
    pub last_error: Option<String>,
}

impl MidiManager {
    pub fn new(saved: &[SavedMidiBinding]) -> Self {
        let bindings = saved
            .iter()
            .filter_map(|s| {
                MidiAction::from_key(&s.action).map(|action| MidiBinding {
                    channel: s.channel,
                    is_cc: s.is_cc,
                    number: s.number,
                    action,
                })
            })
            .collect();

        let mut mgr = Self {
            available_ports: Vec::new(),
            connected_port: None,
            conn: None,
            rx: None,
            bindings,
            learning: None,
            last_event: None,
            last_error: None,
        };
        mgr.refresh_ports();
        mgr
    }

    pub fn refresh_ports(&mut self) {
        self.available_ports.clear();
        self.last_error = None;
        let Ok(mut midi_in) = MidiInput::new("RustDJ-Scanner") else {
            self.last_error = Some("MIDI input subsystem unavailable".to_string());
            return;
        };
        midi_in.ignore(Ignore::None);
        for port in midi_in.ports() {
            let name = midi_in
                .port_name(&port)
                .unwrap_or_else(|_| "Unknown MIDI Port".to_string());
            self.available_ports.push(name);
        }
    }

    pub fn connect(&mut self, port_idx: usize) {
        self.disconnect();
        self.last_error = None;

        let mut midi_in = match MidiInput::new("RustDJ-Input") {
            Ok(m) => m,
            Err(err) => {
                self.last_error = Some(format!("Failed to initialize MIDI input: {err}"));
                return;
            }
        };
        midi_in.ignore(Ignore::None);

        let ports = midi_in.ports();
        let Some(port) = ports.get(port_idx) else {
            self.last_error = Some("Selected MIDI port is no longer available".to_string());
            return;
        };

        let port_name = midi_in
            .port_name(port)
            .unwrap_or_else(|_| format!("MIDI Port {port_idx}"));

        let (mut tx, rx) = RingBuffer::<RawMidiEvent>::new(MIDI_QUEUE_CAPACITY);
        let conn = midi_in.connect(
            port,
            "rustdj-midi-in",
            move |_timestamp, bytes, _| {
                if let Some(ev) = parse_midi_bytes(bytes) {
                    let _ = tx.push(ev);
                }
            },
            (),
        );

        match conn {
            Ok(c) => {
                self.conn = Some(c);
                self.rx = Some(rx);
                self.connected_port = Some(port_name);
            }
            Err(err) => {
                self.last_error = Some(format!("MIDI connection failed: {err}"));
            }
        }
    }

    pub fn disconnect(&mut self) {
        self.conn = None;
        self.rx = None;
        self.connected_port = None;
    }

    /// Drains incoming MIDI events, completes any active MIDI Learn, and returns `(actions, bindings_changed)`.
    pub fn poll_events(&mut self) -> (Vec<(MidiAction, u8)>, bool) {
        let mut out = Vec::new();
        let mut bindings_changed = false;

        let Some(rx) = &mut self.rx else {
            return (out, false);
        };

        while let Ok(ev) = rx.pop() {
            self.last_event = Some(ev);

            if let Some(target_action) = self.learning.take() {
                self.bindings.retain(|b| b.action != target_action);
                self.bindings.push(MidiBinding {
                    channel: ev.channel,
                    is_cc: ev.is_cc,
                    number: ev.number,
                    action: target_action,
                });
                bindings_changed = true;
                continue;
            }

            for b in &self.bindings {
                if b.channel == ev.channel && b.is_cc == ev.is_cc && b.number == ev.number {
                    out.push((b.action, ev.value));
                }
            }
        }

        (out, bindings_changed)
    }

    pub fn clear_binding(&mut self, action: MidiAction) -> bool {
        let before = self.bindings.len();
        self.bindings.retain(|b| b.action != action);
        if self.learning == Some(action) {
            self.learning = None;
        }
        self.bindings.len() != before
    }

    pub fn binding_for(&self, action: MidiAction) -> Option<&MidiBinding> {
        self.bindings.iter().find(|b| b.action == action)
    }

    pub fn to_saved_bindings(&self) -> Vec<SavedMidiBinding> {
        self.bindings
            .iter()
            .map(|b| SavedMidiBinding {
                action: b.action.to_key(),
                channel: b.channel,
                is_cc: b.is_cc,
                number: b.number,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_midi_parse_and_learn_dispatch() {
        let note_on = parse_midi_bytes(&[0x91, 36, 127]).expect("valid Note On");
        assert_eq!(note_on.channel, 1);
        assert!(!note_on.is_cc);
        assert_eq!(note_on.number, 36);
        assert_eq!(note_on.value, 127);

        assert!(parse_midi_bytes(&[0x91, 36, 0]).is_none());

        let cc = parse_midi_bytes(&[0xB0, 8, 64]).expect("valid CC");
        assert_eq!(cc.channel, 0);
        assert!(cc.is_cc);
        assert_eq!(cc.number, 8);
        assert_eq!(cc.value, 64);

        let (mut tx, rx) = RingBuffer::<RawMidiEvent>::new(16);
        let mut mgr = MidiManager {
            available_ports: Vec::new(),
            connected_port: Some("Mock".to_string()),
            conn: None,
            rx: Some(rx),
            bindings: Vec::new(),
            learning: Some(MidiAction::Crossfader),
            last_event: None,
            last_error: None,
        };

        assert!(tx.push(cc).is_ok());
        let (actions, changed) = mgr.poll_events();
        assert!(changed);
        assert!(actions.is_empty());
        assert!(mgr.learning.is_none());

        assert!(tx
            .push(RawMidiEvent {
                channel: 0,
                is_cc: true,
                number: 8,
                value: 100
            })
            .is_ok());
        let (actions, changed) = mgr.poll_events();
        assert!(!changed);
        assert_eq!(actions, vec![(MidiAction::Crossfader, 100)]);
    }
}
