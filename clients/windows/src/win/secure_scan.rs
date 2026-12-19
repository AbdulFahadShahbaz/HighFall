//! UI Automation reads for password masking (F27). MINIMAL VERSION from the
//! P0 skeleton: P7 reads the focused element (IsPassword, BoundingRectangle,
//! with IUIAutomation2 timeouts) and scans the given windows for password
//! fields within a node and time budget. Until then the focus is Unknown,
//! so `secure_mask::decide` holds every frame it is asked about: the safe
//! side, never an unmasked frame.

use std::time::Duration;

use crate::secure_mask::FocusProbe;

#[derive(Debug, Default)]
pub struct SecureScan;

impl SecureScan {
    pub fn new() -> Result<Self, String> {
        Ok(SecureScan)
    }

    /// The focused element: a password field (and where), or not.
    pub fn focus(&self, _timeout: Duration) -> FocusProbe {
        FocusProbe::Unknown
    }

    /// Password fields of `hwnds`, `[x, y, w, h]` in global pixels.
    pub fn scan(&mut self, _hwnds: &[isize], _budget_nodes: usize, _deadline: Duration) -> Vec<[f64; 4]> {
        Vec::new()
    }
}
