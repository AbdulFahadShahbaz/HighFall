//! The first-run flow as a pure state machine, a port of the Mac app's
//! `FreefallCore/Onboarding.swift` (and `PermissionAdvance.swift`), so its
//! gates are tested on any OS.
//!
//! Three steps on screen (Agent, Permissions, Voice), then an optional
//! practice run. The Agent tab has two pages: pick the agent, then what is
//! sent and to whom (the disclosure), because who receives data depends on
//! the agent.
//!
//! Two pages are gates that Skip never passes:
//! - `Share`: the disclosure. Nothing moves past it until the consent covers
//!   every company that would receive data.
//! - `Permissions`: on Windows the microphone, the capture border and admin
//!   windows (UIPI). Continue works without a grant; when nothing is left to
//!   do there the page is passed over (counted as shown).
//!
//! The only thing that may send a frame (the dry run on your own screen on
//! the practice page) comes after both, and needs the consent at that moment.

use std::collections::BTreeSet;

/// One page of the flow. `Done` is where a finished flow rests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Step {
    Agent,
    Share,
    Permissions,
    Voice,
    Practice,
    Done,
}

/// The pages in order (without `Done`).
pub const STEPS: [Step; 5] = [Step::Agent, Step::Share, Step::Permissions, Step::Voice, Step::Practice];

impl Step {
    fn index(self) -> usize {
        self as usize
    }

    fn from_index(i: usize) -> Option<Step> {
        STEPS.get(i).copied()
    }

    /// The short name of the page.
    pub fn name(self) -> &'static str {
        match self {
            Step::Agent => "Agent",
            Step::Share => "What is sent",
            Step::Permissions => "Permissions",
            Step::Voice => "Voice",
            Step::Practice => "Practice",
            Step::Done => "Done",
        }
    }

    /// The tab this page belongs to; the practice page has none.
    pub fn tab(self) -> Option<Tab> {
        match self {
            Step::Agent | Step::Share => Some(Tab::Agent),
            Step::Permissions => Some(Tab::Permissions),
            Step::Voice => Some(Tab::Voice),
            Step::Practice | Step::Done => None,
        }
    }

    /// Saved between launches in `onboardingStep` (stable words, as on the Mac).
    pub fn key(self) -> &'static str {
        match self {
            Step::Agent => "agent",
            Step::Share => "share",
            Step::Permissions => "permissions",
            Step::Voice => "voice",
            Step::Practice => "practice",
            Step::Done => "done",
        }
    }

    pub fn from_key(key: &str) -> Option<Step> {
        STEPS.iter().copied().find(|s| s.key() == key)
    }

    /// Skip never moves past a gate.
    pub fn is_gate(self) -> bool {
        matches!(self, Step::Share | Step::Permissions)
    }
}

/// The three steps shown at the top of every page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Agent,
    Permissions,
    Voice,
}

impl Tab {
    pub const ALL: [Tab; 3] = [Tab::Agent, Tab::Permissions, Tab::Voice];

    pub fn name(self) -> &'static str {
        match self {
            Tab::Agent => "Agent",
            Tab::Permissions => "Permissions",
            Tab::Voice => "Voice",
        }
    }

    pub fn number(self) -> usize {
        self as usize + 1
    }
}

/// What the app knows right now (the Mac's `OnboardingFlow.Facts`). Read
/// fresh on every move.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Gates {
    /// The accepted consent covers everyone who would receive data now.
    pub consent_covered: bool,
    /// Nothing is left to do on the permissions page (microphone allowed,
    /// capture border settled, no admin window in front).
    pub permissions_granted: bool,
}

impl Gates {
    pub fn new(consent_covered: bool, permissions_granted: bool) -> Self {
        Gates {
            consent_covered,
            permissions_granted,
        }
    }
}

/// The model the first look's brain runs: scripted, no key, no network.
pub const FIRST_LOOK_PROVIDER: &str = "demo";
/// The instant command the first look runs in a dry run.
pub const FIRST_LOOK_TEXT: &str = "scroll down";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OnboardingFlow {
    step: Step,
    /// Pages shown at least once (or passed over because they were done).
    seen: BTreeSet<Step>,
    finished: bool,
}

impl Default for OnboardingFlow {
    fn default() -> Self {
        OnboardingFlow::at(Step::Agent)
    }
}

impl OnboardingFlow {
    /// A flow opened on `step` (only that page counts as shown).
    pub fn at(step: Step) -> Self {
        let step = if step == Step::Done { Step::Practice } else { step };
        OnboardingFlow {
            step,
            seen: BTreeSet::from([step]),
            finished: false,
        }
    }

    /// The page on screen; `Done` once finished.
    pub fn step(&self) -> Step {
        if self.finished { Step::Done } else { self.step }
    }

    pub fn finished(&self) -> bool {
        self.finished
    }

    pub fn seen(&self) -> &BTreeSet<Step> {
        &self.seen
    }

    /// "Step 2 of 3", or "Practice, optional" after the three steps.
    pub fn position(&self) -> String {
        match self.step.tab() {
            Some(tab) => format!("Step {} of {}", tab.number(), Tab::ALL.len()),
            None => "Practice, optional".into(),
        }
    }

    pub fn can_go_back(&self) -> bool {
        self.step != Step::Agent && !self.finished
    }

    /// Skip is offered on the agent page (it lands on the disclosure) and on
    /// Voice (it lands on the practice page). Never on a gate, and not on
    /// the practice page, whose Done already finishes.
    pub fn can_skip(&self) -> bool {
        matches!(self.step, Step::Agent | Step::Voice) && !self.finished
    }

    /// May the user leave this page forward?
    pub fn can_continue(&self, g: &Gates) -> bool {
        if self.finished {
            return false;
        }
        match self.step {
            Step::Share => g.consent_covered,
            Step::Practice => self.can_finish(g),
            _ => true,
        }
    }

    /// The first look on the agent page: an instant command in a dry run,
    /// before the disclosure and before any permission. Allowed only when
    /// the app can start its own brain on this computer (auto-start on, a
    /// loopback brain address) and no session is open; a brain it did not
    /// start is never used for it. That brain runs the Demo model with no
    /// keys, and the session captures nothing.
    pub fn first_look_allowed(auto_start_brain: bool, brain_url: &str, session_open: bool) -> bool {
        auto_start_brain && is_local_endpoint(brain_url) && !session_open
    }

    /// May anything be sent (a frame, audio, a request to the model)? Only
    /// after the share page was shown and with the consent covering everyone.
    pub fn may_send(&self, g: &Gates) -> bool {
        g.consent_covered && self.seen.contains(&Step::Share) && self.step > Step::Share
    }

    /// Done needs the consent and the permissions page shown (or passed over).
    pub fn can_finish(&self, g: &Gates) -> bool {
        g.consent_covered && self.seen.contains(&Step::Share) && self.seen.contains(&Step::Permissions)
    }

    /// Can `s` be entered from here? Everything after the share page needs
    /// the consent.
    pub fn can_enter(&self, s: Step, g: &Gates) -> bool {
        s <= Step::Share || (g.consent_covered && self.seen.contains(&Step::Share))
    }

    fn go(&mut self, s: Step) {
        self.step = s;
        self.seen.insert(s);
    }

    /// Continue; on the last page it finishes. Returns the page now on
    /// screen (unchanged when refused). Leaving the disclosure with nothing
    /// to do on the permissions page goes straight to Voice.
    pub fn next(&mut self, g: &Gates) -> Step {
        self.try_next(g);
        self.step()
    }

    /// Continue, saying whether it moved.
    pub fn try_next(&mut self, g: &Gates) -> bool {
        if !self.can_continue(g) {
            return false;
        }
        let Some(mut n) = Step::from_index(self.step.index() + 1) else {
            self.finished = true;
            return true;
        };
        if !self.can_enter(n, g) {
            return false;
        }
        if n == Step::Permissions && g.permissions_granted {
            self.seen.insert(Step::Permissions);
            n = Step::Voice;
        }
        self.go(n);
        true
    }

    /// Back one page; the page now on screen.
    pub fn back(&mut self) -> Step {
        if self.can_go_back()
            && let Some(p) = self.step.index().checked_sub(1).and_then(Step::from_index)
        {
            self.go(p);
        }
        self.step()
    }

    /// Where Skip goes: the next gate, else the practice page. Never past a
    /// gate. None where Skip is not offered.
    pub fn skip_target(&self) -> Option<Step> {
        if !self.can_skip() {
            return None;
        }
        Some(
            STEPS
                .iter()
                .copied()
                .find(|s| *s > self.step && s.is_gate())
                .unwrap_or(Step::Practice),
        )
    }

    /// Skip; the page now on screen (unchanged when refused).
    pub fn skip(&mut self, g: &Gates) -> Step {
        if let Some(target) = self.skip_target()
            && self.can_enter(target, g)
        {
            self.go(target);
        }
        self.step()
    }

    /// A delayed move (the permissions page waits a moment after a grant)
    /// belongs to the page that scheduled it: it happens only if that page
    /// is still on screen (`PermissionAdvance.afterDelay`). True when it moved.
    pub fn advance_if_on(&mut self, scheduled_on: Step, g: &Gates) -> bool {
        !self.finished && self.step == scheduled_on && self.try_next(g)
    }

    /// A flow that reached `step` through every page before it, with the
    /// consent given (screenshots and previews).
    pub fn walked(to: Step) -> Self {
        let mut f = OnboardingFlow::default();
        let g = Gates::new(true, false);
        while f.step < to && !f.finished && f.try_next(&g) {}
        f
    }

    /// Where a first run left off (`saved` is `Step::key`), reached through
    /// the same moves and gates as by hand: without the consent it stops at
    /// the disclosure, and a permissions page with nothing to do is passed
    /// over. Nothing saved, or an unknown word, starts at the beginning.
    pub fn resume(saved: Option<&str>, g: &Gates) -> Self {
        let mut flow = OnboardingFlow::default();
        let Some(target) = saved.and_then(Step::from_key) else {
            return flow;
        };
        while flow.step < target && flow.try_next(g) {}
        flow
    }
}

/// The brain address is on this computer (`ws://127.0.0.1:...`,
/// `ws://localhost:...` or `[::1]`), so the app may start that brain itself.
pub fn is_local_endpoint(url: &str) -> bool {
    let Some(rest) = url.trim().strip_prefix("ws://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.contains('@') {
        return false;
    }
    let host = if let Some(v6) = authority.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        authority.rsplit_once(':').map(|(h, _)| h).unwrap_or(authority)
    };
    host.eq_ignore_ascii_case("localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// The permissions page: allowed ones fold into one line, the first missing
/// one is open with its button, the rest wait below it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionFocus {
    Done,
    Current,
    Waiting,
}

impl PermissionFocus {
    /// One row per permission, in page order.
    pub fn rows(granted: &[bool]) -> Vec<PermissionFocus> {
        let first = granted.iter().position(|g| !g);
        granted
            .iter()
            .enumerate()
            .map(|(i, g)| {
                if *g {
                    PermissionFocus::Done
                } else if Some(i) == first {
                    PermissionFocus::Current
                } else {
                    PermissionFocus::Waiting
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NO: Gates = Gates {
        consent_covered: false,
        permissions_granted: false,
    };
    const YES: Gates = Gates {
        consent_covered: true,
        permissions_granted: false,
    };
    const ALLOWED: Gates = Gates {
        consent_covered: true,
        permissions_granted: true,
    };

    #[derive(Clone, Copy)]
    enum Move {
        Next,
        Back,
        Skip,
    }

    fn apply(f: &mut OnboardingFlow, m: Move, g: &Gates) -> bool {
        let before = f.clone();
        match m {
            Move::Next => {
                f.next(g);
            }
            Move::Back => {
                f.back();
            }
            Move::Skip => {
                f.skip(g);
            }
        }
        *f != before
    }

    #[test]
    fn three_steps_then_an_optional_practice() {
        assert_eq!(
            STEPS.iter().filter(|s| s.is_gate()).copied().collect::<Vec<_>>(),
            vec![Step::Share, Step::Permissions]
        );
        assert_eq!(Tab::ALL.map(|t| t.name()), ["Agent", "Permissions", "Voice"]);
        assert_eq!(
            STEPS.map(|s| s.tab()),
            [
                Some(Tab::Agent),
                Some(Tab::Agent),
                Some(Tab::Permissions),
                Some(Tab::Voice),
                None
            ]
        );
        assert_eq!(OnboardingFlow::at(Step::Share).position(), "Step 1 of 3");
        assert_eq!(OnboardingFlow::at(Step::Voice).position(), "Step 3 of 3");
        for s in STEPS {
            assert_eq!(Step::from_key(s.key()), Some(s));
        }
        assert_eq!(Step::from_key("welcome"), None);
        assert_eq!(Step::from_key("done"), None);
    }

    #[test]
    fn continue_stops_at_the_disclosure_until_consent() {
        let mut f = OnboardingFlow::default();
        assert_eq!(f.next(&NO), Step::Share);
        for _ in 0..5 {
            assert!(!apply(&mut f, Move::Next, &NO));
        }
        assert_eq!(f.step(), Step::Share);
        assert!(!f.may_send(&NO));
        assert_eq!(f.next(&YES), Step::Permissions);
    }

    #[test]
    fn nothing_can_be_sent_before_consent_from_any_path_or_step() {
        for g in [NO, Gates::new(false, true)] {
            let mut frontier = vec![OnboardingFlow::default()];
            let mut visited: Vec<OnboardingFlow> = Vec::new();
            while let Some(f) = frontier.pop() {
                if visited.contains(&f) {
                    continue;
                }
                assert!(!f.may_send(&g));
                assert!(f.step() <= Step::Share);
                assert!(!f.finished());
                for m in [Move::Next, Move::Back, Move::Skip] {
                    let mut n = f.clone();
                    if apply(&mut n, m, &g) {
                        frontier.push(n);
                    }
                }
                visited.push(f);
            }
            assert!(visited.iter().any(|f| f.step() == Step::Share));
        }
    }

    #[test]
    fn skip_never_skips_consent_or_the_permission_check() {
        let agent = OnboardingFlow::default();
        assert_eq!(agent.skip_target(), Some(Step::Share));
        assert!(!OnboardingFlow::at(Step::Share).can_skip());
        assert!(!OnboardingFlow::at(Step::Permissions).can_skip());
        let mut share = OnboardingFlow::at(Step::Share);
        assert!(!apply(&mut share, Move::Skip, &YES));
        let mut f = OnboardingFlow::default();
        assert_eq!(f.skip(&NO), Step::Share);
        assert_eq!(f.next(&YES), Step::Permissions);
        assert!(!apply(&mut f, Move::Skip, &YES));
        assert_eq!(f.next(&YES), Step::Voice);
        assert_eq!(f.skip(&YES), Step::Practice);
        assert!(f.seen().contains(&Step::Share) && f.seen().contains(&Step::Permissions));
        assert!(!f.can_skip());
        assert!(!apply(&mut f, Move::Skip, &YES) && !f.finished());
        assert_eq!(f.next(&YES), Step::Done);
        assert!(f.finished());
        // Consent withdrawn by a model change on the way: Skip from Voice is refused.
        let mut voice = OnboardingFlow::walked(Step::Voice);
        assert!(!apply(&mut voice, Move::Skip, &NO));
        assert_eq!(voice.step(), Step::Voice);
    }

    #[test]
    fn allowed_permissions_are_not_asked_again() {
        let mut f = OnboardingFlow::at(Step::Share);
        assert_eq!(f.next(&ALLOWED), Step::Voice);
        assert!(f.seen().contains(&Step::Permissions));
        assert_eq!(f.next(&ALLOWED), Step::Practice);
        assert!(f.can_finish(&YES));
        f.back();
        assert_eq!(f.back(), Step::Permissions);
        let mut g = OnboardingFlow::at(Step::Share);
        assert!(!apply(&mut g, Move::Next, &Gates::new(false, true)));
    }

    #[test]
    fn walked_flow_passes_every_gate() {
        let f = OnboardingFlow::walked(Step::Practice);
        assert_eq!(f.step(), Step::Practice);
        assert_eq!(f.seen().len(), STEPS.len());
        assert!(f.can_finish(&YES));
    }

    #[test]
    fn finishing_needs_consent_and_the_permissions_page() {
        let mut direct = OnboardingFlow::at(Step::Practice);
        assert!(!direct.can_finish(&YES));
        assert!(!apply(&mut direct, Move::Next, &YES));
        assert!(!apply(&mut direct, Move::Skip, &YES));
        assert!(!direct.finished());
        let mut f = OnboardingFlow::default();
        while f.step() != Step::Practice {
            assert!(apply(&mut f, Move::Next, &YES));
        }
        assert!(f.can_finish(&YES));
        assert!(!f.can_finish(&NO));
        assert!(!apply(&mut f, Move::Next, &NO));
        assert_eq!(f.next(&YES), Step::Done);
        assert!(!apply(&mut f, Move::Back, &YES));
    }

    #[test]
    fn changing_the_agent_after_consent_blocks_sending_until_asked_again() {
        let mut f = OnboardingFlow::default();
        while f.step() != Step::Practice {
            assert!(apply(&mut f, Move::Next, &YES));
        }
        assert!(f.may_send(&YES));
        while f.step() != Step::Agent {
            assert!(apply(&mut f, Move::Back, &YES));
        }
        assert!(f.can_enter(Step::Practice, &YES));
        assert!(!f.can_enter(Step::Practice, &NO));
        assert!(!f.can_enter(Step::Voice, &NO));
        assert_eq!(f.skip(&NO), Step::Share);
        assert!(!apply(&mut f, Move::Next, &NO));
        assert!(!f.may_send(&NO));
        assert_eq!(f.next(&YES), Step::Permissions);
        assert!(!apply(&mut f, Move::Skip, &YES));
        while f.step() != Step::Practice {
            assert!(apply(&mut f, Move::Next, &YES));
        }
        assert!(f.may_send(&YES));
    }

    #[test]
    fn back_goes_to_every_earlier_page() {
        let mut f = OnboardingFlow::default();
        assert!(!f.can_go_back());
        assert!(!apply(&mut f, Move::Back, &YES));
        f.next(&YES);
        assert_eq!(f.next(&YES), Step::Permissions);
        assert_eq!(f.back(), Step::Share);
        assert_eq!(f.back(), Step::Agent);
        assert!(f.can_skip());
    }

    #[test]
    fn a_relaunch_resumes_where_the_first_run_left_off() {
        let back = OnboardingFlow::resume(Some("permissions"), &YES);
        assert_eq!(back.step(), Step::Permissions);
        assert!(
            [Step::Agent, Step::Share, Step::Permissions]
                .iter()
                .all(|s| back.seen().contains(s))
        );
        assert!(back.may_send(&YES));
        assert_eq!(
            OnboardingFlow::resume(Some("permissions"), &ALLOWED).step(),
            Step::Voice
        );
        assert_eq!(OnboardingFlow::resume(Some("voice"), &YES).step(), Step::Voice);
        assert!(OnboardingFlow::resume(Some("practice"), &YES).can_finish(&YES));
        assert_eq!(OnboardingFlow::resume(Some("voice"), &NO).step(), Step::Share);
        assert_eq!(OnboardingFlow::resume(None, &YES).step(), Step::Agent);
        assert_eq!(OnboardingFlow::resume(Some("firstTry"), &YES).step(), Step::Agent);
    }

    #[test]
    fn a_delayed_advance_belongs_to_the_page_that_scheduled_it() {
        // Granted on the permissions page: the delayed move goes ahead.
        let mut f = OnboardingFlow::resume(Some("permissions"), &YES);
        assert!(f.advance_if_on(Step::Permissions, &YES));
        assert_eq!(f.step(), Step::Voice);
        // The user went on (or back) before the delay ended: nothing moves.
        let mut g = OnboardingFlow::resume(Some("permissions"), &YES);
        g.back();
        assert!(!g.advance_if_on(Step::Permissions, &YES));
        assert_eq!(g.step(), Step::Share);
        let mut h = OnboardingFlow::resume(Some("voice"), &YES);
        assert!(!h.advance_if_on(Step::Permissions, &YES));
        assert_eq!(h.step(), Step::Voice);
        // Never past the disclosure without consent, even when scheduled there.
        let mut s = OnboardingFlow::at(Step::Share);
        assert!(!s.advance_if_on(Step::Share, &NO));
    }

    #[test]
    fn the_first_look_needs_a_brain_the_app_starts_on_this_computer() {
        let url = "ws://127.0.0.1:8765/v1/session";
        assert!(OnboardingFlow::first_look_allowed(true, url, false));
        assert!(!OnboardingFlow::first_look_allowed(false, url, false));
        assert!(!OnboardingFlow::first_look_allowed(true, url, true));
        assert!(!OnboardingFlow::first_look_allowed(
            true,
            "ws://10.0.0.5:8765/v1/session",
            false
        ));
        assert!(OnboardingFlow::first_look_allowed(
            true,
            "ws://localhost:8765/v1/session",
            false
        ));
        assert!(OnboardingFlow::first_look_allowed(
            true,
            "ws://[::1]:8765/v1/session",
            false
        ));
        assert!(!OnboardingFlow::first_look_allowed(
            true,
            "wss://127.0.0.1:8765/v1/session",
            false
        ));
        assert!(!OnboardingFlow::first_look_allowed(
            true,
            "ws://u@127.0.0.1:8765/v1/session",
            false
        ));
        assert_eq!(FIRST_LOOK_PROVIDER, "demo");
    }

    #[test]
    fn permissions_fold_allowed_and_open_the_first_missing() {
        use PermissionFocus::*;
        assert_eq!(
            PermissionFocus::rows(&[false, false, false]),
            vec![Current, Waiting, Waiting]
        );
        assert_eq!(PermissionFocus::rows(&[true, false, true]), vec![Done, Current, Done]);
        assert_eq!(PermissionFocus::rows(&[true, true, false]), vec![Done, Done, Current]);
        for n in 0..8u8 {
            let g = [n & 1 != 0, n & 2 != 0, n & 4 != 0];
            let rows = PermissionFocus::rows(&g);
            assert_eq!(
                rows.iter().filter(|r| **r == Current).count(),
                usize::from(g.contains(&false))
            );
            assert_eq!(rows.iter().position(|r| *r == Current), g.iter().position(|x| !x));
            assert!(g.iter().zip(&rows).all(|(a, r)| *a == (*r == Done)));
        }
    }
}
