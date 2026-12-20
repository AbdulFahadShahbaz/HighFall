//! The Windows session factory: on the session thread it initialises COM
//! (MTA) once, binds the shared app in Private mode, builds the real
//! backends (Windows.Graphics.Capture with the app's password mask and the
//! frame gate, UI Automation, SendInput, the process probe), reuses the
//! app's low-level input hooks (started at app startup, `hooks_owner`),
//! connects to the brain and sets the app's seams (overlay, launcher,
//! clipboard).
//!
//! Compiled on Windows only and never run by the tests (it touches the
//! live desktop); every rule it applies is in `factory` and tested there.

use std::time::Duration;

use freefall_client_core::Client;
use freefall_client_core::backend::{Backends, Capture, Clipboard, Opener, Overlay};
use freefall_client_core::privacy::CaptureScope;
use freefall_client_core::transport::WsTransport;
use freefall_windows::win::capture::{FrameFilter, WinCapture};
use freefall_windows::win::monitor::{KeyEdge, Monitor};
use freefall_windows::win::{self, ax::WinAx, input::WinInput, probe::WinProbe};

use super::factory::{HeldMirror, Opened, SessionFactory, app_display, client_config};
use super::hooks_owner::{Forwarding, HookOwner, SessionTap};
use super::win_state::WinStateProbe;
use crate::contracts::{CaptureChoice, SessionSpec};

/// Makes the overlay for a new session (P5's DrawGate).
pub type OverlayMaker = Box<dyn Fn() -> Box<dyn Overlay> + Send>;
/// Makes the `open` launcher (P7).
pub type OpenerMaker = Box<dyn Fn() -> Box<dyn Opener> + Send>;
/// Makes the `copy` clipboard (P7).
pub type ClipboardMaker = Box<dyn Fn() -> Box<dyn Clipboard> + Send>;
/// Makes the per-frame filter (P7's password mask).
pub type FilterMaker = Box<dyn Fn() -> FrameFilter + Send>;
/// Sees every key edge on the hook thread (P6's push to talk); it must only
/// send on a channel.
pub type KeyObserver = Box<dyn Fn(KeyEdge) + Send>;

impl Forwarding for Monitor {
    fn set_forwarding(&self, on: bool) {
        Monitor::set_forwarding(self, on);
    }
    fn discard(&self) {
        Monitor::discard(self);
    }
}

/// The app's hooks with its key observer: started at app startup and kept
/// for the app's lifetime (one monitor per process).
pub fn app_hooks(observer: std::sync::Arc<dyn Fn(KeyEdge) + Send + Sync>) -> HookOwner<Monitor> {
    HookOwner::new(Box::new(move || {
        let o = observer.clone();
        Monitor::start_with_keys(Box::new(move |e| o(e)))
    }))
}

/// The frame gate's heartbeat: one value for the app (system::seams).
pub use crate::system::seams::HEARTBEAT_MS;
/// How long the WebSocket connect may take.
const CONNECT_WAIT: Duration = Duration::from_secs(5);

#[derive(Default)]
pub struct WinFactory {
    pub overlay: Option<OverlayMaker>,
    pub opener: Option<OpenerMaker>,
    pub clipboard: Option<ClipboardMaker>,
    pub filter: Option<FilterMaker>,
    /// The app's hooks ([`app_hooks`]); without them the first session
    /// starts plain ones (no key edges) and keeps them for the run.
    pub hooks: Option<HookOwner<Monitor>>,
    inited: bool,
}

impl WinFactory {
    pub fn new() -> Self {
        WinFactory::default()
    }
}

impl SessionFactory for WinFactory {
    type T = WsTransport;

    fn open(&mut self, spec: &SessionSpec) -> Result<Opened<WsTransport>, String> {
        if !self.inited {
            win::init()?;
            self.inited = true;
        }
        let target = match &spec.capture {
            CaptureChoice::WholeScreen { .. } => None,
            // Never the full screen instead: no window of the app, no session.
            CaptureChoice::App { exe } => Some(win::find_target(exe)?),
        };
        let mut capture = WinCapture::new(target)?;
        if let Some(make) = &self.filter {
            capture.set_filter(make());
        }
        capture.set_gate(crate::system::seams::frame_gate());
        let scope = match (&spec.capture, target) {
            (CaptureChoice::App { exe }, Some(binding)) => {
                let display = app_display(binding, &capture.displays(), &capture.windows())
                    .ok_or_else(|| format!("no visible window of {exe:?} on any display"))?;
                CaptureScope::Private {
                    display,
                    binding,
                    name: exe.clone(),
                }
            }
            (CaptureChoice::WholeScreen { display }, _) => CaptureScope::FullScreen {
                display: (*display).max(1),
            },
            (CaptureChoice::App { exe }, None) => return Err(format!("{exe:?} is not running")),
        };
        // Drawing is advertised only while an overlay is there to show it.
        let mut spec = spec.clone();
        if self.overlay.is_none() {
            spec.features.draw = false;
            spec.features.draw_visible = false;
            spec.features.style = false;
        }
        let cfg = client_config(&spec, scope);
        let background = cfg.mode == freefall_client_core::protocol::Mode::Background;
        let (input, held) = HeldMirror::new(Box::new(WinInput::default()));
        let backends = Backends {
            capture: Box::new(capture),
            ax: Box::new(WinAx::new(background)?),
            input: Box::new(input),
            probe: Box::new(WinProbe),
        };
        let hooks = self
            .hooks
            .get_or_insert_with(|| HookOwner::new(Box::new(Monitor::start)))
            .ensure()?;
        let transport = WsTransport::connect(&spec.brain_url, CONNECT_WAIT)?;
        let mut client = Client::new(cfg, transport, backends);
        // Input from before this session is dropped; the session hears the
        // user until its client is dropped (the tap then stops forwarding).
        let tap = SessionTap::open(hooks);
        client.set_user_monitor(Box::new(move || {
            tap.hooks().lock().map(|m| m.drain()).unwrap_or_default()
        }));
        if spec.features.draw
            && let Some(make) = &self.overlay
        {
            client.set_overlay(make());
        }
        if let Some(make) = &self.opener {
            client.set_opener(make());
        }
        if let Some(make) = &self.clipboard {
            client.set_clipboard(make());
        }
        Ok(Opened {
            client,
            probe: Box::new(WinStateProbe::new(target, held)),
        })
    }
}
