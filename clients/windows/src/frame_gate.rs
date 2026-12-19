//! The frame gate (F28, RT-15): a frame goes out only when the screen
//! changed, or as a heartbeat. Each frame is reduced to a 256x160 luma
//! grid; a cell whose luma moved by more than the threshold counts as
//! changed, and the changed cells' bounding box becomes `changed_rect` (in
//! pixels of the frame). Pure, OS-neutral.

use crate::frame::Bgra;

pub const GRID_W: usize = 256;
pub const GRID_H: usize = 160;
/// The plan's luma threshold (0-255).
pub const DEFAULT_THRESHOLD: u8 = 6;

pub struct FrameGate {
    threshold: u8,
    heartbeat_ms: u64,
    last: Option<(u32, u32, Vec<u8>)>,
    last_sent_ms: Option<u64>,
}

/// Luma of every grid cell (the average of its pixels, BT.601 weights).
pub fn luma_grid(img: &Bgra) -> Vec<u8> {
    let (w, h) = (img.width as usize, img.height as usize);
    let mut sum = vec![0u64; GRID_W * GRID_H];
    let mut count = vec![0u32; GRID_W * GRID_H];
    if w == 0 || h == 0 || img.data.len() < w * h * 4 {
        return vec![0; GRID_W * GRID_H];
    }
    for y in 0..h {
        let gy = y * GRID_H / h;
        let row = &img.data[y * w * 4..(y + 1) * w * 4];
        for x in 0..w {
            let gx = x * GRID_W / w;
            let p = &row[x * 4..x * 4 + 4];
            let l = (29 * p[0] as u32 + 150 * p[1] as u32 + 77 * p[2] as u32) >> 8;
            sum[gy * GRID_W + gx] += l as u64;
            count[gy * GRID_W + gx] += 1;
        }
    }
    sum.iter()
        .zip(&count)
        .map(|(s, c)| if *c == 0 { 0 } else { (*s / *c as u64) as u8 })
        .collect()
}

impl FrameGate {
    pub fn new(threshold: u8, heartbeat_ms: u64) -> Self {
        FrameGate {
            threshold,
            heartbeat_ms,
            last: None,
            last_sent_ms: None,
        }
    }

    /// None: skip this frame (nothing changed, no heartbeat due). Some(None):
    /// send it whole (the first frame, a new size, a heartbeat). Some(Some(r)):
    /// send it; `r` is `[x, y, w, h]` of what changed, in frame pixels.
    pub fn check(&mut self, img: &Bgra, now_ms: u64) -> Option<Option<[u32; 4]>> {
        let grid = luma_grid(img);
        let heartbeat = self
            .last_sent_ms
            .is_none_or(|t| now_ms.saturating_sub(t) >= self.heartbeat_ms);
        let changed = match &self.last {
            Some((w, h, prev)) if *w == img.width && *h == img.height => self.changed_cells(prev, &grid),
            _ => {
                self.last = Some((img.width, img.height, grid));
                self.last_sent_ms = Some(now_ms);
                return Some(None);
            }
        };
        match changed {
            Some([x0, y0, x1, y1]) => {
                self.last = Some((img.width, img.height, grid));
                self.last_sent_ms = Some(now_ms);
                let (w, h) = (img.width as usize, img.height as usize);
                let px0 = x0 * w / GRID_W;
                let py0 = y0 * h / GRID_H;
                let px1 = ((x1 + 1) * w).div_ceil(GRID_W).min(w);
                let py1 = ((y1 + 1) * h).div_ceil(GRID_H).min(h);
                Some(Some([px0 as u32, py0 as u32, (px1 - px0) as u32, (py1 - py0) as u32]))
            }
            None if heartbeat => {
                self.last_sent_ms = Some(now_ms);
                Some(None)
            }
            None => None,
        }
    }

    /// The bounding box `[x0, y0, x1, y1]` (inclusive grid cells) of cells
    /// whose luma moved by more than the threshold.
    fn changed_cells(&self, prev: &[u8], grid: &[u8]) -> Option<[usize; 4]> {
        let mut bb: Option<[usize; 4]> = None;
        for (i, (a, b)) in prev.iter().zip(grid).enumerate() {
            if a.abs_diff(*b) > self.threshold {
                let (x, y) = (i % GRID_W, i / GRID_W);
                bb = Some(match bb {
                    None => [x, y, x, y],
                    Some([x0, y0, x1, y1]) => [x0.min(x), y0.min(y), x1.max(x), y1.max(y)],
                });
            }
        }
        bb
    }

    /// Forget the last frame: the next one goes out whole.
    pub fn reset(&mut self) {
        self.last = None;
        self.last_sent_ms = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn white(w: u32, h: u32) -> Bgra {
        Bgra {
            width: w,
            height: h,
            data: vec![255; (w * h * 4) as usize],
        }
    }

    fn paint(img: &mut Bgra, rect: [u32; 4], v: u8) {
        for y in rect[1]..rect[1] + rect[3] {
            for x in rect[0]..rect[0] + rect[2] {
                let i = ((y * img.width + x) * 4) as usize;
                img.data[i..i + 3].fill(v);
            }
        }
    }

    #[test]
    fn unchanged_frames_skip_until_the_heartbeat() {
        let mut g = FrameGate::new(DEFAULT_THRESHOLD, 1_000);
        let img = white(512, 320);
        assert_eq!(g.check(&img, 0), Some(None), "the first frame goes whole");
        assert_eq!(g.check(&img, 100), None);
        assert_eq!(g.check(&img, 999), None);
        assert_eq!(g.check(&img, 1_000), Some(None), "heartbeat");
        assert_eq!(g.check(&img, 1_100), None);
    }

    #[test]
    fn a_change_sends_its_rect_in_frame_pixels() {
        let mut g = FrameGate::new(DEFAULT_THRESHOLD, 60_000);
        let mut img = white(512, 320);
        g.check(&img, 0);
        paint(&mut img, [100, 50, 20, 10], 0);
        let r = g.check(&img, 10).unwrap().unwrap();
        assert!(r[0] <= 100 && r[1] <= 50, "{r:?}");
        assert!(r[0] + r[2] >= 120 && r[1] + r[3] >= 60, "{r:?}");
        assert!(r[2] <= 24 && r[3] <= 14, "tight: {r:?}");
        assert_eq!(g.check(&img, 20), None, "the same again: nothing");
        // A change below the threshold is noise.
        let mut faint = img.clone();
        paint(&mut faint, [300, 200, 50, 50], 252);
        assert_eq!(g.check(&faint, 30), None);
        // A new size goes whole.
        assert_eq!(g.check(&white(256, 160), 40), Some(None));
        g.reset();
        assert_eq!(g.check(&white(256, 160), 50), Some(None));
    }
}
