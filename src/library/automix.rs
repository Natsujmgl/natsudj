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
        while !self.queue.is_empty() {
            let candidate = self.queue.remove(0);
            if self.skip_played && played.contains(&candidate) {
                continue;
            }
            return Some(candidate);
        }
        None
    }

    fn snap(deck: DeckId, a: DeckSnapshot, b: DeckSnapshot) -> DeckSnapshot {
        match deck {
            DeckId::A => a,
            DeckId::B => b,
        }
    }

    fn other(deck: DeckId) -> DeckId {
        match deck {
            DeckId::A => DeckId::B,
            DeckId::B => DeckId::A,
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
                } else if a.playing && !b.playing && a.remaining_secs <= (trans as f64 + 6.0) {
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
                } else if b.playing && !a.playing && b.remaining_secs <= (trans as f64 + 6.0) {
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
                    self.phase = AutomixPhase::Idle;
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
                    self.phase = AutomixPhase::Crossfading {
                        from: active,
                        to: next,
                        elapsed: 0.0,
                    };
                }
            }
            AutomixPhase::Crossfading { from, to, elapsed } => {
                let next_elapsed = elapsed + dt_secs.max(0.0);
                let t = (next_elapsed / trans).clamp(0.0, 1.0);
                let start_x = Self::xf_for_deck(from);
                let end_x = Self::xf_for_deck(to);
                actions.push(AutomixAction::SetCrossfader(start_x + (end_x - start_x) * t));
                if next_elapsed >= trans {
                    let _ = Self::other(to);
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

        // Advance half way (3 s of 6 s) -> crossfader ~ 0.0.
        let acts = am.tick(3.0, a_trans, b_loaded, &played);
        assert_eq!(acts, vec![AutomixAction::SetCrossfader(0.0)]);

        // Advance to end (6 s of 6 s) -> crossfader 1.0.
        let acts = am.tick(3.0, a_trans, b_loaded, &played);
        assert_eq!(acts, vec![AutomixAction::SetCrossfader(1.0)]);
    }
}
