use std::collections::HashSet;
use std::path::PathBuf;

use crate::audio::deck::DeckId;

/// Action emitted by `AutomixEngine` for the UI/audio coordinator to execute.
#[derive(Clone, Debug, PartialEq)]
pub enum AutomixAction {
    LoadNext { deck: DeckId, path: PathBuf },
    StartPlay(DeckId),
    SetCrossfader(f32),
}

/// Snapshot of a single deck's runtime state fed into `AutomixEngine::tick`.
#[derive(Clone, Copy, Debug, Default)]
pub struct DeckSnapshot {
    pub loaded: bool,
    pub loading: bool,
    pub playing: bool,
    pub remaining_secs: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum AutomixPhase {
    Idle,
    WaitingInitialLoad(DeckId),
    Starting { from: Option<DeckId>, to: DeckId, elapsed: f32 },
    Preloading { active: DeckId, next: DeckId },
    ReadyToMix { active: DeckId, next: DeckId },
    Crossfading { from: DeckId, to: DeckId, elapsed: f32 },
}

/// Automated queue & crossfade transition engine inspired by VirtualDJ Automix.
pub struct AutomixEngine {
    pub enabled: bool,
    pub queue: Vec<PathBuf>,
    pub transition_secs: f32,
    pub skip_played: bool,
    phase: AutomixPhase,
}

impl Default for AutomixEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl AutomixEngine {
    pub fn new() -> Self {
        Self {
            enabled: false,
            queue: Vec::new(),
            transition_secs: 8.0,
            skip_played: true,
            phase: AutomixPhase::Idle,
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.phase = AutomixPhase::Idle;
        }
    }

    /// A failed replacement may leave the previous track loaded on this deck.
    /// Never use that stale track to satisfy a pending Automix request.
    pub fn load_failed(&mut self, deck: DeckId) {
        match self.phase {
            AutomixPhase::WaitingInitialLoad(target)
            | AutomixPhase::Preloading { next: target, .. }
            | AutomixPhase::ReadyToMix { next: target, .. } if target == deck => {
                self.phase = AutomixPhase::Idle;
            }
            _ => {}
        }
    }

    pub fn enqueue(&mut self, path: PathBuf) {
        self.queue.push(path);
    }

    pub fn move_song(&mut self, from: usize, to: usize) {
        if from < self.queue.len() && to < self.queue.len() && from != to {
            let song = self.queue.remove(from);
            self.queue.insert(to, song);
        }
    }

    pub fn remove(&mut self, idx: usize) {
        if idx < self.queue.len() {
            self.queue.remove(idx);
        }
    }

    pub fn clear(&mut self) {
        self.queue.clear();
        self.phase = AutomixPhase::Idle;
    }

    fn pop_next_track(&mut self, played: &HashSet<PathBuf>) -> Option<PathBuf> {
        let skip = self.skip_played;
        let count = self.queue.iter().take_while(|p| skip && played.contains(*p)).count();
        let end = (count + 1).min(self.queue.len());
        let mut candidates = self.queue.drain(..end);
        candidates.nth(count)
    }

    fn snap(deck: DeckId, a: DeckSnapshot, b: DeckSnapshot) -> DeckSnapshot {
        match deck {
            DeckId::A => a,
            DeckId::B => b,
        }
    }

    fn xf_for_deck(deck: DeckId) -> f32 {
        match deck {
            DeckId::A => -1.0,
            DeckId::B => 1.0,
        }
    }

    /// Advances the Automix state machine by `dt_secs` and returns commands to execute.
    pub fn tick(
        &mut self,
        dt_secs: f32,
        a: DeckSnapshot,
        b: DeckSnapshot,
        played: &HashSet<PathBuf>,
    ) -> Vec<AutomixAction> {
        let mut actions = Vec::new();
        if !self.enabled {
            return actions;
        }

        let trans = self.transition_secs.clamp(3.0, 20.0);

        match self.phase {
            AutomixPhase::Idle => {
                if !a.playing && !b.playing && !a.loading && !b.loading {
                    if let Some(path) = self.pop_next_track(played) {
                        actions.push(AutomixAction::LoadNext {
                            deck: DeckId::A,
                            path,
                        });
                        self.phase = AutomixPhase::WaitingInitialLoad(DeckId::A);
                    }
                } else if a.playing && !b.playing && !b.loading && a.remaining_secs <= (trans as f64 + 6.0) {
                    if let Some(path) = self.pop_next_track(played) {
                        actions.push(AutomixAction::LoadNext {
                            deck: DeckId::B,
                            path,
                        });
                        self.phase = AutomixPhase::Preloading {
                            active: DeckId::A,
                            next: DeckId::B,
                        };
                    }
                } else if b.playing && !a.playing && !a.loading && b.remaining_secs <= (trans as f64 + 6.0) {
                    if let Some(path) = self.pop_next_track(played) {
                        actions.push(AutomixAction::LoadNext {
                            deck: DeckId::A,
                            path,
                        });
                        self.phase = AutomixPhase::Preloading {
                            active: DeckId::B,
                            next: DeckId::A,
                        };
                    }
                }
            }
            AutomixPhase::WaitingInitialLoad(deck) => {
                let s = Self::snap(deck, a, b);
                if s.loaded && !s.loading {
                    actions.push(AutomixAction::SetCrossfader(Self::xf_for_deck(deck)));
                    actions.push(AutomixAction::StartPlay(deck));
                    self.phase = AutomixPhase::Starting { from: None, to: deck, elapsed: 0.0 };
                }
            }
            AutomixPhase::Starting { from, to, elapsed } => {
                if Self::snap(to, a, b).playing {
                    self.phase = match from {
                        Some(from) => AutomixPhase::Crossfading { from, to, elapsed: 0.0 },
                        None => AutomixPhase::Idle,
                    };
                    return self.tick(dt_secs, a, b, played);
                }
                let elapsed = elapsed + dt_secs.max(0.0);
                if elapsed >= 3.0 {
                    // Keep the outgoing deck audible if the new deck never starts.
                    self.set_enabled(false);
                } else {
                    self.phase = AutomixPhase::Starting { from, to, elapsed };
                }
            }
            AutomixPhase::Preloading { active, next } => {
                let ns = Self::snap(next, a, b);
                if ns.loaded && !ns.loading {
                    self.phase = AutomixPhase::ReadyToMix { active, next };
                } else if !Self::snap(active, a, b).playing && !ns.loading && !ns.loaded {
                    self.phase = AutomixPhase::Idle;
                }
            }
            AutomixPhase::ReadyToMix { active, next } => {
                let act = Self::snap(active, a, b);
                if act.remaining_secs <= trans as f64 || !act.playing {
                    actions.push(AutomixAction::StartPlay(next));
                    self.phase = AutomixPhase::Starting {
                        from: Some(active),
                        to: next,
                        elapsed: 0.0,
                    };
                }
            }
            AutomixPhase::Crossfading { from, to, elapsed } => {
                if !Self::snap(to, a, b).playing {
                    actions.push(AutomixAction::SetCrossfader(Self::xf_for_deck(from)));
                    self.set_enabled(false);
                    return actions;
                }
                let next_elapsed = elapsed + dt_secs.max(0.0);
                let t = (next_elapsed / trans).clamp(0.0, 1.0);
                let start_x = Self::xf_for_deck(from);
                let end_x = Self::xf_for_deck(to);
                actions.push(AutomixAction::SetCrossfader(start_x + (end_x - start_x) * t));
                if next_elapsed >= trans {
                    self.phase = AutomixPhase::Idle;
                } else {
                    self.phase = AutomixPhase::Crossfading {
                        from,
                        to,
                        elapsed: next_elapsed,
                    };
                }
            }
        }

        actions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_moves_preserve_order_and_ignore_invalid_rows() {
        let mut am = AutomixEngine::new();
        for name in ["a", "b", "c"] { am.enqueue(name.into()); }
        am.move_song(2, 0);
        am.move_song(0, 99);
        assert_eq!(am.queue, ["c", "a", "b"].map(PathBuf::from).to_vec());
        let played = HashSet::from([PathBuf::from("c"), PathBuf::from("a")]);
        assert_eq!(am.pop_next_track(&played), Some(PathBuf::from("b")));
        assert!(am.queue.is_empty());
    }

    #[test]
    fn no_crossfade_when_start_is_not_confirmed() {
        let mut am = AutomixEngine::new();
        am.set_enabled(true);
        am.phase = AutomixPhase::Starting { from: Some(DeckId::A), to: DeckId::B, elapsed: 0.0 };
        let idle = DeckSnapshot::default();
        assert!(am.tick(3.1, idle, idle, &HashSet::new()).is_empty());
        assert!(!am.enabled);
    }

    #[test]
    fn failed_load_skips_stale_deck_and_tries_next_song() {
        let mut am = AutomixEngine::new();
        am.set_enabled(true);
        let stale = DeckSnapshot { loaded: true, ..Default::default() };
        let empty = DeckSnapshot::default();
        for (active, target) in [(stale, DeckId::A), (DeckSnapshot {
            playing: true, remaining_secs: 4.0, ..stale
        }, DeckId::B)] {
            am.phase = AutomixPhase::Idle;
            am.queue = vec!["missing".into(), "valid".into()];
            let played = HashSet::new();
            let _ = am.tick(0.1, active, empty, &played);
            am.load_failed(target);
            assert_eq!(am.tick(0.1, active, stale, &played),
                vec![AutomixAction::LoadNext { deck: target, path: "valid".into() }]);
        }
    }

    #[test]
    fn test_automix_queue_preload_and_crossfade() {
        let mut am = AutomixEngine::new();
        am.transition_secs = 6.0;
        am.set_enabled(true);

        let played_song = PathBuf::from("/music/already_played.mp3");
        let song1 = PathBuf::from("/music/song1.mp3");
        let song2 = PathBuf::from("/music/song2.mp3");
        am.enqueue(played_song.clone());
        am.enqueue(song1.clone());
        am.enqueue(song2.clone());

        let mut played = HashSet::new();
        played.insert(played_song);

        let empty = DeckSnapshot::default();
        // Skips played_song and loads song1 onto Deck A.
        let acts = am.tick(0.1, empty, empty, &played);
        assert_eq!(
            acts,
            vec![AutomixAction::LoadNext {
                deck: DeckId::A,
                path: song1
            }]
        );

        let a_loaded = DeckSnapshot {
            loaded: true,
            loading: false,
            playing: false,
            remaining_secs: 180.0,
        };
        let acts = am.tick(0.1, a_loaded, empty, &played);
        assert_eq!(
            acts,
            vec![
                AutomixAction::SetCrossfader(-1.0),
                AutomixAction::StartPlay(DeckId::A)
            ]
        );

        // Near end of song1 (<= 6 + 6 = 12 s) -> preload song2 on Deck B.
        let a_near_end = DeckSnapshot {
            loaded: true,
            loading: false,
            playing: true,
            remaining_secs: 10.0,
        };
        let acts = am.tick(0.1, a_near_end, empty, &played);
        assert_eq!(
            acts,
            vec![AutomixAction::LoadNext {
                deck: DeckId::B,
                path: song2
            }]
        );

        let b_loaded = DeckSnapshot {
            loaded: true,
            loading: false,
            playing: false,
            remaining_secs: 200.0,
        };
        assert!(am.tick(0.1, a_near_end, b_loaded, &played).is_empty());

        // Cross into transition window (<= 6 s) -> starts Deck B.
        let a_trans = DeckSnapshot {
            loaded: true,
            loading: false,
            playing: true,
            remaining_secs: 5.5,
        };
        assert_eq!(
            am.tick(0.1, a_trans, b_loaded, &played),
            vec![AutomixAction::StartPlay(DeckId::B)]
        );

        // No movement until the audio callback actually starts the new deck.
        assert!(am.tick(0.1, a_trans, b_loaded, &played).is_empty());
        let b_loaded = DeckSnapshot { playing: true, ..b_loaded };
        // Advance half way (3 s of 6 s) -> crossfader ~ 0.0.
        let acts = am.tick(3.0, a_trans, b_loaded, &played);
        assert_eq!(acts, vec![AutomixAction::SetCrossfader(0.0)]);

        // Advance to end (6 s of 6 s) -> crossfader 1.0.
        let acts = am.tick(3.0, a_trans, b_loaded, &played);
        assert_eq!(acts, vec![AutomixAction::SetCrossfader(1.0)]);
    }
}
