//! The system seams the session worker (P1) installs on its `Client` and its
//! capture, all built on the worker thread (they are not Send):
//!
//! - `open` (F31): [`opener`], the Windows launcher.
//! - `copy` (F32): [`clipboard`], PNG plus CF_DIBV5.
//! - Password masking (F27): [`MaskFilter`], run on every frame before it
//!   is encoded. A focused password field is blacked out; an unknown focus
//!   holds the frame (`frames_held`); a bounded background scan finds the
//!   other password fields of the windows in the frame, refreshed on its
//!   own cadence so the per-frame cost is one focus read.
//! - The frame gate and cadence (F28): [`frame_gate`] and [`Cadence`].
//!
//! The scheduling logic is pure and tested with fakes; the UI Automation
//! reads are `freefall_windows::win::secure_scan`.

use freefall_windows::frame::Bgra;
use freefall_windows::frame_gate::{DEFAULT_THRESHOLD, FrameGate};
use freefall_windows::secure_mask::{self, FocusProbe};
use freefall_windows::winlist::{self, RawWindow};

use crate::contracts::Clock;

// --- Password masking -----------------------------------------------------

/// The reads the mask needs, so the schedule is tested without UI Automation.
pub trait SecureProbe {
    fn focus(&mut self) -> FocusProbe;
    /// Password fields of the windows in `region`, global `[x, y, w, h]`.
    fn scan(&mut self, region: [f64; 4]) -> Vec<[f64; 4]>;
}

/// How often the background scan runs, and how long its result is fresh.
pub const SCAN_EVERY_MS: u64 = 1000;
pub const SCAN_FRESH_MS: u64 = 3000;

/// The per-frame password mask (the capture's filter).
pub struct MaskFilter<P: SecureProbe, C: Clock> {
    probe: P,
    clock: C,
    scanned: Vec<[f64; 4]>,
    scanned_at: Option<u64>,
    scanned_region: Option<[f64; 4]>,
    /// Frames held in a row (the UI shows it; 0 after a sent frame).
    pub held_in_a_row: u32,
}

impl<P: SecureProbe, C: Clock> MaskFilter<P, C> {
    pub fn new(probe: P, clock: C) -> Self {
        MaskFilter {
            probe,
            clock,
            scanned: Vec::new(),
            scanned_at: None,
            scanned_region: None,
            held_in_a_row: 0,
        }
    }

    /// Whether the background scan is due for `region` at `now`.
    pub fn scan_due(&self, region: [f64; 4], now: u64) -> bool {
        match self.scanned_at {
            None => true,
            Some(at) => self.scanned_region != Some(region) || now.saturating_sub(at) >= SCAN_EVERY_MS || now < at,
        }
    }

    /// One frame of `region`: Ok with the password fields painted black, or
    /// Err(reason) to hold it back (the capture reports `frames_held`).
    pub fn filter(&mut self, img: &mut Bgra, region: [f64; 4]) -> Result<(), String> {
        let now = self.clock.now_ms();
        let focus = self.probe.focus();
        if self.scan_due(region, now) {
            self.scanned = self.probe.scan(region);
            self.scanned_at = Some(now);
            self.scanned_region = Some(region);
        }
        let fresh = self.scanned_at.is_some_and(|at| now >= at && now - at <= SCAN_FRESH_MS);
        let r = secure_mask::apply(img, region, focus, &self.scanned, fresh);
        match r {
            Ok(()) => self.held_in_a_row = 0,
            Err(_) => self.held_in_a_row += 1,
        }
        r
    }
}

/// Which top-level windows the background scan walks: on screen, over the
/// region, not the shell and not Freefall's own; topmost first, at most
/// `max`.
/// Two rects (x, y, w, h) share any area.
pub fn overlaps(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

pub fn scan_targets(raws: &[RawWindow], region: [f64; 4], own_pid: u32, max: usize) -> Vec<isize> {
    raws.iter()
        .filter(|w| w.on_screen() && w.pid != own_pid && !winlist::is_shell_window(&w.class))
        .filter(|w| secure_mask::clip(w.rect(), region).is_some())
        .map(|w| w.hwnd)
        .take(max)
        .collect()
}

/// How many windows one scan walks.
pub const SCAN_WINDOWS: usize = 12;

// --- Frame gate and cadence -----------------------------------------------

/// A frame goes out at least this often even when nothing changed (the
/// session worker's capture and the self-test use the same gate).
pub const HEARTBEAT_MS: u64 = 3000;

/// The gate the app's capture uses (256x160 luma, threshold 6, heartbeat).
pub fn frame_gate() -> FrameGate {
    FrameGate::new(DEFAULT_THRESHOLD, HEARTBEAT_MS)
}

/// When the next frame is taken (F28): 1 fps while idle, at once after the
/// brain acknowledged commands (the screen it acted on), and the live fps
/// while Live runs.
#[derive(Debug, Clone, PartialEq)]
pub struct Cadence {
    pub live_fps: Option<f64>,
    last_ms: Option<u64>,
    ack_pending: bool,
}

pub const IDLE_FRAME_MS: u64 = 1000;
/// Never faster than this, whatever Live asks.
pub const MIN_FRAME_MS: u64 = 100;

impl Default for Cadence {
    fn default() -> Self {
        Cadence::new()
    }
}

impl Cadence {
    pub fn new() -> Self {
        Cadence {
            live_fps: None,
            last_ms: None,
            ack_pending: false,
        }
    }

    /// Command results went out: the next frame shows their effect.
    pub fn on_ack(&mut self) {
        self.ack_pending = true;
    }

    /// live.state's fps (None or 0 when Live stops).
    pub fn set_live_fps(&mut self, fps: Option<f64>) {
        self.live_fps = fps.filter(|f| f.is_finite() && *f > 0.0);
    }

    fn interval_ms(&self) -> u64 {
        match self.live_fps {
            Some(f) => ((1000.0 / f) as u64).max(MIN_FRAME_MS),
            None => IDLE_FRAME_MS,
        }
    }

    /// Milliseconds until the next capture (0: now).
    pub fn wait_ms(&self, now: u64) -> u64 {
        let Some(last) = self.last_ms else { return 0 };
        if self.ack_pending || now < last {
            return 0;
        }
        self.interval_ms().saturating_sub(now - last)
    }

    /// A capture was taken at `now`.
    pub fn taken(&mut self, now: u64) {
        self.last_ms = Some(now);
        self.ack_pending = false;
    }
}

// --- Windows --------------------------------------------------------------

#[cfg(windows)]
pub use win::*;

#[cfg(windows)]
mod win {
    use std::time::Duration;

    use freefall_client_core::Client;
    use freefall_client_core::backend::{Clipboard, Opener};
    use freefall_client_core::transport::Transport;
    use freefall_windows::secure_mask::FocusProbe;
    use freefall_windows::win::capture::FrameFilter;
    use freefall_windows::win::clipboard_image::WinClipboard;
    use freefall_windows::win::launch::WinOpener;
    use freefall_windows::win::probe;
    use freefall_windows::win::secure_scan::{FOCUS_TIMEOUT, SCAN_DEADLINE, SCAN_NODES, SecureScan};

    use super::{MaskFilter, SCAN_WINDOWS, SecureProbe, scan_targets};
    use crate::contracts::SystemClock;

    /// The real reads: UI Automation on the capture thread.
    pub struct UiaProbe {
        scan: SecureScan,
    }

    impl UiaProbe {
        pub fn new() -> Result<Self, String> {
            Ok(UiaProbe {
                scan: SecureScan::new()?,
            })
        }
    }

    impl SecureProbe for UiaProbe {
        fn focus(&mut self) -> FocusProbe {
            self.scan.focus(FOCUS_TIMEOUT)
        }
        fn scan(&mut self, region: [f64; 4]) -> Vec<[f64; 4]> {
            let own = freefall_windows::own_windows::own_pid();
            let hwnds = scan_targets(&probe::raw_windows(), region, own, SCAN_WINDOWS);
            self.scan.scan(&hwnds, SCAN_NODES, SCAN_DEADLINE)
        }
    }

    /// The launcher for `client.set_opener`.
    pub fn opener() -> Box<dyn Opener> {
        Box::new(WinOpener::new())
    }

    /// The clipboard writer for `client.set_clipboard`.
    pub fn clipboard() -> Box<dyn Clipboard> {
        Box::new(WinClipboard::new())
    }

    /// Both, on a session's client.
    pub fn install<T: Transport>(client: &mut Client<T>) {
        client.set_opener(opener());
        client.set_clipboard(clipboard());
    }

    /// The password mask as `WinCapture::set_filter` takes it. Built on the
    /// capture thread (COM initialized there by `win::init`).
    pub fn mask_filter() -> Result<FrameFilter, String> {
        let mut m = MaskFilter::new(UiaProbe::new()?, SystemClock);
        Ok(Box::new(move |img, region| m.filter(img, region)))
    }

    /// The draw gate's password-field check (DrawGate::with_secure_check):
    /// true when a password field lies under the rect (global pixels, x y w
    /// h). Runs on the session worker; the scanner is made there, once. A
    /// scanner that cannot start refuses every drawing (fails closed).
    pub fn secure_check() -> Box<dyn Fn([f64; 4]) -> bool + Send> {
        Box::new(|rect| {
            thread_local! {
                static SCAN: std::cell::RefCell<Option<Result<SecureScan, String>>> =
                    const { std::cell::RefCell::new(None) };
            }
            SCAN.with(|s| {
                let mut s = s.borrow_mut();
                let scan = s.get_or_insert_with(SecureScan::new);
                match scan {
                    Ok(scan) => {
                        let own = freefall_windows::own_windows::own_pid();
                        let hwnds = scan_targets(&probe::raw_windows(), rect, own, SCAN_WINDOWS);
                        scan.scan(&hwnds, SCAN_NODES, SCAN_DEADLINE)
                            .iter()
                            .any(|f| super::overlaps(*f, rect))
                    }
                    Err(_) => true,
                }
            })
        })
    }

    /// For the diagnostics: how long a focus read takes here.
    pub fn focus_read_ms() -> Option<u128> {
        let s = SecureScan::new().ok()?;
        let t = std::time::Instant::now();
        let _ = s.focus(Duration::from_millis(500));
        Some(t.elapsed().as_millis())
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn rects_overlap_only_when_they_share_area() {
        assert!(super::overlaps([0.0, 0.0, 10.0, 10.0], [5.0, 5.0, 10.0, 10.0]));
        assert!(!super::overlaps([0.0, 0.0, 10.0, 10.0], [10.0, 0.0, 5.0, 5.0]));
        assert!(!super::overlaps([0.0, 0.0, 10.0, 10.0], [0.0, 20.0, 5.0, 5.0]));
    }
    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    #[derive(Clone, Default)]
    struct FakeClock(Arc<AtomicU64>);
    impl Clock for FakeClock {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    #[derive(Clone)]
    struct FakeProbe {
        focus: Rc<RefCell<FocusProbe>>,
        fields: Rc<RefCell<Vec<[f64; 4]>>>,
        scans: Rc<RefCell<u32>>,
    }
    impl SecureProbe for FakeProbe {
        fn focus(&mut self) -> FocusProbe {
            self.focus.borrow().clone()
        }
        fn scan(&mut self, _region: [f64; 4]) -> Vec<[f64; 4]> {
            *self.scans.borrow_mut() += 1;
            self.fields.borrow().clone()
        }
    }

    const REGION: [f64; 4] = [0.0, 0.0, 100.0, 100.0];

    fn white() -> Bgra {
        Bgra {
            width: 100,
            height: 100,
            data: vec![255; 100 * 100 * 4],
        }
    }
    fn black_at(img: &Bgra, x: usize, y: usize) -> bool {
        img.data[(y * 100 + x) * 4..(y * 100 + x) * 4 + 4] == [0, 0, 0, 255]
    }

    #[test]
    fn the_mask_blacks_out_fields_holds_unknown_and_scans_on_its_cadence() {
        let clock = FakeClock::default();
        let probe = FakeProbe {
            focus: Rc::new(RefCell::new(FocusProbe::Password([10.0, 10.0, 20.0, 10.0]))),
            fields: Rc::new(RefCell::new(vec![[50.0, 50.0, 10.0, 10.0]])),
            scans: Rc::new(RefCell::new(0)),
        };
        let mut m = MaskFilter::new(probe.clone(), clock.clone());
        let mut img = white();
        m.filter(&mut img, REGION).unwrap();
        assert!(black_at(&img, 15, 15), "focused field");
        assert!(black_at(&img, 55, 55), "scanned field");
        assert!(!black_at(&img, 5, 5));
        assert_eq!(*probe.scans.borrow(), 1);

        // Within a second: no new scan, the last fields still masked.
        clock.0.store(500, Ordering::SeqCst);
        *probe.focus.borrow_mut() = FocusProbe::NotPassword;
        let mut img = white();
        m.filter(&mut img, REGION).unwrap();
        assert!(!black_at(&img, 15, 15) && black_at(&img, 55, 55));
        assert_eq!(*probe.scans.borrow(), 1);

        // A second later the scan runs again; the field went away.
        clock.0.store(1500, Ordering::SeqCst);
        probe.fields.borrow_mut().clear();
        let mut img = white();
        m.filter(&mut img, REGION).unwrap();
        assert_eq!(*probe.scans.borrow(), 2);
        assert!(!black_at(&img, 55, 55));

        // Another region scans at once.
        assert!(m.scan_due([0.0, 0.0, 50.0, 50.0], 1600));
        assert!(!m.scan_due(REGION, 1600));

        // Unknown focus: held, and counted.
        *probe.focus.borrow_mut() = FocusProbe::Unknown;
        let mut img = white();
        assert!(m.filter(&mut img, REGION).is_err());
        assert!(m.filter(&mut img, REGION).is_err());
        assert_eq!(m.held_in_a_row, 2);
        assert!(!black_at(&img, 15, 15), "a held frame is not painted (and never sent)");
        *probe.focus.borrow_mut() = FocusProbe::NotPassword;
        m.filter(&mut img, REGION).unwrap();
        assert_eq!(m.held_in_a_row, 0);
    }

    #[test]
    fn scan_targets_are_visible_foreign_windows_over_the_region() {
        let w = |hwnd: isize, pid: u32, bounds: [i32; 4], class: &str| RawWindow {
            hwnd,
            pid,
            visible: true,
            bounds,
            class: class.into(),
            ..Default::default()
        };
        let mut hidden = w(5, 10, [0, 0, 50, 50], "X");
        hidden.visible = false;
        let mut minimized = w(6, 10, [0, 0, 50, 50], "X");
        minimized.iconic = true;
        let raws = vec![
            w(1, 10, [0, 0, 50, 50], "Notepad"),
            w(2, 99, [0, 0, 50, 50], "FreefallBox"),
            w(3, 11, [500, 500, 600, 600], "Far"),
            w(4, 12, [0, 0, 1920, 1080], "Progman"),
            hidden,
            minimized,
            w(7, 13, [90, 90, 200, 200], "Chrome_WidgetWin_1"),
        ];
        assert_eq!(scan_targets(&raws, REGION, 99, 12), vec![1, 7]);
        assert_eq!(scan_targets(&raws, REGION, 99, 1), vec![1]);
    }

    #[test]
    fn cadence_idle_ack_and_live() {
        let mut c = Cadence::new();
        assert_eq!(c.wait_ms(0), 0, "first frame now");
        c.taken(1000);
        assert_eq!(c.wait_ms(1200), 800, "idle: 1 fps");
        assert_eq!(c.wait_ms(2500), 0);
        c.on_ack();
        assert_eq!(c.wait_ms(1001), 0, "after an ack: now");
        c.taken(1001);
        c.set_live_fps(Some(4.0));
        assert_eq!(c.wait_ms(1101), 150);
        c.set_live_fps(Some(100.0));
        assert_eq!(c.wait_ms(1001), MIN_FRAME_MS, "capped");
        c.set_live_fps(Some(0.0));
        assert_eq!(c.live_fps, None);
        assert_eq!(c.wait_ms(500), 0, "clock went back");
        let mut g = frame_gate();
        let img = white();
        assert_eq!(g.check(&img, 0), Some(None), "first frame whole");
        assert_eq!(g.check(&img, 10), None, "unchanged: skipped");
        assert_eq!(g.check(&img, HEARTBEAT_MS + 1), Some(None), "heartbeat");
    }
}
