//! UI Automation reads for password masking (F27, W-SECURE-MASK). Two reads,
//! both bounded so a hung app cannot stall the capture loop:
//!
//! - `focus`: the focused element (IsPassword and BoundingRectangle in one
//!   cached call), with IUIAutomation2 connection and transaction timeouts.
//!   Any failure is `Unknown`, and `secure_mask::decide` then holds the
//!   frame: the safe side, never an unmasked frame.
//! - `scan`: the other password fields of the given windows, walked in the
//!   control view with a node budget and a deadline (breadth first, so the
//!   shallow fields of every window come before a deep subtree of one).
//!
//! Rects are `[x, y, w, h]` in global physical pixels (the process is
//! per-monitor DPI aware, see `win::init`). No field value is ever read.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationElement,
    IUIAutomationTreeWalker, UIA_BoundingRectanglePropertyId, UIA_IsPasswordPropertyId,
};
use windows::core::Interface;

use super::probe;
use crate::secure_mask::FocusProbe;

/// The focus read's default timeout (the capture loop's budget per frame).
pub const FOCUS_TIMEOUT: Duration = Duration::from_millis(150);
/// The background scan's default bounds.
pub const SCAN_NODES: usize = 4000;
pub const SCAN_DEADLINE: Duration = Duration::from_millis(400);
/// Windows deeper than this are not walked (menus inside menus...).
const MAX_DEPTH: usize = 48;

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("secure scan: {what}: {e}")
}

pub struct SecureScan {
    uia: IUIAutomation,
    /// Present on Windows 8 and later: the per-call timeouts.
    uia2: Option<IUIAutomation2>,
    cache: IUIAutomationCacheRequest,
    walker: IUIAutomationTreeWalker,
}

impl SecureScan {
    /// On the thread that captures (COM initialized, MTA: `win::init`).
    pub fn new() -> Result<Self, String> {
        // SAFETY: COM is initialized on this thread; objects release on drop.
        unsafe {
            let uia: IUIAutomation = match CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER) {
                Ok(u) => u,
                Err(_) => CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).map_err(err("CUIAutomation"))?,
            };
            let uia2 = uia.cast::<IUIAutomation2>().ok();
            let cache = uia.CreateCacheRequest().map_err(err("cache request"))?;
            cache
                .AddProperty(UIA_IsPasswordPropertyId)
                .map_err(err("cache property"))?;
            cache
                .AddProperty(UIA_BoundingRectanglePropertyId)
                .map_err(err("cache property"))?;
            let walker = uia.ControlViewWalker().map_err(err("walker"))?;
            Ok(SecureScan {
                uia,
                uia2,
                cache,
                walker,
            })
        }
    }

    fn set_timeout(&self, t: Duration) {
        if let Some(u) = &self.uia2 {
            let ms = t.as_millis().clamp(1, u32::MAX as u128) as u32;
            // SAFETY: plain setters on this thread's client.
            unsafe {
                let _ = u.SetConnectionTimeout(ms);
                let _ = u.SetTransactionTimeout(ms);
            }
        }
    }

    /// The focused element: a password field (and where), or not. Unknown
    /// when UI Automation fails or takes longer than `timeout`.
    pub fn focus(&self, timeout: Duration) -> FocusProbe {
        self.set_timeout(timeout);
        let started = Instant::now();
        // SAFETY: a cached read through this thread's client.
        let read = unsafe {
            self.uia.GetFocusedElementBuildCache(&self.cache).and_then(|e| {
                let pw = e.CachedIsPassword()?.as_bool();
                let r = e.CachedBoundingRectangle()?;
                Ok((pw, r))
            })
        };
        // The timeouts are advisory for some providers: late is unknown.
        if started.elapsed() > timeout + timeout / 2 {
            return FocusProbe::Unknown;
        }
        match read {
            Ok((true, r)) => FocusProbe::Password(rect(r.left, r.top, r.right, r.bottom)),
            Ok((false, _)) => FocusProbe::NotPassword,
            Err(_) => FocusProbe::Unknown,
        }
    }

    /// Password fields of `hwnds` (top-level windows), `[x, y, w, h]` in
    /// global pixels, within `budget_nodes` elements and `deadline`.
    pub fn scan(&mut self, hwnds: &[isize], budget_nodes: usize, deadline: Duration) -> Vec<[f64; 4]> {
        let end = Instant::now() + deadline;
        self.set_timeout(deadline.min(Duration::from_millis(250)));
        let mut found = Vec::new();
        let mut queue: VecDeque<(IUIAutomationElement, usize)> = VecDeque::new();
        for h in hwnds {
            // SAFETY: a cached read of a window handle (a gone window fails).
            if let Ok(e) = unsafe { self.uia.ElementFromHandleBuildCache(probe::hwnd(*h), &self.cache) } {
                queue.push_back((e, 0));
            }
        }
        let mut seen = 0usize;
        while let Some((e, depth)) = queue.pop_front() {
            if seen >= budget_nodes || Instant::now() >= end {
                break;
            }
            seen += 1;
            // SAFETY: cached reads and walker steps on this thread's client.
            unsafe {
                if e.CachedIsPassword().map(|b| b.as_bool()).unwrap_or(false)
                    && let Ok(r) = e.CachedBoundingRectangle()
                {
                    let r = rect(r.left, r.top, r.right, r.bottom);
                    if r[2] > 0.0 && r[3] > 0.0 && !found.contains(&r) {
                        found.push(r);
                    }
                    continue; // nothing under a password field matters
                }
                if depth >= MAX_DEPTH {
                    continue;
                }
                let mut child = self.walker.GetFirstChildElementBuildCache(&e, &self.cache).ok();
                while let Some(c) = child {
                    if queue.len() + seen >= budget_nodes || Instant::now() >= end {
                        break;
                    }
                    child = self.walker.GetNextSiblingElementBuildCache(&c, &self.cache).ok();
                    queue.push_back((c, depth + 1));
                }
            }
        }
        found
    }
}

fn rect(left: i32, top: i32, right: i32, bottom: i32) -> [f64; 4] {
    [
        left as f64,
        top as f64,
        (right - left).max(0) as f64,
        (bottom - top).max(0) as f64,
    ]
}
