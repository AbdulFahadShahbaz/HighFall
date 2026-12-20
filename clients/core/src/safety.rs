//! Client-side safety: Esc twice stops everything, user input interrupts the
//! agent, the session mode gates every command, and confirmations default to
//! deny. Mirrors `KillSwitch` and `InputArbiter` in the Swift client.

use crate::protocol::Mode;

/// Tag put on every input event the agent posts, so the monitor can tell agent
/// input from the user's. Same value as the Python core and the Swift client.
pub const EVENT_TAG: i64 = 0x05C7_D1FE;

#[derive(Debug, Clone, Default)]
pub struct KillSwitch {
    window_s: f64,
    last_escape: Option<f64>,
    reason: Option<String>,
}

impl KillSwitch {
    pub fn new() -> Self {
        KillSwitch {
            window_s: 1.0,
            last_escape: None,
            reason: None,
        }
    }
    pub fn stopped(&self) -> bool {
        self.reason.is_some()
    }
    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }
    /// Returns true when this Esc is the second within the window.
    pub fn on_escape(&mut self, t: f64) -> bool {
        if let Some(last) = self.last_escape
            && t - last >= 0.0
            && t - last <= self.window_s
        {
            self.trigger("Esc pressed twice");
            self.last_escape = None;
            return true;
        }
        self.last_escape = Some(t);
        false
    }
    pub fn trigger(&mut self, why: &str) {
        if self.reason.is_none() {
            self.reason = Some(why.to_string());
        }
    }
    pub fn reset(&mut self) {
        self.reason = None;
        self.last_escape = None;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserEventKind {
    KeyDown { escape: bool },
    KeyUp,
    MouseDown,
    MouseUp,
    MouseMove,
    Scroll,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct UserEvent {
    pub kind: UserEventKind,
    /// The tag the OS reports for the event (`EVENT_TAG` for agent input).
    pub tag: i64,
    pub t: f64,
    /// Where the pointer was, when the OS says: the Assistive tolerance
    /// needs it for motion. In pixels at 100% scale (points on the Mac;
    /// the Windows monitor divides physical pixels by the monitor's scale).
    pub at: Option<(f64, f64)>,
}

/// How much pointer motion counts as "you took control" (Settings >
/// Safety, Mac `PointerTolerance`). Gamepad and assistive pointers drift
/// and jitter by themselves, which Standard can read as a takeover.
///
/// - `Standard` (default): 3 motion events within 0.25 s, any distance.
/// - `Sensitive`: 2 motion events within 0.25 s.
/// - `Assistive`: 3 motion events within 0.5 s that also travel at least
///   48 pixels at 100% scale in a straight line, so drift in place never
///   stops a task while a deliberate move does.
///
/// Only motion changes: a click, key or scroll interrupts in every
/// tolerance, and Esc twice always stops everything. Background keeps
/// Standard ([`PointerTolerance::effective`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PointerTolerance {
    Sensitive,
    #[default]
    Standard,
    Assistive,
}

impl PointerTolerance {
    /// `sensitive`, `standard` or `assistive`; anything else is Standard.
    pub fn parse(s: &str) -> Self {
        match s.trim() {
            "sensitive" => PointerTolerance::Sensitive,
            "assistive" => PointerTolerance::Assistive,
            _ => PointerTolerance::Standard,
        }
    }
    pub fn move_threshold(self) -> usize {
        if self == PointerTolerance::Sensitive { 2 } else { 3 }
    }
    pub fn move_window(self) -> f64 {
        if self == PointerTolerance::Assistive { 0.5 } else { 0.25 }
    }
    pub fn min_travel(self) -> f64 {
        if self == PointerTolerance::Assistive { 48.0 } else { 0.0 }
    }
    /// The tolerance takeover detection uses in `mode`: the chosen one in
    /// Drive and Dry run, Standard in Background (and Guide).
    pub fn effective(self, mode: Mode) -> Self {
        match mode {
            Mode::Drive | Mode::DryRun => self,
            _ => PointerTolerance::Standard,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Ignore,
    /// The user took over: NACK pending commands, release held input.
    Interrupt,
    /// Esc twice: stop everything, end Live, release everything.
    KillAll,
}

#[derive(Debug, Clone)]
pub struct InputArbiter {
    pub kill: KillSwitch,
    tolerance: PointerTolerance,
    moves: Vec<(f64, Option<(f64, f64)>)>,
}

impl Default for InputArbiter {
    fn default() -> Self {
        InputArbiter::new()
    }
}

impl InputArbiter {
    pub fn new() -> Self {
        InputArbiter::with_tolerance(PointerTolerance::Standard)
    }
    pub fn with_tolerance(tolerance: PointerTolerance) -> Self {
        InputArbiter {
            kill: KillSwitch::new(),
            tolerance,
            moves: Vec::new(),
        }
    }
    /// Use the motion rule of `t` from now on.
    pub fn apply(&mut self, t: PointerTolerance) {
        self.tolerance = t;
        self.moves.clear();
    }
    pub fn tolerance(&self) -> PointerTolerance {
        self.tolerance
    }
    pub fn observe(&mut self, e: UserEvent, agent_busy: bool) -> Decision {
        if e.tag == EVENT_TAG {
            return Decision::Ignore;
        }
        if let UserEventKind::KeyDown { escape: true } = e.kind {
            if self.kill.on_escape(e.t) {
                return Decision::KillAll;
            }
            return if agent_busy {
                Decision::Interrupt
            } else {
                Decision::Ignore
            };
        }
        if !agent_busy {
            return Decision::Ignore;
        }
        match e.kind {
            UserEventKind::KeyDown { .. } | UserEventKind::MouseDown | UserEventKind::Scroll => Decision::Interrupt,
            UserEventKind::MouseMove => {
                let tol = self.tolerance;
                self.moves.retain(|(t, _)| e.t - t <= tol.move_window());
                self.moves.push((e.t, e.at));
                if self.moves.len() < tol.move_threshold() {
                    return Decision::Ignore;
                }
                // Without locations the count alone decides.
                let (Some((ax, ay)), Some((bx, by))) = (self.moves[0].1, e.at) else {
                    return Decision::Interrupt;
                };
                if tol.min_travel() <= 0.0 || (bx - ax).hypot(by - ay) >= tol.min_travel() {
                    Decision::Interrupt
                } else {
                    Decision::Ignore
                }
            }
            UserEventKind::KeyUp | UserEventKind::MouseUp => Decision::Ignore,
        }
    }
}

/// What the session answers to `confirm.request`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConfirmPolicy {
    /// A client without UI: every confirmation is denied at once.
    #[default]
    Deny,
    Approve,
    /// A client with UI: the request waits in `Client::pending_confirm` for
    /// `Client::reply_confirm`. Its deadline, a stop, or a Paused or
    /// Listening label deny it; nothing is approved after a stop.
    Ask,
}

/// May a command with `cmd_mode` run in a session in `session_mode`?
/// Err is the `bad_command` reason sent back.
pub fn check_mode(session_mode: Mode, cmd_mode: Option<Mode>, drive_consent: bool, bound: bool) -> Result<(), String> {
    if let Some(m) = cmd_mode
        && m != session_mode
    {
        return Err(format!(
            "bad_command: mode {} in a {} session",
            m.as_str(),
            session_mode.as_str()
        ));
    }
    match session_mode {
        Mode::DryRun => Ok(()),
        // Defense in depth: the brain never sends acting lines in guide, and
        // the client refuses them anyway (like the Swift Executor).
        Mode::Guide => Err("bad_command: guide mode never acts".into()),
        Mode::Background if !bound => Err("no_target_app".into()),
        Mode::Background => Ok(()),
        Mode::Drive if !drive_consent => Err("bad_command: drive needs consent".into()),
        Mode::Drive => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(escape: bool, t: f64) -> UserEvent {
        UserEvent {
            kind: UserEventKind::KeyDown { escape },
            tag: 0,
            t,
            at: None,
        }
    }

    fn mv_at(t: f64, x: f64) -> UserEvent {
        UserEvent {
            kind: UserEventKind::MouseMove,
            tag: 0,
            t,
            at: Some((x, 0.0)),
        }
    }

    #[test]
    fn the_pointer_tolerance_decides_what_motion_takes_over() {
        assert_eq!(PointerTolerance::parse("assistive"), PointerTolerance::Assistive);
        assert_eq!(PointerTolerance::parse("bogus"), PointerTolerance::Standard);
        assert_eq!(
            PointerTolerance::Assistive.effective(Mode::Background),
            PointerTolerance::Standard
        );
        assert_eq!(
            PointerTolerance::Sensitive.effective(Mode::Drive),
            PointerTolerance::Sensitive
        );

        let mut s = InputArbiter::with_tolerance(PointerTolerance::Sensitive);
        assert_eq!(s.observe(mv_at(1.0, 0.0), true), Decision::Ignore);
        assert_eq!(s.observe(mv_at(1.1, 1.0), true), Decision::Interrupt, "two moves");

        let mut a = InputArbiter::with_tolerance(PointerTolerance::Assistive);
        // Drift in place: many moves, little travel.
        for i in 0..10 {
            assert_eq!(
                a.observe(mv_at(2.0 + i as f64 * 0.05, (i % 3) as f64 * 5.0), true),
                Decision::Ignore
            );
        }
        // A deliberate move: 60 px inside half a second.
        a.apply(PointerTolerance::Assistive);
        assert_eq!(a.observe(mv_at(5.0, 0.0), true), Decision::Ignore);
        assert_eq!(a.observe(mv_at(5.2, 30.0), true), Decision::Ignore);
        assert_eq!(a.observe(mv_at(5.4, 60.0), true), Decision::Interrupt);
        // A click takes over in every tolerance.
        let click = UserEvent {
            kind: UserEventKind::MouseDown,
            tag: 0,
            t: 6.0,
            at: None,
        };
        assert_eq!(a.observe(click, true), Decision::Interrupt);
    }

    #[test]
    fn escape_twice_within_a_second_kills() {
        let mut a = InputArbiter::new();
        assert_eq!(a.observe(key(true, 0.0), false), Decision::Ignore);
        assert_eq!(a.observe(key(true, 1.5), false), Decision::Ignore); // too slow: starts again
        assert_eq!(a.observe(key(true, 2.2), true), Decision::KillAll);
        assert!(a.kill.stopped());
    }

    #[test]
    fn agent_input_is_ignored_and_user_input_interrupts() {
        let mut a = InputArbiter::new();
        let ours = UserEvent {
            kind: UserEventKind::MouseDown,
            tag: EVENT_TAG,
            t: 0.0,
            at: None,
        };
        assert_eq!(a.observe(ours, true), Decision::Ignore);
        assert_eq!(
            a.observe(
                UserEvent {
                    kind: UserEventKind::MouseDown,
                    tag: 0,
                    t: 0.1,
                    at: None,
                },
                true
            ),
            Decision::Interrupt
        );
        assert_eq!(a.observe(key(false, 0.2), false), Decision::Ignore);
        let mv = |t| UserEvent {
            kind: UserEventKind::MouseMove,
            tag: 0,
            t,
            at: None,
        };
        assert_eq!(a.observe(mv(1.0), true), Decision::Ignore);
        assert_eq!(a.observe(mv(1.1), true), Decision::Ignore);
        assert_eq!(a.observe(mv(1.2), true), Decision::Interrupt);
    }

    #[test]
    fn modes_gate_commands() {
        assert!(check_mode(Mode::DryRun, Some(Mode::DryRun), false, false).is_ok());
        assert!(check_mode(Mode::DryRun, Some(Mode::Drive), true, true).is_err());
        assert_eq!(
            check_mode(Mode::Background, None, false, false),
            Err("no_target_app".into())
        );
        assert!(check_mode(Mode::Drive, None, false, true).is_err());
        assert!(check_mode(Mode::Drive, None, true, false).is_ok());
        assert!(
            check_mode(Mode::Guide, None, true, true).is_err(),
            "guide never acts, even bound and consented"
        );
        assert!(check_mode(Mode::Guide, Some(Mode::Guide), true, true).is_err());
        assert_eq!(ConfirmPolicy::default(), ConfirmPolicy::Deny);
    }
}
