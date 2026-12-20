//! Low-level keyboard and mouse hook data to the core's user events, pure.
//! The real monitor (`win::monitor`) installs WH_KEYBOARD_LL and WH_MOUSE_LL
//! on a thread of its own, never swallows an event (always CallNextHookEx),
//! and feeds these to the session: Esc twice stops everything, other user
//! input while the agent works takes over.
//!
//! The agent's own SendInput records carry `EVENT_TAG` in dwExtraInfo, so the
//! arbiter ignores them. Input injected by any other program has another tag
//! and counts as the user's, which is the safe side. Background mode posts
//! window messages that never pass through these hooks.

use std::sync::atomic::{AtomicU64, Ordering};

use freefall_client_core::safety::{UserEvent, UserEventKind};

pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const WM_SYSKEYUP: u32 = 0x0105;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_RBUTTONDOWN: u32 = 0x0204;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_MBUTTONDOWN: u32 = 0x0207;
pub const WM_MBUTTONUP: u32 = 0x0208;
pub const WM_MOUSEWHEEL: u32 = 0x020A;
pub const WM_XBUTTONDOWN: u32 = 0x020B;
pub const WM_XBUTTONUP: u32 = 0x020C;
pub const WM_MOUSEHWHEEL: u32 = 0x020E;
pub const VK_ESCAPE: u32 = 0x1B;

/// What a GetMessageW return value means for a message loop: a message to
/// dispatch (non-zero), WM_QUIT (0), or an error (-1). Treating -1 as a
/// message, as `BOOL::as_bool` does, spins the loop forever.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pumped {
    Message,
    Quit,
    Failed,
}

pub fn pumped(get_message: i32) -> Pumped {
    match get_message {
        0 => Pumped::Quit,
        -1 => Pumped::Failed,
        _ => Pumped::Message,
    }
}

/// When the hook thread dies, Esc twice can no longer be seen: the session
/// stops as if the user pressed it (fail-safe), and the run ends.
pub fn hooks_lost(t: f64) -> [UserEvent; 2] {
    let esc = |t| UserEvent {
        kind: UserEventKind::KeyDown { escape: true },
        tag: 0,
        t,
        at: None,
    };
    [esc(t), esc(t + 0.01)]
}

/// Input that stops a typed line in drive mode: a key or button press or a
/// scroll by the user, not the agent's own tagged input. Releases and plain
/// pointer moves do not count.
pub fn counts_as_user_input(e: &UserEvent) -> bool {
    e.tag != freefall_client_core::safety::EVENT_TAG
        && matches!(
            e.kind,
            UserEventKind::KeyDown { .. } | UserEventKind::MouseDown | UserEventKind::Scroll
        )
}

/// Modifier bits of a [`KeyEdge`] and of the talk chord.
pub const MOD_CTRL: u8 = 1;
pub const MOD_ALT: u8 = 2;
pub const MOD_SHIFT: u8 = 4;
pub const MOD_WIN: u8 = 8;

/// The modifier bit a virtual key is (either side), or 0.
pub fn modifier_bit(vk: u32) -> u8 {
    match vk {
        0x10 | 0xA0 | 0xA1 => MOD_SHIFT,
        0x11 | 0xA2 | 0xA3 => MOD_CTRL,
        0x12 | 0xA4 | 0xA5 => MOD_ALT,
        0x5B | 0x5C => MOD_WIN,
        _ => 0,
    }
}

/// The modifiers held down, followed from the key stream on the hook
/// thread (no GetAsyncKeyState in a hook).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ModTracker(pub u8);

impl ModTracker {
    pub fn on_key(&mut self, vk: u32, down: bool) {
        let bit = modifier_bit(vk);
        if down {
            self.0 |= bit;
        } else {
            self.0 &= !bit;
        }
    }
}

/// One key going down or up, for the app's push to talk (the hook sees key
/// releases; RegisterHotKey does not). `mods` are the modifiers held with
/// it; `injected` is set for input another program (or the agent) posted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyEdge {
    Down { vk: u32, mods: u8, injected: bool },
    Up { vk: u32, mods: u8, injected: bool },
}

/// LLKHF_INJECTED in KBDLLHOOKSTRUCT.flags.
pub const LLKHF_INJECTED: u32 = 0x10;

/// KBDLLHOOKSTRUCT fields to a key edge, updating `mods`. Agent input
/// (tagged) counts as injected too.
pub fn key_edge(wparam: u32, vk: u32, flags: u32, extra: usize, mods: &mut ModTracker) -> Option<KeyEdge> {
    let injected = flags & LLKHF_INJECTED != 0 || extra as i64 == freefall_client_core::safety::EVENT_TAG;
    match wparam {
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            mods.on_key(vk, true);
            Some(KeyEdge::Down {
                vk,
                mods: mods.0,
                injected,
            })
        }
        WM_KEYUP | WM_SYSKEYUP => {
            mods.on_key(vk, false);
            Some(KeyEdge::Up {
                vk,
                mods: mods.0,
                injected,
            })
        }
        _ => None,
    }
}

/// The talk chord (`vk`, modifier bits), stored for the hook thread. Its
/// presses never stop a typed line (`counts_as_user_input` is for the
/// user's other keys): holding it to talk is not taking over.
static TALK_CHORD: AtomicU64 = AtomicU64::new(0);

pub fn set_talk_chord(chord: Option<(u32, u8)>) {
    let v = chord.map_or(0, |(vk, mods)| (1 << 40) | ((vk as u64) << 8) | mods as u64);
    TALK_CHORD.store(v, Ordering::SeqCst);
}

pub fn talk_chord() -> Option<(u32, u8)> {
    let v = TALK_CHORD.load(Ordering::SeqCst);
    (v & (1 << 40) != 0).then_some((((v >> 8) & 0xFFFF_FFFF) as u32, (v & 0xFF) as u8))
}

/// Whether a key event is part of the talk chord: one of its modifiers, or
/// its key while all of the chord's modifiers are held (`held`, the bits
/// [`ModTracker`] follows). The key alone (a plain Space for Ctrl+Space) is
/// the user typing, so it still takes over. Pure; the monitor passes
/// [`talk_chord`].
pub fn is_talk_key(vk: u32, held: u8, chord: Option<(u32, u8)>) -> bool {
    let Some((key, mods)) = chord else {
        return false;
    };
    let bit = modifier_bit(vk);
    if bit != 0 {
        return mods & bit != 0;
    }
    vk == key && held & mods == mods
}

/// KBDLLHOOKSTRUCT fields to an event. `extra` is dwExtraInfo.
pub fn keyboard(wparam: u32, vk: u32, extra: usize, t: f64) -> Option<UserEvent> {
    let kind = match wparam {
        WM_KEYDOWN | WM_SYSKEYDOWN => UserEventKind::KeyDown {
            escape: vk == VK_ESCAPE,
        },
        WM_KEYUP | WM_SYSKEYUP => UserEventKind::KeyUp,
        _ => return None,
    };
    Some(UserEvent {
        kind,
        tag: extra as i64,
        t,
        at: None,
    })
}

/// MSLLHOOKSTRUCT fields to an event. `extra` is dwExtraInfo.
pub fn mouse(wparam: u32, extra: usize, t: f64) -> Option<UserEvent> {
    let kind = match wparam {
        WM_MOUSEMOVE => UserEventKind::MouseMove,
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => UserEventKind::MouseDown,
        WM_LBUTTONUP | WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP => UserEventKind::MouseUp,
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => UserEventKind::Scroll,
        _ => return None,
    };
    Some(UserEvent {
        kind,
        tag: extra as i64,
        t,
        at: None,
    })
}

/// A hook point (per-monitor physical pixels) in pixels at 100% scale, by
/// the DPI of the monitor it is on: the Assistive tolerance's 48 then
/// means what the Mac's 48 points do, at 150% or 200% too. A DPI of 0
/// (unknown) counts as 96.
pub fn logical_point(x: i32, y: i32, dpi: u32) -> (f64, f64) {
    let scale = if dpi == 0 { 1.0 } else { dpi as f64 / 96.0 };
    (x as f64 / scale, y as f64 / scale)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::EXTRA_INFO;
    use freefall_client_core::safety::{Decision, InputArbiter};

    #[test]
    fn user_escape_twice_kills_and_agent_input_is_ignored() {
        let mut a = InputArbiter::new();
        let esc = |t| keyboard(WM_KEYDOWN, VK_ESCAPE, 0, t).unwrap();
        assert_eq!(a.observe(esc(0.0), true), Decision::Interrupt);
        assert_eq!(a.observe(esc(0.4), true), Decision::KillAll);
        // The agent's own Esc (tagged) never counts toward Esc twice.
        let mut a = InputArbiter::new();
        let ours = |t| keyboard(WM_KEYDOWN, VK_ESCAPE, EXTRA_INFO, t).unwrap();
        assert_eq!(a.observe(ours(0.0), true), Decision::Ignore);
        assert_eq!(a.observe(ours(0.1), true), Decision::Ignore);
        assert!(!a.kill.stopped());
    }

    #[test]
    fn a_failed_message_loop_stops_instead_of_spinning() {
        assert_eq!(pumped(1), Pumped::Message);
        assert_eq!(pumped(0), Pumped::Quit);
        assert_eq!(pumped(-1), Pumped::Failed, "-1 is an error, not a message");
        let mut a = InputArbiter::new();
        let d: Vec<Decision> = hooks_lost(5.0).into_iter().map(|e| a.observe(e, false)).collect();
        assert_eq!(d.last(), Some(&Decision::KillAll), "losing the hooks stops the session");
    }

    #[test]
    fn user_clicks_take_over_and_unknown_messages_are_skipped() {
        let mut a = InputArbiter::new();
        assert_eq!(
            a.observe(mouse(WM_LBUTTONDOWN, 0, 1.0).unwrap(), true),
            Decision::Interrupt
        );
        assert_eq!(
            a.observe(mouse(WM_LBUTTONDOWN, EXTRA_INFO, 1.1).unwrap(), true),
            Decision::Ignore
        );
        assert_eq!(
            keyboard(WM_SYSKEYDOWN, 0x12, 0, 0.0).unwrap().kind,
            UserEventKind::KeyDown { escape: false }
        );
        assert_eq!(mouse(WM_MOUSEHWHEEL, 0, 0.0).unwrap().kind, UserEventKind::Scroll);
        assert!(mouse(0x0999, 0, 0.0).is_none());
        assert!(keyboard(0x0999, VK_ESCAPE, 0, 0.0).is_none());
    }

    #[test]
    fn key_edges_follow_the_modifiers_and_mark_injected_input() {
        let mut mods = ModTracker::default();
        assert_eq!(
            key_edge(WM_KEYDOWN, 0xA2, 0, 0, &mut mods),
            Some(KeyEdge::Down {
                vk: 0xA2,
                mods: MOD_CTRL,
                injected: false
            })
        );
        assert_eq!(
            key_edge(WM_KEYDOWN, 0x20, LLKHF_INJECTED, 0, &mut mods),
            Some(KeyEdge::Down {
                vk: 0x20,
                mods: MOD_CTRL,
                injected: true
            })
        );
        assert_eq!(
            key_edge(WM_KEYUP, 0x20, 0, EXTRA_INFO, &mut mods),
            Some(KeyEdge::Up {
                vk: 0x20,
                mods: MOD_CTRL,
                injected: true
            })
        );
        key_edge(WM_SYSKEYUP, 0xA3, 0, 0, &mut mods);
        assert_eq!(mods.0, 0);
        assert_eq!(key_edge(0x0999, 0x20, 0, 0, &mut mods), None);
    }

    #[test]
    fn the_talk_chord_is_stored_and_its_keys_are_known() {
        let chord = Some((0x20, MOD_CTRL));
        assert!(is_talk_key(0x20, MOD_CTRL, chord), "Space with Ctrl held");
        assert!(!is_talk_key(0x20, 0, chord), "a plain Space is typing");
        assert!(!is_talk_key(0x20, MOD_SHIFT, chord));
        assert!(is_talk_key(0x20, MOD_CTRL | MOD_SHIFT, chord));
        assert!(is_talk_key(0xA3, 0, chord), "right ctrl is part of it");
        assert!(!is_talk_key(0xA0, MOD_CTRL, chord), "shift is not");
        assert!(!is_talk_key(0x41, MOD_CTRL, chord));
        assert!(!is_talk_key(0x20, MOD_CTRL, None));
        set_talk_chord(chord);
        assert_eq!(talk_chord(), chord);
        set_talk_chord(None);
        assert_eq!(talk_chord(), None);
    }

    #[test]
    fn only_the_users_presses_and_scrolls_stop_a_typed_line() {
        let user = |e: Option<UserEvent>| counts_as_user_input(&e.unwrap());
        assert!(user(keyboard(WM_KEYDOWN, VK_ESCAPE, 0, 0.0)));
        assert!(user(keyboard(WM_SYSKEYDOWN, 0x12, 0, 0.0)));
        assert!(user(mouse(WM_RBUTTONDOWN, 0, 0.0)));
        assert!(user(mouse(WM_MOUSEWHEEL, 0, 0.0)));
        // The agent's own typing is tagged and never stops itself.
        assert!(!user(keyboard(WM_KEYDOWN, 0x41, EXTRA_INFO, 0.0)));
        assert!(!user(mouse(WM_LBUTTONDOWN, EXTRA_INFO, 0.0)));
        // Releases and a bumped mouse do not count.
        assert!(!user(keyboard(WM_KEYUP, 0x10, 0, 0.0)));
        assert!(!user(mouse(WM_LBUTTONUP, 0, 0.0)));
        assert!(!user(mouse(WM_MOUSEMOVE, 0, 0.0)));
    }

    #[test]
    fn assistive_travel_is_measured_at_100_percent_scale() {
        use freefall_client_core::safety::PointerTolerance;
        // Three moves 30 logical px apart in all: drift at any scale.
        let travel = |dpi: u32, physical: i32| {
            let mut a = InputArbiter::with_tolerance(PointerTolerance::Assistive);
            let mut d = Decision::Ignore;
            for (i, x) in [0, physical / 2, physical].into_iter().enumerate() {
                let mut e = mouse(WM_MOUSEMOVE, 0, i as f64 * 0.1).unwrap();
                e.at = Some(logical_point(x, 0, dpi));
                d = a.observe(e, true);
            }
            d
        };
        assert_eq!(travel(96, 60), Decision::Interrupt, "60 px at 100%");
        assert_eq!(travel(192, 60), Decision::Ignore, "60 physical px at 200% is 30");
        assert_eq!(travel(144, 60), Decision::Ignore, "60 physical px at 150% is 40");
        assert_eq!(travel(144, 75), Decision::Interrupt, "75 physical px at 150% is 50");
        assert_eq!(travel(192, 100), Decision::Interrupt, "100 physical px at 200% is 50");
        assert_eq!(logical_point(300, -150, 0), (300.0, -150.0), "unknown DPI: as is");
        assert_eq!(logical_point(300, -150, 144), (200.0, -100.0));
    }
}
