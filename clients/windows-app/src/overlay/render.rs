//! Software rendering of the overlay into a premultiplied BGRA buffer (the
//! layout `UpdateLayeredWindow` takes from a 32-bit DIB): anti-aliased
//! shapes by signed distance, text from a [`TextRaster`] coverage mask
//! (GDI on Windows, see `window.rs`), and the painters for the companion,
//! its pills and bubble, and every drawing shape. Pure and OS-neutral.
//!
//! Everything is in canvas pixels; callers pass the canvas's global origin
//! and the DPI scale.

use super::buddy::{BuddyState, Frame2D};
use super::draw_store::DrawItem;
use super::flight::polyline_point;
use super::hit_test;
use super::pill::{PillButton, PillLayout};

/// A straight (not premultiplied) colour, components 0-1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rgba {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Rgba {
    pub const fn hex(v: u32) -> Rgba {
        Rgba {
            r: ((v >> 16) & 0xFF) as f32 / 255.0,
            g: ((v >> 8) & 0xFF) as f32 / 255.0,
            b: (v & 0xFF) as f32 / 255.0,
            a: 1.0,
        }
    }

    pub fn alpha(self, a: f64) -> Rgba {
        Rgba {
            a: (self.a as f64 * a).clamp(0.0, 1.0) as f32,
            ..self
        }
    }

    /// `#RRGGBB`, `#RRGGBBAA` or a drawing colour name. Alpha never below
    /// the grammar's floor (0x40), whatever reached the overlay.
    pub fn parse(s: &str) -> Option<Rgba> {
        let s = s.trim().to_ascii_lowercase();
        if let Some(v) = named(&s) {
            return Some(Rgba::hex(v));
        }
        let h = s.strip_prefix('#')?;
        if !(h.len() == 6 || h.len() == 8) || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let v = u32::from_str_radix(h, 16).ok()?;
        if h.len() == 6 {
            return Some(Rgba::hex(v));
        }
        let a = (v & 0xFF).max(0x40) as f32 / 255.0;
        Some(Rgba { a, ..Rgba::hex(v >> 8) })
    }

    /// Relative luminance (sRGB approximation), for contrast choices.
    pub fn luma(self) -> f32 {
        0.2126 * self.r + 0.7152 * self.g + 0.0722 * self.b
    }
}

/// The drawing colour names (Mac `DrawColor.names`).
pub fn named(s: &str) -> Option<u32> {
    Some(match s {
        "red" => 0xFF3B30,
        "orange" => 0xFF9500,
        "yellow" => 0xFFCC00,
        "green" => 0x34C759,
        "mint" => 0x00C7BE,
        "teal" => 0x30B0C7,
        "cyan" => 0x32ADE6,
        "blue" => 0x007AFF,
        "indigo" => 0x5856D6,
        "purple" => 0xAF52DE,
        "pink" => 0xFF2D55,
        "brown" => 0xA2845E,
        "gray" | "grey" => 0x8E8E93,
        "white" => 0xFFFFFF,
        "black" => 0x000000,
        _ => return None,
    })
}

/// The overlay's colours (Mac `Theme.Palette`), with the user's text and
/// background choices and high contrast applied.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Palette {
    pub canopy: Rgba,
    pub canopy_hi: Rgba,
    pub canopy_deep: Rgba,
    pub hold: Rgba,
    pub cutaway: Rgba,
    pub landed: Rgba,
    /// Text on pills, bubbles and cards.
    pub text: Rgba,
    /// Pill, bubble and card background.
    pub surface: Rgba,
    pub hairline: Rgba,
    /// The default drawing colour.
    pub ink: Rgba,
}

impl Palette {
    pub fn new(dark: bool, high_contrast: bool, text: Option<Rgba>, background: Option<Rgba>) -> Palette {
        let mut p = if dark {
            Palette {
                canopy: Rgba::hex(0xFF7246),
                canopy_hi: Rgba::hex(0xFF9C73),
                canopy_deep: Rgba::hex(0xF0582B),
                hold: Rgba::hex(0xFFBB2E),
                cutaway: Rgba::hex(0xFF5577),
                landed: Rgba::hex(0x38C98B),
                text: Rgba::hex(0xF3F4F7),
                surface: Rgba::hex(0x1D1F26).alpha(0.94),
                hairline: Rgba::hex(0xFFFFFF).alpha(0.12),
                ink: Rgba::hex(0xFF7246),
            }
        } else {
            Palette {
                canopy: Rgba::hex(0xFF6233),
                canopy_hi: Rgba::hex(0xFF8F61),
                canopy_deep: Rgba::hex(0xE34A1C),
                hold: Rgba::hex(0xF2A600),
                cutaway: Rgba::hex(0xE3365A),
                landed: Rgba::hex(0x1FA971),
                text: Rgba::hex(0x15171C),
                surface: Rgba::hex(0xFFFFFF).alpha(0.94),
                hairline: Rgba::hex(0x15171C).alpha(0.14),
                ink: Rgba::hex(0xFF6233),
            }
        };
        if high_contrast {
            p.surface.a = 1.0;
            p.hairline = p.text.alpha(0.6);
        }
        if let Some(t) = text {
            p.text = t;
        }
        if let Some(b) = background {
            p.surface = b;
        }
        p
    }

    pub fn state(&self, s: BuddyState) -> Rgba {
        match s {
            BuddyState::Waiting | BuddyState::Paused => self.hold,
            BuddyState::Error => self.cutaway,
            BuddyState::Done => self.landed,
            _ => self.canopy,
        }
    }
}

/// A coverage mask (0-255) of rendered text.
#[derive(Clone, Debug, PartialEq)]
pub struct Mask {
    pub w: usize,
    pub h: usize,
    pub data: Vec<u8>,
}

/// Text rendering: GDI on Windows, a block font elsewhere (tests).
pub trait TextRaster {
    /// Width and height in pixels of one line at `px`.
    fn measure(&self, text: &str, px: f64, bold: bool) -> (f64, f64);
    fn raster(&self, text: &str, px: f64, bold: bool) -> Option<Mask>;
}

/// Fixed-pitch boxes: measurable and visible without a font (tests and
/// non-Windows builds).
pub struct BlockText;

impl TextRaster for BlockText {
    fn measure(&self, text: &str, px: f64, _bold: bool) -> (f64, f64) {
        ((text.chars().count() as f64 * px * 0.55).ceil(), (px * 1.3).ceil())
    }

    fn raster(&self, text: &str, px: f64, bold: bool) -> Option<Mask> {
        let (w, h) = self.measure(text, px, bold);
        let (w, h) = (w as usize, h as usize);
        if w == 0 || h == 0 {
            return None;
        }
        let mut data = vec![0u8; w * h];
        let cell = px * 0.55;
        for (i, c) in text.chars().enumerate() {
            if c.is_whitespace() {
                continue;
            }
            let x0 = (i as f64 * cell + cell * 0.15) as usize;
            let x1 = ((i as f64 + 1.0) * cell - cell * 0.15) as usize;
            for y in (h / 4)..(h * 3 / 4) {
                for x in x0..x1.min(w) {
                    data[y * w + x] = 255;
                }
            }
        }
        Some(Mask { w, h, data })
    }
}

/// Premultiplied BGRA pixels, row-major, top-down.
#[derive(Clone, Debug, PartialEq)]
pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub px: Vec<u32>,
    /// Distance evaluations so far (cost accounting for tests).
    pub evals: u64,
    /// Per-pixel coverage of the stroke being drawn (all zero between calls).
    scratch: Vec<u8>,
}

/// Tile edge for skipping empty and full areas of a distance field.
const TILE: i64 = 8;

fn clamp01(v: f64) -> f64 {
    v.clamp(0.0, 1.0)
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Canvas {
        Canvas {
            w,
            h,
            px: vec![0; w * h],
            evals: 0,
            scratch: vec![],
        }
    }

    pub fn resize(&mut self, w: usize, h: usize) {
        if (w, h) != (self.w, self.h) {
            *self = Canvas::new(w, h);
        }
    }

    pub fn clear(&mut self) {
        self.px.iter_mut().for_each(|p| *p = 0);
    }

    /// (a, r, g, b) at a pixel, premultiplied 0-255.
    pub fn at(&self, x: usize, y: usize) -> (u8, u8, u8, u8) {
        let v = self.px[y * self.w + x];
        ((v >> 24) as u8, (v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    /// Source-over blend of `c` at `coverage` (0-1).
    #[inline]
    pub fn blend(&mut self, x: i64, y: i64, c: Rgba, coverage: f64) {
        if x < 0 || y < 0 || x >= self.w as i64 || y >= self.h as i64 {
            return;
        }
        let sa = (c.a as f64 * coverage).clamp(0.0, 1.0);
        if sa <= 0.0 {
            return;
        }
        let i = y as usize * self.w + x as usize;
        let d = self.px[i];
        let k = 1.0 - sa;
        let ch = |shift: u32, s: f32| -> u32 {
            let dv = ((d >> shift) & 0xFF) as f64;
            ((s as f64 * sa * 255.0 + dv * k).round().clamp(0.0, 255.0)) as u32
        };
        let a = ((sa * 255.0 + ((d >> 24) & 0xFF) as f64 * k).round().clamp(0.0, 255.0)) as u32;
        self.px[i] = (a << 24) | (ch(16, c.r) << 16) | (ch(8, c.g) << 8) | ch(0, c.b);
    }

    /// Paint by signed distance (negative inside) over `bbox` (canvas px).
    /// `d` must not grow faster than the true distance (1-Lipschitz):
    /// 8x8 tiles whose centre is farther than their half-diagonal from the
    /// edge are skipped (outside) or filled solid (inside) without per-pixel
    /// work, so big outlines and fills cost their edge, not their area.
    pub fn sdf(&mut self, bbox: [f64; 4], c: Rgba, d: impl Fn(f64, f64) -> f64) {
        let Some((x0, y0, x1, y1)) = self.clip(bbox) else {
            return;
        };
        let mut ty = y0;
        while ty < y1 {
            let ty1 = (ty + TILE).min(y1);
            let mut tx = x0;
            while tx < x1 {
                let tx1 = (tx + TILE).min(x1);
                let (cx, cy) = ((tx + tx1) as f64 / 2.0, (ty + ty1) as f64 / 2.0);
                let reach = ((tx1 - tx) as f64).hypot((ty1 - ty) as f64) / 2.0 + 0.5;
                self.evals += 1;
                let dc = d(cx, cy);
                if dc > reach {
                    tx = tx1;
                    continue;
                }
                let solid = dc < -reach;
                for y in ty..ty1 {
                    for x in tx..tx1 {
                        let cov = if solid {
                            1.0
                        } else {
                            self.evals += 1;
                            clamp01(0.5 - d(x as f64 + 0.5, y as f64 + 0.5))
                        };
                        if cov > 0.0 {
                            self.blend(x, y, c, cov);
                        }
                    }
                }
                tx = tx1;
            }
            ty = ty1;
        }
    }

    /// `sdf` evaluated at every pixel: for estimates that may overshoot.
    pub fn sdf_exact(&mut self, bbox: [f64; 4], c: Rgba, d: impl Fn(f64, f64) -> f64) {
        let Some((x0, y0, x1, y1)) = self.clip(bbox) else {
            return;
        };
        for y in y0..y1 {
            for x in x0..x1 {
                self.evals += 1;
                let cov = clamp01(0.5 - d(x as f64 + 0.5, y as f64 + 0.5));
                if cov > 0.0 {
                    self.blend(x, y, c, cov);
                }
            }
        }
    }

    /// `bbox` clipped to the canvas, in whole pixels.
    fn clip(&self, bbox: [f64; 4]) -> Option<(i64, i64, i64, i64)> {
        if !bbox.iter().all(|v| v.is_finite()) {
            return None;
        }
        let x0 = (bbox[0].floor() as i64).max(0);
        let y0 = (bbox[1].floor() as i64).max(0);
        let x1 = ((bbox[0] + bbox[2]).ceil() as i64).min(self.w as i64);
        let y1 = ((bbox[1] + bbox[3]).ceil() as i64).min(self.h as i64);
        (x0 < x1 && y0 < y1).then_some((x0, y0, x1, y1))
    }

    pub fn fill_circle(&mut self, cx: f64, cy: f64, r: f64, c: Rgba) {
        self.sdf([cx - r - 1.0, cy - r - 1.0, 2.0 * r + 2.0, 2.0 * r + 2.0], c, |x, y| {
            (x - cx).hypot(y - cy) - r
        });
    }

    pub fn stroke_circle(&mut self, cx: f64, cy: f64, r: f64, width: f64, c: Rgba) {
        let o = r + width;
        self.sdf([cx - o - 1.0, cy - o - 1.0, 2.0 * o + 2.0, 2.0 * o + 2.0], c, |x, y| {
            ((x - cx).hypot(y - cy) - r).abs() - width / 2.0
        });
    }

    fn round_rect_d(r: [f64; 4], radius: f64, x: f64, y: f64) -> f64 {
        let rad = radius.min(r[2] / 2.0).min(r[3] / 2.0).max(0.0);
        let (cx, cy) = (r[0] + r[2] / 2.0, r[1] + r[3] / 2.0);
        let qx = (x - cx).abs() - (r[2] / 2.0 - rad);
        let qy = (y - cy).abs() - (r[3] / 2.0 - rad);
        qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad
    }

    pub fn fill_round_rect(&mut self, r: [f64; 4], radius: f64, c: Rgba) {
        self.sdf(hit_test::inflate(r, 1.0), c, |x, y| Self::round_rect_d(r, radius, x, y));
    }

    pub fn stroke_round_rect(&mut self, r: [f64; 4], radius: f64, width: f64, c: Rgba) {
        self.sdf(hit_test::inflate(r, width + 1.0), c, |x, y| {
            Self::round_rect_d(r, radius, x, y).abs() - width / 2.0
        });
    }

    pub fn stroke_ellipse(&mut self, r: [f64; 4], width: f64, c: Rgba) {
        // The ellipse distance is an estimate (it can overshoot far from
        // the edge), so no tile skipping.
        self.sdf_exact(hit_test::inflate(r, width + 1.0), c, |x, y| {
            hit_test::dist_to_ellipse_edge((x, y), r) - width / 2.0
        });
    }

    /// A round-capped polyline. Each segment is rasterised over its own
    /// tiles into a coverage mask (max, so joints do not double the alpha),
    /// then the touched tiles are composited once: the cost follows the
    /// stroke's length, not its bounding box.
    pub fn stroke_polyline(&mut self, pts: &[(f64, f64)], width: f64, c: Rgba) {
        if pts.is_empty() || self.w == 0 || self.h == 0 {
            return;
        }
        let half = width / 2.0;
        if self.scratch.len() < self.w * self.h {
            self.scratch = vec![0; self.w * self.h];
        }
        let segs: Vec<((f64, f64), (f64, f64))> = if pts.len() == 1 {
            vec![(pts[0], pts[0])]
        } else {
            pts.windows(2).map(|w| (w[0], w[1])).collect()
        };
        let tiles_x = (self.w as i64 + TILE - 1) / TILE;
        let mut touched: Vec<i64> = vec![];
        for (a, b) in segs {
            let Some(bb) = hit_test::bounding(&[a, b]) else {
                continue;
            };
            let Some((x0, y0, x1, y1)) = self.clip(hit_test::inflate(bb, half + 1.0)) else {
                continue;
            };
            // Tiles aligned to the canvas grid, so a tile is composited once.
            let mut ty = y0 / TILE * TILE;
            while ty < y1 {
                let mut tx = x0 / TILE * TILE;
                while tx < x1 {
                    let (tx1, ty1) = ((tx + TILE).min(self.w as i64), (ty + TILE).min(self.h as i64));
                    let (cx, cy) = ((tx + tx1) as f64 / 2.0, (ty + ty1) as f64 / 2.0);
                    let reach = ((tx1 - tx) as f64).hypot((ty1 - ty) as f64) / 2.0 + 0.5;
                    self.evals += 1;
                    if hit_test::dist_to_segment((cx, cy), a, b) - half <= reach {
                        let mut any = false;
                        for y in ty..ty1 {
                            for x in tx..tx1 {
                                self.evals += 1;
                                let d = hit_test::dist_to_segment((x as f64 + 0.5, y as f64 + 0.5), a, b) - half;
                                let cov = (clamp01(0.5 - d) * 255.0).round() as u8;
                                if cov > 0 {
                                    let i = y as usize * self.w + x as usize;
                                    self.scratch[i] = self.scratch[i].max(cov);
                                    any = true;
                                }
                            }
                        }
                        if any {
                            touched.push((ty / TILE) * tiles_x + tx / TILE);
                        }
                    }
                    tx += TILE;
                }
                ty += TILE;
            }
        }
        touched.sort_unstable();
        touched.dedup();
        for t in touched {
            let (tx, ty) = ((t % tiles_x) * TILE, (t / tiles_x) * TILE);
            for y in ty..(ty + TILE).min(self.h as i64) {
                for x in tx..(tx + TILE).min(self.w as i64) {
                    let i = y as usize * self.w + x as usize;
                    let v = std::mem::take(&mut self.scratch[i]);
                    if v > 0 {
                        self.blend(x, y, c, v as f64 / 255.0);
                    }
                }
            }
        }
    }

    pub fn fill_polygon(&mut self, pts: &[(f64, f64)], c: Rgba) {
        let Some(b) = hit_test::bounding(pts) else { return };
        self.sdf(hit_test::inflate(b, 1.0), c, |x, y| {
            let edge = {
                let mut closed = pts.to_vec();
                closed.push(pts[0]);
                hit_test::dist_to_polyline((x, y), &closed)
            };
            if point_in_polygon((x, y), pts) { -edge } else { edge }
        });
    }

    /// Text coverage in `c` with its top-left at (x, y).
    pub fn blit_mask(&mut self, m: &Mask, x: f64, y: f64, c: Rgba) {
        let (ox, oy) = (x.round() as i64, y.round() as i64);
        for my in 0..m.h {
            for mx in 0..m.w {
                let v = m.data[my * m.w + mx];
                if v > 0 {
                    self.blend(ox + mx as i64, oy + my as i64, c, v as f64 / 255.0);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text(&mut self, tr: &dyn TextRaster, s: &str, x: f64, y: f64, px: f64, bold: bool, c: Rgba) {
        if let Some(m) = tr.raster(s, px, bold) {
            self.blit_mask(&m, x, y, c);
        }
    }

    /// Any pixel painted (tests).
    pub fn painted(&self) -> usize {
        self.px.iter().filter(|p| (*p >> 24) != 0).count()
    }
}

pub fn point_in_polygon(p: (f64, f64), pts: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let n = pts.len();
    let mut j = n.wrapping_sub(1);
    for i in 0..n {
        let (a, b) = (pts[i], pts[j]);
        if (a.1 > p.1) != (b.1 > p.1) && p.0 < (b.0 - a.0) * (p.1 - a.1) / (b.1 - a.1) + a.0 {
            inside = !inside;
        }
        j = i;
    }
    inside
}

/// Points along a quadratic Bezier.
pub fn quad_points(a: (f64, f64), c: (f64, f64), b: (f64, f64), n: usize) -> Vec<(f64, f64)> {
    (0..=n)
        .map(|i| {
            let t = i as f64 / n as f64;
            let (u, v, w) = ((1.0 - t) * (1.0 - t), 2.0 * (1.0 - t) * t, t * t);
            (u * a.0 + v * c.0 + w * b.0, u * a.1 + v * c.1 + w * b.1)
        })
        .collect()
}

/// Catmull-Rom smoothing of a stroke into a dense polyline.
pub fn smooth(pts: &[(f64, f64)], per_segment: usize) -> Vec<(f64, f64)> {
    if pts.len() < 3 {
        return pts.to_vec();
    }
    let mut out = vec![pts[0]];
    for i in 0..pts.len() - 1 {
        let p0 = pts[i.saturating_sub(1)];
        let (p1, p2) = (pts[i], pts[i + 1]);
        let p3 = pts[(i + 2).min(pts.len() - 1)];
        let c1 = (p1.0 + (p2.0 - p0.0) / 6.0, p1.1 + (p2.1 - p0.1) / 6.0);
        let c2 = (p2.0 - (p3.0 - p1.0) / 6.0, p2.1 - (p3.1 - p1.1) / 6.0);
        for k in 1..=per_segment {
            let t = k as f64 / per_segment as f64;
            let mt = 1.0 - t;
            let f = |a: f64, b: f64, c: f64, d: f64| {
                mt * mt * mt * a + 3.0 * mt * mt * t * b + 3.0 * mt * t * t * c + t * t * t * d
            };
            out.push((f(p1.0, c1.0, c2.0, p2.0), f(p1.1, c1.1, c2.1, p2.1)));
        }
    }
    out
}

/// The first `fraction` of a polyline, by length.
pub fn partial(pts: &[(f64, f64)], fraction: f64) -> Vec<(f64, f64)> {
    if fraction >= 1.0 || pts.len() < 2 {
        return pts.to_vec();
    }
    let total = super::flight::polyline_len(pts);
    let mut left = fraction.max(0.0) * total;
    let mut out = vec![pts[0]];
    for w in pts.windows(2) {
        let d = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
        if left <= d {
            if let Some(p) = polyline_point(&[w[0], w[1]], if d == 0.0 { 0.0 } else { left / d }) {
                out.push(p);
            }
            return out;
        }
        out.push(w[1]);
        left -= d;
    }
    out
}

/// Words wrapped to `max_w` pixels; explicit newlines kept.
pub fn wrap(tr: &dyn TextRaster, text: &str, px: f64, bold: bool, max_w: f64) -> Vec<String> {
    let mut lines = vec![];
    for para in text.split('\n') {
        let mut line = String::new();
        for word in para.split_whitespace() {
            let cand = if line.is_empty() {
                word.to_string()
            } else {
                format!("{line} {word}")
            };
            if tr.measure(&cand, px, bold).0 <= max_w || line.is_empty() {
                line = cand;
            } else {
                lines.push(std::mem::take(&mut line));
                line = word.to_string();
            }
        }
        lines.push(line);
    }
    lines
}

// --- Painters ----------------------------------------------------------------

/// What a painter needs besides the canvas.
pub struct Ctx<'a> {
    /// The canvas's top-left in global pixels.
    pub origin: (f64, f64),
    /// Physical pixels per logical pixel.
    pub scale: f64,
    pub palette: &'a Palette,
    pub text: &'a dyn TextRaster,
    pub reduce_motion: bool,
    /// Where cards must stay (global pixels): the monitor, or None.
    pub bounds: Option<[f64; 4]>,
}

impl Ctx<'_> {
    pub fn local(&self, p: (f64, f64)) -> (f64, f64) {
        (p.0 - self.origin.0, p.1 - self.origin.1)
    }
}

/// The Drop: a teardrop with its tip at `frame.tip`, pointing up-left at
/// rest, tilted toward travel; its trail, the click ripple and the Done burst.
pub fn paint_buddy(cv: &mut Canvas, f: &Frame2D, ctx: &Ctx) {
    let s = ctx.scale;
    let p = ctx.palette;
    let col = p.state(f.state);
    for &(x, y, d, a) in &f.trail {
        let (lx, ly) = ctx.local((x, y));
        cv.fill_circle(lx, ly, d * s / 2.0, p.canopy.alpha(a));
    }
    if let Some((at, u)) = f.ripple {
        let (lx, ly) = ctx.local(at);
        cv.stroke_circle(lx, ly, (6.0 + 22.0 * u) * s, 2.0 * s, p.canopy.alpha(0.6 * (1.0 - u)));
    }
    let (tx, ty) = ctx.local(f.tip);
    let tx = tx + f.shake * s;
    let body = 10.5 * s * f.scale * (1.0 + 0.04 * f.breath);
    // Centre 13,13 from the tip at rest, rotated by the tilt.
    let a = f.tilt.to_radians();
    let (ox, oy) = (13.0 * s * f.scale, 13.0 * s * f.scale);
    let (cx, cy) = (tx + ox * a.cos() - oy * a.sin(), ty + ox * a.sin() + oy * a.cos());
    // The point: a triangle from the tip to the circle's two tangent points.
    let dir = (tx - cx, ty - cy);
    let dl = dir.0.hypot(dir.1).max(0.001);
    let (nx, ny) = (-dir.1 / dl, dir.0 / dl);
    let shadow = Rgba::hex(0x000000).alpha(0.18);
    cv.fill_circle(cx + 0.8 * s, cy + 1.6 * s, body, shadow);
    let tri = [
        (tx, ty),
        (cx + nx * body * 0.92, cy + ny * body * 0.92),
        (cx - nx * body * 0.92, cy - ny * body * 0.92),
    ];
    cv.fill_polygon(&tri, col);
    cv.fill_circle(cx, cy, body, col);
    cv.fill_circle(cx - body * 0.3, cy - body * 0.3, body * 0.35, p.canopy_hi.alpha(0.55));
    // State marks inside the body.
    let white = Rgba::hex(0xFFFFFF);
    match f.state {
        BuddyState::Listening => {
            let pulse = if ctx.reduce_motion { 0.5 } else { f.breath };
            cv.stroke_circle(cx, cy, body + (3.0 + 3.0 * pulse) * s, 1.6 * s, col.alpha(0.5));
        }
        BuddyState::Thinking => {
            for k in 0..3 {
                cv.fill_circle(cx + (k as f64 - 1.0) * 4.0 * s, cy, 1.4 * s, white);
            }
        }
        BuddyState::Paused => {
            cv.fill_round_rect([cx - 3.5 * s, cy - 4.0 * s, 2.4 * s, 8.0 * s], 1.0 * s, white);
            cv.fill_round_rect([cx + 1.1 * s, cy - 4.0 * s, 2.4 * s, 8.0 * s], 1.0 * s, white);
        }
        BuddyState::Error => {
            cv.stroke_polyline(
                &[(cx - 3.0 * s, cy - 3.0 * s), (cx + 3.0 * s, cy + 3.0 * s)],
                1.8 * s,
                white,
            );
            cv.stroke_polyline(
                &[(cx + 3.0 * s, cy - 3.0 * s), (cx - 3.0 * s, cy + 3.0 * s)],
                1.8 * s,
                white,
            );
        }
        BuddyState::Done => {
            cv.stroke_polyline(
                &[
                    (cx - 3.5 * s, cy),
                    (cx - 1.0 * s, cy + 2.8 * s),
                    (cx + 3.8 * s, cy - 3.0 * s),
                ],
                1.8 * s,
                white,
            );
        }
        BuddyState::Waiting => cv.fill_circle(cx, cy, 2.2 * s, white),
        BuddyState::Working | BuddyState::Idle => {}
    }
    if let Some(u) = f.burst {
        for k in 0..8 {
            let ang = k as f64 * std::f64::consts::PI / 4.0;
            let (r0, r1) = ((body + 4.0 * s) + 10.0 * s * u, (body + 8.0 * s) + 14.0 * s * u);
            cv.stroke_polyline(
                &[
                    (cx + r0 * ang.cos(), cy + r0 * ang.sin()),
                    (cx + r1 * ang.cos(), cy + r1 * ang.sin()),
                ],
                1.6 * s,
                p.landed.alpha(1.0 - u),
            );
        }
    }
}

/// A pill: the label (with Stop) or the confirmation (summary, countdown,
/// Cancel, Now). `hover`: the button under the pointer.
pub fn paint_pill(cv: &mut Canvas, l: &PillLayout, ctx: &Ctx, hover: Option<PillButton>) {
    let s = ctx.scale;
    let p = ctx.palette;
    let r = l.pill;
    cv.fill_round_rect(
        [r[0] + 0.5 * s, r[1] + 2.0 * s, r[2], r[3]],
        r[3] / 2.0,
        Rgba::hex(0).alpha(0.14),
    );
    cv.fill_round_rect(r, r[3] / 2.0, p.surface);
    cv.stroke_round_rect(r, r[3] / 2.0, 1.0 * s, p.hairline);
    cv.fill_circle(r[0] + 12.0 * s, r[1] + r[3] / 2.0, 3.5 * s, l.dot.unwrap_or(p.canopy));
    cv.text(ctx.text, &l.text, l.text_at.0, l.text_at.1, l.text_px, true, p.text);
    if let Some((m, level)) = l.meter {
        // Bars rising left to right; the lit ones show the voice reaching
        // the microphone. A plain redraw per level (no animation of its
        // own), so reduced motion needs nothing else.
        let lit = super::pill::lit_bars(level);
        let on = l.dot.unwrap_or(p.canopy);
        let n = super::pill::METER_BARS;
        for i in 0..n {
            let h = m[3] * (0.35 + 0.65 * (i as f64 + 1.0) / n as f64);
            let x = m[0] + i as f64 * (super::pill::BAR_W + super::pill::BAR_GAP) * s;
            let r = [x, m[1] + m[3] - h, super::pill::BAR_W * s, h];
            let c = if i < lit { on } else { p.text.alpha(0.18) };
            cv.fill_round_rect(r, 1.0 * s, c);
        }
    }
    if let Some((secs, frac)) = l.countdown {
        let (cx, cy, rr) = (l.ring.0, l.ring.1, l.ring.2);
        cv.stroke_circle(cx, cy, rr, 2.0 * s, p.hairline);
        // The ring's remaining arc, as a polyline.
        let n = 40;
        let arc: Vec<(f64, f64)> = (0..=n)
            .map(|i| {
                let a = -std::f64::consts::FRAC_PI_2 + frac * 2.0 * std::f64::consts::PI * i as f64 / n as f64;
                (cx + rr * a.cos(), cy + rr * a.sin())
            })
            .collect();
        if frac > 0.0 {
            cv.stroke_polyline(&arc, 2.0 * s, p.hold);
        }
        let t = secs.to_string();
        let (tw, th) = ctx.text.measure(&t, l.text_px * 0.85, true);
        cv.text(
            ctx.text,
            &t,
            cx - tw / 2.0,
            cy - th / 2.0,
            l.text_px * 0.85,
            true,
            p.text,
        );
    }
    for (b, br, label) in &l.buttons {
        let (bg, fg) = match b {
            PillButton::Now => (p.canopy, Rgba::hex(0xFFFFFF)),
            PillButton::Stop => (p.cutaway, Rgba::hex(0xFFFFFF)),
            PillButton::Cancel => (p.text.alpha(0.10), p.text),
        };
        let bg = if hover == Some(*b) { bg.alpha(0.85) } else { bg };
        cv.fill_round_rect(*br, br[3] / 2.0, bg);
        let (tw, th) = ctx.text.measure(label, l.text_px, true);
        cv.text(
            ctx.text,
            label,
            br[0] + (br[2] - tw) / 2.0,
            br[1] + (br[3] - th) / 2.0,
            l.text_px,
            true,
            fg,
        );
    }
}

/// The say or transcript bubble at `at` (its top-left), at most `max_w` wide.
/// The bubble's lines, line height and size.
pub fn bubble_layout(tr: &dyn TextRaster, text: &str, max_w: f64, s: f64) -> (Vec<String>, f64, (f64, f64)) {
    let px = 13.5 * s;
    let mut lines = wrap(tr, text, px, false, max_w - 24.0 * s);
    lines.truncate(6);
    let lh = tr.measure("Ag", px, false).1;
    let w = lines.iter().map(|l| tr.measure(l, px, false).0).fold(0.0, f64::max) + 24.0 * s;
    let h = lh * lines.len() as f64 + 16.0 * s;
    (lines, lh, (w, h))
}

pub fn paint_bubble(cv: &mut Canvas, text: &str, opacity: f64, at: (f64, f64), max_w: f64, ctx: &Ctx) {
    if text.is_empty() || opacity <= 0.0 {
        return;
    }
    let s = ctx.scale;
    let px = 13.5 * s;
    let (lines, lh, (w, h)) = bubble_layout(ctx.text, text, max_w, s);
    let r = [at.0, at.1, w, h];
    let p = ctx.palette;
    cv.fill_round_rect(r, 14.0 * s, p.surface.alpha(opacity));
    cv.stroke_round_rect(r, 14.0 * s, 1.0 * s, p.hairline.alpha(opacity));
    for (i, l) in lines.iter().enumerate() {
        cv.text(
            ctx.text,
            l,
            at.0 + 12.0 * s,
            at.1 + 8.0 * s + i as f64 * lh,
            px,
            false,
            p.text.alpha(opacity),
        );
    }
}

/// One drawing (global geometry) onto a canvas whose origin is `ctx.origin`.
pub fn paint_drawing(cv: &mut Canvas, item: &DrawItem, now_ms: u64, ctx: &Ctx) {
    let o = item.opacity(now_ms);
    if o <= 0.0 {
        return;
    }
    let pl = &item.placed;
    let s = ctx.scale;
    let p = ctx.palette;
    let col = pl.color.as_deref().and_then(Rgba::parse).unwrap_or(p.ink).alpha(o);
    let width = pl.width.unwrap_or(3.0) * s;
    let prog = item.progress(now_ms, ctx.reduce_motion);
    let r = {
        let (x, y) = ctx.local((pl.rect[0], pl.rect[1]));
        [x, y, pl.rect[2], pl.rect[3]]
    };
    let pts: Vec<(f64, f64)> = pl.pts().into_iter().map(|q| ctx.local(q)).collect();
    let anchor = ctx.local((pl.anchor[0], pl.anchor[1]));
    let text_px = 13.0 * s;
    match pl.shape.as_str() {
        "box" => cv.stroke_round_rect(r, 6.0 * s, width, col),
        "highlight" => {
            cv.fill_round_rect(r, 4.0 * s, col.alpha(0.22));
            cv.stroke_round_rect(r, 4.0 * s, width * 0.7, col);
        }
        "circle" | "ellipse" => cv.stroke_ellipse(r, width, col),
        "line" | "arrow" if pts.len() == 2 => {
            let (a, b) = (pts[0], pts[1]);
            let ctrl = if pl.shape == "arrow" && !pl.straight {
                arrow_control(a, b)
            } else {
                None
            };
            let path = match ctrl {
                Some(c) => quad_points(a, c, b, 24),
                None => vec![a, b],
            };
            let path = partial(&path, prog);
            cv.stroke_polyline(&path, width, col);
            if pl.shape == "arrow"
                && prog >= 1.0
                && let Some(&tip) = path.last()
            {
                let from = ctrl.unwrap_or(a);
                let ang = (tip.1 - from.1).atan2(tip.0 - from.0);
                let size = (14.0 * s).max(width * 3.0);
                let spread = std::f64::consts::PI / 7.0;
                let c1 = (tip.0 - (ang - spread).cos() * size, tip.1 - (ang - spread).sin() * size);
                let c2 = (tip.0 - (ang + spread).cos() * size, tip.1 - (ang + spread).sin() * size);
                cv.fill_polygon(&[tip, c1, c2], col);
            }
        }
        "stroke" => cv.stroke_polyline(&partial(&smooth(&pts, 8), prog), width, col),
        "pen" => cv.stroke_polyline(&partial(&pts, prog), width, col),
        "marker" => cv.stroke_polyline(&partial(&pts, prog), (pl.width.unwrap_or(14.0)) * s, col.alpha(0.38)),
        "step" => {
            let rr = 13.0 * s;
            cv.fill_circle(anchor.0, anchor.1, rr, col);
            let t = pl.step.unwrap_or(1).to_string();
            let (tw, th) = ctx.text.measure(&t, text_px, true);
            cv.text(
                ctx.text,
                &t,
                anchor.0 - tw / 2.0,
                anchor.1 - th / 2.0,
                text_px,
                true,
                Rgba::hex(0xFFFFFF).alpha(o),
            );
        }
        "label" | "text" => {
            if let Some(t) = &pl.text {
                let (tw, th) = ctx.text.measure(t, text_px, true);
                let pad = 8.0 * s;
                let br = [
                    anchor.0 - tw / 2.0 - pad,
                    anchor.1 - th / 2.0 - pad / 2.0,
                    tw + 2.0 * pad,
                    th + pad,
                ];
                if pl.shape == "label" {
                    cv.fill_round_rect(br, br[3] / 2.0, col);
                    cv.text(
                        ctx.text,
                        t,
                        br[0] + pad,
                        br[1] + pad / 2.0,
                        text_px,
                        true,
                        Rgba::hex(0xFFFFFF).alpha(o),
                    );
                } else {
                    cv.fill_round_rect(br, 6.0 * s, p.surface.alpha(o * 0.8));
                    cv.text(ctx.text, t, br[0] + pad, br[1] + pad / 2.0, text_px, true, col);
                }
            }
        }
        "card" | "answer" => {
            if let Some(t) = &pl.text {
                let max_w = 320.0 * s;
                let lines = wrap(ctx.text, t, text_px, false, max_w - 24.0 * s);
                let lines = &lines[..lines.len().min(24)];
                let lh = ctx.text.measure("Ag", text_px, false).1;
                let w = lines
                    .iter()
                    .map(|l| ctx.text.measure(l, text_px, false).0)
                    .fold(0.0, f64::max)
                    + 24.0 * s;
                let h = lh * lines.len() as f64 + 20.0 * s;
                let mut cr = [anchor.0, anchor.1, w, h];
                if let Some(b) = ctx.bounds {
                    let (lx, ly) = ctx.local((b[0], b[1]));
                    cr = hit_test::clamp_into(cr, [lx, ly, b[2], b[3]]);
                }
                cv.fill_round_rect([cr[0], cr[1] + 3.0 * s, w, h], 10.0 * s, Rgba::hex(0).alpha(0.12 * o));
                cv.fill_round_rect(cr, 10.0 * s, p.surface.alpha(o));
                cv.fill_round_rect([cr[0], cr[1], 4.0 * s, h], 2.0 * s, col);
                for (i, l) in lines.iter().enumerate() {
                    let y = cr[1] + 10.0 * s + i as f64 * lh;
                    cv.text(ctx.text, l, cr[0] + 14.0 * s, y, text_px, false, p.text.alpha(o));
                }
            }
        }
        _ => cv.stroke_round_rect(r, 6.0 * s, width, col),
    }
    // A shape's own label, under its anchor.
    if matches!(
        pl.shape.as_str(),
        "box" | "highlight" | "circle" | "ellipse" | "arrow" | "step"
    ) && let Some(t) = &pl.text
    {
        let (tw, th) = ctx.text.measure(t, text_px, true);
        let pad = 7.0 * s;
        let at = if pl.shape == "step" {
            (anchor.0 + 16.0 * s, anchor.1 - th / 2.0 - pad / 2.0)
        } else {
            (anchor.0 - tw / 2.0 - pad, anchor.1 + 6.0 * s)
        };
        let br = [at.0, at.1, tw + 2.0 * pad, th + pad];
        cv.fill_round_rect(br, br[3] / 2.0, col);
        cv.text(
            ctx.text,
            t,
            br[0] + pad,
            br[1] + pad / 2.0,
            text_px,
            true,
            Rgba::hex(0xFFFFFF).alpha(o),
        );
    }
}

/// The bend of a curved arrow: toward the side that points up the screen.
pub fn arrow_control(a: (f64, f64), b: (f64, f64)) -> Option<(f64, f64)> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let d = dx.hypot(dy);
    if d <= 1.0 {
        return None;
    }
    let mut n = (-dy / d, dx / d);
    if n.1 > 0.0 || (n.1 == 0.0 && n.0 > 0.0) {
        n = (-n.0, -n.1);
    }
    let bend = (d * 0.2).min(80.0);
    Some(((a.0 + b.0) / 2.0 + n.0 * bend, (a.1 + b.1) / 2.0 + n.1 * bend))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::overlay::draw_store::Placed;

    fn ctx<'a>(p: &'a Palette) -> Ctx<'a> {
        Ctx {
            origin: (0.0, 0.0),
            scale: 1.0,
            palette: p,
            text: &BlockText,
            reduce_motion: true,
            bounds: None,
        }
    }

    #[test]
    fn the_listening_meter_lights_its_bars_with_the_level() {
        let p = Palette::new(false, false, None, None);
        let paint = |level: f32| {
            let l = crate::overlay::pill::label_pill_with(
                "Listening",
                false,
                Some(level),
                (0.0, 0.0),
                1.0,
                None,
                &BlockText,
            )
            .unwrap();
            let mut c = Canvas::new(l.pill[2].ceil() as usize + 4, l.pill[3].ceil() as usize + 4);
            paint_pill(&mut c, &l, &ctx(&p), None);
            let m = l.meter.unwrap().0;
            // The bottom row of the meter, where every bar is drawn.
            let y = (m[1] + m[3] - 1.0) as usize;
            ((m[0] as usize)..((m[0] + m[2]) as usize))
                .map(|x| c.at(x, y))
                .collect::<Vec<_>>()
        };
        assert_ne!(paint(0.0), paint(1.0), "a loud voice lights the bars");
        assert_eq!(paint(0.0), paint(0.0));
    }

    #[test]
    fn a_full_screen_stroke_costs_its_length_not_its_area() {
        // 48 points zig-zagging across a 4K screen, smoothed as `stroke` is.
        let pts: Vec<(f64, f64)> = (0..48)
            .map(|i| (i as f64 * 80.0, if i % 2 == 0 { 20.0 } else { 2140.0 }))
            .collect();
        let path = smooth(&pts, 8);
        assert!(path.len() > 300);
        let mut c = Canvas::new(3840, 2160);
        c.stroke_polyline(&path, 6.0, Rgba::hex(0xFF0000));
        assert!(c.painted() > 100_000, "drawn: {}", c.painted());
        // The bounding box alone is 8.3M pixels times 376 segments.
        assert!(c.evals < 6_000_000, "evaluations: {}", c.evals);
        assert!(c.scratch.iter().all(|v| *v == 0), "the mask is left clean");
        // A big outline costs its edge.
        let mut c = Canvas::new(3840, 2160);
        c.stroke_round_rect([10.0, 10.0, 3800.0, 2100.0], 6.0, 3.0, Rgba::hex(0xFF0000));
        assert!(c.evals < 1_000_000, "evaluations: {}", c.evals);
        assert_eq!(c.at(1900, 1000).0, 0);
        // Joints never double the alpha.
        let mut c = Canvas::new(40, 40);
        c.stroke_polyline(
            &[(5.0, 20.0), (20.0, 20.0), (35.0, 20.0)],
            4.0,
            Rgba::hex(0xFF0000).alpha(0.5),
        );
        assert_eq!(c.at(20, 20).0, c.at(10, 20).0);
    }

    /// Tile skipping changes nothing: the skipping and exact rasterisers
    /// agree pixel for pixel on every distance field the canvas uses.
    #[test]
    fn tile_skipping_matches_the_exact_raster() {
        type Field = Box<dyn Fn(f64, f64) -> f64>;
        let rr = [13.3, 9.7, 301.0, 77.0];
        let poly = vec![(20.0, 20.0), (300.0, 40.0), (150.0, 190.0), (60.0, 120.0)];
        let p2 = poly.clone();
        let fields: Vec<(&str, Field)> = vec![
            ("circle", Box::new(|x, y| (x - 160.3).hypot(y - 99.1) - 87.0)),
            (
                "ring",
                Box::new(|x, y| ((x - 160.3).hypot(y - 99.1) - 87.0).abs() - 1.5),
            ),
            ("round rect", Box::new(move |x, y| Canvas::round_rect_d(rr, 18.0, x, y))),
            (
                "round outline",
                Box::new(move |x, y| Canvas::round_rect_d(rr, 18.0, x, y).abs() - 2.0),
            ),
            (
                "polygon",
                Box::new(move |x, y| {
                    let mut closed = p2.clone();
                    closed.push(p2[0]);
                    let e = hit_test::dist_to_polyline((x, y), &closed);
                    if point_in_polygon((x, y), &p2) { -e } else { e }
                }),
            ),
        ];
        let bb = [0.0, 0.0, 320.0, 200.0];
        for (name, d) in fields {
            let (mut a, mut b) = (Canvas::new(320, 200), Canvas::new(320, 200));
            a.sdf(bb, Rgba::hex(0x3366FF), &d);
            b.sdf_exact(bb, Rgba::hex(0x3366FF), &d);
            assert!(a.px == b.px, "{name} differs");
            assert!(a.evals < b.evals, "{name} skipped nothing");
        }
        let mut a = Canvas::new(320, 200);
        a.stroke_ellipse([10.0, 80.0, 300.0, 30.0], 3.0, Rgba::hex(0xFF0000));
        assert!(a.at(160, 80).0 > 0 && a.at(10, 95).0 > 0, "the thin ellipse is whole");
    }

    #[test]
    fn cards_stay_inside_their_bounds() {
        let pal = Palette::new(false, false, None, None);
        let item = DrawItem {
            key: "k".into(),
            name: None,
            keep: true,
            placed: Placed {
                shape: "answer".into(),
                anchor: [190.0, 90.0],
                text: Some("A long answer that wraps onto a few lines of text".into()),
                ..Placed::default()
            },
            hwnd: None,
            start_ms: 0,
            until_ms: u64::MAX,
        };
        let mut c = Canvas::new(200, 100);
        let mut cx = ctx(&pal);
        cx.bounds = Some([0.0, 0.0, 200.0, 100.0]);
        paint_drawing(&mut c, &item, 1_000, &cx);
        assert!(
            c.at(5, 5).0 > 0 || c.at(5, 50).0 > 0,
            "moved left and up into the canvas"
        );
    }

    #[test]
    fn colours_parse_with_an_alpha_floor() {
        assert_eq!(Rgba::parse("red"), Some(Rgba::hex(0xFF3B30)));
        assert_eq!(Rgba::parse("#00ff00"), Some(Rgba::hex(0x00FF00)));
        let faint = Rgba::parse("#ff000001").unwrap();
        assert!((faint.a - 0x40 as f32 / 255.0).abs() < 1e-6, "never fainter than 0x40");
        assert_eq!(Rgba::parse("#12"), None);
        assert_eq!(Rgba::parse("chartreuse"), None);
        let pal = Palette::new(false, false, Some(Rgba::hex(0x112233)), Some(Rgba::hex(0x445566)));
        assert_eq!(pal.text, Rgba::hex(0x112233), "the user's text colour");
        assert_eq!(pal.surface, Rgba::hex(0x445566), "and background");
        assert_eq!(
            Palette::new(true, true, None, None).surface.a,
            1.0,
            "high contrast is opaque"
        );
    }

    #[test]
    fn blending_is_premultiplied_source_over() {
        let mut c = Canvas::new(2, 1);
        c.blend(0, 0, Rgba::hex(0xFF0000), 1.0);
        assert_eq!(c.at(0, 0), (255, 255, 0, 0));
        c.blend(1, 0, Rgba::hex(0xFF0000).alpha(0.5), 1.0);
        assert_eq!(c.at(1, 0), (128, 128, 0, 0), "premultiplied");
        c.blend(1, 0, Rgba::hex(0x0000FF).alpha(0.5), 1.0);
        let (a, r, _, b) = c.at(1, 0);
        assert_eq!(a, 192);
        assert!(r == 64 && b == 128, "{r} {b}");
        c.blend(5, 5, Rgba::hex(0xFFFFFF), 1.0); // outside: ignored
    }

    #[test]
    fn shapes_are_antialiased_and_inside_their_bounds() {
        let mut c = Canvas::new(40, 40);
        c.fill_circle(20.0, 20.0, 10.0, Rgba::hex(0xFFFFFF));
        assert_eq!(c.at(20, 20).0, 255, "solid inside");
        assert_eq!(c.at(2, 2).0, 0, "nothing outside");
        let edge = c.at(29, 20).0;
        assert!(edge > 0 && edge < 255, "soft edge: {edge}");
        let mut c = Canvas::new(40, 40);
        c.stroke_round_rect([5.0, 5.0, 30.0, 30.0], 4.0, 2.0, Rgba::hex(0xFF0000));
        assert_eq!(c.at(20, 20).0, 0, "an outline leaves the middle empty");
        assert!(c.at(20, 5).0 > 100);
        let mut c = Canvas::new(40, 40);
        c.fill_polygon(&[(0.0, 0.0), (39.0, 0.0), (0.0, 39.0)], Rgba::hex(0x00FF00));
        assert_eq!(c.at(5, 5).0, 255);
        assert_eq!(c.at(35, 35).0, 0);
    }

    #[test]
    fn polylines_can_be_drawn_in_part() {
        let pts = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)];
        assert_eq!(partial(&pts, 0.5), vec![(0.0, 0.0), (10.0, 0.0)]);
        assert_eq!(partial(&pts, 0.75), vec![(0.0, 0.0), (10.0, 0.0), (10.0, 5.0)]);
        assert_eq!(partial(&pts, 1.0), pts.to_vec());
        let sm = smooth(&pts, 4);
        assert_eq!(sm.len(), 9);
        assert_eq!(*sm.last().unwrap(), (10.0, 10.0));
        let q = quad_points((0.0, 0.0), (5.0, -5.0), (10.0, 0.0), 2);
        assert_eq!(q[1], (5.0, -2.5));
        assert!(
            arrow_control((0.0, 100.0), (100.0, 100.0)).unwrap().1 < 100.0,
            "bends up"
        );
    }

    #[test]
    fn text_wraps_by_width() {
        let lines = wrap(&BlockText, "one two three four", 10.0, false, 60.0);
        assert!(lines.len() >= 2, "{lines:?}");
        assert!(
            lines
                .iter()
                .all(|l| BlockText.measure(l, 10.0, false).0 <= 60.0 || !l.contains(' '))
        );
        assert_eq!(wrap(&BlockText, "a\nb", 10.0, false, 999.0), vec!["a", "b"]);
    }

    #[test]
    fn every_drawing_shape_paints_something() {
        let pal = Palette::new(false, false, None, None);
        for shape in [
            "box",
            "highlight",
            "circle",
            "ellipse",
            "line",
            "arrow",
            "stroke",
            "pen",
            "marker",
            "step",
            "label",
            "text",
            "card",
            "answer",
        ] {
            let item = DrawItem {
                key: "k".into(),
                name: None,
                keep: true,
                placed: Placed {
                    shape: shape.into(),
                    rect: [20.0, 20.0, 60.0, 40.0],
                    points: vec![[20.0, 20.0], [80.0, 40.0], [60.0, 70.0]],
                    anchor: [50.0, 50.0],
                    text: Some("Save".into()),
                    step: Some(3),
                    ..Placed::default()
                },
                hwnd: None,
                start_ms: 0,
                until_ms: u64::MAX,
            };
            let mut c = Canvas::new(200, 120);
            paint_drawing(&mut c, &item, 1_000, &ctx(&pal));
            assert!(c.painted() > 20, "{shape}");
        }
    }

    #[test]
    fn the_buddy_paints_in_every_state() {
        let pal = Palette::new(false, false, None, None);
        for st in BuddyState::ALL {
            let f = Frame2D {
                tip: (30.0, 30.0),
                tilt: 0.0,
                scale: 1.0,
                breath: 0.5,
                shake: 0.0,
                trail: vec![(20.0, 20.0, 5.0, 0.4)],
                state: st,
                label: String::new(),
                bubble: None,
                ripple: Some(((30.0, 30.0), 0.5)),
                burst: Some(0.5),
                moving: false,
            };
            let mut c = Canvas::new(100, 100);
            paint_buddy(&mut c, &f, &ctx(&pal));
            assert!(c.at(43, 43).0 > 200, "{st:?}: the body is around tip + 13");
        }
    }
}
