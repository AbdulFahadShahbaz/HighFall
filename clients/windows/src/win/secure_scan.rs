//! UI Automation reads for password masking (F27, W-SECURE-MASK). Two reads,
//! both bounded so a hung app cannot stall the capture loop:
//!
//! - `focus`: the focused element (IsPassword and BoundingRectangle in one
//!   cached call), with IUIAutomation2 connection and transaction timeouts.
//!   Any failure is `Unknown`, and `secure_mask::decide` then holds the
//!   frame: the safe side, never an unmasked frame.
//! - `scan`: the other password fields of the given windows: one FindAll
//!   (IsPassword, descendants) per window, topmost window first, within a
//!   result budget and a deadline.
//!
//! Rects are `[x, y, w, h]` in global physical pixels (the process is
//! per-monitor DPI aware, see `win::init`). No field value is ever read.

use std::time::{Duration, Instant};

use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::{
    CUIAutomation, CUIAutomation8, IUIAutomation, IUIAutomation2, IUIAutomationCacheRequest, IUIAutomationCondition,
    TreeScope_Descendants, UIA_BoundingRectanglePropertyId, UIA_IsPasswordPropertyId,
};
use windows::core::Interface;

use super::probe;
use crate::secure_mask::FocusProbe;

/// The focus read's default timeout (the capture loop's budget per frame).
pub const FOCUS_TIMEOUT: Duration = Duration::from_millis(150);
/// The background scan's default bounds: password fields kept, time.
pub const SCAN_NODES: usize = 64;
pub const SCAN_DEADLINE: Duration = Duration::from_millis(400);

fn err(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("secure scan: {what}: {e}")
}

pub struct SecureScan {
    uia: IUIAutomation,
    /// Present on Windows 8 and later: the per-call timeouts.
    uia2: Option<IUIAutomation2>,
    cache: IUIAutomationCacheRequest,
    /// IsPassword == true.
    password: IUIAutomationCondition,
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
            let password = uia
                .CreatePropertyCondition(UIA_IsPasswordPropertyId, &VARIANT::from(true))
                .map_err(err("condition"))?;
            Ok(SecureScan {
                uia,
                uia2,
                cache,
                password,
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
    /// global pixels: at most `budget_nodes` fields, within `deadline`.
    /// One FindAll per window: the provider filters on IsPassword in its
    /// own process (one cross-process call, however deep the field sits),
    /// bounded by the transaction timeout of what is left of the deadline.
    pub fn scan(&mut self, hwnds: &[isize], budget_nodes: usize, deadline: Duration) -> Vec<[f64; 4]> {
        let end = Instant::now() + deadline;
        let mut found = Vec::new();
        for h in hwnds {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() || found.len() >= budget_nodes {
                break;
            }
            self.set_timeout(left);
            // SAFETY: reads through this thread's client; a gone window fails.
            let hits = unsafe {
                self.uia
                    .ElementFromHandle(probe::hwnd(*h))
                    .and_then(|e| e.FindAllBuildCache(TreeScope_Descendants, &self.password, &self.cache))
            };
            let Ok(hits) = hits else { continue };
            // SAFETY: cached reads of the array this call returned.
            unsafe {
                let n = hits.Length().unwrap_or(0).max(0);
                for i in 0..n {
                    if found.len() >= budget_nodes {
                        break;
                    }
                    if let Ok(r) = hits.GetElement(i).and_then(|e| e.CachedBoundingRectangle()) {
                        let r = rect(r.left, r.top, r.right, r.bottom);
                        if r[2] > 0.0 && r[3] > 0.0 && !found.contains(&r) {
                            found.push(r);
                        }
                    }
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
