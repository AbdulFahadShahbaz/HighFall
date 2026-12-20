//! The app's low-level input hooks, owned by the app for its whole run (as
//! the Mac's global key monitor): push to talk, single Esc, Esc on the
//! pill, Esc twice and takeover all need them before any session opens.
//! Sessions reuse the same hooks; nothing installs them twice.
//!
//! OS-neutral and tested with fakes; the Windows monitor plugs in through
//! [`Forwarding`] (`win_factory`).

use std::sync::{Arc, Mutex};

/// A hook monitor whose user events reach a session only while one reads
/// them (key edges go to the app all the time).
pub trait Forwarding: Send {
    /// Keep user events for the session (true) or drop them (false).
    fn set_forwarding(&self, on: bool);
    /// Drop the events kept so far.
    fn discard(&self);
}

type Starter<M> = Box<dyn FnMut() -> Result<M, String> + Send>;

struct Slot<M> {
    hooks: Option<Arc<Mutex<M>>>,
    start: Starter<M>,
}

/// Starts the hooks once and hands the same ones to everyone after. A
/// failed start is tried again on the next [`ensure`](Self::ensure).
pub struct HookOwner<M> {
    slot: Arc<Mutex<Slot<M>>>,
}

impl<M> Clone for HookOwner<M> {
    fn clone(&self) -> Self {
        HookOwner {
            slot: self.slot.clone(),
        }
    }
}

impl<M: Forwarding + 'static> HookOwner<M> {
    pub fn new(start: Starter<M>) -> Self {
        HookOwner {
            slot: Arc::new(Mutex::new(Slot { hooks: None, start })),
        }
    }

    /// The hooks, started now if they are not running yet. A fresh start
    /// forwards nothing until a session opens a [`SessionTap`].
    pub fn ensure(&self) -> Result<Arc<Mutex<M>>, String> {
        let mut slot = self.slot.lock().map_err(|_| "hooks: poisoned")?;
        if let Some(h) = &slot.hooks {
            return Ok(h.clone());
        }
        let m = (slot.start)()?;
        m.set_forwarding(false);
        let h = Arc::new(Mutex::new(m));
        slot.hooks = Some(h.clone());
        Ok(h)
    }

    pub fn started(&self) -> bool {
        self.slot.lock().map(|s| s.hooks.is_some()).unwrap_or(false)
    }
}

/// A session's view of the hooks: user events from before it are dropped,
/// and events are kept for it only while it lives (dropping the session's
/// client drops the tap, which stops forwarding again).
///
/// Forwarding is one switch, so at most one tap may live at a time: the
/// worker closes a session (dropping its client and tap) before it opens
/// the next one. An old tap dropped after a new one opened would leave the
/// new session deaf to Esc twice.
pub struct SessionTap<M: Forwarding> {
    hooks: Arc<Mutex<M>>,
}

impl<M: Forwarding> SessionTap<M> {
    pub fn open(hooks: Arc<Mutex<M>>) -> Self {
        if let Ok(m) = hooks.lock() {
            m.discard();
            m.set_forwarding(true);
        }
        SessionTap { hooks }
    }

    pub fn hooks(&self) -> &Arc<Mutex<M>> {
        &self.hooks
    }
}

impl<M: Forwarding> Drop for SessionTap<M> {
    fn drop(&mut self) {
        if let Ok(m) = self.hooks.lock() {
            m.set_forwarding(false);
            m.discard();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

    #[derive(Default)]
    struct FakeHooks {
        forwarding: Arc<AtomicBool>,
        discards: Arc<AtomicU32>,
    }
    impl Forwarding for FakeHooks {
        fn set_forwarding(&self, on: bool) {
            self.forwarding.store(on, Ordering::SeqCst);
        }
        fn discard(&self) {
            self.discards.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn the_hooks_start_once_at_startup_and_sessions_reuse_them() {
        let starts = Arc::new(AtomicU32::new(0));
        let forwarding = Arc::new(AtomicBool::new(true));
        let (s, f) = (starts.clone(), forwarding.clone());
        let owner = HookOwner::new(Box::new(move || {
            s.fetch_add(1, Ordering::SeqCst);
            Ok(FakeHooks {
                forwarding: f.clone(),
                ..Default::default()
            })
        }));
        assert!(!owner.started());
        // The app, at startup: the talk chord works before any session.
        let app = owner.ensure().unwrap();
        assert!(!forwarding.load(Ordering::SeqCst), "no session: nothing kept");
        // The session factory (a clone on the session thread), twice.
        let factory = owner.clone();
        let first = factory.ensure().unwrap();
        let second = factory.ensure().unwrap();
        assert_eq!(starts.load(Ordering::SeqCst), 1, "never installed twice");
        assert!(Arc::ptr_eq(&app, &first) && Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn a_failed_start_is_tried_again() {
        let tries = Arc::new(AtomicU32::new(0));
        let t = tries.clone();
        let owner = HookOwner::new(Box::new(move || {
            if t.fetch_add(1, Ordering::SeqCst) == 0 {
                Err("monitor: cannot install the low-level hooks".into())
            } else {
                Ok(FakeHooks::default())
            }
        }));
        assert!(owner.ensure().is_err());
        assert!(owner.ensure().is_ok());
        assert!(owner.ensure().is_ok());
        assert_eq!(tries.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_session_hears_user_input_only_while_it_lives() {
        let hooks = FakeHooks::default();
        let (forwarding, discards) = (hooks.forwarding.clone(), hooks.discards.clone());
        hooks.set_forwarding(false);
        let hooks = Arc::new(Mutex::new(hooks));
        let tap = SessionTap::open(hooks.clone());
        assert!(forwarding.load(Ordering::SeqCst));
        assert_eq!(
            discards.load(Ordering::SeqCst),
            1,
            "input from before the session is dropped"
        );
        drop(tap);
        assert!(!forwarding.load(Ordering::SeqCst), "the session closed");
        assert_eq!(discards.load(Ordering::SeqCst), 2);
    }
}
