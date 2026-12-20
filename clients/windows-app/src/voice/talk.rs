//! Push to talk as a pure state machine (F11, F12). The talk chord's key
//! edges come from the low-level hook (`Monitor::start_with_keys`,
//! KeyEdge); RegisterHotKey has no key-up. Mirrors AppState
//! startListening/stopListening on the Mac:
//! - the chord always silences Freefall first;
//! - pressed while a task runs, it stops the task instead of recording;
//! - in Live the microphone is already open, so it only silences;
//! - a recording is cut at the brain's 120 s cap.
//!
//! One physical press is one ChordDown: [`ChordTracker`] drops the hook's
//! auto-repeat and injected keys, and the controller latches the press
//! until the release, so a held chord never stops twice, never restarts
//! after the cap and never retries a microphone that failed.

use crate::contracts::{Chord, HostCommand};
use freefall_windows::hooks::{KeyEdge, modifier_bit};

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
    /// The chord is down (set by ChordDown, cleared only by ChordUp).
    held: bool,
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
    /// The microphone went silent too long: end the recording (the brain
    /// gets what was said); the press stays latched until release.
    pub fn cut_off(&mut self) -> Vec<TalkAction> {
        match self.since.take() {
            Some(_) => vec![
                TalkAction::StopMic,
                TalkAction::Send(HostCommand::AudioEnd { pointer: None }),
            ],
            None => Vec::new(),
        }
    }

    /// A stop (Esc twice, Stop, a takeover) during a recording: the
    /// microphone closes and nothing is sent, so nothing is planned from
    /// what it heard. The press stays latched: its release sends nothing.
    pub fn abort(&mut self) -> Vec<TalkAction> {
        match self.since.take() {
            Some(_) => vec![TalkAction::StopMic],
            None => Vec::new(),
        }
    }

    pub fn mic_failed(&mut self) {
        self.since = None;
    }

    /// The command box's mic button: one click is a whole press. It opens
    /// the microphone when idle (or stops a running task) and ends the
    /// recording when one runs. It never leaves the press latched, so the
    /// next click and the next talk chord always work, whatever the last
    /// press ended in (busy, a failed microphone, the cap, a stall).
    pub fn toggle(&mut self, busy: bool, now_ms: u64, pointer: Option<(f64, f64)>) -> Vec<TalkAction> {
        if self.since.is_some() {
            return self.on(TalkInput::ChordUp { pointer }, busy, now_ms);
        }
        self.held = false;
        let out = self.on(TalkInput::ChordDown, busy, now_ms);
        self.held = false;
        out
    }

    pub fn on(&mut self, i: TalkInput, busy: bool, now_ms: u64) -> Vec<TalkAction> {
        match i {
            TalkInput::ChordDown => {
                if self.held {
                    // The same press (repeat): it already did its work.
                    return Vec::new();
                }
                self.held = true;
                let mut out = vec![TalkAction::StopSpeech];
                if self.live || self.since.is_some() {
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
            TalkInput::ChordUp { pointer } => {
                self.held = false;
                match self.since.take() {
                    Some(_) => vec![TalkAction::StopMic, TalkAction::Send(HostCommand::AudioEnd { pointer })],
                    None => Vec::new(),
                }
            }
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

/// Turns the hook's key edges into talk inputs for one chord: a Down once
/// per physical press with exactly the chord's modifiers and not injected,
/// an Up when the main key or one of its modifiers is released, and Esc.
#[derive(Debug, Clone, Default)]
pub struct ChordTracker {
    chord: Option<Chord>,
    held: bool,
}

/// VK_ESCAPE.
pub const VK_ESCAPE: u32 = 0x1B;

impl ChordTracker {
    pub fn new(chord: Option<Chord>) -> Self {
        ChordTracker { chord, held: false }
    }

    /// Settings changed the chord; a press in progress ends.
    pub fn set_chord(&mut self, chord: Option<Chord>) -> Option<TalkInput> {
        self.chord = chord;
        std::mem::take(&mut self.held).then_some(TalkInput::ChordUp { pointer: None })
    }

    pub fn held(&self) -> bool {
        self.held
    }

    /// `pointer` is the cursor now (used on release).
    pub fn on_edge(&mut self, e: KeyEdge, pointer: Option<(f64, f64)>) -> Option<TalkInput> {
        match e {
            KeyEdge::Down { vk, mods, injected } => {
                if injected {
                    return None;
                }
                if let Some(c) = self.chord
                    && vk == c.vk
                    && mods == c.mod_bits()
                {
                    if self.held {
                        return None;
                    }
                    self.held = true;
                    return Some(TalkInput::ChordDown);
                }
                (vk == VK_ESCAPE && !self.held).then_some(TalkInput::Esc)
            }
            KeyEdge::Up { vk, .. } => {
                let c = self.chord?;
                if self.held && (vk == c.vk || modifier_bit(vk) & c.mod_bits() != 0) {
                    self.held = false;
                    return Some(TalkInput::ChordUp { pointer });
                }
                None
            }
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
        // Key repeat while held does nothing.
        assert!(t.on(TalkInput::ChordDown, false, 50).is_empty());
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
    fn the_mic_button_never_stays_latched() {
        let mut t = TalkController::new();
        // A click while a task runs stops it...
        let a = t.toggle(true, 0, None);
        assert!(matches!(
            a[..],
            [TalkAction::StopSpeech, TalkAction::Send(HostCommand::Stop)]
        ));
        // ...and the next click, idle, records; the one after ends it.
        assert_eq!(
            t.toggle(false, 10, None),
            vec![TalkAction::StopSpeech, TalkAction::StartMic]
        );
        let a = t.toggle(false, 20, Some((1.0, 2.0)));
        assert!(is_end(&a[1], Some((1.0, 2.0))));
        // A microphone that failed: the next click tries again.
        t.toggle(false, 30, None);
        t.mic_failed();
        assert_eq!(
            t.toggle(false, 40, None),
            vec![TalkAction::StopSpeech, TalkAction::StartMic]
        );
        // The cap ended it: the next click and the talk chord still work.
        assert_eq!(t.on(TalkInput::Tick, false, 40 + MAX_TALK_MS).len(), 2);
        assert_eq!(t.toggle(false, MAX_TALK_MS + 50, None).len(), 2);
        t.toggle(false, MAX_TALK_MS + 60, None);
        assert_eq!(
            t.on(TalkInput::ChordDown, false, MAX_TALK_MS + 70),
            vec![TalkAction::StopSpeech, TalkAction::StartMic]
        );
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
        assert!(t.on(TalkInput::ChordUp { pointer: None }, false, 5).is_empty());
        assert_eq!(t.on(TalkInput::ChordDown, false, 10), vec![TalkAction::StopSpeech]);
        assert!(t.on(TalkInput::ChordUp { pointer: None }, false, 20).is_empty());
        t.set_live(false);
        t.on(TalkInput::ChordDown, false, 30);
        t.mic_failed();
        assert!(!t.listening());
        assert!(t.on(TalkInput::ChordUp { pointer: None }, false, 40).is_empty());
    }

    #[test]
    fn one_press_does_its_work_once() {
        // Busy: repeats send no second Stop, and the task ending mid-press
        // does not open the microphone.
        let mut t = TalkController::new();
        assert_eq!(t.on(TalkInput::ChordDown, true, 0).len(), 2);
        assert!(t.on(TalkInput::ChordDown, true, 30).is_empty());
        assert!(t.on(TalkInput::ChordDown, false, 60).is_empty());
        t.on(TalkInput::ChordUp { pointer: None }, false, 90);
        assert_eq!(t.on(TalkInput::ChordDown, false, 100)[1], TalkAction::StartMic);
        // The cap: still held, repeats do not start a new recording.
        t.on(TalkInput::Tick, false, 100 + MAX_TALK_MS);
        assert!(!t.listening());
        assert!(t.on(TalkInput::ChordDown, false, 200 + MAX_TALK_MS).is_empty());
        t.on(TalkInput::ChordUp { pointer: None }, false, 300 + MAX_TALK_MS);
        // A microphone that failed is not retried by repeats.
        let mut t = TalkController::new();
        t.on(TalkInput::ChordDown, false, 0);
        t.mic_failed();
        assert!(t.on(TalkInput::ChordDown, false, 30).is_empty());
        t.on(TalkInput::ChordUp { pointer: None }, false, 60);
        assert_eq!(t.on(TalkInput::ChordDown, false, 90)[1], TalkAction::StartMic);
        // Cut off (stalled microphone): ended once, latched until release.
        assert_eq!(t.cut_off()[0], TalkAction::StopMic);
        assert!(t.cut_off().is_empty());
        assert!(t.on(TalkInput::ChordDown, false, 120).is_empty());
    }

    fn ctrl_space() -> Chord {
        Chord {
            ctrl: true,
            alt: false,
            shift: false,
            win: false,
            vk: 0x20,
        }
    }

    fn down(vk: u32, mods: u8, injected: bool) -> KeyEdge {
        KeyEdge::Down { vk, mods, injected }
    }

    fn up(vk: u32, mods: u8) -> KeyEdge {
        KeyEdge::Up {
            vk,
            mods,
            injected: false,
        }
    }

    #[test]
    fn the_tracker_turns_key_edges_into_one_press() {
        use freefall_windows::hooks::{MOD_CTRL, MOD_SHIFT};
        let mut k = ChordTracker::new(Some(ctrl_space()));
        let p = Some((5.0, 6.0));
        // Ctrl down alone is nothing; Space with Ctrl is the press.
        assert_eq!(k.on_edge(down(0xA2, MOD_CTRL, false), p), None);
        assert_eq!(k.on_edge(down(0x20, MOD_CTRL, false), p), Some(TalkInput::ChordDown));
        // Auto-repeat.
        assert_eq!(k.on_edge(down(0x20, MOD_CTRL, false), p), None);
        assert!(k.held());
        // Releasing Ctrl first ends it.
        assert_eq!(k.on_edge(up(0xA2, 0), p), Some(TalkInput::ChordUp { pointer: p }));
        assert_eq!(k.on_edge(up(0x20, 0), p), None);
        // Extra modifiers, injected keys and plain Space are not the chord.
        assert_eq!(k.on_edge(down(0x20, MOD_CTRL | MOD_SHIFT, false), p), None);
        assert_eq!(k.on_edge(down(0x20, MOD_CTRL, true), p), None);
        assert_eq!(k.on_edge(down(0x20, 0, false), p), None);
        // Released by the main key.
        k.on_edge(down(0x20, MOD_CTRL, false), p);
        assert_eq!(
            k.on_edge(up(0x20, MOD_CTRL), None),
            Some(TalkInput::ChordUp { pointer: None })
        );
        // Esc (not injected).
        assert_eq!(k.on_edge(down(VK_ESCAPE, 0, false), p), Some(TalkInput::Esc));
        assert_eq!(k.on_edge(down(VK_ESCAPE, 0, true), p), None);
        // Changing the chord mid-press releases it; no chord, no press.
        k.on_edge(down(0x20, MOD_CTRL, false), p);
        assert_eq!(k.set_chord(None), Some(TalkInput::ChordUp { pointer: None }));
        assert_eq!(k.on_edge(down(0x20, MOD_CTRL, false), p), None);
        assert_eq!(k.on_edge(up(0x20, 0), p), None);
        assert_eq!(k.set_chord(Some(ctrl_space())), None);
    }
}
