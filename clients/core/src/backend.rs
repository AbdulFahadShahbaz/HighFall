//! The OS seams. Each client implements these for its platform; `fakes`
//! implements them for tests on any OS.

use crate::plan::{Mapping, PlannedEvent};
use crate::privacy::{AxNode, CapturePlan, ProcessProbe, TargetBinding, WindowInfo};
use crate::protocol::{AxElement, DisplayInfo, Mode};

/// One encoded frame.
#[derive(Debug, Clone)]
pub struct Frame {
    pub jpeg: Vec<u8>,
    pub width: u32,
    pub height: u32,
    /// The process the pixels came from: Some(binding) for a Private-mode
    /// frame built only from that process's windows, None for full screen.
    pub owner: Option<TargetBinding>,
    /// `[x, y, w, h]` in frame pixels of what changed since the frame sent
    /// before (a frame gate); None when unknown (the whole frame).
    pub changed_rect: Option<[f64; 4]>,
}

/// A `Capture::grab` error starting with this holds the frame back instead
/// of failing the session: a password field the client cannot hide, say.
/// The rest of the message is the reason sent as `client.state.frames_held`.
pub const HELD_PREFIX: &str = "frame held: ";

/// A `Capture::grab` error starting with this means the screen did not
/// change since the last frame sent (a frame gate): nothing goes out.
pub const UNCHANGED_PREFIX: &str = "frame unchanged";

pub trait Capture {
    /// Re-read the display layout before bounds are used for a frame
    /// (#748). Default: no-op for backends that already read live
    /// coordinates (X11) or cannot change (portal snapshots). The session
    /// calls this at the top of every capture cycle.
    fn refresh(&mut self) {}
    fn displays(&self) -> Vec<DisplayInfo>;
    /// `[x, y, w, h]` of a display in global points.
    fn display_bounds(&self, display: u32) -> Option<[f64; 4]>;
    /// Top-level windows with their owning process (for Private mode).
    fn windows(&self) -> Vec<WindowInfo>;
    /// Capture what `plan` allows: its region, masked to `plan.keep` when set.
    /// Windows: Windows.Graphics.Capture (per window in Private mode).
    /// Linux: X11 per-window capture, or the ScreenCast portal on Wayland.
    fn grab(&mut self, display: u32, plan: &CapturePlan) -> Result<Frame, String>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum AxAction {
    Press,
    Focus,
    Insert(String),
}

pub trait Accessibility {
    /// The bound target's accessibility tree, rects in pixels of the frame
    /// that shows `region` at `frame` size. Reads only that process.
    /// Windows: UI Automation. Linux: AT-SPI.
    fn tree(&mut self, target: TargetBinding, region: [f64; 4], frame: [u32; 2]) -> Result<Vec<AxNode>, String>;
    /// Act on an element without the pointer (invoke, focus, set value).
    /// Returns the `observed.via` value: ax-press, ax-focus, ax-insert, ax-value.
    fn act(&mut self, target: TargetBinding, element: &AxElement, action: &AxAction) -> Result<&'static str, String>;
    /// `ax_only` lines (the safety gate's fast path): act through
    /// accessibility only, never at the element's centre. A refusal is
    /// `ax_focus_failed`, so the brain checks the line again the normal way.
    /// Default: `act` (which never uses the pointer), its error renamed.
    fn act_ax_only(
        &mut self,
        target: TargetBinding,
        element: &AxElement,
        action: &AxAction,
    ) -> Result<&'static str, String> {
        self.act(target, element, action).map_err(|e| {
            if e.starts_with(AX_FOCUS_FAILED) {
                e
            } else {
                format!("{AX_FOCUS_FAILED}: {e}")
            }
        })
    }
}

/// The error of an `ax_only` line the element refused.
pub const AX_FOCUS_FAILED: &str = "ax_focus_failed";

pub trait Input {
    /// `input_backend` in session.create.
    fn name(&self) -> &'static str;
    /// Post events. Background mode delivers to `target` only (no pointer
    /// takeover); drive mode posts system input. Returns `observed.via`.
    fn post(
        &mut self,
        events: &[PlannedEvent],
        mode: Mode,
        target: Option<TargetBinding>,
    ) -> Result<&'static str, String>;
    /// Keys and buttons the agent holds down now (`plan::Held::names`). A
    /// backend that posts system input tracks them, leaves them out of its
    /// "user holds a modifier" check, and lets go of them in `release_all`.
    fn held(&self) -> Vec<String> {
        Vec::new()
    }
    /// Let go of everything the agent holds; returns what was released. The
    /// session calls it on Esc twice, user takeover, a failed post, `release
    /// all` and exit. A backend whose post fails part way through also
    /// releases before returning the error.
    fn release_all(&mut self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// Let go as a stop does (Esc twice, takeover, a failed post, exit): a
    /// held mouse button first goes back to where it went down
    /// (`Held::let_go_events`), so the control it was dragged onto does not
    /// fire. Backends that hold a button override it.
    fn let_go(&mut self) -> Result<Vec<String>, String> {
        self.release_all()
    }
}

/// Every OS seam a client needs, boxed so the session is OS-neutral.
pub struct Backends {
    pub capture: Box<dyn Capture>,
    pub ax: Box<dyn Accessibility>,
    pub input: Box<dyn Input>,
    pub probe: Box<dyn ProcessProbe>,
}

/// The client's drawing layer (the Windows app's overlay). The session hands
/// it every draw, ink and point line, in every mode; it never posts input.
pub trait Overlay {
    /// Show one line. `verb` is the line's verb (aliases resolved), `line`
    /// the whole line as the brain sent it, `mapping` the frame it refers
    /// to, `element` the `[x, y, w, h]` frame-pixel rect of its `#N` element.
    /// Returns `observed.via` ("overlay"); an Err is the line's error
    /// (`draw_limit`, `draw_paused`, `draw_secure_field`, `bad_command: ...`).
    fn line(
        &mut self,
        verb: &str,
        line: &str,
        mapping: &Mapping,
        element: Option<[f64; 4]>,
        mode: Mode,
    ) -> Result<&'static str, String>;
    /// Remove every drawing (a stop, the end of the session).
    fn clear(&mut self);
}

/// What `open` reached: `kind` is app, folder, url or draft (`observed.open`),
/// `opened_app` the app's display name when it came to the front, `via` the
/// launcher (`observed.via`).
#[derive(Debug, Clone, PartialEq)]
pub struct OpenResult {
    pub kind: &'static str,
    pub opened_app: Option<String>,
    pub via: &'static str,
}

/// Opens an app, folder or link by name (`open "Notepad"`). Errors:
/// `open_not_found`, `off_target_app`, `open_invalid_url`, ...
pub trait Opener {
    fn open(&mut self, name: &str, background: bool) -> Result<OpenResult, String>;
}

/// Puts a picture on the clipboard (`copy X Y W H`). `png` is checked by the
/// session (a PNG, at most `MAX_CLIPBOARD_PNG` bytes).
pub trait Clipboard {
    fn put_png(&mut self, png: &[u8]) -> Result<(), String>;
}

/// The largest picture `copy` puts on the clipboard (as the Mac app).
pub const MAX_CLIPBOARD_PNG: usize = 12 * 1024 * 1024;
