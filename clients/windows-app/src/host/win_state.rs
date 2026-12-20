//! The desktop state `client.state` reports (F29), read on the session
//! thread: the pointer (GetCursorPos, physical pixels: the app is
//! per-monitor DPI aware), the app in front (GetForegroundWindow, a Store
//! app through its frame) and, only when that app is the bound target, its
//! focused element through UI Automation (role and name, never a value).
//!
//! Windows only; the rules live in `state_poll` and are tested on any OS.

use freefall_client_core::privacy::TargetBinding;
use freefall_client_core::protocol::brain::AxFocus;
use freefall_windows::uia;
use freefall_windows::win::probe;
use windows::Win32::Foundation::POINT;
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{CUIAutomation, IUIAutomation};
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetForegroundWindow};

use super::factory::HeldKeys;
use super::state_poll::{StateProbe, StateSample};

/// Longest element name sent as the focus title.
const TITLE_MAX: usize = 120;

/// Samples the desktop for the session worker. Built on the worker thread
/// (COM there is MTA, from `win::init`).
pub struct WinStateProbe {
    target: Option<TargetBinding>,
    held: HeldKeys,
    uia: Option<IUIAutomation>,
}

impl WinStateProbe {
    pub fn new(target: Option<TargetBinding>, held: HeldKeys) -> Self {
        // SAFETY: COM is initialised on this thread by win::init.
        let uia = target.and_then(|_| unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }.ok());
        WinStateProbe { target, held, uia }
    }

    fn pointer() -> (f64, f64) {
        let mut p = POINT::default();
        // SAFETY: a valid out pointer.
        match unsafe { GetCursorPos(&mut p) } {
            Ok(()) => (p.x as f64, p.y as f64),
            Err(_) => (0.0, 0.0),
        }
    }

    /// The app instance in front.
    fn frontmost() -> Option<TargetBinding> {
        // SAFETY: no arguments; a null HWND when nothing is in front.
        let h = unsafe { GetForegroundWindow() };
        if h.0.is_null() {
            return None;
        }
        let (pid, _) = probe::owner_of(h);
        let start_time = probe::start_time(pid)?;
        Some(TargetBinding { pid, start_time })
    }

    /// The target's focused element; None for another process's.
    fn focus(&self, target: TargetBinding) -> Option<AxFocus> {
        let uia = self.uia.as_ref()?;
        // SAFETY: COM calls on interfaces this thread created.
        unsafe {
            let e = uia.GetFocusedElement().ok()?;
            if e.CurrentProcessId().ok()? as u32 != target.pid {
                return None;
            }
            let role = uia::role(e.CurrentControlType().ok()?.0).to_string();
            let password = e.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(true);
            // The name of a field is its label, never what it holds; a
            // password field still names nothing more than its role.
            let title = if password {
                String::new()
            } else {
                e.CurrentName()
                    .map(|b| b.to_string())
                    .unwrap_or_default()
                    .chars()
                    .take(TITLE_MAX)
                    .collect()
            };
            Some(AxFocus {
                role,
                title,
                context: None,
                after_cmd: None,
            })
        }
    }
}

impl StateProbe for WinStateProbe {
    fn sample(&mut self) -> StateSample {
        let frontmost = Self::frontmost();
        let ax_focus = match (self.target, frontmost) {
            (Some(t), Some(f)) if t == f => self.focus(t),
            _ => None,
        };
        StateSample {
            held: self.held.borrow().clone(),
            pointer: Self::pointer(),
            frontmost,
            ax_focus,
        }
    }
}
