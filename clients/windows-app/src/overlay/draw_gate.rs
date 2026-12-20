//! The draw gate (F26, RT-07, proto-draw): the session's
//! `core::session::Overlay`. It runs on the session worker, checks each
//! draw, ink and point line with the brain's grammar
//! (`freefall_lines::draw::parse`, with the `draw-lines` feature), places it
//! in global pixels, applies the limits (24 on screen, 8 kept), drawing
//! paused and password fields, and posts the drawing to the UI as
//! `HostEvent::Draw`. The answer is synchronous: the line is acknowledged
//! `via overlay` or fails with `draw_limit`, `draw_paused`,
//! `draw_secure_field` or `bad_command: ...`.
//!
//! The gate and the overlay share one [`DrawShared`] (the store and the
//! paused switch), so a limit is decided where the line is acknowledged and
//! the user's clears and dismissals free room at once.
//!
//! Wire lines are in frame pixels (the brain converts the model's grid);
//! a `#N` line arrives with the element's frame rect.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use freefall_client_core::plan::Mapping;
use freefall_client_core::protocol::Mode;
use freefall_client_core::session::Overlay as CoreOverlay;
use serde_json::{Map, Value, json};

use super::draw_store::{DrawStore, Placed};
use super::flight::polyline_len;
use super::hit_test::bounding;
use crate::contracts::{Anchor, Clock, DrawOp, GlobalPoint, HostEvent, OverlayStyle, UiSink};

/// How long a Guide point holds the companion on its target, ms.
pub const POINT_HOLD_MS: u32 = 6_000;

pub const PAUSED: &str = "draw_paused: the user turned drawing off";
pub const SECURE: &str = "draw_secure_field: never drawn over a password field";

/// State the gate (worker) and the overlay (UI) share.
#[derive(Default)]
pub struct DrawShared {
    pub store: Mutex<DrawStore>,
    paused: AtomicBool,
    /// Keys of the gate's drawings, unique for the store's lifetime (every
    /// gate made for this store, across reconnects).
    seq: AtomicU64,
    /// The overlay's text and background colour names now (None: the
    /// defaults), so a `style` line is checked for contrast before it is
    /// acknowledged.
    look: Mutex<Option<(String, String)>>,
}

impl DrawShared {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// The store; a poisoned lock still holds usable drawings.
    pub fn store(&self) -> MutexGuard<'_, DrawStore> {
        self.store.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub fn set_paused(&self, p: bool) {
        self.paused.store(p, Ordering::SeqCst);
    }

    /// The UI applied this look (settings overlayStyle text, background).
    pub fn set_look(&self, text: &str, background: &str) {
        *self.look.lock().unwrap_or_else(|e| e.into_inner()) = Some((text.to_string(), background.to_string()));
    }

    /// The text and background colour names now.
    pub fn look(&self) -> (String, String) {
        self.look
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .unwrap_or_else(|| {
                (
                    crate::pages::settings_panes::DEFAULT_TEXT.to_string(),
                    crate::pages::settings_panes::DEFAULT_BACKGROUND.to_string(),
                )
            })
    }

    pub fn next_key(&self) -> String {
        format!("g{}", self.seq.fetch_add(1, Ordering::SeqCst) + 1)
    }
}

/// Global rect `[x, y, w, h]` -> whether it covers a password field.
pub type SecureCheck = Box<dyn Fn([f64; 4]) -> bool + Send>;
/// The top-level window (not ours) under a global point.
pub type WindowAt = Box<dyn Fn((f64, f64)) -> Option<isize> + Send>;
/// The pointer, global pixels.
pub type PointerAt = Box<dyn Fn() -> (f64, f64) + Send>;

pub struct DrawGate {
    shared: Arc<DrawShared>,
    sink: Box<dyn UiSink>,
    clock: Box<dyn Clock>,
    secure: Option<SecureCheck>,
    window_at: Option<WindowAt>,
    pointer: Option<PointerAt>,
}

/// The base shape of a verb (`el_box` -> `box`; aliases resolved).
pub fn base_verb(verb: &str) -> &str {
    let v = verb.strip_prefix("el_").unwrap_or(verb);
    match v {
        "rect" | "rectangle" => "box",
        "oval" => "ellipse",
        "polyline" => "stroke",
        "highlighter" => "marker",
        "badge" => "step",
        "eraser" => "erase",
        "callout" => "card",
        other => other,
    }
}

/// Frame pixel -> global pixel, at the pixel's centre (as
/// `Mapping::to_global`, without its bounds check).
pub fn frame_point(m: &Mapping, x: f64, y: f64) -> (f64, f64) {
    let (sx, sy) = scale(m);
    (m.region[0] + (x + 0.5) * sx, m.region[1] + (y + 0.5) * sy)
}

/// A frame-pixel rect `[x, y, w, h]` -> global pixels (corner to corner).
pub fn frame_rect(m: &Mapping, r: [f64; 4]) -> [f64; 4] {
    let (sx, sy) = scale(m);
    [m.region[0] + r[0] * sx, m.region[1] + r[1] * sy, r[2] * sx, r[3] * sy]
}

fn scale(m: &Mapping) -> (f64, f64) {
    let w = m.frame[0].max(1) as f64;
    let h = m.frame[1].max(1) as f64;
    (m.region[2] / w, m.region[3] / h)
}

fn num(a: &Map<String, Value>, k: &str) -> Option<f64> {
    a.get(k).and_then(Value::as_f64)
}

fn pairs(a: &Map<String, Value>, k: &str) -> Vec<(f64, f64)> {
    a.get(k)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|p| Some((p.get(0)?.as_f64()?, p.get(1)?.as_f64()?)))
        .collect()
}

fn s(a: &Map<String, Value>, k: &str) -> Option<String> {
    a.get(k).and_then(Value::as_str).map(str::to_string)
}

/// Where a drawing lands (Mac `DrawGeometry.place`), from the parsed
/// line's args (frame pixels). `element`: the `#N` element's rect, global.
/// `pointer`: where a free answer card goes.
pub fn place(
    shape: &str,
    a: &Map<String, Value>,
    m: &Mapping,
    element: Option<[f64; 4]>,
    pointer: (f64, f64),
) -> Option<Placed> {
    let mut p = Placed {
        shape: shape.to_string(),
        text: s(a, "text").or_else(|| s(a, "label")),
        color: s(a, "color"),
        width: num(a, "width"),
        icon: s(a, "icon"),
        step: num(a, "n").map(|n| n as u32),
        straight: a.get("straight").and_then(Value::as_bool).unwrap_or(false),
        ..Placed::default()
    };
    let set_rect = |p: &mut Placed, r: [f64; 4]| {
        p.rect = r;
        p.anchor = [r[0] + r[2] / 2.0, r[1] + r[3]];
    };
    if let Some(el) = element {
        let (cx, cy) = (el[0] + el[2] / 2.0, el[1] + el[3] / 2.0);
        match shape {
            "box" | "highlight" => set_rect(&mut p, [el[0] - 4.0, el[1] - 4.0, el[2] + 8.0, el[3] + 8.0]),
            "ellipse" => set_rect(&mut p, [el[0] - 10.0, el[1] - 8.0, el[2] + 20.0, el[3] + 16.0]),
            "circle" => {
                let r = el[2].hypot(el[3]) / 2.0 + 4.0;
                set_rect(&mut p, [cx - r, cy - r, 2.0 * r, 2.0 * r]);
            }
            "arrow" => {
                // In from the upper left, stopping just short of the element.
                let start = (el[0] - 90.0, el[1] - 54.0);
                let end = edge_point([el[0] - 6.0, el[1] - 6.0, el[2] + 12.0, el[3] + 12.0], start, (cx, cy));
                p.points = vec![[start.0, start.1], [end.0, end.1]];
                p.rect = bounding(&[start, end])?;
                p.anchor = [start.0, start.1];
            }
            "step" => {
                let (x, y) = (el[0] - 4.0, cy);
                p.rect = [x - 13.0, y - 13.0, 26.0, 26.0];
                p.anchor = [x, y];
            }
            "label" => {
                p.rect = el;
                p.anchor = [cx, el[1] + el[3] + 6.0];
            }
            "card" | "answer" => {
                p.rect = el;
                p.anchor = [el[0] + el[2] + 12.0, el[1]];
            }
            _ => return None,
        }
        return Some(p);
    }
    let g = |x: f64, y: f64| frame_point(m, x, y);
    match shape {
        "box" | "highlight" | "ellipse" | "erase" => {
            let r = frame_rect(m, [num(a, "x")?, num(a, "y")?, num(a, "w")?, num(a, "h")?]);
            set_rect(&mut p, r);
        }
        "circle" => {
            let c = g(num(a, "x")?, num(a, "y")?);
            let r = num(a, "r")? * scale(m).0;
            set_rect(&mut p, [c.0 - r, c.1 - r, 2.0 * r, 2.0 * r]);
        }
        "line" | "arrow" => {
            let (s0, s1) = (g(num(a, "x1")?, num(a, "y1")?), g(num(a, "x2")?, num(a, "y2")?));
            p.points = vec![[s0.0, s0.1], [s1.0, s1.1]];
            p.rect = bounding(&[s0, s1])?;
            p.anchor = [s0.0, s0.1];
        }
        "stroke" => {
            let pts: Vec<(f64, f64)> = pairs(a, "pts").into_iter().map(|(x, y)| g(x, y)).collect();
            p.rect = bounding(&pts)?;
            p.points = pts.iter().map(|q| [q.0, q.1]).collect();
            p.anchor = p.points[0];
        }
        "pen" | "marker" => {
            let (mut x, mut y) = (num(a, "x")?, num(a, "y")?);
            let mut pts = vec![g(x, y)];
            for (dx, dy) in pairs(a, "moves") {
                x += dx;
                y += dy;
                pts.push(g(x, y));
            }
            p.rect = bounding(&pts)?;
            p.points = pts.iter().map(|q| [q.0, q.1]).collect();
            p.anchor = p.points[0];
        }
        "step" | "label" | "card" | "text" | "answer" => match (num(a, "x"), num(a, "y")) {
            (Some(x), Some(y)) => {
                let q = g(x, y);
                p.rect = [q.0 - 13.0, q.1 - 13.0, 26.0, 26.0];
                p.anchor = [q.0, q.1];
            }
            _ if shape == "answer" => {
                // `answer "..."`: the client picks the place, by the pointer.
                p.rect = [pointer.0, pointer.1, 0.0, 0.0];
                p.anchor = [pointer.0 + 24.0, pointer.1 + 24.0];
            }
            _ => return None,
        },
        _ => return None,
    }
    Some(p)
}

/// Where the segment from `p` to the centre `c` enters rect `r`.
pub fn edge_point(r: [f64; 4], p: (f64, f64), c: (f64, f64)) -> (f64, f64) {
    let (dx, dy) = (p.0 - c.0, p.1 - c.1);
    if dx == 0.0 && dy == 0.0 {
        return c;
    }
    let tx = if dx == 0.0 {
        f64::INFINITY
    } else {
        (r[2] / 2.0) / dx.abs()
    };
    let ty = if dy == 0.0 {
        f64::INFINITY
    } else {
        (r[3] / 2.0) / dy.abs()
    };
    let t = tx.min(ty).min(1.0);
    (c.0 + dx * t, c.1 + dy * t)
}

/// How long ink takes to draw (pen 700, marker 900, stroke 1400 px/s, or
/// the line's `speed`), 0.2-6 s; other shapes animate in 450 ms.
pub fn draw_ms(shape: &str, pts: &[(f64, f64)], speed: Option<f64>) -> u64 {
    let default = match shape {
        "pen" => 700.0,
        "marker" => 900.0,
        "stroke" => 1400.0,
        _ => return 450,
    };
    let v = speed.unwrap_or(default).max(1.0);
    ((polyline_len(pts) / v).clamp(0.2, 6.0) * 1000.0).round() as u64
}

// --- Line parsing ----------------------------------------------------------

/// Split on spaces and commas outside quotes.
fn tokens(rest: &str) -> Result<Vec<String>, String> {
    let c: Vec<char> = rest.chars().collect();
    let (mut i, mut out) = (0, vec![]);
    loop {
        while i < c.len() && matches!(c[i], ' ' | '\t' | ',' | '\n') {
            i += 1;
        }
        if i >= c.len() {
            return Ok(out);
        }
        if c[i] == '"' || c[i] == '\'' {
            let q = c[i];
            let mut j = i + 1;
            while j < c.len() && c[j] != q {
                j += if c[j] == '\\' { 2 } else { 1 };
            }
            if j >= c.len() {
                return Err("unterminated quoted string".into());
            }
            out.push(c[i..=j].iter().collect());
            i = j + 1;
        } else {
            let mut j = i;
            while j < c.len() && !matches!(c[j], ' ' | '\t' | '\n' | ',' | '"' | '\'') {
                j += 1;
            }
            out.push(c[i..j].iter().collect());
            i = j;
        }
    }
}

fn unquote(t: &str) -> String {
    let inner = &t[1..t.len() - 1];
    let mut out = String::new();
    let mut it = inner.chars();
    while let Some(ch) = it.next() {
        if ch == '\\' {
            match it.next() {
                Some('n') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn quoted(t: &str) -> bool {
    t.len() >= 2 && (t.starts_with('"') || t.starts_with('\'')) && t.ends_with(&t[..1])
}

/// `#N` in a token.
fn element_ref(t: &str) -> Option<i64> {
    let d = t.strip_prefix('#')?;
    (!d.is_empty() && d.len() <= 6 && d.bytes().all(|b| b.is_ascii_digit())).then(|| d.parse().ok())?
}

/// The `#N` a draw line refers to, if any.
pub fn line_element(line: &str) -> Option<i64> {
    tokens(line).ok()?.iter().find_map(|t| element_ref(t))
}

/// `point X Y ["label"]` or `point #N ["label"]`: the target (global) and
/// the label.
pub fn parse_point(
    line: &str,
    m: &Mapping,
    element: Option<[f64; 4]>,
) -> Result<(GlobalPoint, Option<String>), String> {
    let toks = tokens(line.trim().get(5..).unwrap_or(""))?;
    let label = toks
        .iter()
        .find(|t| quoted(t))
        .map(|t| unquote(t))
        .filter(|t| !t.trim().is_empty());
    if let Some(el) = element {
        return Ok((
            GlobalPoint {
                x: el[0] + el[2] / 2.0,
                y: el[1] + el[3] / 2.0,
            },
            label,
        ));
    }
    let nums: Vec<i64> = toks
        .iter()
        .map_while(|t| t.parse::<f64>().ok().map(|v| v.round() as i64))
        .collect();
    if nums.len() != 2 {
        return Err("bad_command: point needs X Y or #N".into());
    }
    let (x, y) = m.to_global(nums[0], nums[1])?;
    Ok((GlobalPoint { x, y }, label))
}

/// One draw line -> its base verb and args (frame pixels), with the brain's
/// grammar. Err: `bad_command: ...`.
#[cfg(feature = "draw-lines")]
pub fn parse_draw(
    line: &str,
    frame: [u32; 2],
    element: Option<[f64; 4]>,
) -> Result<(String, Map<String, Value>), String> {
    use freefall_lines::commands::{Bounds, Elements, Parsed};
    use freefall_lines::draw;
    let line = line.trim();
    let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let word = word.to_ascii_lowercase();
    let verb = draw::alias(&word);
    let verb = verb.strip_prefix("el_").unwrap_or(&verb).to_string();
    if !draw::is_draw_verb(&verb) {
        return Err(format!("bad_command: unknown draw verb {word}"));
    }
    let n = line_element(rest);
    let elements = match (n, element) {
        (Some(n), Some(r)) => Some(Elements {
            table: json!("frame"),
            items: [(n, json!({"x": r[0], "y": r[1], "w": r[2], "h": r[3]}))]
                .into_iter()
                .collect(),
        }),
        _ => None,
    };
    let bounds = Bounds {
        width: Some(frame[0] as i64),
        height: Some(frame[1] as i64),
    };
    match draw::parse(&verb, &word, rest.trim(), line, 0, bounds, elements.as_ref()) {
        Some(Parsed::Command(c)) => Ok((draw::base_verb(&c.verb).to_string(), c.args)),
        Some(Parsed::Rejected(r)) => Err(format!("bad_command: {}", r.reason)),
        None => Err(format!("bad_command: not a {verb} line")),
    }
}

/// Without the brain's grammar (`--no-default-features`): the four v1 ink
/// lines and the simple shapes, checked here.
#[cfg(not(feature = "draw-lines"))]
pub fn parse_draw(
    line: &str,
    frame: [u32; 2],
    element: Option<[f64; 4]>,
) -> Result<(String, Map<String, Value>), String> {
    const COLORS: &[&str] = &[
        "red", "orange", "yellow", "green", "mint", "teal", "cyan", "blue", "indigo", "purple", "pink", "brown",
        "gray", "white", "black",
    ];
    let line = line.trim();
    let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    let word = word.to_ascii_lowercase();
    let verb = base_verb(&word).to_string();
    let toks = tokens(rest).map_err(|e| format!("bad_command: {e}"))?;
    let mut a = Map::new();
    let mut i = 0;
    if verb == "step" {
        let k: i64 = toks
            .first()
            .and_then(|t| t.parse().ok())
            .ok_or("bad_command: step needs K X Y or K #N")?;
        if !(1..=99).contains(&k) {
            return Err("bad_command: step number must be 1-99".into());
        }
        a.insert("n".into(), json!(k));
        i = 1;
    }
    let mut nums = vec![];
    if let Some(n) = toks.get(i).and_then(|t| element_ref(t)) {
        if element.is_none() {
            return Err("bad_command: no element table this turn; use coordinates".into());
        }
        a.insert("el".into(), json!(n));
        i += 1;
    } else {
        while let Some(v) = toks.get(i).and_then(|t| t.parse::<f64>().ok()) {
            nums.push(v.round() as i64);
            i += 1;
        }
    }
    for t in &toks[i..] {
        if quoted(t) {
            let key = if matches!(verb.as_str(), "label" | "card" | "text" | "answer") {
                "text"
            } else {
                "label"
            };
            a.insert(key.into(), json!(unquote(t)));
        } else if let Some(id) = t.strip_prefix('@') {
            a.insert("id".into(), json!(id));
        } else if t == "keep" || t == "straight" {
            a.insert(t.clone(), json!(true));
        } else if let Some(c) = t.strip_prefix("color=").or_else(|| t.strip_prefix("colour=")) {
            a.insert("color".into(), json!(c.to_ascii_lowercase()));
        } else if COLORS.contains(&t.to_ascii_lowercase().as_str()) {
            a.insert("color".into(), json!(t.to_ascii_lowercase()));
        } else if let Some(w) = t.strip_prefix("width=").and_then(|w| w.parse::<f64>().ok()) {
            a.insert("width".into(), json!(w.clamp(1.0, 24.0)));
        } else {
            return Err(format!("bad_command: unknown {verb} option '{t}'"));
        }
    }
    let inside = |x: i64, y: i64| x >= 0 && y >= 0 && x < frame[0] as i64 && y < frame[1] as i64;
    let need = |n: usize, msg: &str| {
        if nums.len() == n || a.contains_key("el") {
            Ok(())
        } else {
            Err(format!("bad_command: {msg}"))
        }
    };
    match verb.as_str() {
        "box" | "highlight" | "ellipse" | "erase" => {
            if verb == "erase" && nums.is_empty() && a.contains_key("id") {
                return Ok((verb, a));
            }
            need(4, &format!("{verb} needs X Y W H"))?;
            if let [x, y, w, h] = nums[..] {
                if !inside(x, y) || w <= 0 || h <= 0 || !inside(x + w - 1, y + h - 1) {
                    return Err(format!("bad_command: {verb} {x},{y} {w}x{h} runs outside screenshot"));
                }
                a.extend([("x", x), ("y", y), ("w", w), ("h", h)].map(|(k, v)| (k.to_string(), json!(v))));
            }
        }
        "circle" => {
            need(3, "circle needs X Y R")?;
            if let [x, y, r] = nums[..] {
                if !inside(x, y) || r <= 0 {
                    return Err(format!("bad_command: circle centre {x},{y} outside screenshot"));
                }
                a.extend([("x", x), ("y", y), ("r", r)].map(|(k, v)| (k.to_string(), json!(v))));
            }
        }
        "line" | "arrow" => {
            need(4, &format!("{verb} needs X1 Y1 X2 Y2"))?;
            if let [x1, y1, x2, y2] = nums[..] {
                if !inside(x1, y1) || !inside(x2, y2) || (x1, y1) == (x2, y2) {
                    return Err(format!("bad_command: {verb} point outside screenshot"));
                }
                a.extend([("x1", x1), ("y1", y1), ("x2", x2), ("y2", y2)].map(|(k, v)| (k.to_string(), json!(v))));
            }
        }
        "step" | "label" | "card" | "text" | "answer" => {
            if !matches!(verb.as_str(), "step") && !a.contains_key("text") {
                return Err(format!("bad_command: {verb} needs \"text\""));
            }
            if let [x, y] = nums[..] {
                if !inside(x, y) {
                    return Err(format!("bad_command: {verb} {x},{y} outside screenshot"));
                }
                a.extend([("x", x), ("y", y)].map(|(k, v)| (k.to_string(), json!(v))));
            } else if !(nums.is_empty() && (verb == "answer" || a.contains_key("el"))) {
                return Err(format!("bad_command: {verb} needs X Y"));
            }
        }
        other => {
            return Err(format!(
                "bad_command: {other} needs the draw grammar (draw-lines feature)"
            ));
        }
    }
    Ok((verb, a))
}

impl DrawGate {
    pub fn new(shared: Arc<DrawShared>, sink: Box<dyn UiSink>, clock: Box<dyn Clock>) -> Self {
        DrawGate {
            shared,
            sink,
            clock,
            secure: None,
            window_at: None,
            pointer: None,
        }
    }

    /// Password-field check (P7's secure scan): a drawing over one is refused.
    pub fn with_secure_check(mut self, f: SecureCheck) -> Self {
        self.secure = Some(f);
        self
    }

    /// The window a drawing follows.
    pub fn with_window_at(mut self, f: WindowAt) -> Self {
        self.window_at = Some(f);
        self
    }

    pub fn with_pointer(mut self, f: PointerAt) -> Self {
        self.pointer = Some(f);
        self
    }

    pub fn shared(&self) -> &Arc<DrawShared> {
        &self.shared
    }

    fn draw(&mut self, line: &str, mapping: &Mapping, element: Option<[f64; 4]>) -> Result<&'static str, String> {
        let (shape, args) = parse_draw(line, mapping.frame, element)?;
        let el_global = element.map(|r| frame_rect(mapping, r));
        let now = self.clock.now_ms();
        if shape == "clear" {
            self.clear();
            return Ok("overlay");
        }
        if shape == "erase" {
            let op = match s(&args, "id") {
                Some(id) => DrawOp::Erase {
                    ids: vec![id],
                    rect: None,
                },
                None => {
                    let r = [num(&args, "x"), num(&args, "y"), num(&args, "w"), num(&args, "h")];
                    let [Some(x), Some(y), Some(w), Some(h)] = r else {
                        return Err("bad_command: erase needs @id or X Y W H".into());
                    };
                    DrawOp::Erase {
                        ids: vec![],
                        rect: Some(frame_rect(mapping, [x, y, w, h])),
                    }
                }
            };
            self.shared.store().apply(op.clone(), now)?;
            self.sink.post(HostEvent::Draw(op));
            return Ok("overlay");
        }
        let pointer = self.pointer.as_ref().map_or((0.0, 0.0), |f| f());
        let mut placed = place(&shape, &args, mapping, el_global, pointer).ok_or("no_frame_mapping")?;
        let free_answer = shape == "answer" && el_global.is_none() && !args.contains_key("x");
        if !free_answer && let Some(check) = &self.secure {
            let r = placed.rect;
            if check(r) {
                return Err(SECURE.into());
            }
        }
        placed.draw_ms = draw_ms(&shape, &placed.pts(), num(&args, "speed"));
        placed.key = self.shared.next_key();
        let centre = (
            placed.rect[0] + placed.rect[2] / 2.0,
            placed.rect[1] + placed.rect[3] / 2.0,
        );
        let hwnd = if free_answer {
            None
        } else {
            self.window_at.as_ref().and_then(|f| f(centre))
        };
        let keep = args.get("keep").and_then(Value::as_bool).unwrap_or(false);
        let rect = placed.rect;
        let op = DrawOp::Add {
            id: s(&args, "id"),
            verb: shape,
            args: serde_json::to_value(&placed).map_err(|e| e.to_string())?,
            rect,
            keep,
            anchor: hwnd.map(|h| Anchor {
                hwnd: h,
                element_runtime_id: None,
            }),
        };
        self.shared.store().apply(op.clone(), now)?;
        self.sink.post(HostEvent::Draw(op));
        Ok("overlay")
    }
}

impl DrawGate {
    /// A point on an element outlines it; a point's label is drawn under
    /// the companion (Mac `ClientSession.show`). Best effort: a full store
    /// just leaves them out.
    fn point_marks(&mut self, at: GlobalPoint, el: Option<[f64; 4]>, label: Option<String>) {
        let now = self.clock.now_ms();
        let mut below = at.y + 34.0;
        let mut ops = vec![];
        if let Some(r) = el.filter(|r| r[2] > 2.0 && r[3] > 2.0) {
            let rect = [r[0] - 4.0, r[1] - 4.0, r[2] + 8.0, r[3] + 8.0];
            below = below.max(r[1] + r[3] + 8.0);
            ops.push(self.mark("box", rect, [rect[0] + rect[2] / 2.0, rect[1] + rect[3]], None));
        }
        if let Some(t) = label {
            ops.push(self.mark("label", [at.x, at.y, 0.0, 0.0], [at.x, below], Some(t)));
        }
        for op in ops {
            if self.shared.store().apply(op.clone(), now).is_ok() {
                self.sink.post(HostEvent::Draw(op));
            }
        }
    }

    fn mark(&self, shape: &str, rect: [f64; 4], anchor: [f64; 2], text: Option<String>) -> DrawOp {
        let placed = Placed {
            shape: shape.into(),
            rect,
            anchor,
            text,
            draw_ms: 450,
            key: self.shared.next_key(),
            ..Placed::default()
        };
        DrawOp::Add {
            id: None,
            verb: shape.into(),
            args: serde_json::to_value(&placed).unwrap_or_default(),
            rect,
            keep: false,
            anchor: None,
        }
    }
}

/// The colour names a `style` line may use (the draw grammar's).
pub const STYLE_COLORS: &[&str] = &[
    "red", "orange", "yellow", "green", "mint", "teal", "cyan", "blue", "indigo", "purple", "pink", "brown", "gray",
    "white", "black",
];

/// `style [text=COLOR] [background=COLOR] [size=small|normal|large]
/// [pointer=slow|normal|fast]`: at least one option, each known.
pub fn parse_style(line: &str) -> Result<OverlayStyle, String> {
    let rest = line.trim();
    let rest = rest
        .get(..5)
        .filter(|w| w.eq_ignore_ascii_case("style"))
        .map_or(rest, |_| &rest[5..]);
    let mut st = OverlayStyle::default();
    for tok in rest.split_whitespace() {
        let (k, v) = tok
            .split_once('=')
            .ok_or_else(|| format!("bad_command: style takes key=value options, not {tok:?}"))?;
        let v = v.trim_matches(|c| c == '"' || c == '\'').to_ascii_lowercase();
        let allowed: &[&str] = match k.to_ascii_lowercase().as_str() {
            "text" | "background" | "bg" => STYLE_COLORS,
            "size" => &["small", "normal", "large"],
            "pointer" | "speed" => &["slow", "normal", "fast"],
            _ => return Err(format!("bad_command: style has no option {k:?}")),
        };
        if !allowed.contains(&v.as_str()) {
            return Err(format!(
                "bad_command: style {k}={v} is not one of {}",
                allowed.join(", ")
            ));
        }
        match k.to_ascii_lowercase().as_str() {
            "text" => st.text = Some(v),
            "background" | "bg" => st.background = Some(v),
            "size" => st.size = Some(v),
            _ => st.pointer = Some(v),
        }
    }
    if st == OverlayStyle::default() {
        return Err("bad_command: style needs text=, background=, size= or pointer=".into());
    }
    Ok(st)
}

/// Ok when `text` on `background` reads well enough (the Settings pane's
/// WCAG floor); else `bad_command` with the reason.
pub fn readable(text: &str, background: &str) -> Result<(), String> {
    use crate::pages::settings_panes::{MIN_CONTRAST, contrast, rgb};
    let ratio = contrast(rgb(text), rgb(background));
    if ratio < MIN_CONTRAST {
        return Err(format!(
            "bad_command: {text} on {background} is hard to read (contrast {ratio:.1}:1, at least \
             {MIN_CONTRAST}:1 needed); the look stays as it was"
        ));
    }
    Ok(())
}

impl CoreOverlay for DrawGate {
    fn line(
        &mut self,
        verb: &str,
        line: &str,
        mapping: &Mapping,
        element: Option<[f64; 4]>,
        _mode: Mode,
    ) -> Result<&'static str, String> {
        // As the Mac: a point (the companion flies) and clear still work
        // while drawing is paused; drawings are refused.
        if verb == "point" {
            let el = element.map(|r| frame_rect(mapping, r));
            let (at, label) = parse_point(line, mapping, el)?;
            self.sink.post(HostEvent::Draw(DrawOp::Point {
                at,
                label: label.clone(),
                hold_ms: POINT_HOLD_MS,
            }));
            if !self.shared.paused() {
                self.point_marks(at, el, label);
            }
            return Ok("overlay");
        }
        if base_verb(verb) == "clear" {
            self.clear();
            return Ok("overlay");
        }
        // The overlay's look: never a drawing, so not refused while paused.
        if verb == "style" {
            let style = parse_style(line)?;
            // Colours hard to read together are refused here, so the
            // brain hears it (x-style: bad_command with the reason).
            if style.text.is_some() || style.background.is_some() {
                let (text, background) = self.shared.look();
                let text = style.text.clone().unwrap_or(text);
                let background = style.background.clone().unwrap_or(background);
                readable(&text, &background)?;
                self.shared.set_look(&text, &background);
            }
            self.sink.post(HostEvent::Style(style));
            return Ok("overlay");
        }
        if self.shared.paused() {
            return Err(PAUSED.into());
        }
        self.draw(line, mapping, element)
    }

    fn clear(&mut self) {
        self.shared.store().clear();
        self.sink.post(HostEvent::Draw(DrawOp::Clear));
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn style_lines_parse_and_unknown_options_are_refused() {
        let st = parse_style("style text=white background=indigo size=large pointer=slow").unwrap();
        assert_eq!(st.text.as_deref(), Some("white"));
        assert_eq!(st.background.as_deref(), Some("indigo"));
        assert_eq!(st.size.as_deref(), Some("large"));
        assert_eq!(st.pointer.as_deref(), Some("slow"));
        assert_eq!(
            parse_style("style bg=\"Black\"").unwrap().background.as_deref(),
            Some("black")
        );
        assert!(parse_style("style").is_err());
        assert!(parse_style("style text=chartreuse").is_err());
        assert!(parse_style("style font=big").is_err());
        assert!(parse_style("style white").is_err());
    }

    #[test]
    fn a_style_line_hard_to_read_is_refused_before_the_ack() {
        let (mut g, rx, shared) = gate();
        let m = mapping();
        let r = g.line("style", "style text=yellow background=white", &m, None, Mode::DryRun);
        assert!(
            r.as_ref()
                .is_err_and(|e| e.starts_with("bad_command:") && e.contains("hard to read")),
            "{r:?}"
        );
        assert!(rx.try_recv().is_err(), "nothing changes on screen");
        // One colour alone merges with the look now: white text on the
        // default indigo is fine, then a yellow background under it is not.
        assert_eq!(
            g.line("style", "style background=black", &m, None, Mode::DryRun),
            Ok("overlay")
        );
        assert_eq!(shared.look(), ("white".to_string(), "black".to_string()));
        shared.set_look("black", "white");
        assert!(g.line("style", "style text=yellow", &m, None, Mode::DryRun).is_err());
        assert_eq!(
            g.line("style", "style size=large", &m, None, Mode::DryRun),
            Ok("overlay")
        );
    }

    #[test]
    fn a_style_line_reaches_the_ui_even_while_paused() {
        let (mut g, rx, shared) = gate();
        shared.set_paused(true);
        let m = mapping();
        assert_eq!(
            g.line("style", "style text=black background=white", &m, None, Mode::DryRun),
            Ok("overlay")
        );
        assert!(matches!(
            rx.try_recv(),
            Ok(HostEvent::Style(OverlayStyle { text: Some(_), .. }))
        ));
    }

    use super::*;
    use std::sync::mpsc;

    struct NoSink;
    impl UiSink for NoSink {
        fn post(&self, _e: HostEvent) {}
    }

    struct FakeClock(u64);
    impl Clock for FakeClock {
        fn now_ms(&self) -> u64 {
            self.0
        }
    }

    fn gate() -> (DrawGate, mpsc::Receiver<HostEvent>, Arc<DrawShared>) {
        let (tx, rx) = mpsc::channel();
        let shared = DrawShared::new();
        let g = DrawGate::new(
            shared.clone(),
            Box::new(crate::contracts::ChannelSink(std::sync::Mutex::new(tx))),
            Box::new(FakeClock(1_000)),
        )
        .with_pointer(Box::new(|| (5.0, 6.0)));
        (g, rx, shared)
    }

    /// A 1000x500 frame of the region at (100, 50) sized 2000x1000: 2x.
    fn mapping() -> Mapping {
        Mapping {
            region: [100.0, 50.0, 2000.0, 1000.0],
            frame: [1000, 500],
        }
    }

    #[test]
    fn frame_pixels_map_to_global_pixels() {
        let m = mapping();
        assert_eq!(frame_point(&m, 0.0, 0.0), (101.0, 51.0), "pixel centre");
        assert_eq!(frame_rect(&m, [10.0, 20.0, 30.0, 40.0]), [120.0, 90.0, 60.0, 80.0]);
        assert_eq!(frame_rect(&m, [0.0, 0.0, 1000.0, 500.0]), m.region, "the whole frame");
        assert_eq!(base_verb("el_box"), "box");
        assert_eq!(base_verb("rect"), "box");
        assert_eq!(line_element("box #12 \"Save\""), Some(12));
        assert_eq!(line_element("box 1 2 3 4"), None);
    }

    #[test]
    fn the_legacy_lines_are_drawn() {
        let (mut g, rx, shared) = gate();
        let m = mapping();
        assert_eq!(
            g.line("circle", "circle 100 100 20", &m, None, Mode::Guide),
            Ok("overlay")
        );
        assert_eq!(
            g.line("arrow", "arrow 10 10 200 200", &m, None, Mode::Guide),
            Ok("overlay")
        );
        assert_eq!(
            g.line("highlight", "highlight 10 10 50 20", &m, None, Mode::Guide),
            Ok("overlay")
        );
        assert_eq!(shared.store().len(), 3);
        let first = rx.try_recv().unwrap();
        let HostEvent::Draw(DrawOp::Add { verb, rect, args, .. }) = first else {
            panic!("{first:?}")
        };
        assert_eq!(verb, "circle");
        assert_eq!(rect, [261.0, 211.0, 80.0, 80.0], "centre (301, 251), radius 40");
        assert_eq!(args["key"], "g1");
        assert_eq!(g.line("clear", "clear", &m, None, Mode::Guide), Ok("overlay"));
        assert!(shared.store().is_empty());
        assert!(rx.try_iter().any(|e| matches!(e, HostEvent::Draw(DrawOp::Clear))));
    }

    #[test]
    fn bad_and_unknown_lines_are_refused() {
        let (mut g, _rx, shared) = gate();
        let m = mapping();
        let e = g
            .line("circle", "circle 5000 10 20", &m, None, Mode::DryRun)
            .unwrap_err();
        assert!(e.starts_with("bad_command"), "{e}");
        let e = g
            .line("frobnicate", "frobnicate 1 2", &m, None, Mode::DryRun)
            .unwrap_err();
        assert!(e.starts_with("bad_command"), "{e}");
        let e = g.line("box", "box 1 2", &m, None, Mode::DryRun).unwrap_err();
        assert!(e.starts_with("bad_command"), "{e}");
        assert!(shared.store().is_empty());
    }

    #[test]
    fn paused_drawing_is_refused() {
        let (mut g, _rx, shared) = gate();
        shared.set_paused(true);
        assert_eq!(
            g.line("box", "box 1 2 3 4", &mapping(), None, Mode::Guide),
            Err(PAUSED.to_string())
        );
        let e = g
            .line("circle", "circle 10 10 5", &mapping(), None, Mode::Guide)
            .unwrap_err();
        assert!(e.starts_with("draw_paused"), "legacy ink too");
        assert_eq!(
            g.line("point", "point 1 2 \"Here\"", &mapping(), None, Mode::Guide),
            Ok("overlay"),
            "the companion still points"
        );
        assert!(shared.store().is_empty(), "but draws no label");
        assert_eq!(g.line("clear", "clear", &mapping(), None, Mode::Guide), Ok("overlay"));
        shared.set_paused(false);
        assert!(g.line("box", "box 1 2 3 4", &mapping(), None, Mode::Guide).is_ok());
    }

    #[test]
    fn password_fields_are_never_drawn_over() {
        let (g, _rx, shared) = gate();
        // A password field at global (100..300, 50..100).
        let mut g = g.with_secure_check(Box::new(|r| {
            super::super::hit_test::intersects(r, [100.0, 50.0, 200.0, 50.0])
        }));
        let e = g
            .line("box", "box 0 0 10 10", &mapping(), None, Mode::Guide)
            .unwrap_err();
        assert_eq!(e, SECURE);
        assert!(g.line("box", "box 0 100 10 10", &mapping(), None, Mode::Guide).is_ok());
        assert_eq!(shared.store().len(), 1);
    }

    #[test]
    fn the_kept_limit_is_the_lines_error() {
        let (mut g, _rx, _shared) = gate();
        let m = mapping();
        for i in 0..8 {
            g.line("box", &format!("box {i} 0 5 5 @k{i} keep"), &m, None, Mode::Guide)
                .unwrap();
        }
        let e = g
            .line("box", "box 50 50 5 5 @k9 keep", &m, None, Mode::Guide)
            .unwrap_err();
        assert!(e.starts_with("draw_limit"), "{e}");
    }

    #[test]
    fn points_fly_the_companion() {
        let (mut g, rx, shared) = gate();
        assert_eq!(
            g.line("point", "point 0 0 \"Here\"", &mapping(), None, Mode::Guide),
            Ok("overlay")
        );
        let HostEvent::Draw(DrawOp::Point { at, label, hold_ms }) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!((at.x, at.y), (101.0, 51.0));
        assert_eq!(label.as_deref(), Some("Here"));
        assert_eq!(hold_ms, POINT_HOLD_MS);
        let HostEvent::Draw(DrawOp::Add { verb, args, .. }) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(
            (verb.as_str(), &args["anchor"]),
            ("label", &json!([101.0, 85.0])),
            "label under the companion"
        );
        assert_eq!(shared.store().len(), 1);
        // On an element: its centre, and the element outlined.
        g.line(
            "point",
            "point #3",
            &mapping(),
            Some([0.0, 0.0, 10.0, 10.0]),
            Mode::Guide,
        )
        .unwrap();
        let HostEvent::Draw(DrawOp::Point { at, .. }) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!((at.x, at.y), (110.0, 60.0));
        let HostEvent::Draw(DrawOp::Add { verb, rect, .. }) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!((verb.as_str(), rect), ("box", [96.0, 46.0, 28.0, 28.0]));
        assert!(g.line("point", "point 5000 1", &mapping(), None, Mode::Guide).is_err());
        // Keys are unique across gates of one store (a reconnect).
        let other = DrawGate::new(shared.clone(), Box::new(NoSink), Box::new(FakeClock(0)));
        assert_ne!(other.shared().next_key(), shared.next_key());
    }

    #[test]
    fn element_lines_land_on_the_element_and_erase_works() {
        let (g, rx, shared) = gate();
        let mut g = g.with_window_at(Box::new(|_| Some(4242)));
        let m = mapping();
        g.line(
            "box",
            "box #3 \"Save\" @save",
            &m,
            Some([10.0, 10.0, 20.0, 10.0]),
            Mode::Guide,
        )
        .unwrap();
        let HostEvent::Draw(DrawOp::Add {
            rect, anchor, id, args, ..
        }) = rx.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(rect, [116.0, 66.0, 48.0, 28.0], "4 px outside the element");
        assert_eq!(anchor.unwrap().hwnd, 4242);
        assert_eq!(id.as_deref(), Some("save"));
        assert_eq!(args["text"], "Save");
        g.line("erase", "erase @save", &m, None, Mode::Guide).unwrap();
        assert!(shared.store().is_empty());
        g.line("box", "box 0 0 10 10", &m, None, Mode::Guide).unwrap();
        g.line("erase", "erase 0 0 20 20", &m, None, Mode::Guide).unwrap();
        assert!(shared.store().is_empty());
    }

    #[test]
    fn a_free_answer_goes_by_the_pointer() {
        let (mut g, rx, _shared) = gate();
        g.line("answer", "answer \"It is on the left\"", &mapping(), None, Mode::Guide)
            .unwrap();
        let HostEvent::Draw(DrawOp::Add { args, .. }) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(args["anchor"], json!([29.0, 30.0]));
        assert_eq!(args["text"], "It is on the left");
    }

    #[test]
    fn ink_is_paced_by_its_length() {
        assert_eq!(draw_ms("box", &[], None), 450);
        assert_eq!(draw_ms("pen", &[(0.0, 0.0), (700.0, 0.0)], None), 1000);
        assert_eq!(draw_ms("pen", &[(0.0, 0.0), (1.0, 0.0)], None), 200);
        assert_eq!(draw_ms("marker", &[(0.0, 0.0), (90_000.0, 0.0)], None), 6000);
        assert_eq!(draw_ms("stroke", &[(0.0, 0.0), (700.0, 0.0)], Some(350.0)), 2000);
    }
}
