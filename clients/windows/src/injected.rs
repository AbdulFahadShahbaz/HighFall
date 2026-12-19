//! When the agent last posted input, for the app's confirmation pill: a
//! "yes" that arrives while (or just after) the agent acts may be the
//! agent's own input, so it never counts as the user's (F08, RT-04).
//!
//! The input backends call [`mark_acting`] each time they post (SendInput
//! batches in drive mode, window messages in background mode); the pill asks
//! [`recently_acting`]. Pure and process-wide; the clock is [`now_ms`].

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

/// `u64::MAX`: never acted.
static LAST: AtomicU64 = AtomicU64::new(u64::MAX);
static CLOCK: OnceLock<Instant> = OnceLock::new();

/// Milliseconds on this process's monotonic clock.
pub fn now_ms() -> u64 {
    CLOCK.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// The agent posted input at `now_ms`.
pub fn mark_acting(now_ms: u64) {
    LAST.store(now_ms, Ordering::SeqCst);
}

/// The agent posted input within `grace_ms` before `now_ms` (or after it:
/// a clock read before the post still counts as acting).
pub fn recently_acting(now_ms: u64, grace_ms: u64) -> bool {
    acting_since(LAST.load(Ordering::SeqCst), now_ms, grace_ms)
}

/// The rule, for a given last post time.
pub fn acting_since(last: u64, now_ms: u64, grace_ms: u64) -> bool {
    last != u64::MAX && (last >= now_ms || now_ms - last <= grace_ms)
}

/// Forget the last post (a new session).
pub fn reset() {
    LAST.store(u64::MAX, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_yes_right_after_the_agent_acted_is_not_the_users() {
        assert!(!acting_since(u64::MAX, 10, 500), "never acted");
        assert!(acting_since(1_000, 1_200, 500));
        assert!(acting_since(1_000, 1_500, 500), "at the edge");
        assert!(!acting_since(1_000, 1_501, 500));
        assert!(acting_since(2_000, 1_000, 500), "posted after the clock read");
        // The process-wide marker (the only test that touches it).
        reset();
        assert!(!recently_acting(now_ms(), 500));
        mark_acting(now_ms());
        assert!(recently_acting(now_ms(), 500));
        reset();
    }
}
