//! Reconnecting after the brain went away (F02, UI-19): exponential backoff
//! of 1, 2, 4, 8, 16 and then 30 s, and the plain words the command box
//! shows for the session's errors.

use std::time::Duration;

use freefall_client_core::session::ANOTHER_FREEFALL;

/// The first wait.
pub const FIRST: Duration = Duration::from_secs(1);
/// The longest wait.
pub const CAP: Duration = Duration::from_secs(30);

/// 1, 2, 4 … 30 s; `reset` after a session opened.
#[derive(Debug, Clone, Default)]
pub struct Backoff {
    tries: u32,
}

impl Backoff {
    pub fn new() -> Self {
        Backoff::default()
    }

    /// The wait before the next try; each call doubles it, up to [`CAP`].
    /// (The plan names it `next`; it never ends, so it is no Iterator.)
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Duration {
        let wait = FIRST.saturating_mul(1u32 << self.tries.min(16)).min(CAP);
        self.tries = self.tries.saturating_add(1);
        wait
    }

    /// How many waits were handed out since the last reset.
    pub fn tries(&self) -> u32 {
        self.tries
    }

    pub fn reset(&mut self) {
        self.tries = 0;
    }
}

/// The session's error in words for the command box. Known cases get a
/// sentence that says what to do; anything else is kept, first letter up.
pub fn plain_reason(err: &str) -> String {
    let e = err.trim();
    let lower = e.to_ascii_lowercase();
    if e.starts_with(ANOTHER_FREEFALL) || lower.contains("serves only the app that started it") {
        return "Another Freefall is running and its brain serves only that Freefall. Quit it, then click Retry."
            .into();
    }
    if e.starts_with("brain not verified") {
        return "The program at the brain's address is not the brain Freefall started, so nothing was sent. \
                Another program may hold the port; quit Freefall and start it again."
            .into();
    }
    if lower.starts_with("cannot reach the brain")
        && (lower.contains("refused") || lower.contains("10061") || lower.contains("os error 111"))
    {
        // Said for the app's own brain (which the app starts again) and for
        // one the user started (Start the brain automatically off) alike.
        return "The brain is not running (connection refused). Freefall starts its own brain again and \
                reconnects by itself; a brain you started yourself must be running. Click Retry to try now."
            .into();
    }
    if lower.starts_with("cannot reach the brain") {
        return "Freefall cannot reach the brain. It tries again by itself.".into();
    }
    if lower.starts_with("handshake failed") {
        return "Something answered at the brain's address but it is not a Freefall brain.".into();
    }
    if lower.starts_with("brain closed the session") {
        return "The brain closed the session. Freefall reconnects by itself.".into();
    }
    if lower.contains("no session.created") {
        return "The brain did not answer in time. Freefall tries again by itself.".into();
    }
    if lower.starts_with("only ws://") || lower.contains("loopback") || lower.starts_with("brain url must") {
        return "The brain address must be ws://127.0.0.1:PORT/v1/session on this computer (Settings > Brain).".into();
    }
    if lower.starts_with("no screen sent") {
        return "Nothing is shared until you accept who receives your screen.".into();
    }
    let mut chars = e.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => "The connection to the brain ended.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_backoff_doubles_up_to_thirty_seconds_and_resets() {
        let mut b = Backoff::new();
        let waits: Vec<u64> = (0..8).map(|_| b.next().as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(b.tries(), 8);
        for _ in 0..100 {
            assert_eq!(b.next(), CAP, "never overflows");
        }
        b.reset();
        assert_eq!(b.next(), FIRST);
    }

    #[test]
    fn errors_become_plain_words() {
        let refused = plain_reason("cannot reach the brain: No connection could be made (os error 10061)");
        assert!(refused.contains("not running"), "{refused}");
        assert!(plain_reason("cannot reach the brain: timed out").contains("cannot reach"));
        use freefall_client_core::session::NOT_OURS;
        assert!(plain_reason(NOT_OURS).contains("not the brain Freefall started"));
        assert!(plain_reason(&format!("{NOT_OURS} (no session.created from the brain)")).contains("not the brain"));
        assert!(plain_reason(ANOTHER_FREEFALL).starts_with("Another Freefall"));
        assert!(plain_reason("brain closed the session: bye").contains("reconnects"));
        assert!(plain_reason("no session.created from the brain").contains("did not answer"));
        assert!(plain_reason("only ws:// to a local brain is supported").contains("ws://127.0.0.1"));
        assert!(plain_reason("the brain must be on this machine (loopback)").contains("ws://127.0.0.1"));
        assert!(plain_reason("handshake failed: bad response").contains("not a Freefall brain"));
        assert!(plain_reason("no screen sent: you did not accept").contains("accept"));
        assert_eq!(plain_reason("weird thing"), "Weird thing");
        assert_eq!(plain_reason("  "), "The connection to the brain ended.");
    }
}
