//! The confirmation pill's rules (F08, RT-04, SKY-14; Mac
//! `BuddyModel.answerConfirm`): a countdown of min(setting, countdown_s)
//! seconds, then no. A "no" always counts; a "yes" counts only from the
//! user: never in the first 0.5 s of the pill (an input already on its way
//! cannot press it) and never from input Freefall posted.
//!
//! The core owns the real deadline and denies by itself; this only decides
//! what the pill sends. Hovering the pill pauses the countdown, but never
//! past the brain's own `countdown_s`. Pure; times in milliseconds.

use crate::contracts::ConfirmPrompt;

/// No approval counts this soon after the pill appears.
pub const APPROVE_SETTLE_MS: u64 = 500;
/// The countdown setting's range, in seconds.
pub const MIN_S: u32 = 1;
pub const MAX_S: u32 = 10;

#[derive(Clone, Debug)]
pub struct ConfirmLogic {
    pub confirm_id: String,
    pub cmd_id: Option<String>,
    pub summary: String,
    start_ms: u64,
    total_ms: u64,
    /// The brain's own deadline (countdown_s), past which hovering does not
    /// hold the pill.
    hard_ms: u64,
    paused_ms: u64,
    hover_start: Option<u64>,
    answered: Option<bool>,
    /// Why the last approval was ignored (for the local log).
    pub last_refusal: Option<String>,
}

/// The countdown: the setting (1-10 s) capped by the brain's countdown_s
/// (0 from the brain means no cap of its own).
pub fn countdown_s(cap_s: u32, brain_s: u32) -> u32 {
    let cap = cap_s.clamp(MIN_S, MAX_S);
    if brain_s == 0 { cap } else { cap.min(brain_s).max(MIN_S) }
}

impl ConfirmLogic {
    pub fn new(p: &ConfirmPrompt, cap_s: u32, now_ms: u64) -> Self {
        let total = countdown_s(cap_s, p.countdown_s) as u64 * 1000;
        let hard = if p.countdown_s == 0 {
            total
        } else {
            (p.countdown_s as u64 * 1000).max(total)
        };
        ConfirmLogic {
            confirm_id: p.confirm_id.clone(),
            cmd_id: p.cmd_id.clone(),
            summary: p.summary.clone(),
            start_ms: now_ms,
            total_ms: total,
            hard_ms: hard,
            paused_ms: 0,
            hover_start: None,
            answered: None,
            last_refusal: None,
        }
    }

    pub fn start_ms(&self) -> u64 {
        self.start_ms
    }

    pub fn answered(&self) -> Option<bool> {
        self.answered
    }

    /// The user answered (click, key, accessibility). Returns the answer to
    /// send, once; None when it does not count or was already sent.
    pub fn on_input(&mut self, approve: bool, injected: bool, now_ms: u64) -> Option<bool> {
        if self.answered.is_some() {
            return None;
        }
        if approve {
            let since = now_ms.saturating_sub(self.start_ms);
            if since < APPROVE_SETTLE_MS {
                self.last_refusal = Some(format!(
                    "it came less than {} s after the pill appeared",
                    APPROVE_SETTLE_MS as f64 / 1000.0
                ));
                return None;
            }
            if injected {
                self.last_refusal = Some("the input was posted by Freefall".into());
                return None;
            }
        }
        self.answered = Some(approve);
        Some(approve)
    }

    /// The pointer entered or left the pill: the countdown holds while it is
    /// inside.
    pub fn hover(&mut self, inside: bool, now_ms: u64) {
        match (inside, self.hover_start) {
            (true, None) => self.hover_start = Some(now_ms),
            (false, Some(h)) => {
                self.paused_ms += now_ms.saturating_sub(h);
                self.hover_start = None;
            }
            _ => {}
        }
    }

    fn remaining_ms(&self, now_ms: u64) -> u64 {
        let elapsed = now_ms.saturating_sub(self.start_ms);
        let paused = self.paused_ms + self.hover_start.map_or(0, |h| now_ms.saturating_sub(h));
        let soft = self.total_ms.saturating_sub(elapsed.saturating_sub(paused));
        let hard = self.hard_ms.saturating_sub(elapsed);
        soft.min(hard)
    }

    /// Whole seconds left, rounded up (what the pill shows).
    pub fn remaining_s(&self, now_ms: u64) -> u32 {
        self.remaining_ms(now_ms).div_ceil(1000) as u32
    }

    /// 0-1 of the countdown left (the pill's ring).
    pub fn fraction_left(&self, now_ms: u64) -> f64 {
        if self.total_ms == 0 {
            0.0
        } else {
            self.remaining_ms(now_ms) as f64 / self.total_ms as f64
        }
    }

    /// The time ran out: `Some(false)` once (time-out means no).
    pub fn tick(&mut self, now_ms: u64) -> Option<bool> {
        if self.answered.is_some() || self.remaining_ms(now_ms) > 0 {
            return None;
        }
        self.answered = Some(false);
        Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prompt(countdown_s: u32) -> ConfirmPrompt {
        ConfirmPrompt {
            confirm_id: "c1".into(),
            cmd_id: Some("k1".into()),
            summary: "Click Send".into(),
            countdown_s,
        }
    }

    #[test]
    fn the_countdown_is_the_smaller_of_the_setting_and_the_brain() {
        assert_eq!(countdown_s(3, 10), 3);
        assert_eq!(countdown_s(10, 4), 4);
        assert_eq!(countdown_s(0, 10), 1, "the setting is at least 1 s");
        assert_eq!(countdown_s(50, 0), 10, "and at most 10 s");
        let c = ConfirmLogic::new(&prompt(4), 10, 1_000);
        assert_eq!(c.remaining_s(1_000), 4);
        assert_eq!(c.remaining_s(1_001), 4, "rounded up");
        assert_eq!(c.remaining_s(4_000), 1);
    }

    #[test]
    fn an_injected_yes_is_ignored() {
        let mut c = ConfirmLogic::new(&prompt(5), 5, 0);
        assert_eq!(c.on_input(true, true, 2_000), None);
        assert!(c.last_refusal.as_deref().unwrap().contains("posted by Freefall"));
        assert_eq!(c.on_input(true, false, 2_100), Some(true));
        assert_eq!(c.on_input(false, false, 2_200), None, "answered once");
        assert_eq!(c.tick(60_000), None);
    }

    #[test]
    fn a_yes_inside_the_settle_window_is_ignored() {
        let mut c = ConfirmLogic::new(&prompt(5), 5, 10_000);
        assert_eq!(c.on_input(true, false, 10_000), None);
        assert_eq!(c.on_input(true, false, 10_499), None);
        assert!(c.last_refusal.as_deref().unwrap().contains("0.5 s"));
        assert_eq!(c.on_input(true, false, 10_500), Some(true));
    }

    #[test]
    fn a_no_always_counts() {
        let mut c = ConfirmLogic::new(&prompt(5), 5, 0);
        assert_eq!(c.on_input(false, true, 1), Some(false), "even injected, even at once");
        assert_eq!(c.answered(), Some(false));
    }

    #[test]
    fn time_out_means_no() {
        let mut c = ConfirmLogic::new(&prompt(3), 10, 0);
        assert_eq!(c.tick(2_999), None);
        assert_eq!(c.tick(3_000), Some(false));
        assert_eq!(c.tick(3_001), None, "once");
        assert_eq!(c.on_input(true, false, 3_002), None, "too late");
    }

    #[test]
    fn hovering_holds_the_countdown_but_not_past_the_brain() {
        // Setting 3 s, brain 6 s: hovering may hold up to 6 s.
        let mut c = ConfirmLogic::new(&prompt(6), 3, 0);
        c.hover(true, 1_000);
        assert_eq!(c.remaining_s(2_500), 2, "held at 2 s left");
        c.hover(false, 2_500);
        assert_eq!(c.tick(4_400), None);
        assert_eq!(c.tick(4_500), Some(false));
        // Hovering forever still ends at the brain's deadline.
        let mut d = ConfirmLogic::new(&prompt(6), 3, 0);
        d.hover(true, 100);
        assert_eq!(d.tick(5_999), None);
        assert_eq!(d.tick(6_000), Some(false));
        assert!(d.fraction_left(6_000) == 0.0);
    }
}
