//! `client.state` on change (F29): held keys, the pointer, the frontmost
//! app (only ever the target's name), the target's focused element and
//! frames held back. The worker samples a [`StateProbe`] a few times a
//! second and sends only what differs from the last state sent.

use freefall_client_core::privacy::{self, CaptureScope, TargetBinding};
use freefall_client_core::protocol::brain::AxFocus;
use freefall_client_core::protocol::{ClientState, Point};

/// How often the worker samples the state.
pub const POLL_MS: u64 = 250;

/// One look at the desktop, before the session's privacy rules.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StateSample {
    /// Keys and buttons the agent holds.
    pub held: Vec<String>,
    /// The pointer in physical virtual-screen pixels.
    pub pointer: (f64, f64),
    /// The app instance in front (any app; only the target's name is sent).
    pub frontmost: Option<TargetBinding>,
    /// The target's focused element (role and name, never a value).
    pub ax_focus: Option<AxFocus>,
}

/// Where the worker's samples come from: the desktop on Windows
/// (`win_state`), a script in tests.
pub trait StateProbe {
    fn sample(&mut self) -> StateSample;
}

/// A probe that reports nothing moving (no desktop to look at).
#[derive(Debug, Default)]
pub struct StillProbe;

impl StateProbe for StillProbe {
    fn sample(&mut self) -> StateSample {
        StateSample::default()
    }
}

/// The wire state for `sample` in a session with `scope`: the frontmost app
/// is named only when it is the bound target, the focus only then too.
/// `frames_held` and `after_cmd` come from the session.
pub fn build_state(
    sample: StateSample,
    scope: &CaptureScope,
    frames_held: Option<(&str, f64)>,
    after_cmd: Option<&str>,
) -> ClientState {
    let frontmost_app = privacy::frontmost_for_wire(sample.frontmost, scope);
    let ax_focus = frontmost_app.as_ref().and(sample.ax_focus).map(|mut f| {
        if f.after_cmd.is_none() {
            f.after_cmd = after_cmd.map(str::to_string);
        }
        f
    });
    ClientState {
        held: sample.held,
        frontmost_app,
        pointer: Point {
            x: sample.pointer.0.round(),
            y: sample.pointer.1.round(),
        },
        drive_consent: None,
        ax_focus,
        frames_held: frames_held.map(|(w, _)| w.to_string()),
        frames_held_since: frames_held.map(|(_, t)| t),
    }
}

/// `next` when it differs from `prev` (or nothing was sent yet), else None.
/// The pointer counts in whole pixels; `frames_held_since` alone never
/// makes a difference (the reason does).
pub fn diff_state(prev: &Option<ClientState>, next: ClientState) -> Option<ClientState> {
    let Some(p) = prev else { return Some(next) };
    let px = |v: f64| v.round() as i64;
    let same = p.held == next.held
        && p.frontmost_app == next.frontmost_app
        && px(p.pointer.x) == px(next.pointer.x)
        && px(p.pointer.y) == px(next.pointer.y)
        && p.drive_consent == next.drive_consent
        && p.ax_focus == next.ax_focus
        && p.frames_held == next.frames_held;
    (!same).then_some(next)
}

/// Says when a sample is due.
#[derive(Debug, Default, Clone)]
pub struct StatePoll {
    last_ms: Option<u64>,
}

impl StatePoll {
    pub fn due(&mut self, now_ms: u64) -> bool {
        let due = self.last_ms.is_none_or(|l| now_ms.saturating_sub(l) >= POLL_MS);
        if due {
            self.last_ms = Some(now_ms);
        }
        due
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: TargetBinding = TargetBinding { pid: 7, start_time: 9 };
    const OTHER: TargetBinding = TargetBinding { pid: 8, start_time: 9 };

    fn private() -> CaptureScope {
        CaptureScope::Private {
            display: 1,
            binding: APP,
            name: "notepad".into(),
        }
    }

    fn focus() -> AxFocus {
        AxFocus {
            role: "button".into(),
            title: "Save".into(),
            context: None,
            after_cmd: None,
        }
    }

    #[test]
    fn only_the_targets_name_and_focus_are_sent() {
        let s = |front| StateSample {
            held: vec!["shift".into()],
            pointer: (10.4, 20.6),
            frontmost: front,
            ax_focus: Some(focus()),
        };
        let st = build_state(s(Some(APP)), &private(), None, Some("c_4"));
        assert_eq!(st.frontmost_app.as_deref(), Some("notepad"));
        assert_eq!(st.ax_focus.as_ref().unwrap().after_cmd.as_deref(), Some("c_4"));
        assert_eq!((st.pointer.x, st.pointer.y), (10.0, 21.0));
        assert_eq!(st.held, ["shift"]);
        let other = build_state(s(Some(OTHER)), &private(), None, None);
        assert!(other.frontmost_app.is_none() && other.ax_focus.is_none());
        let full = build_state(s(Some(APP)), &CaptureScope::FullScreen { display: 1 }, None, None);
        assert!(
            full.frontmost_app.is_none() && full.ax_focus.is_none(),
            "full screen names no app"
        );
        let held = build_state(StateSample::default(), &private(), Some(("password field", 3.5)), None);
        assert_eq!(held.frames_held.as_deref(), Some("password field"));
        assert_eq!(held.frames_held_since, Some(3.5));
    }

    #[test]
    fn the_state_goes_out_only_on_change() {
        let scope = private();
        let base = build_state(StateSample::default(), &scope, None, None);
        assert!(
            diff_state(&None, base.clone()).is_some(),
            "the first state always goes out"
        );
        let prev = Some(base.clone());
        assert!(diff_state(&prev, base.clone()).is_none());
        let mut moved = base.clone();
        moved.pointer.x = 0.4;
        assert!(diff_state(&prev, moved).is_none(), "under a pixel");
        let mut moved = base.clone();
        moved.pointer.y = 3.0;
        assert!(diff_state(&prev, moved).is_some());
        let mut keys = base.clone();
        keys.held = vec!["ctrl".into()];
        assert!(diff_state(&prev, keys).is_some());
        let mut front = base.clone();
        front.frontmost_app = Some("notepad".into());
        assert!(diff_state(&prev, front).is_some());
        let mut f = base.clone();
        f.ax_focus = Some(focus());
        assert!(diff_state(&prev, f).is_some());
        let mut h = base.clone();
        h.frames_held = Some("x".into());
        h.frames_held_since = Some(1.0);
        let prev_h = Some(h.clone());
        assert!(diff_state(&prev, h.clone()).is_some());
        h.frames_held_since = Some(2.0);
        assert!(diff_state(&prev_h, h).is_none(), "the same reason later is no change");
        let mut d = base;
        d.drive_consent = Some(false);
        assert!(diff_state(&prev, d).is_some());
    }

    #[test]
    fn polls_are_spaced() {
        let mut p = StatePoll::default();
        assert!(p.due(0));
        assert!(!p.due(POLL_MS - 1));
        assert!(p.due(POLL_MS));
        assert_eq!(StillProbe.sample(), StateSample::default());
    }
}
