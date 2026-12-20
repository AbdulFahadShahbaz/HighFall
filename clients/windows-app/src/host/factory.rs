//! How the session worker opens a session: a [`SessionFactory`] builds the
//! transport, the backends and the client on the worker thread (`Client` is
//! not Send), and the pure pieces every factory shares: the client config
//! for a [`SessionSpec`], the capabilities for its features, the display a
//! Private-mode app is on, and a mirror of the keys the agent holds.

use std::cell::RefCell;
use std::rc::Rc;

use freefall_client_core::backend::Input;
use freefall_client_core::plan::PlannedEvent;
use freefall_client_core::privacy::{CaptureScope, TargetBinding, WindowInfo};
use freefall_client_core::protocol::{DisplayInfo, Mode, cap};
use freefall_client_core::safety::ConfirmPolicy;
use freefall_client_core::transport::Transport;
use freefall_client_core::{Client, ClientConfig};

use super::state_poll::StateProbe;
use crate::contracts::{CaptureChoice, Features, SessionSpec};

/// A client ready to `start`, and where its desktop state comes from.
pub struct Opened<T: Transport> {
    pub client: Client<T>,
    pub probe: Box<dyn StateProbe>,
}

/// Opens sessions for the worker. `open` runs on the worker thread; it
/// connects and builds the client but does not start it (the worker sends
/// session.create, asks for consent, then captures).
pub trait SessionFactory: Send + 'static {
    type T: Transport + 'static;
    fn open(&mut self, spec: &SessionSpec) -> Result<Opened<Self::T>, String>;
}

/// The mode a session really gets (Mac `BrainLaunch.effectiveMode`): Drive
/// without the user's consent is Background.
pub fn effective_mode(spec: &SessionSpec) -> Mode {
    if spec.mode == Mode::Drive && !spec.drive_consent {
        Mode::Background
    } else {
        spec.mode
    }
}

/// The capabilities beyond the base ones for `features`. `draw.visible`
/// only with `draw`.
pub fn capabilities(features: &Features) -> Vec<String> {
    let mut out = Vec::new();
    if features.draw {
        out.push(cap::DRAW.to_string());
        if features.draw_visible {
            out.push(cap::DRAW_VISIBLE.to_string());
        }
    }
    if features.live {
        out.push(cap::LIVE.to_string());
    }
    if features.voice_out {
        out.push(cap::VOICE_OUT.to_string());
    }
    if features.routines {
        out.push(cap::ROUTINES.to_string());
    }
    if features.style {
        out.push(cap::STYLE.to_string());
    }
    out
}

/// The client config for `spec` with capture `scope` (resolved by the
/// factory: Private mode needs the bound instance).
pub fn client_config(spec: &SessionSpec, scope: CaptureScope) -> ClientConfig {
    let mut cfg = ClientConfig::new(crate::CLIENT_NAME);
    // `freefall-app/…` is not a name `platform_of` knows: the brain plans
    // ctrl shortcuts for Windows only when told.
    cfg.platform = Some("windows".into());
    cfg.mode = effective_mode(spec);
    cfg.drive_consent = cfg.mode == Mode::Drive && spec.drive_consent;
    cfg.scope = scope;
    cfg.confirm = if spec.confirmations {
        ConfirmPolicy::Ask
    } else {
        ConfirmPolicy::Deny
    };
    cfg.confirmations = Some(spec.confirmations);
    cfg.app_notes = Some(spec.app_notes);
    cfg.owner_token = spec.owner_token.clone();
    cfg.extra_capabilities = capabilities(&spec.features);
    cfg.speed = spec.speed.clone();
    cfg.overlay_style = spec.overlay_style.clone();
    cfg.pointer_tolerance = spec.pointer_tolerance;
    cfg
}

/// The display to share for `capture` before an app is bound: the chosen
/// one for full screen.
pub fn full_screen_display(capture: &CaptureChoice) -> Option<u32> {
    match capture {
        CaptureChoice::WholeScreen { display } => Some((*display).max(1)),
        CaptureChoice::App { .. } => None,
    }
}

/// Whether two specs open the same session. Memory is sent on its own and
/// never reopens one.
pub fn same_session(a: &SessionSpec, b: &SessionSpec) -> bool {
    a.brain_url == b.brain_url
        && a.owner_token == b.owner_token
        && effective_mode(a) == effective_mode(b)
        && a.drive_consent == b.drive_consent
        && a.capture == b.capture
        && a.confirmations == b.confirmations
        && a.confirm_cap_s == b.confirm_cap_s
        && a.include_own_windows == b.include_own_windows
        && a.app_notes == b.app_notes
        && a.features == b.features
        && a.speed == b.speed
        && a.pointer_tolerance == b.pointer_tolerance
}

/// The display showing the largest part of the first visible window of
/// `binding`: the core's Private-mode rule, shared with the CLI.
pub fn app_display(binding: TargetBinding, displays: &[DisplayInfo], windows: &[WindowInfo]) -> Option<u32> {
    freefall_client_core::privacy::private_display(binding, displays, windows)
}

/// The keys and buttons the agent holds, shared with the state probe.
pub type HeldKeys = Rc<RefCell<Vec<String>>>;

/// An input backend that keeps a copy of what the agent holds after every
/// call, so the state probe can report it without reaching into the client.
pub struct HeldMirror {
    inner: Box<dyn Input>,
    held: HeldKeys,
}

impl HeldMirror {
    pub fn new(inner: Box<dyn Input>) -> (Self, HeldKeys) {
        let held = HeldKeys::default();
        (
            HeldMirror {
                inner,
                held: held.clone(),
            },
            held,
        )
    }

    fn sync(&self) {
        *self.held.borrow_mut() = self.inner.held();
    }
}

impl Input for HeldMirror {
    fn name(&self) -> &'static str {
        self.inner.name()
    }
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String> {
        let r = self.inner.post(events, mode, target);
        self.sync();
        r
    }
    fn held(&self) -> Vec<String> {
        self.inner.held()
    }
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        let r = self.inner.release_all();
        self.sync();
        r
    }
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        let r = self.inner.let_go();
        self.sync();
        r
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use freefall_client_core::fakes;
    use freefall_client_core::plan::PlannedEvent;

    pub(crate) fn spec() -> SessionSpec {
        SessionSpec {
            brain_url: "ws://127.0.0.1:8765/v1/session".into(),
            owner_token: None,
            mode: Mode::DryRun,
            drive_consent: false,
            capture: CaptureChoice::WholeScreen { display: 1 },
            confirmations: true,
            confirm_cap_s: 10,
            include_own_windows: false,
            app_notes: true,
            features: Features::default(),
            memory: None,
            speed: None,
            overlay_style: None,
            pointer_tolerance: Default::default(),
        }
    }

    #[test]
    fn the_config_follows_the_spec() {
        let mut s = spec();
        s.mode = Mode::Drive;
        s.owner_token = Some("tok".into());
        s.features = Features {
            draw: true,
            draw_visible: true,
            live: true,
            voice_out: true,
            routines: false,
            style: true,
        };
        let cfg = client_config(&s, CaptureScope::FullScreen { display: 2 });
        assert_eq!(cfg.mode, Mode::Background, "Drive without consent is Background");
        assert!(!cfg.drive_consent);
        assert_eq!(cfg.platform.as_deref(), Some("windows"));
        assert!(cfg.client_name.starts_with("freefall-app/"));
        assert_eq!(cfg.confirm, ConfirmPolicy::Ask);
        assert_eq!(cfg.confirmations, Some(true));
        assert_eq!(cfg.app_notes, Some(true));
        assert_eq!(cfg.owner_token.as_deref(), Some("tok"));
        assert_eq!(
            cfg.pointer_tolerance,
            freefall_client_core::safety::PointerTolerance::Standard
        );
        let mut assistive = s.clone();
        assistive.pointer_tolerance = freefall_client_core::safety::PointerTolerance::Assistive;
        assert!(!same_session(&s, &assistive), "a new tolerance reopens the session");
        assert_eq!(
            client_config(&assistive, CaptureScope::FullScreen { display: 1 }).pointer_tolerance,
            freefall_client_core::safety::PointerTolerance::Assistive
        );
        assert_eq!(
            cfg.extra_capabilities,
            ["draw", "draw.visible", "live", "voice.out", "style"]
        );
        assert_eq!(cfg.speed, None);
        assert_eq!(cfg.scope, CaptureScope::FullScreen { display: 2 });
        s.drive_consent = true;
        s.confirmations = false;
        let cfg = client_config(&s, CaptureScope::FullScreen { display: 1 });
        assert_eq!(cfg.mode, Mode::Drive);
        assert!(cfg.drive_consent);
        assert_eq!(cfg.confirm, ConfirmPolicy::Deny);
        let only_visible = Features {
            draw_visible: true,
            ..Features::default()
        };
        assert!(capabilities(&only_visible).is_empty(), "draw.visible needs draw");
    }

    #[test]
    fn what_reopens_a_session() {
        let a = spec();
        let mut b = spec();
        b.memory = Some("likes tea".into());
        assert!(same_session(&a, &b), "memory goes out on its own");
        b.mode = Mode::Guide;
        assert!(!same_session(&a, &b));
        let mut c = spec();
        c.capture = CaptureChoice::App { exe: "notepad".into() };
        assert!(!same_session(&a, &c));
        let mut d = spec();
        d.drive_consent = true;
        assert!(!same_session(&a, &d));
        assert_eq!(full_screen_display(&CaptureChoice::WholeScreen { display: 0 }), Some(1));
        assert_eq!(full_screen_display(&c.capture), None);
    }

    #[test]
    fn the_app_display_is_where_most_of_its_top_window_is() {
        let app = TargetBinding { pid: 1, start_time: 2 };
        let other = TargetBinding { pid: 3, start_time: 2 };
        let d = |id, x: f64| DisplayInfo {
            id,
            width_pt: 100.0,
            height_pt: 100.0,
            scale: 1.0,
            origin: [x, 0.0],
        };
        let displays = [d(1, 0.0), d(2, 100.0)];
        let w = |owner, x: f64, on_screen| WindowInfo {
            owner,
            rect: [x, 10.0, 50.0, 50.0],
            on_screen,
        };
        assert_eq!(
            app_display(app, &displays, &[w(other, 0.0, true), w(app, 80.0, true)]),
            Some(2)
        );
        assert_eq!(
            app_display(app, &displays, &[w(app, 10.0, false), w(app, 120.0, true)]),
            Some(2)
        );
        assert_eq!(app_display(app, &displays, &[w(app, 500.0, true)]), None);
        assert_eq!(app_display(app, &displays, &[]), None);
    }

    #[test]
    fn the_mirror_follows_what_the_agent_holds() {
        let (backends, handles) = fakes::backends(None);
        let (mut m, held) = HeldMirror::new(backends.input);
        let down = [PlannedEvent::KeyDown { key: "shift".into() }];
        m.post(&down, Mode::Drive, None).unwrap();
        assert_eq!(*held.borrow(), ["shift"]);
        assert_eq!(m.held(), ["shift"]);
        assert_eq!(m.name(), "fake");
        m.let_go().unwrap();
        assert!(held.borrow().is_empty());
        assert!(!handles.released.borrow().is_empty());
        m.release_all().unwrap();
    }
}
