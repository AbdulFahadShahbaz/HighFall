//! Push to talk as a pure state machine (F11, F12). The talk chord's key
//! edges come from the low-level hook (`Monitor::start_with_keys`,
//! KeyEdge); RegisterHotKey has no key-up. Mirrors AppState
//! startListening/stopListening on the Mac:
//! - the chord always silences Freefall first;
//! - pressed while a task runs, it stops the task instead of recording;
//! - in Live the microphone is already open, so it only silences;
//! - a recording is cut at the brain's 120 s cap.

use crate::contracts::HostCommand;

/// The brain's limit for one recording (MAX_TALK_S in server/session.py).
pub const MAX_TALK_MS: u64 = 120_000;

#[derive(Debug, Clone, PartialEq)]
pub enum TalkInput {
    ChordDown,
    /// Released; `pointer` is where the user pointed (physical pixels).
    ChordUp {
        pointer: Option<(f64, f64)>,
    },
    Esc,
    /// A timer tick while recording (the cap).
    Tick,
}

#[derive(Debug, Clone)]
pub enum TalkAction {
    /// Open the microphone; chunks go to the host as AudioChunk.
    StartMic,
    /// Close the microphone. The executor must deliver the last chunk
    /// before it carries out a `Send(AudioEnd)` that follows.
    StopMic,
    Send(HostCommand),
    /// Silence spoken replies and drop what is queued.
    StopSpeech,
}

impl PartialEq for TalkAction {
    fn eq(&self, other: &Self) -> bool {
        format!("{self:?}") == format!("{other:?}")
    }
}

#[derive(Debug, Clone, Default)]
pub struct TalkController {
    since: Option<u64>,
    live: bool,
}

impl TalkController {
    pub fn new() -> Self {
        Self::default()
    }

    /// Recording now.
    pub fn listening(&self) -> bool {
        self.since.is_some()
    }

    /// Live keeps the microphone open: the chord then only silences.
    pub fn set_live(&mut self, on: bool) {
        self.live = on;
        if on {
            self.since = None;
        }
    }

    pub fn live(&self) -> bool {
        self.live
    }

    /// The microphone could not open: back to idle (nothing to end).
    pub fn mic_failed(&mut self) {
        self.since = None;
    }

    pub fn on(&mut self, i: TalkInput, busy: bool, now_ms: u64) -> Vec<TalkAction> {
        match i {
            TalkInput::ChordDown => {
                let mut out = vec![TalkAction::StopSpeech];
                if self.live || self.since.is_some() {
                    // Live, or key repeat while recording.
                    return out;
                }
                if busy {
                    out.push(TalkAction::Send(HostCommand::Stop));
                    return out;
                }
                self.since = Some(now_ms);
                out.push(TalkAction::StartMic);
                out
            }
            TalkInput::ChordUp { pointer } => match self.since.take() {
                Some(_) => vec![TalkAction::StopMic, TalkAction::Send(HostCommand::AudioEnd { pointer })],
                None => Vec::new(),
            },
            TalkInput::Esc => vec![TalkAction::StopSpeech],
            TalkInput::Tick => match self.since {
                Some(t) if now_ms.saturating_sub(t) >= MAX_TALK_MS => {
                    self.since = None;
                    vec![
                        TalkAction::StopMic,
                        TalkAction::Send(HostCommand::AudioEnd { pointer: None }),
                    ]
                }
                _ => Vec::new(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is_end(a: &TalkAction, p: Option<(f64, f64)>) -> bool {
        matches!(a, TalkAction::Send(HostCommand::AudioEnd { pointer }) if *pointer == p)
    }

    #[test]
    fn press_records_and_release_ends_with_the_pointer() {
        let mut t = TalkController::new();
        let a = t.on(TalkInput::ChordDown, false, 0);
        assert_eq!(a, vec![TalkAction::StopSpeech, TalkAction::StartMic]);
        assert!(t.listening());
        // Key repeat while held does nothing more than silence.
        assert_eq!(t.on(TalkInput::ChordDown, false, 50), vec![TalkAction::StopSpeech]);
        let a = t.on(
            TalkInput::ChordUp {
                pointer: Some((10.0, 20.0)),
            },
            false,
            900,
        );
        assert_eq!(a.len(), 2);
        assert_eq!(a[0], TalkAction::StopMic, "the mic stops (and flushes) before AudioEnd");
        assert!(is_end(&a[1], Some((10.0, 20.0))));
        assert!(!t.listening());
        assert!(t.on(TalkInput::ChordUp { pointer: None }, false, 950).is_empty());
    }

    #[test]
    fn press_while_busy_stops_the_task() {
        let mut t = TalkController::new();
        let a = t.on(TalkInput::ChordDown, true, 0);
        assert_eq!(a.len(), 2);
        assert_eq!(a[0], TalkAction::StopSpeech);
        assert!(matches!(a[1], TalkAction::Send(HostCommand::Stop)));
        assert!(!t.listening());
        assert!(t.on(TalkInput::ChordUp { pointer: None }, true, 10).is_empty());
    }

    #[test]
    fn esc_silences() {
        let mut t = TalkController::new();
        assert_eq!(t.on(TalkInput::Esc, false, 0), vec![TalkAction::StopSpeech]);
    }

    #[test]
    fn the_120_second_cap_ends_the_recording() {
        let mut t = TalkController::new();
        t.on(TalkInput::ChordDown, false, 1_000);
        assert!(t.on(TalkInput::Tick, false, 1_000 + MAX_TALK_MS - 1).is_empty());
        let a = t.on(TalkInput::Tick, false, 1_000 + MAX_TALK_MS);
        assert_eq!(a[0], TalkAction::StopMic);
        assert!(is_end(&a[1], None));
        assert!(!t.listening());
        // The release after the cap sends nothing more.
        assert!(
            t.on(
                TalkInput::ChordUp {
                    pointer: Some((1.0, 1.0))
                },
                false,
                1_000 + MAX_TALK_MS + 5
            )
            .is_empty()
        );
        assert!(t.on(TalkInput::Tick, false, 999_999).is_empty());
    }

    #[test]
    fn live_only_silences_and_mic_failure_resets() {
        let mut t = TalkController::new();
        t.on(TalkInput::ChordDown, false, 0);
        t.set_live(true);
        assert!(t.live() && !t.listening());
        assert_eq!(t.on(TalkInput::ChordDown, false, 10), vec![TalkAction::StopSpeech]);
        assert!(t.on(TalkInput::ChordUp { pointer: None }, false, 20).is_empty());
        t.set_live(false);
        t.on(TalkInput::ChordDown, false, 30);
        t.mic_failed();
        assert!(!t.listening());
        assert!(t.on(TalkInput::ChordUp { pointer: None }, false, 40).is_empty());
    }
}
