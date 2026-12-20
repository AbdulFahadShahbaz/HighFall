//! Geometry for hit tests on drawings and the overlay's buttons. Rects are
//! `[x, y, w, h]` in physical virtual-screen pixels. Pure.

/// How close (pixels) a click must be to a drawing's outline to hit it.
pub const HIT_BAND: f64 = 12.0;

pub fn contains(r: [f64; 4], p: (f64, f64)) -> bool {
    p.0 >= r[0] && p.1 >= r[1] && p.0 < r[0] + r[2] && p.1 < r[1] + r[3]
}

pub fn inflate(r: [f64; 4], by: f64) -> [f64; 4] {
    [r[0] - by, r[1] - by, r[2] + 2.0 * by, r[3] + 2.0 * by]
}

pub fn intersects(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
}

/// The bounding rect of points (zero size for one point).
pub fn bounding(pts: &[(f64, f64)]) -> Option<[f64; 4]> {
    let (x0, y0) = *pts.first()?;
    let (mut a, mut b, mut c, mut d) = (x0, y0, x0, y0);
    for &(x, y) in &pts[1..] {
        a = a.min(x);
        b = b.min(y);
        c = c.max(x);
        d = d.max(y);
    }
    Some([a, b, c - a, d - b])
}

/// Distance from `p` to the segment `a`-`b`.
pub fn dist_to_segment(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    };
    let (qx, qy) = (a.0 + t * dx, a.1 + t * dy);
    (p.0 - qx).hypot(p.1 - qy)
}

pub fn dist_to_polyline(p: (f64, f64), pts: &[(f64, f64)]) -> f64 {
    match pts {
        [] => f64::INFINITY,
        [one] => (p.0 - one.0).hypot(p.1 - one.1),
        _ => pts
            .windows(2)
            .map(|w| dist_to_segment(p, w[0], w[1]))
            .fold(f64::INFINITY, f64::min),
    }
}

/// Distance from `p` to the outline of rect `r` (0 on the edge, positive
/// inside and outside).
pub fn dist_to_rect_edge(p: (f64, f64), r: [f64; 4]) -> f64 {
    let (x0, y0, x1, y1) = (r[0], r[1], r[0] + r[2], r[1] + r[3]);
    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)];
    dist_to_polyline(p, &corners)
}

/// Approximate distance from `p` to the outline of the ellipse inscribed in
/// `r` (exact for circles).
pub fn dist_to_ellipse_edge(p: (f64, f64), r: [f64; 4]) -> f64 {
    let (rx, ry) = (r[2] / 2.0, r[3] / 2.0);
    let (cx, cy) = (r[0] + rx, r[1] + ry);
    if rx <= 0.0 || ry <= 0.0 {
        return dist_to_segment(p, (r[0], r[1]), (r[0] + r[2], r[1] + r[3]));
    }
    let (dx, dy) = (p.0 - cx, p.1 - cy);
    if dx == 0.0 && dy == 0.0 {
        return rx.min(ry);
    }
    // Scale to the unit circle, then back along the gradient.
    let k = ((dx / rx).powi(2) + (dy / ry).powi(2)).sqrt();
    let g = ((dx / (rx * rx)).powi(2) + (dy / (ry * ry)).powi(2)).sqrt();
    ((k * k - 1.0) / (2.0 * g)).abs().min((k - 1.0).abs() * rx.max(ry))
}

/// `r` moved (not resized) to lie inside `bounds`; a rect bigger than the
/// bounds keeps its top-left inside.
pub fn clamp_into(r: [f64; 4], bounds: [f64; 4]) -> [f64; 4] {
    let x = r[0].min(bounds[0] + bounds[2] - r[2]).max(bounds[0]);
    let y = r[1].min(bounds[1] + bounds[3] - r[3]).max(bounds[1]);
    [x, y, r[2], r[3]]
}

/// Where a box of `size` goes beside `anchor`: at `anchor + offset`
/// (right of and below it), flipped to the other side on an axis where it
/// would leave `bounds`, then clamped inside.
pub fn place_beside(anchor: (f64, f64), offset: (f64, f64), size: (f64, f64), bounds: [f64; 4]) -> (f64, f64) {
    let right = bounds[0] + bounds[2];
    let bottom = bounds[1] + bounds[3];
    let mut x = anchor.0 + offset.0;
    if x + size.0 > right {
        x = anchor.0 - offset.0 - size.0;
    }
    let mut y = anchor.1 + offset.1;
    if y + size.1 > bottom {
        y = anchor.1 - offset.1 - size.1;
    }
    let r = clamp_into([x, y, size.0, size.1], bounds);
    (r[0], r[1])
}

/// The smallest rect holding all of `rects`.
pub fn union(rects: &[[f64; 4]]) -> Option<[f64; 4]> {
    let pts: Vec<(f64, f64)> = rects
        .iter()
        .flat_map(|r| [(r[0], r[1]), (r[0] + r[2], r[1] + r[3])])
        .collect();
    bounding(&pts)
}

/// The topmost index in `rects` (last drawn first) containing `p`.
pub fn topmost(rects: &[[f64; 4]], p: (f64, f64)) -> Option<usize> {
    rects.iter().rposition(|r| contains(*r, p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rects_and_segments() {
        let r = [10.0, 10.0, 100.0, 50.0];
        assert!(contains(r, (10.0, 10.0)));
        assert!(!contains(r, (110.0, 30.0)), "right edge is outside");
        assert!(intersects(r, [100.0, 50.0, 30.0, 30.0]));
        assert!(!intersects(r, [111.0, 0.0, 5.0, 5.0]));
        assert_eq!(inflate(r, 2.0), [8.0, 8.0, 104.0, 54.0]);
        assert_eq!(bounding(&[(5.0, 9.0), (1.0, 20.0)]), Some([1.0, 9.0, 4.0, 11.0]));
        assert_eq!(dist_to_segment((5.0, 5.0), (0.0, 0.0), (10.0, 0.0)), 5.0);
        assert_eq!(dist_to_segment((-3.0, 4.0), (0.0, 0.0), (10.0, 0.0)), 5.0);
        assert_eq!(dist_to_rect_edge((60.0, 35.0), r), 25.0, "middle of the box");
        assert_eq!(dist_to_rect_edge((60.0, 12.0), r), 2.0);
        assert_eq!(topmost(&[r, r], (20.0, 20.0)), Some(1));
    }

    #[test]
    fn boxes_stay_on_screen() {
        let screen = [0.0, 0.0, 1920.0, 1080.0];
        assert_eq!(
            place_beside((100.0, 100.0), (30.0, 20.0), (300.0, 40.0), screen),
            (130.0, 120.0)
        );
        assert_eq!(
            place_beside((1800.0, 100.0), (30.0, 20.0), (300.0, 40.0), screen),
            (1470.0, 120.0),
            "flipped left at the right edge"
        );
        assert_eq!(
            place_beside((100.0, 1060.0), (30.0, 20.0), (300.0, 40.0), screen),
            (130.0, 1000.0),
            "flipped up at the bottom"
        );
        assert_eq!(
            place_beside((10.0, 10.0), (30.0, 20.0), (5000.0, 40.0), screen),
            (0.0, 30.0),
            "too wide: kept at the left edge"
        );
        let second = [1920.0, -200.0, 1280.0, 1024.0];
        let (x, y) = place_beside((3190.0, -190.0), (30.0, 20.0), (200.0, 30.0), second);
        assert!(x >= 1920.0 && x + 200.0 <= 3200.0 && y >= -200.0, "{x} {y}");
        assert_eq!(
            clamp_into([1900.0, 1070.0, 100.0, 50.0], screen),
            [1820.0, 1030.0, 100.0, 50.0]
        );
        assert_eq!(
            union(&[[0.0, 0.0, 1.0, 1.0], [5.0, 5.0, 1.0, 2.0]]),
            Some([0.0, 0.0, 6.0, 7.0])
        );
        assert_eq!(union(&[]), None);
    }

    #[test]
    fn ellipse_edges() {
        let c = [0.0, 0.0, 100.0, 100.0]; // circle r=50 at (50,50)
        assert!(dist_to_ellipse_edge((100.0, 50.0), c) < 1e-9);
        assert!((dist_to_ellipse_edge((50.0, 50.0), c) - 50.0).abs() < 1e-9);
        assert!((dist_to_ellipse_edge((110.0, 50.0), c) - 10.0).abs() < 1.5);
        let e = [0.0, 0.0, 200.0, 50.0];
        assert!(dist_to_ellipse_edge((100.0, 0.0), e) < 1.0);
        assert!(dist_to_ellipse_edge((100.0, 25.0), e) > HIT_BAND);
    }
}
