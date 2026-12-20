//! Host events to the UI thread. The session worker (P1) posts through a
//! [`UiSink`]; this one queues the event and wakes the UI thread once per
//! batch (PostMessageW(tray window, [`WM_APP_HOST`]) on Windows). The UI
//! thread drains the [`Inbox`] when the message arrives.
//!
//! The queue is pure (the wake is a closure); [`WinUiSink`] is
//! `#[cfg(windows)]`.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use crate::contracts::{HostEvent, UiSink};

/// WM_APP + 1: "host events are queued". wParam and lParam are 0.
pub const WM_APP_HOST: u32 = 0x8000 + 1;

#[derive(Default)]
struct Shared {
    events: Mutex<(VecDeque<HostEvent>, bool /* a wake is pending */)>,
}

/// The UI thread's end: take everything queued so far.
#[derive(Clone)]
pub struct Inbox(Arc<Shared>);

impl Inbox {
    /// Every queued event, oldest first. The next post wakes again.
    pub fn drain(&self) -> Vec<HostEvent> {
        let Ok(mut g) = self.0.events.lock() else {
            return Vec::new();
        };
        g.1 = false;
        g.0.drain(..).collect()
    }

    pub fn len(&self) -> usize {
        self.0.events.lock().map(|g| g.0.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// A [`UiSink`] that queues and calls `wake` once until the next drain.
pub struct QueueSink<W: Fn() + Send> {
    shared: Arc<Shared>,
    wake: W,
}

impl<W: Fn() + Send> QueueSink<W> {
    pub fn new(wake: W) -> (Self, Inbox) {
        let shared = Arc::new(Shared::default());
        (
            QueueSink {
                shared: shared.clone(),
                wake,
            },
            Inbox(shared),
        )
    }
}

impl<W: Fn() + Send> UiSink for QueueSink<W> {
    fn post(&self, e: HostEvent) {
        let wake = match self.shared.events.lock() {
            Ok(mut g) => {
                g.0.push_back(e);
                !std::mem::replace(&mut g.1, true)
            }
            Err(_) => false,
        };
        if wake {
            (self.wake)();
        }
    }
}

#[cfg(windows)]
pub use win::WinUiSink;

#[cfg(windows)]
mod win {
    use super::*;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

    /// The app's sink: a queue plus PostMessageW(`hwnd`, WM_APP_HOST).
    pub struct WinUiSink;

    impl WinUiSink {
        /// A sink that wakes the window `hwnd` (the tray's), and the inbox
        /// its window procedure drains on [`WM_APP_HOST`].
        pub fn create(hwnd: HWND) -> (Box<dyn UiSink>, Inbox) {
            let target = hwnd.0 as isize;
            let (sink, inbox) = QueueSink::new(move || {
                // SAFETY: posting to a window handle is allowed from any
                // thread; a closed window makes this a no-op error.
                unsafe {
                    let _ = PostMessageW(
                        Some(HWND(target as *mut std::ffi::c_void)),
                        WM_APP_HOST,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            });
            (Box::new(sink), inbox)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn one_wake_per_batch_in_order() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let w = wakes.clone();
        let (sink, inbox) = QueueSink::new(move || {
            w.fetch_add(1, Ordering::SeqCst);
        });
        sink.post(HostEvent::Say("a".into()));
        sink.post(HostEvent::Say("b".into()));
        assert_eq!(wakes.load(Ordering::SeqCst), 1);
        assert_eq!(inbox.len(), 2);
        let got: Vec<String> = inbox
            .drain()
            .into_iter()
            .map(|e| match e {
                HostEvent::Say(s) => s,
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(got, vec!["a", "b"]);
        assert!(inbox.is_empty());
        sink.post(HostEvent::TookOver);
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn posts_from_another_thread() {
        let (sink, inbox) = QueueSink::new(|| {});
        let sink: Box<dyn UiSink> = Box::new(sink);
        std::thread::spawn(move || {
            for i in 0..100 {
                sink.post(HostEvent::Notice(i.to_string()));
            }
        })
        .join()
        .unwrap();
        assert_eq!(inbox.drain().len(), 100);
    }
}
