//! The pills next to the companion: the label pill with Skydive's on-screen
//! Stop button, and the confirmation pill (summary, countdown ring, Cancel,
//! Now). Layout and hit test are pure (canvas pixels); `render.rs` paints
//! them, and the overlay toggles click-through over the buttons only.

use super::render::{Rgba, TextRaster};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PillButton {
    Stop,
    Cancel,
    Now,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PillLayout {
    /// The whole pill `[x, y, w, h]`.
    pub pill: [f64; 4],
    pub text: String,
    /// Top-left of the text.
    pub text_at: (f64, f64),
    pub text_px: f64,
    /// The state dot's colour (None: the canopy colour).
    pub dot: Option<Rgba>,
    /// Seconds left and 0-1 of the ring (confirmation pills).
    pub countdown: Option<(u32, f64)>,
    /// The ring's centre and radius.
    pub ring: (f64, f64, f64),
    pub buttons: Vec<(PillButton, [f64; 4], String)>,
    /// The microphone meter's rect and level 0..1 (while listening).
    pub meter: Option<([f64; 4], f32)>,
}

impl PillLayout {
    /// The button at `p`.
    pub fn hit(&self, p: (f64, f64)) -> Option<PillButton> {
        self.buttons
            .iter()
            .find(|(_, r, _)| p.0 >= r[0] && p.1 >= r[1] && p.0 < r[0] + r[2] && p.1 < r[1] + r[3])
            .map(|(b, _, _)| *b)
    }

    pub fn contains(&self, p: (f64, f64)) -> bool {
        let r = self.pill;
        p.0 >= r[0] && p.1 >= r[1] && p.0 < r[0] + r[2] && p.1 < r[1] + r[3]
    }

    /// The same layout moved by (dx, dy).
    pub fn moved(&self, dx: f64, dy: f64) -> PillLayout {
        let mv = |r: [f64; 4]| [r[0] + dx, r[1] + dy, r[2], r[3]];
        let mut g = self.clone();
        g.pill = mv(self.pill);
        g.text_at = (self.text_at.0 + dx, self.text_at.1 + dy);
        g.ring = (self.ring.0 + dx, self.ring.1 + dy, self.ring.2);
        for b in &mut g.buttons {
            b.1 = mv(b.1);
        }
        if let Some((r, l)) = self.meter {
            g.meter = Some((mv(r), l));
        }
        g
    }

    /// The button rects, for `own_windows::set_taking_clicks`.
    pub fn button_rects(&self) -> Vec<[f64; 4]> {
        self.buttons.iter().map(|(_, r, _)| *r).collect()
    }
}

/// The meter's bars: how many, each one's width and the gap (logical px).
pub const METER_BARS: usize = 5;
pub const BAR_W: f64 = 3.0;
pub const BAR_GAP: f64 = 2.0;
const METER_H: f64 = 14.0;

/// How many of the meter's bars are lit for a level 0..1: one as soon as
/// there is any sound, all five near full scale.
pub fn lit_bars(level: f32) -> usize {
    if level <= 0.0 {
        return 0;
    }
    ((level.clamp(0.0, 1.0) * METER_BARS as f32).ceil() as usize).clamp(1, METER_BARS)
}

const H: f64 = 30.0;
const PAD: f64 = 12.0;
const GAP: f64 = 6.0;
const TEXT: f64 = 12.5;

fn buttons(
    tr: &dyn TextRaster,
    s: f64,
    x: &mut f64,
    y: f64,
    items: &[(PillButton, &str)],
) -> Vec<(PillButton, [f64; 4], String)> {
    let mut out = vec![];
    for (b, label) in items {
        let (tw, _) = tr.measure(label, TEXT * s, true);
        let w = (tw + 20.0 * s).max(48.0 * s);
        let r = [*x, y + 4.0 * s, w, (H - 8.0) * s];
        out.push((*b, r, label.to_string()));
        *x += w + GAP * s;
    }
    out
}

/// The label pill at `at` (its top-left): the label, and Stop when
/// `stop` (a task runs). None when there is nothing to show.
pub fn label_pill(
    label: &str,
    stop: bool,
    at: (f64, f64),
    s: f64,
    dot: Option<Rgba>,
    tr: &dyn TextRaster,
) -> Option<PillLayout> {
    label_pill_with(label, stop, None, at, s, dot, tr)
}

/// [`label_pill`] with the microphone meter after the label when `level`
/// is given (push to talk is listening).
pub fn label_pill_with(
    label: &str,
    stop: bool,
    level: Option<f32>,
    at: (f64, f64),
    s: f64,
    dot: Option<Rgba>,
    tr: &dyn TextRaster,
) -> Option<PillLayout> {
    if label.is_empty() && !stop && level.is_none() {
        return None;
    }
    let px = TEXT * s;
    let (tw, th) = tr.measure(label, px, true);
    let text_x = at.0 + 22.0 * s;
    let mut x = text_x + tw + if label.is_empty() { 0.0 } else { PAD * s };
    let meter = level.map(|l| {
        let w = (METER_BARS as f64 * BAR_W + (METER_BARS - 1) as f64 * BAR_GAP) * s;
        let r = [x, at.1 + (H - METER_H) * s / 2.0, w, METER_H * s];
        x += w + PAD * s;
        (r, l.clamp(0.0, 1.0))
    });
    let bs = if stop {
        buttons(tr, s, &mut x, at.1, &[(PillButton::Stop, "Stop")])
    } else {
        vec![]
    };
    let right = if stop { x - GAP * s + 4.0 * s } else { x };
    Some(PillLayout {
        pill: [at.0, at.1, right - at.0, H * s],
        text: label.to_string(),
        text_at: (text_x, at.1 + (H * s - th) / 2.0),
        text_px: px,
        dot,
        countdown: None,
        ring: (0.0, 0.0, 0.0),
        buttons: bs,
        meter,
    })
}

/// The confirmation pill: "summary", the countdown, Cancel and Now.
pub fn confirm_pill(
    summary: &str,
    secs: u32,
    fraction: f64,
    at: (f64, f64),
    s: f64,
    tr: &dyn TextRaster,
) -> PillLayout {
    let px = TEXT * s;
    let text = super::buddy::fit(summary, 48);
    let (tw, th) = tr.measure(&text, px, true);
    let text_x = at.0 + 22.0 * s;
    let ring_r = 9.0 * s;
    let ring_x = text_x + tw + PAD * s + ring_r;
    let mut x = ring_x + ring_r + PAD * s;
    let bs = buttons(
        tr,
        s,
        &mut x,
        at.1,
        &[(PillButton::Cancel, "Cancel"), (PillButton::Now, "Now")],
    );
    PillLayout {
        pill: [at.0, at.1, x - GAP * s + 4.0 * s - at.0, H * s],
        text,
        text_at: (text_x, at.1 + (H * s - th) / 2.0),
        text_px: px,
        dot: None,
        countdown: Some((secs, fraction.clamp(0.0, 1.0))),
        ring: (ring_x, at.1 + H * s / 2.0, ring_r),
        buttons: bs,
        meter: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::render::BlockText;

    #[test]
    fn the_label_pill_has_stop_only_while_running() {
        assert!(label_pill("", false, (0.0, 0.0), 1.0, None, &BlockText).is_none());
        let idle = label_pill("Done", false, (0.0, 0.0), 1.0, None, &BlockText).unwrap();
        assert!(idle.buttons.is_empty());
        let run = label_pill("Working", true, (10.0, 10.0), 1.0, None, &BlockText).unwrap();
        assert_eq!(run.buttons.len(), 1);
        let (b, r, _) = &run.buttons[0];
        assert_eq!(*b, PillButton::Stop);
        assert!(r[0] + r[2] <= run.pill[0] + run.pill[2], "inside the pill");
        let mid = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        assert_eq!(run.hit(mid), Some(PillButton::Stop));
        assert_eq!(run.hit((run.pill[0] + 2.0, mid.1)), None, "the text is not a button");
        assert!(run.contains(mid));
    }

    #[test]
    fn the_listening_pill_has_a_meter_after_the_label() {
        let plain = label_pill("Listening", false, (0.0, 0.0), 1.0, None, &BlockText).unwrap();
        assert!(plain.meter.is_none());
        let p = label_pill_with("Listening", false, Some(0.5), (0.0, 0.0), 1.0, None, &BlockText).unwrap();
        let (r, l) = p.meter.unwrap();
        assert_eq!(l, 0.5);
        assert!(r[0] > p.text_at.0, "after the text");
        assert!(r[0] + r[2] < p.pill[0] + p.pill[2], "inside the pill");
        assert!(r[1] > p.pill[1] && r[1] + r[3] < p.pill[1] + p.pill[3]);
        assert!(p.pill[2] > plain.pill[2]);
        let m = p.moved(10.0, 20.0);
        assert_eq!(m.meter.unwrap().0[0], r[0] + 10.0);
        // A meter alone still shows.
        assert!(label_pill_with("", false, Some(0.0), (0.0, 0.0), 1.0, None, &BlockText).is_some());
        assert_eq!(lit_bars(0.0), 0);
        assert_eq!(lit_bars(0.01), 1);
        assert_eq!(lit_bars(0.5), 3);
        assert_eq!(lit_bars(1.0), METER_BARS);
        assert_eq!(lit_bars(7.0), METER_BARS);
    }

    #[test]
    fn the_confirm_pill_has_cancel_and_now_and_scales() {
        let p = confirm_pill("Click Send in Mail", 3, 0.5, (0.0, 0.0), 1.0, &BlockText);
        let kinds: Vec<_> = p.buttons.iter().map(|b| b.0).collect();
        assert_eq!(kinds, vec![PillButton::Cancel, PillButton::Now]);
        assert_eq!(p.countdown, Some((3, 0.5)));
        let now = p.buttons[1].1;
        assert_eq!(p.hit((now[0] + 1.0, now[1] + 1.0)), Some(PillButton::Now));
        let big = confirm_pill("Click Send in Mail", 3, 0.5, (0.0, 0.0), 2.0, &BlockText);
        assert!(
            (big.pill[2] - 2.0 * p.pill[2]).abs() < 4.0,
            "{} vs {}",
            big.pill[2],
            p.pill[2]
        );
        assert_eq!(big.pill[3], 60.0);
        assert_eq!(p.button_rects().len(), 2);
        let m = p.moved(100.0, 50.0);
        assert_eq!(m.pill[0], p.pill[0] + 100.0);
        assert_eq!(m.hit((now[0] + 101.0, now[1] + 51.0)), Some(PillButton::Now));
    }
}
