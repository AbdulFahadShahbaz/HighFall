//! When the session worker captures a frame (F28): about once a second
//! while idle, twice a second while a task runs, right away after the brain
//! got command results (so a frame `captured` after an input's `at` shows
//! it), and at the brain's rate while Live runs (`live.state.fps`).
//!
//! Frames are cheap to skip: the frame gate drops unchanged ones and sends a
//! heartbeat, so the cadence only says when to look.

/// Idle: one look a second (the gate sends a heartbeat when nothing moved).
pub const IDLE_MS: u64 = 1000;
/// A task runs: two looks a second.
pub const TASK_MS: u64 = 500;
/// Never closer than this, whatever asks (acks in a row, a high Live fps).
pub const MIN_MS: u64 = 100;
/// Live slower than this still gets the idle rate.
const LIVE_MAX_MS: u64 = IDLE_MS;

#[derive(Debug, Default, Clone)]
pub struct Cadence {
    last_ms: Option<u64>,
}

impl Cadence {
    pub fn new() -> Self {
        Cadence::default()
    }

    /// The gap the cadence wants now.
    pub fn interval_ms(task_active: bool, live_fps: Option<f64>) -> u64 {
        let base = if task_active { TASK_MS } else { IDLE_MS };
        match live_fps.filter(|f| f.is_finite() && *f > 0.0) {
            Some(fps) => ((1000.0 / fps) as u64).clamp(MIN_MS, LIVE_MAX_MS).min(base),
            None => base,
        }
    }

    /// Whether to capture now. True also records the capture, so the next
    /// one is measured from here.
    pub fn next_capture(&mut self, now_ms: u64, task_active: bool, live_fps: Option<f64>, just_acked: bool) -> bool {
        let due = match self.last_ms {
            None => true,
            Some(last) => {
                let gap = now_ms.saturating_sub(last);
                gap >= MIN_MS && (just_acked || gap >= Self::interval_ms(task_active, live_fps))
            }
        };
        if due {
            self.last_ms = Some(now_ms);
        }
        due
    }

    /// Forget the last capture (a new session): the next call captures.
    pub fn reset(&mut self) {
        self.last_ms = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cadence_table() {
        // (gap since the last capture, task, live fps, just acked) -> capture?
        let rows: &[(u64, bool, Option<f64>, bool, bool)] = &[
            (999, false, None, false, false),
            (1000, false, None, false, true),
            (499, true, None, false, false),
            (500, true, None, false, true),
            (100, false, None, true, true),
            (99, false, None, true, false),
            (199, false, Some(5.0), false, false),
            (200, false, Some(5.0), false, true),
            (100, false, Some(30.0), false, true),
            (99, false, Some(30.0), false, false),
            (999, false, Some(0.2), false, false),
            (1000, false, Some(0.2), false, true),
            (500, true, Some(0.5), false, true),
            (1000, false, Some(f64::NAN), false, true),
            (999, false, Some(-1.0), false, false),
        ];
        for &(gap, task, fps, acked, want) in rows {
            let mut c = Cadence::new();
            assert!(c.next_capture(10_000, false, None, false), "the first look is at once");
            assert_eq!(
                c.next_capture(10_000 + gap, task, fps, acked),
                want,
                "{gap} {task} {fps:?} {acked}"
            );
        }
    }

    #[test]
    fn a_capture_restarts_the_count_and_reset_looks_at_once() {
        let mut c = Cadence::new();
        assert!(c.next_capture(0, false, None, false));
        assert!(c.next_capture(1000, false, None, false));
        assert!(!c.next_capture(1500, false, None, false));
        assert!(c.next_capture(2000, false, None, false));
        c.reset();
        assert!(c.next_capture(2001, false, None, false));
        assert_eq!(Cadence::interval_ms(false, Some(10.0)), 100);
        assert_eq!(Cadence::interval_ms(true, None), TASK_MS);
    }
}
