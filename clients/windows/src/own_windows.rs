//! Freefall's own windows (the tray app's command box, pill, overlay and
//! pages), so Drive never clicks them (F25, RT-06): a click that would land
//! on one is refused unless the window lets clicks through to the app
//! below. The app registers each top-level window it creates; the drive
//! backend asks [`blocks_click`] with the window under the point.
//!
//! The overlay is click-through except where it takes clicks itself (the
//! label pill's Stop button, a drawing's close button): those rectangles
//! come from [`set_taking_clicks`], per source, in global pixels.
//!
//! Pure and process-wide (a mutex-guarded registry); no Win32 calls.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};

#[derive(Debug, Default)]
struct Registry {
    /// Top-level window handle -> click-through.
    windows: HashMap<isize, bool>,
    /// Rectangles `[x, y, w, h]` (global pixels) that take clicks, per source.
    taking: HashMap<String, Vec<[i32; 4]>>,
}

fn registry() -> &'static Mutex<Registry> {
    static R: OnceLock<Mutex<Registry>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(Registry::default()))
}

fn with<T>(f: impl FnOnce(&mut Registry) -> T) -> T {
    // A poisoned lock still holds a usable registry: never panic in input paths.
    let mut g = registry().lock().unwrap_or_else(|e| e.into_inner());
    f(&mut g)
}

/// One of our top-level windows. `click_through`: clicks pass to the app
/// below (the overlay), except on rectangles from [`set_taking_clicks`].
pub fn register(hwnd: isize, click_through: bool) {
    with(|r| r.windows.insert(hwnd, click_through));
}

pub fn unregister(hwnd: isize) {
    with(|r| r.windows.remove(&hwnd));
}

/// The rectangles (global pixels) where `source` takes clicks itself; an
/// empty list removes them.
pub fn set_taking_clicks(source: &str, rects: Vec<[i32; 4]>) {
    with(|r| {
        if rects.is_empty() {
            r.taking.remove(source);
        } else {
            r.taking.insert(source.to_string(), rects);
        }
    });
}

/// Whether a click at `pt` on `hwnd_at_point` (the top-level window under
/// it) may go out. None: not our window. Some(true): refuse (our window
/// takes the click). Some(false): our window, but click-through there, so
/// the click reaches the app below.
pub fn blocks_click(hwnd_at_point: isize, pt: (i32, i32)) -> Option<bool> {
    with(|r| {
        let through = *r.windows.get(&hwnd_at_point)?;
        if !through {
            return Some(true);
        }
        let hit = r.taking.values().flatten().any(|rc| contains(*rc, pt));
        Some(hit)
    })
}

/// Any registered window (for window lists that must leave us out).
pub fn is_own(hwnd: isize) -> bool {
    with(|r| r.windows.contains_key(&hwnd))
}

/// This process's id: Private-mode window lists and app pickers leave it out.
pub fn own_pid() -> u32 {
    std::process::id()
}

fn contains(r: [i32; 4], (x, y): (i32, i32)) -> bool {
    let (x0, y0) = (r[0] as i64, r[1] as i64);
    let (x, y) = (x as i64, y as i64);
    x >= x0 && y >= y0 && x < x0 + r[2] as i64 && y < y0 + r[3] as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn our_windows_refuse_clicks_unless_click_through() {
        // Handles no real window uses (negative), so the registry is ours alone.
        let (boxed, overlay, other) = (-101, -102, -103);
        register(boxed, false);
        register(overlay, true);
        assert_eq!(blocks_click(other, (5, 5)), None, "not ours");
        assert_eq!(blocks_click(boxed, (5, 5)), Some(true));
        assert_eq!(blocks_click(overlay, (5, 5)), Some(false), "passes through");
        set_taking_clicks("pill-test", vec![[0, 0, 10, 10]]);
        assert_eq!(blocks_click(overlay, (5, 5)), Some(true), "the pill takes it");
        assert_eq!(blocks_click(overlay, (10, 5)), Some(false), "right edge is outside");
        set_taking_clicks("pill-test", vec![]);
        assert_eq!(blocks_click(overlay, (5, 5)), Some(false));
        assert!(is_own(boxed));
        unregister(boxed);
        unregister(overlay);
        assert_eq!(blocks_click(boxed, (5, 5)), None);
        assert_eq!(own_pid(), std::process::id());
    }
}
