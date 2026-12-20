//! The user-input monitor: WH_KEYBOARD_LL and WH_MOUSE_LL on a thread of its
//! own with a message loop. Every event is passed on (CallNextHookEx); a copy
//! goes to the session through a channel, via [`crate::hooks`]. Esc twice
//! stops everything; other user input while the agent works takes over.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use freefall_client_core::safety::UserEvent;
use windows::Win32::Foundation::{HINSTANCE, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, GetMessageW, HC_ACTION, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, PostThreadMessageW,
    SetWindowsHookExW, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_QUIT,
};

/// Key edges for push to talk (also `crate::hooks::KeyEdge`).
pub use crate::hooks::KeyEdge;
use crate::hooks::{self, ModTracker, Pumped};

static SINK: OnceLock<Mutex<Option<Sender<UserEvent>>>> = OnceLock::new();
/// The key-edge observer of [`Monitor::start_with_keys`]. It runs on the
/// hook thread, so it must only send on a channel (LowLevelHooksTimeout
/// silently unhooks a slow hook).
type KeyObserver = Box<dyn Fn(KeyEdge) + Send>;
static KEYS: OnceLock<Mutex<Option<KeyObserver>>> = OnceLock::new();
/// The modifiers held, followed on the hook thread.
static MODS: Mutex<ModTracker> = Mutex::new(ModTracker(0));
/// Set when GetMessageW fails on the hook thread (the hooks are gone).
static LOST: AtomicBool = AtomicBool::new(false);
/// Whether user events go to the session channel ([`Monitor::set_forwarding`]).
/// Key edges and the user-input count do not depend on it.
static FORWARD: AtomicBool = AtomicBool::new(true);
static CLOCK: OnceLock<Instant> = OnceLock::new();

fn now() -> f64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_secs_f64()
}

/// Key or button presses and scrolls by the user (not the agent's own
/// tagged input), counted on the hook thread. Drive mode reads it between
/// typed characters to stop a long line at once (`keys::TypingWatch`); the
/// events still go to the session, which decides Esc twice or a takeover.
static USER_INPUT: AtomicU64 = AtomicU64::new(0);

/// The user-input count; `u64::MAX` once the hooks are lost (Esc twice can
/// no longer be seen, so typing stops).
pub fn user_input_count() -> u64 {
    if LOST.load(Ordering::SeqCst) {
        return u64::MAX;
    }
    USER_INPUT.load(Ordering::SeqCst)
}

fn forward(e: Option<UserEvent>, talk_key: bool) {
    // The talk chord's keys are the user talking, not taking over: neither
    // counted nor passed to the session.
    if talk_key {
        return;
    }
    if let Some(e) = &e
        && hooks::counts_as_user_input(e)
    {
        USER_INPUT.fetch_add(1, Ordering::SeqCst);
    }
    if !FORWARD.load(Ordering::SeqCst) {
        return;
    }
    if let (Some(e), Some(sink)) = (e, SINK.get())
        && let Ok(guard) = sink.lock()
        && let Some(tx) = guard.as_ref()
    {
        let _ = tx.send(e);
    }
}

/// Runs a hook's body; a panic is caught (it would abort the process
/// across the `extern "system"` boundary and take every hook down with
/// it). The process's panic hook has already noted it.
fn guarded(body: impl FnOnce()) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body));
}

/// The lock now, also after a panic poisoned it (the hook's state is a
/// few flags, still usable), or None when another thread holds it.
fn try_lock_any<T>(m: &std::sync::Mutex<T>) -> Option<std::sync::MutexGuard<'_, T>> {
    match m.try_lock() {
        Ok(g) => Some(g),
        Err(std::sync::TryLockError::Poisoned(p)) => Some(p.into_inner()),
        Err(std::sync::TryLockError::WouldBlock) => None,
    }
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: HC_ACTION, so lparam is the hook's struct.
        guarded(|| unsafe { keyboard_event(wparam, lparam) });
    }
    // SAFETY: always pass the event on; the monitor never swallows input.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// # Safety
/// For HC_ACTION only: `lparam` points to a KBDLLHOOKSTRUCT.
unsafe fn keyboard_event(wparam: WPARAM, lparam: LPARAM) {
    // SAFETY: for HC_ACTION, lparam points to a KBDLLHOOKSTRUCT.
    let k = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
    let (edge, held) = match try_lock_any(&MODS) {
        Some(mut mods) => {
            let edge = hooks::key_edge(wparam.0 as u32, k.vkCode, k.flags.0, k.dwExtraInfo, &mut mods);
            (edge, mods.0)
        }
        None => (None, 0),
    };
    if let (Some(edge), Some(keys)) = (edge, KEYS.get())
        && let Some(guard) = try_lock_any(keys)
        && let Some(observe) = guard.as_ref()
    {
        observe(edge);
    }
    let talk_key = hooks::is_talk_key(k.vkCode, held, hooks::talk_chord());
    forward(
        hooks::keyboard(wparam.0 as u32, k.vkCode, k.dwExtraInfo, now()),
        talk_key,
    );
}

unsafe extern "system" fn mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: HC_ACTION, so lparam is the hook's struct.
        guarded(|| unsafe { mouse_event(wparam, lparam) });
    }
    // SAFETY: as above.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// # Safety
/// For HC_ACTION only: `lparam` points to a MSLLHOOKSTRUCT.
unsafe fn mouse_event(wparam: WPARAM, lparam: LPARAM) {
    // SAFETY: for HC_ACTION, lparam points to an MSLLHOOKSTRUCT.
    let m = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
    // The point lets the Assistive tolerance measure travel, in pixels
    // at 100% scale (the hook reports physical pixels).
    let e = hooks::mouse(wparam.0 as u32, m.dwExtraInfo, now()).map(|mut e| {
        e.at = Some(hooks::logical_point(m.pt.x, m.pt.y, dpi_at(m.pt)));
        e
    });
    forward(e, false);
}

/// The DPI of the monitor under `pt`, on the hook thread. The monitor's
/// DPI is kept for a moment so a burst of moves costs one MonitorFromPoint
/// each; it is read again when the pointer changes monitor, and every
/// couple of seconds (the scale can change in Settings).
fn dpi_at(pt: POINT) -> u32 {
    thread_local! {
        static LAST: std::cell::Cell<(isize, u32, f64)> = const { std::cell::Cell::new((0, 0, f64::NEG_INFINITY)) };
    }
    // SAFETY: plain reads with a point by value and locals for the output.
    unsafe {
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let t = now();
        let (last, dpi, at) = LAST.with(|c| c.get());
        if last == mon.0 as isize && t - at < 2.0 {
            return dpi;
        }
        let (mut x, mut y) = (0u32, 0u32);
        let dpi = match GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut x, &mut y) {
            Ok(()) => x,
            Err(_) => 0,
        };
        LAST.with(|c| c.set((mon.0 as isize, dpi, t)));
        dpi
    }
}

pub struct Monitor {
    rx: Receiver<UserEvent>,
    thread: u32,
}

impl Monitor {
    /// [`Monitor::start`], and every key edge to `observer` (the app's push
    /// to talk). The observer runs on the hook thread: it must only send on
    /// a channel.
    pub fn start_with_keys(observer: KeyObserver) -> Result<Monitor, String> {
        let keys = KEYS.get_or_init(|| Mutex::new(None));
        *keys.lock().map_err(|_| "monitor: poisoned")? = Some(observer);
        Monitor::start()
    }

    /// Install both hooks. One monitor per process.
    pub fn start() -> Result<Monitor, String> {
        let (tx, rx) = channel();
        let sink = SINK.get_or_init(|| Mutex::new(None));
        *sink.lock().map_err(|_| "monitor: poisoned")? = Some(tx);
        now();
        let (ready_tx, ready_rx) = channel::<Result<u32, String>>();
        std::thread::Builder::new()
            .name("freefall-input-monitor".into())
            .spawn(move || {
                // SAFETY: hooks are installed and removed on this thread, which
                // runs the message loop they need.
                unsafe {
                    let module = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
                    let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard), module, 0);
                    let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse), module, 0);
                    let (kb, ms) = match (kb, ms) {
                        (Ok(kb), Ok(ms)) => (kb, ms),
                        (kb, ms) => {
                            if let Ok(h) = kb {
                                let _ = UnhookWindowsHookEx(h);
                            }
                            if let Ok(h) = ms {
                                let _ = UnhookWindowsHookEx(h);
                            }
                            let _ = ready_tx.send(Err("monitor: cannot install the low-level hooks".into()));
                            return;
                        }
                    };
                    let _ = ready_tx.send(Ok(GetCurrentThreadId()));
                    let mut msg = MSG::default();
                    loop {
                        match hooks::pumped(GetMessageW(&mut msg, None, 0, 0).0) {
                            Pumped::Message => {
                                let _ = TranslateMessage(&msg);
                                DispatchMessageW(&msg);
                            }
                            Pumped::Quit => break,
                            Pumped::Failed => {
                                // Never spin on -1: end the loop and stop the session.
                                LOST.store(true, Ordering::SeqCst);
                                break;
                            }
                        }
                    }
                    let _ = UnhookWindowsHookEx(kb);
                    let _ = UnhookWindowsHookEx(ms);
                }
            })
            .map_err(|e| format!("monitor: {e}"))?;
        let thread = ready_rx
            .recv_timeout(Duration::from_secs(5))
            .map_err(|_| "monitor: hook thread did not start")??;
        Ok(Monitor { rx, thread })
    }

    /// Whether user events are kept for [`drain`](Self::drain). An app
    /// that keeps the hooks for its whole run (for its key edges) turns
    /// this off while no session reads them, so they never pile up.
    pub fn set_forwarding(&self, on: bool) {
        FORWARD.store(on, Ordering::SeqCst);
        if !on {
            while self.rx.try_recv().is_ok() {}
        }
    }

    /// Drop the user events kept so far. Unlike [`drain`](Self::drain) it
    /// keeps a lost-hooks report for the next drain (the Esc-twice
    /// fail-safe is never thrown away).
    pub fn discard(&self) {
        while self.rx.try_recv().is_ok() {}
    }

    /// Everything the user did since the last call. If the hook thread died,
    /// Esc twice can no longer be seen: report it as pressed (fail-safe).
    pub fn drain(&self) -> Vec<UserEvent> {
        let mut events: Vec<UserEvent> = self.rx.try_iter().collect();
        if LOST.swap(false, Ordering::SeqCst) {
            events.extend(hooks::hooks_lost(now()));
        }
        events
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        if let Some(sink) = SINK.get()
            && let Ok(mut g) = sink.lock()
        {
            *g = None;
        }
        if let Some(keys) = KEYS.get()
            && let Ok(mut g) = keys.lock()
        {
            *g = None;
        }
        // SAFETY: ends the hook thread's message loop; it unhooks itself.
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}
