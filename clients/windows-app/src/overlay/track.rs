//! Drawings follow their window (F26, W-DRAW): the overlay polls the rects
//! of the windows its drawings sit on at 8 Hz and moves the drawings by the
//! window's move; a closed window takes its drawings with it. The rule is
//! pure ([`Tracker`]); the Win32 rect read is [`window_rect`].

use std::collections::HashMap;

/// Poll period (8 Hz).
pub const POLL_MS: u64 = 125;
/// Windows parks minimized windows at -32000: not a move.
const MINIMIZED: i32 = -32_000;

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    Moved { hwnd: isize, dx: f64, dy: f64 },
    Gone { hwnd: isize },
}

/// A window's rect `[x, y, w, h]`, or None when it no longer exists.
pub type RectOf<'a> = &'a dyn Fn(isize) -> Option<[i32; 4]>;

#[derive(Clone, Debug, Default)]
pub struct Tracker {
    last: HashMap<isize, [i32; 4]>,
    last_poll: Option<u64>,
}

impl Tracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Check the anchored windows (at most every [`POLL_MS`]).
    pub fn poll(&mut self, anchors: &[isize], now_ms: u64, rect_of: RectOf) -> Vec<Change> {
        if self.last_poll.is_some_and(|t| now_ms < t + POLL_MS) {
            return vec![];
        }
        self.last_poll = Some(now_ms);
        self.last.retain(|h, _| anchors.contains(h));
        let mut out = vec![];
        for &h in anchors {
            match rect_of(h) {
                None => {
                    self.last.remove(&h);
                    out.push(Change::Gone { hwnd: h });
                }
                Some(r) if r[0] <= MINIMIZED || r[1] <= MINIMIZED => {} // minimized: hold
                Some(r) => {
                    if let Some(old) = self.last.insert(h, r) {
                        let (dx, dy) = ((r[0] - old[0]) as f64, (r[1] - old[1]) as f64);
                        if dx != 0.0 || dy != 0.0 {
                            out.push(Change::Moved { hwnd: h, dx, dy });
                        }
                    }
                }
            }
        }
        out
    }
}

/// The window's rect in physical pixels, None once it is gone.
#[cfg(windows)]
pub fn window_rect(hwnd: isize) -> Option<[i32; 4]> {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsWindow};
    let h = HWND(hwnd as *mut core::ffi::c_void);
    // SAFETY: IsWindow and GetWindowRect accept any handle value and only
    // read the window manager's state; `r` is a valid out pointer.
    unsafe {
        if !IsWindow(Some(h)).as_bool() {
            return None;
        }
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).ok()?;
        Some([r.left, r.top, r.right - r.left, r.bottom - r.top])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn moves_are_reported_once_and_closed_windows_go() {
        let rects = RefCell::new(HashMap::from([(1isize, [0, 0, 100, 100]), (2isize, [50, 50, 10, 10])]));
        let of = |h: isize| rects.borrow().get(&h).copied();
        let mut t = Tracker::new();
        assert!(t.poll(&[1, 2], 0, &of).is_empty(), "first sight is not a move");
        rects.borrow_mut().insert(1, [10, -5, 100, 100]);
        assert!(t.poll(&[1, 2], 100, &of).is_empty(), "8 Hz: too soon");
        assert_eq!(
            t.poll(&[1, 2], 125, &of),
            vec![Change::Moved {
                hwnd: 1,
                dx: 10.0,
                dy: -5.0
            }]
        );
        assert!(t.poll(&[1, 2], 250, &of).is_empty(), "no move, nothing");
        rects.borrow_mut().insert(1, [-32_000, -32_000, 160, 28]);
        assert!(t.poll(&[1, 2], 375, &of).is_empty(), "minimized holds");
        rects.borrow_mut().insert(1, [10, -5, 100, 100]);
        assert!(t.poll(&[1, 2], 500, &of).is_empty(), "restored where it was");
        rects.borrow_mut().remove(&2);
        assert_eq!(t.poll(&[1, 2], 625, &of), vec![Change::Gone { hwnd: 2 }]);
    }
}
