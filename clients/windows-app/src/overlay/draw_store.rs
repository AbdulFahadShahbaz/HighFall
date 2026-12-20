//! The drawings on screen (F26; Mac `DrawBoard`, `DrawItem`): at most 24 at
//! once (the oldest one not kept goes first) and 8 kept; erase by @id or by
//! rect; a 12 px hit band; drawings that follow their window. Pure: the
//! gate (worker thread) and the overlay (UI thread) share one store behind
//! a mutex, so a limit is decided once, where the line is acknowledged.
//!
//! A `DrawOp::Add` carries its placed geometry in `args` (a [`Placed`]),
//! in global pixels, built by the draw gate.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::hit_test::{self, HIT_BAND};
use crate::contracts::DrawOp;

pub const MAX_ON_SCREEN: usize = 24;
pub const MAX_KEPT: usize = 8;
/// How long a drawing stays before it fades (unless kept), ms.
pub const LIFE_MS: u64 = 6_000;
pub const FADE_IN_MS: u64 = 150;
pub const FADE_OUT_MS: u64 = 800;

/// Where a drawing lands, in global pixels, and how it looks.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Placed {
    /// Base shape: box, highlight, circle, ellipse, line, arrow, stroke,
    /// step, label, card, text, pen, marker, answer.
    pub shape: String,
    /// Bounds: the box, the circle's square, the path's bounds.
    pub rect: [f64; 4],
    /// Line and arrow ends, stroke and ink points.
    pub points: Vec<[f64; 2]>,
    /// Where text, badges and cards attach.
    pub anchor: [f64; 2],
    /// The label of a shape, or the text of label, card, text and answer.
    pub text: Option<String>,
    /// A colour name or #RRGGBB[AA].
    pub color: Option<String>,
    pub width: Option<f64>,
    pub icon: Option<String>,
    /// K of `step K`.
    pub step: Option<u32>,
    /// A straight arrow (no bend).
    pub straight: bool,
    /// How long the stroke takes to draw, ms (ink is drawn at a pace).
    pub draw_ms: u64,
    /// Unique per added line, so applying the same op twice is harmless.
    pub key: String,
}

impl Placed {
    pub fn pts(&self) -> Vec<(f64, f64)> {
        self.points.iter().map(|p| (p[0], p[1])).collect()
    }

    pub fn offset(&mut self, dx: f64, dy: f64) {
        self.rect[0] += dx;
        self.rect[1] += dy;
        for p in &mut self.points {
            p[0] += dx;
            p[1] += dy;
        }
        self.anchor[0] += dx;
        self.anchor[1] += dy;
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct DrawItem {
    /// Store-internal id (unique).
    pub key: String,
    /// The model's @id.
    pub name: Option<String>,
    pub keep: bool,
    pub placed: Placed,
    /// The window it follows.
    pub hwnd: Option<isize>,
    pub start_ms: u64,
    /// When it starts fading (u64::MAX: kept, or an answer card).
    pub until_ms: u64,
}

impl DrawItem {
    /// 0-1: fades in, holds, fades out over its last 0.8 s.
    pub fn opacity(&self, now_ms: u64) -> f64 {
        let inn = (now_ms.saturating_sub(self.start_ms) as f64 / FADE_IN_MS as f64).clamp(0.0, 1.0);
        let out = if self.until_ms == u64::MAX {
            1.0
        } else {
            ((self.until_ms + FADE_OUT_MS).saturating_sub(now_ms) as f64 / FADE_OUT_MS as f64).clamp(0.0, 1.0)
        };
        inn * out
    }

    /// 0-1 of the stroke drawn so far (1 with reduced motion).
    pub fn progress(&self, now_ms: u64, reduce_motion: bool) -> f64 {
        if reduce_motion || self.placed.draw_ms == 0 {
            return 1.0;
        }
        let u = (now_ms.saturating_sub(self.start_ms) as f64 / self.placed.draw_ms as f64).clamp(0.0, 1.0);
        if matches!(self.placed.shape.as_str(), "pen" | "marker" | "stroke") {
            u
        } else {
            1.0 - (1.0 - u).powi(3)
        }
    }

    pub fn gone(&self, now_ms: u64) -> bool {
        self.until_ms != u64::MAX && now_ms > self.until_ms + FADE_OUT_MS
    }

    /// Whether `p` hits this drawing: within the band of its outline, or
    /// inside a filled one (highlight, label, card, text, answer, step).
    pub fn hit(&self, p: (f64, f64)) -> bool {
        let pl = &self.placed;
        let band = HIT_BAND + pl.width.unwrap_or(3.0) / 2.0;
        match pl.shape.as_str() {
            "box" => hit_test::dist_to_rect_edge(p, pl.rect) <= band,
            "circle" | "ellipse" => hit_test::dist_to_ellipse_edge(p, pl.rect) <= band,
            "line" | "arrow" | "stroke" | "pen" | "marker" => hit_test::dist_to_polyline(p, &pl.pts()) <= band,
            _ => hit_test::contains(hit_test::inflate(pl.rect, HIT_BAND), p),
        }
    }
}

/// What a store change means for the brain (`draw.event`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Removed {
    /// The @ids of the drawings that went (unnamed ones are not reported).
    pub names: Vec<String>,
    pub count: usize,
}

#[derive(Clone, Debug, Default)]
pub struct DrawStore {
    items: Vec<DrawItem>,
    next: u64,
    /// Bumped on every change, so the overlay repaints only when needed.
    pub generation: u64,
}

fn arg_bool(args: &Value, k: &str) -> bool {
    args.get(k).and_then(Value::as_bool).unwrap_or(false)
}

impl DrawStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn items(&self) -> &[DrawItem] {
        &self.items
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn kept(&self) -> usize {
        self.items.iter().filter(|i| i.keep).count()
    }

    fn fresh_key(&mut self) -> String {
        self.next += 1;
        format!("d{}", self.next)
    }

    /// Would `add` of a drawing named `name` (kept or not) be refused?
    /// Err is the line's error (`draw_limit: ...`).
    pub fn check_add(&self, name: Option<&str>, keep: bool) -> Result<(), String> {
        if let Some(n) = name
            && let Some(old) = self.items.iter().find(|i| i.name.as_deref() == Some(n))
        {
            if keep && !old.keep && self.kept() >= MAX_KEPT {
                return Err(format!("draw_limit: at most {MAX_KEPT} kept drawings"));
            }
            return Ok(());
        }
        if keep && self.kept() >= MAX_KEPT {
            return Err(format!(
                "draw_limit: at most {MAX_KEPT} kept drawings; erase some first"
            ));
        }
        if self.items.len() >= MAX_ON_SCREEN && self.items.iter().all(|i| i.keep) {
            return Err(format!("draw_limit: {MAX_ON_SCREEN} drawings on screen; clear first"));
        }
        Ok(())
    }

    /// Apply one op. Points are the companion's (nothing stored). Err is
    /// the line's error (`draw_limit: ...`); nothing changed then.
    pub fn apply(&mut self, op: DrawOp, now_ms: u64) -> Result<(), String> {
        match op {
            DrawOp::Add {
                id,
                verb,
                args,
                rect,
                keep,
                anchor,
            } => {
                let mut placed: Placed = serde_json::from_value(args.clone()).unwrap_or_default();
                if !placed.key.is_empty() && self.items.iter().any(|i| i.placed.key == placed.key) {
                    return Ok(()); // the same line again (gate and overlay both apply it)
                }
                if placed.shape.is_empty() {
                    placed.shape = super::draw_gate::base_verb(&verb).to_string();
                }
                if placed.rect == [0.0; 4] {
                    placed.rect = rect;
                }
                let keep = keep || arg_bool(&args, "keep");
                self.check_add(id.as_deref(), keep)?;
                let answer = placed.shape == "answer";
                let until = if keep || answer {
                    u64::MAX
                } else {
                    now_ms + placed.draw_ms + LIFE_MS
                };
                let item = DrawItem {
                    key: String::new(),
                    name: id.clone(),
                    keep,
                    placed,
                    hwnd: anchor.map(|a| a.hwnd),
                    start_ms: now_ms,
                    until_ms: until,
                };
                self.insert(item);
                Ok(())
            }
            DrawOp::Erase { ids, rect } => {
                let mut gone = false;
                for n in &ids {
                    gone |= self.erase_name(n).is_some();
                }
                if let Some(r) = rect {
                    gone |= !self.erase_touching(r).is_empty();
                }
                if gone {
                    self.generation += 1;
                }
                Ok(())
            }
            DrawOp::Clear => {
                self.clear();
                Ok(())
            }
            DrawOp::Point { .. } => Ok(()),
            DrawOp::Ink {
                shape,
                rect,
                color,
                ttl_ms,
                text,
            } => {
                let shape = match shape.as_str() {
                    "clear" => {
                        self.clear();
                        return Ok(());
                    }
                    "rect" | "inspect" => "box".to_string(),
                    s => s.to_string(),
                };
                let (points, anchor) = if shape == "arrow" {
                    // Legacy ink arrows run from the rect's origin to its far corner.
                    (
                        vec![[rect[0], rect[1]], [rect[0] + rect[2], rect[1] + rect[3]]],
                        [rect[0], rect[1]],
                    )
                } else {
                    (vec![], [rect[0] + rect[2] / 2.0, rect[1] + rect[3]])
                };
                let placed = Placed {
                    shape,
                    rect,
                    points,
                    anchor,
                    color: (!color.is_empty()).then_some(color),
                    text,
                    ..Placed::default()
                };
                let ttl = if ttl_ms == 0 { LIFE_MS } else { ttl_ms as u64 };
                let until = now_ms + ttl.saturating_sub(FADE_OUT_MS);
                self.check_add(None, false)?;
                self.insert(DrawItem {
                    key: String::new(),
                    name: None,
                    keep: false,
                    placed,
                    hwnd: None,
                    start_ms: now_ms,
                    until_ms: until,
                });
                Ok(())
            }
        }
    }

    fn insert(&mut self, mut item: DrawItem) {
        item.key = self.fresh_key();
        if let Some(n) = item.name.clone()
            && let Some(i) = self.items.iter().position(|x| x.name.as_deref() == Some(&n))
        {
            self.items[i] = item;
            self.generation += 1;
            return;
        }
        while self.items.len() >= MAX_ON_SCREEN {
            match self.items.iter().position(|i| !i.keep) {
                Some(i) => {
                    self.items.remove(i);
                }
                None => break, // check_add refused this case already
            }
        }
        self.items.push(item);
        self.generation += 1;
    }

    pub fn erase_name(&mut self, name: &str) -> Option<DrawItem> {
        let i = self.items.iter().position(|x| x.name.as_deref() == Some(name))?;
        self.generation += 1;
        Some(self.items.remove(i))
    }

    /// The eraser: every drawing whose bounds touch `rect` goes.
    pub fn erase_touching(&mut self, rect: [f64; 4]) -> Vec<DrawItem> {
        let (gone, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.items).into_iter().partition(|i| {
            let a = i.placed.anchor;
            hit_test::intersects(hit_test::inflate(i.placed.rect, 2.0), rect) || hit_test::contains(rect, (a[0], a[1]))
        });
        self.items = keep;
        if !gone.is_empty() {
            self.generation += 1;
        }
        gone
    }

    /// Every drawing goes (`clear`, Esc, a stop). Returns the @ids that went.
    pub fn clear(&mut self) -> Vec<String> {
        let names = self.items.iter().filter_map(|i| i.name.clone()).collect();
        if !self.items.is_empty() {
            self.generation += 1;
        }
        self.items.clear();
        names
    }

    /// The topmost drawing at `p` (its key).
    pub fn hit(&self, p: (f64, f64)) -> Option<String> {
        self.items.iter().rev().find(|i| i.hit(p)).map(|i| i.key.clone())
    }

    /// The user dismissed one drawing (by key).
    pub fn dismiss(&mut self, key: &str) -> Option<DrawItem> {
        let i = self.items.iter().position(|x| x.key == key)?;
        self.generation += 1;
        Some(self.items.remove(i))
    }

    /// The window `hwnd` moved by (dx, dy): its drawings follow. Returns the
    /// keys that moved.
    pub fn moved(&mut self, hwnd: isize, dx: f64, dy: f64) -> Vec<String> {
        if dx == 0.0 && dy == 0.0 {
            return vec![];
        }
        let mut out = vec![];
        for i in self.items.iter_mut().filter(|i| i.hwnd == Some(hwnd)) {
            i.placed.offset(dx, dy);
            out.push(i.key.clone());
        }
        if !out.is_empty() {
            self.generation += 1;
        }
        out
    }

    /// The window `hwnd` closed: its drawings go.
    pub fn window_gone(&mut self, hwnd: isize) -> Vec<DrawItem> {
        let (gone, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.items)
            .into_iter()
            .partition(|i| i.hwnd == Some(hwnd));
        self.items = keep;
        if !gone.is_empty() {
            self.generation += 1;
        }
        gone
    }

    /// Windows the drawings follow.
    pub fn anchors(&self) -> Vec<isize> {
        let mut v: Vec<isize> = self.items.iter().filter_map(|i| i.hwnd).collect();
        v.sort_unstable();
        v.dedup();
        v
    }

    /// Drop drawings that faded out; returns them.
    pub fn expire(&mut self, now_ms: u64) -> Vec<DrawItem> {
        if !self.items.iter().any(|i| i.gone(now_ms)) {
            return vec![];
        }
        let (gone, keep): (Vec<_>, Vec<_>) = std::mem::take(&mut self.items)
            .into_iter()
            .partition(|i| i.gone(now_ms));
        self.items = keep;
        self.generation += 1;
        gone
    }

    /// Something is fading or being drawn at `now_ms` (the overlay repaints
    /// at frame rate only then).
    pub fn animating(&self, now_ms: u64) -> bool {
        self.items.iter().any(|i| {
            now_ms < i.start_ms + FADE_IN_MS + i.placed.draw_ms || (i.until_ms != u64::MAX && now_ms >= i.until_ms)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::Anchor;

    fn add(id: Option<&str>, keep: bool, rect: [f64; 4], key: &str) -> DrawOp {
        let placed = Placed {
            shape: "box".into(),
            rect,
            anchor: [rect[0], rect[1] + rect[3]],
            key: key.into(),
            ..Placed::default()
        };
        DrawOp::Add {
            id: id.map(str::to_string),
            verb: "box".into(),
            args: serde_json::to_value(placed).unwrap(),
            rect,
            keep,
            anchor: None,
        }
    }

    #[test]
    fn at_most_24_on_screen_and_the_oldest_unkept_goes_first() {
        let mut s = DrawStore::new();
        s.apply(add(Some("k1"), true, [0.0, 0.0, 5.0, 5.0], "a0"), 0).unwrap();
        for i in 1..24 {
            s.apply(add(None, false, [i as f64 * 10.0, 0.0, 5.0, 5.0], &format!("a{i}")), i)
                .unwrap();
        }
        assert_eq!(s.len(), 24);
        let oldest_unkept = s.items()[1].key.clone();
        s.apply(add(None, false, [0.0, 100.0, 5.0, 5.0], "new"), 30).unwrap();
        assert_eq!(s.len(), 24);
        assert!(
            s.items().iter().all(|i| i.key != oldest_unkept),
            "oldest unkept evicted"
        );
        assert_eq!(s.items()[0].name.as_deref(), Some("k1"), "the kept one stays");
    }

    #[test]
    fn at_most_8_kept() {
        let mut s = DrawStore::new();
        for i in 0..8 {
            s.apply(add(Some(&format!("k{i}")), true, [0.0; 4], &format!("x{i}")), 0)
                .unwrap();
        }
        let e = s.apply(add(Some("k9"), true, [0.0; 4], "x9"), 0).unwrap_err();
        assert!(e.starts_with("draw_limit"), "{e}");
        let e = s.apply(add(None, true, [0.0; 4], "x10"), 0).unwrap_err();
        assert!(e.starts_with("draw_limit"));
        // Redrawing a kept name is fine; an unkept one still goes up.
        s.apply(add(Some("k3"), true, [1.0; 4], "x11"), 0).unwrap();
        s.apply(add(None, false, [0.0; 4], "x12"), 0).unwrap();
        assert_eq!((s.kept(), s.len()), (8, 9));
        assert!(s.check_add(Some("k3"), true).is_ok());
    }

    #[test]
    fn twenty_four_kept_or_more_refuses_when_nothing_can_go() {
        let mut s = DrawStore::new();
        // Kept items cannot exceed 8, so fill with 8 kept + 16 unkept, then
        // the store still evicts unkept: never refused for on-screen count.
        for i in 0..8 {
            s.apply(add(Some(&format!("k{i}")), true, [0.0; 4], &format!("k{i}")), 0)
                .unwrap();
        }
        for i in 0..30 {
            s.apply(add(None, false, [0.0; 4], &format!("u{i}")), 0).unwrap();
        }
        assert_eq!(s.len(), 24);
        assert_eq!(s.kept(), 8);
    }

    #[test]
    fn erase_by_id_or_rect_and_clear() {
        let mut s = DrawStore::new();
        s.apply(add(Some("a"), false, [0.0, 0.0, 10.0, 10.0], "1"), 0).unwrap();
        s.apply(add(Some("b"), false, [100.0, 100.0, 10.0, 10.0], "2"), 0)
            .unwrap();
        s.apply(add(None, false, [200.0, 200.0, 10.0, 10.0], "3"), 0).unwrap();
        s.apply(
            DrawOp::Erase {
                ids: vec!["a".into()],
                rect: None,
            },
            1,
        )
        .unwrap();
        assert_eq!(s.len(), 2);
        s.apply(
            DrawOp::Erase {
                ids: vec![],
                rect: Some([95.0, 95.0, 4.0, 4.0]),
            },
            1,
        )
        .unwrap();
        assert_eq!(s.len(), 1, "touching within 2 px goes");
        s.apply(add(Some("c"), true, [0.0; 4], "4"), 2).unwrap();
        assert_eq!(s.clear(), vec!["c".to_string()], "only @ids are reported");
        assert!(s.is_empty());
    }

    #[test]
    fn the_same_line_applied_twice_is_one_drawing() {
        let mut s = DrawStore::new();
        s.apply(add(None, false, [0.0; 4], "same"), 0).unwrap();
        s.apply(add(None, false, [0.0; 4], "same"), 0).unwrap();
        assert_eq!(s.len(), 1);
        // Replacing by name keeps one.
        s.apply(add(Some("n"), false, [0.0; 4], "p"), 0).unwrap();
        s.apply(add(Some("n"), false, [5.0; 4], "q"), 0).unwrap();
        assert_eq!(s.len(), 2);
    }

    #[test]
    fn the_hit_band_is_12_px() {
        let mut s = DrawStore::new();
        s.apply(add(Some("box"), false, [100.0, 100.0, 200.0, 100.0], "1"), 0)
            .unwrap();
        let key = s.items()[0].key.clone();
        assert_eq!(s.hit((100.0, 150.0)), Some(key.clone()), "on the edge");
        assert_eq!(s.hit((88.0, 150.0)), Some(key.clone()), "12 px out");
        assert_eq!(s.hit((80.0, 150.0)), None, "20 px out");
        assert_eq!(s.hit((200.0, 150.0)), None, "the middle of an outline box is not it");
        let line = Placed {
            shape: "line".into(),
            points: vec![[0.0, 500.0], [100.0, 500.0]],
            rect: [0.0, 500.0, 100.0, 0.0],
            key: "L".into(),
            ..Placed::default()
        };
        s.apply(
            DrawOp::Add {
                id: None,
                verb: "line".into(),
                args: serde_json::to_value(line).unwrap(),
                rect: [0.0; 4],
                keep: false,
                anchor: None,
            },
            0,
        )
        .unwrap();
        assert!(s.hit((50.0, 510.0)).is_some());
        assert!(s.hit((50.0, 520.0)).is_none());
        assert!(s.dismiss(&key).is_some());
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn drawings_follow_their_window_and_fade() {
        let mut s = DrawStore::new();
        let mut op = add(Some("w"), false, [10.0, 10.0, 5.0, 5.0], "1");
        if let DrawOp::Add { anchor, .. } = &mut op {
            *anchor = Some(Anchor {
                hwnd: 77,
                element_runtime_id: None,
            });
        }
        s.apply(op, 1_000).unwrap();
        assert_eq!(s.anchors(), vec![77]);
        assert_eq!(s.moved(77, 5.0, -5.0).len(), 1);
        assert_eq!(s.items()[0].placed.rect[..2], [15.0, 5.0]);
        assert!(s.moved(78, 5.0, 5.0).is_empty());
        let item = s.items()[0].clone();
        assert_eq!(item.opacity(1_000), 0.0);
        assert_eq!(item.opacity(1_000 + FADE_IN_MS), 1.0);
        let fade = 1_000 + LIFE_MS;
        assert!(item.opacity(fade + FADE_OUT_MS / 2) < 0.6);
        assert!(s.animating(fade + 1));
        assert!(s.expire(fade + FADE_OUT_MS).is_empty());
        assert_eq!(s.expire(fade + FADE_OUT_MS + 1).len(), 1);
        s.apply(add(None, false, [0.0; 4], "2"), 0).unwrap();
        let before = s.generation;
        s.apply(add(None, false, [0.0; 4], "3"), 0).unwrap();
        assert!(s.generation > before);
    }

    #[test]
    fn legacy_ink_has_its_ttl_and_points_store_nothing() {
        let mut s = DrawStore::new();
        s.apply(
            DrawOp::Ink {
                shape: "arrow".into(),
                rect: [0.0, 0.0, 50.0, 50.0],
                color: "red".into(),
                ttl_ms: 2_000,
                text: Some("Here".into()),
            },
            0,
        )
        .unwrap();
        assert_eq!(s.items()[0].placed.points.len(), 2);
        assert_eq!(s.items()[0].placed.text.as_deref(), Some("Here"));
        assert_eq!(s.items()[0].until_ms, 1_200);
        s.apply(
            DrawOp::Point {
                at: crate::contracts::GlobalPoint { x: 1.0, y: 1.0 },
                label: None,
                hold_ms: 100,
            },
            0,
        )
        .unwrap();
        assert_eq!(s.len(), 1);
        assert_eq!(s.expire(2_001).len(), 1);
    }
}
