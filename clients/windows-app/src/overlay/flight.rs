//! The companion's flight from S to T (Mac `Flight.swift`): a quadratic
//! Bezier that always arcs up the screen, eased in and out, with a tilt
//! toward travel and a short trail. Coordinates are physical virtual-screen
//! pixels (Y down); times are milliseconds. Pure math.

/// Speed presets of Settings > Drawings (`cursorSpeed`): the flight time is
/// divided by the factor.
pub fn speed_factor(cursor_speed: &str) -> f64 {
    match cursor_speed.trim().to_ascii_lowercase().as_str() {
        "slow" => 0.65,
        "fast" => 1.6,
        "normal" | "" => 1.0,
        // A number is a factor itself (an advanced setting), kept sane.
        other => other
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite())
            .map_or(1.0, |f| f.clamp(0.25, 4.0)),
    }
}

/// How long a flight of `dist` pixels takes: 0.55-1.2 s at normal speed
/// (900 px/s), divided by `speed_factor`.
pub fn flight_ms(dist: f64, speed_factor: f64) -> u32 {
    let base = (dist.abs() / 900.0).clamp(0.55, 1.2);
    let f = if speed_factor.is_finite() && speed_factor > 0.0 {
        speed_factor
    } else {
        1.0
    };
    (base / f * 1000.0).round() as u32
}

/// How high the arc rises over the straight line.
pub fn arc_lift(dist: f64) -> f64 {
    (dist * 0.22).min(110.0)
}

pub const MAX_TILT: f64 = 40.0;
pub const TRAIL_SAMPLES: usize = 12;
pub const TRAIL_STEP_MS: f64 = 22.0;

pub fn ease_in_out_cubic(u: f64) -> f64 {
    if u < 0.5 {
        4.0 * u * u * u
    } else {
        1.0 - (-2.0 * u + 2.0).powi(3) / 2.0
    }
}

/// The control point of the arc from `s` to `t`: off the midpoint along the
/// normal that points up the screen (negative Y).
pub fn control(s: (f64, f64), t: (f64, f64)) -> (f64, f64) {
    let (dx, dy) = (t.0 - s.0, t.1 - s.1);
    let d = dx.hypot(dy).max(0.001);
    let mid = ((s.0 + t.0) / 2.0, (s.1 + t.1) / 2.0);
    let mut n = (-dy / d, dx / d);
    if n.1 > 0.0 || (n.1 == 0.0 && n.0 > 0.0) {
        n = (-n.0, -n.1);
    }
    let lift = arc_lift(d);
    (mid.0 + n.0 * lift, mid.1 + n.1 * lift)
}

fn bezier(s: (f64, f64), c: (f64, f64), t: (f64, f64), e: f64) -> (f64, f64) {
    let (a, b, k) = ((1.0 - e) * (1.0 - e), 2.0 * (1.0 - e) * e, e * e);
    (a * s.0 + b * c.0 + k * t.0, a * s.1 + b * c.1 + k * t.1)
}

fn tangent(s: (f64, f64), c: (f64, f64), t: (f64, f64), e: f64) -> (f64, f64) {
    (
        2.0 * (1.0 - e) * (c.0 - s.0) + 2.0 * e * (t.0 - c.0),
        2.0 * (1.0 - e) * (c.1 - s.1) + 2.0 * e * (t.1 - c.1),
    )
}

/// Tilt in degrees at linear progress `u` (0 at both ends, toward travel in
/// the middle). The Drop's tip points up-left (-135 deg) at rest.
fn tilt(s: (f64, f64), c: (f64, f64), t: (f64, f64), u: f64) -> f64 {
    let tan = tangent(s, c, t, ease_in_out_cubic(u));
    if tan.0 == 0.0 && tan.1 == 0.0 {
        return 0.0;
    }
    let mut angle = tan.1.atan2(tan.0).to_degrees() + 135.0;
    while angle > 180.0 {
        angle -= 360.0;
    }
    while angle < -180.0 {
        angle += 360.0;
    }
    let w = (std::f64::consts::PI * u).sin();
    (angle * w).clamp(-MAX_TILT, MAX_TILT)
}

/// Where the companion is at linear progress `t` (0-1, clamped) of the
/// flight from `from` to `to`: `(x, y, tilt degrees)`.
pub fn flight_path(from: (f64, f64), to: (f64, f64), t: f64) -> (f64, f64, f64) {
    let u = if t.is_finite() { t.clamp(0.0, 1.0) } else { 1.0 };
    let c = control(from, to);
    let p = bezier(from, c, to, ease_in_out_cubic(u));
    (p.0, p.1, tilt(from, c, to, u))
}

/// One planned flight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Flight {
    pub start: (f64, f64),
    pub control: (f64, f64),
    pub end: (f64, f64),
    pub start_ms: u64,
    pub duration_ms: u32,
}

/// The companion's pose during a flight.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub x: f64,
    pub y: f64,
    pub tilt: f64,
    pub scale: f64,
}

impl Flight {
    pub fn plan(from: (f64, f64), to: (f64, f64), now_ms: u64, speed_factor: f64) -> Flight {
        let d = (to.0 - from.0).hypot(to.1 - from.1);
        Flight {
            start: from,
            control: control(from, to),
            end: to,
            start_ms: now_ms,
            duration_ms: flight_ms(d, speed_factor).max(1),
        }
    }

    pub fn progress(&self, now_ms: u64) -> f64 {
        (now_ms.saturating_sub(self.start_ms) as f64 / self.duration_ms as f64).clamp(0.0, 1.0)
    }

    pub fn finished(&self, now_ms: u64) -> bool {
        now_ms >= self.start_ms + self.duration_ms as u64
    }

    pub fn end_ms(&self) -> u64 {
        self.start_ms + self.duration_ms as u64
    }

    pub fn pose(&self, now_ms: u64) -> Pose {
        let u = self.progress(now_ms);
        let p = bezier(self.start, self.control, self.end, ease_in_out_cubic(u));
        Pose {
            x: p.0,
            y: p.1,
            tilt: tilt(self.start, self.control, self.end, u),
            scale: 1.0 + 0.12 * (std::f64::consts::PI * u).sin(),
        }
    }

    /// Trail dots behind the companion, newest first: `(x, y, diameter, alpha)`.
    pub fn trail(&self, now_ms: u64) -> Vec<(f64, f64, f64, f64)> {
        if self.finished(now_ms) {
            return vec![];
        }
        let mut out = vec![];
        for i in 1..=TRAIL_SAMPLES {
            let t = now_ms as f64 - i as f64 * TRAIL_STEP_MS;
            if t <= self.start_ms as f64 {
                break;
            }
            let k = (i - 1) as f64 / (TRAIL_SAMPLES - 1) as f64;
            let u = ((t - self.start_ms as f64) / self.duration_ms as f64).clamp(0.0, 1.0);
            let p = bezier(self.start, self.control, self.end, ease_in_out_cubic(u));
            out.push((p.0, p.1, 7.0 - 6.0 * k, 0.45 * (1.0 - k)));
        }
        out
    }
}

/// A point `fraction` (0-1) of the way along a polyline, by length (the
/// companion following a pen stroke).
pub fn polyline_point(pts: &[(f64, f64)], fraction: f64) -> Option<(f64, f64)> {
    let first = *pts.first()?;
    let total: f64 = pts.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum();
    if total <= 0.0 {
        return Some(first);
    }
    let mut left = fraction.clamp(0.0, 1.0) * total;
    for w in pts.windows(2) {
        let d = (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1);
        if left <= d {
            let k = if d == 0.0 { 0.0 } else { left / d };
            return Some((w[0].0 + (w[1].0 - w[0].0) * k, w[0].1 + (w[1].1 - w[0].1) * k));
        }
        left -= d;
    }
    pts.last().copied()
}

/// Polyline length in pixels.
pub fn polyline_len(pts: &[(f64, f64)]) -> f64 {
    pts.windows(2).map(|w| (w[1].0 - w[0].0).hypot(w[1].1 - w[0].1)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flight_starts_and_ends_on_its_endpoints() {
        let (s, t) = ((100.0, 500.0), (900.0, 300.0));
        let a = flight_path(s, t, 0.0);
        let b = flight_path(s, t, 1.0);
        assert!((a.0 - s.0).abs() < 1e-9 && (a.1 - s.1).abs() < 1e-9);
        assert!((b.0 - t.0).abs() < 1e-9 && (b.1 - t.1).abs() < 1e-9);
        assert_eq!(a.2, 0.0, "no tilt at rest");
        assert!(b.2.abs() < 1e-9);
        // Out of range progress is clamped.
        assert_eq!(flight_path(s, t, -3.0), a);
        assert_eq!(flight_path(s, t, 7.0), b);
    }

    #[test]
    fn the_arc_always_goes_up_the_screen() {
        for (s, t) in [
            ((0.0, 0.0), (800.0, 0.0)),
            ((800.0, 0.0), (0.0, 0.0)),
            ((0.0, 0.0), (0.0, 800.0)),
            ((300.0, 900.0), (100.0, 100.0)),
        ] {
            let mid = flight_path(s, t, 0.5);
            let straight_y = (s.1 + t.1) / 2.0;
            let straight_x = (s.0 + t.0) / 2.0;
            // Horizontal flights rise; vertical ones bow sideways (never down).
            if s.1 == t.1 {
                assert!(mid.1 < straight_y - 50.0, "{s:?}->{t:?}: {mid:?}");
            } else {
                assert!(mid.1 <= straight_y + 1e-9, "{s:?}->{t:?}: {mid:?}");
                assert!(mid.0 != straight_x || mid.1 < straight_y);
            }
            assert!(mid.2.abs() <= MAX_TILT);
        }
        assert_eq!(arc_lift(10_000.0), 110.0, "the lift is capped");
    }

    #[test]
    fn time_runs_one_way() {
        let f = Flight::plan((0.0, 0.0), (1000.0, 200.0), 5_000, 1.0);
        let mut last = -1.0;
        let mut last_x = -1.0;
        for ms in (5_000..=f.end_ms() + 100).step_by(16) {
            let u = f.progress(ms);
            assert!(u >= last, "progress is monotonic");
            last = u;
            let p = f.pose(ms);
            assert!(p.x >= last_x - 1e-9, "x moves toward the target");
            last_x = p.x;
            assert!(p.scale >= 1.0 && p.scale <= 1.12 + 1e-9);
        }
        assert!(f.finished(f.end_ms()));
        assert!(!f.finished(f.end_ms() - 1));
        assert!(f.trail(f.end_ms()).is_empty());
        let mid = f.trail(5_000 + f.duration_ms as u64 / 2);
        assert!(!mid.is_empty() && mid.len() <= TRAIL_SAMPLES);
        assert!(mid.windows(2).all(|w| w[0].3 >= w[1].3), "older dots fade");
    }

    #[test]
    fn speed_scales_the_flight_time() {
        assert_eq!(flight_ms(0.0, 1.0), 550, "short hops still take 0.55 s");
        assert_eq!(flight_ms(900.0, 1.0), 1000);
        assert_eq!(flight_ms(5000.0, 1.0), 1200, "long flights are capped");
        assert!(flight_ms(900.0, speed_factor("fast")) < flight_ms(900.0, speed_factor("normal")));
        assert!(flight_ms(900.0, speed_factor("slow")) > flight_ms(900.0, speed_factor("normal")));
        assert_eq!(speed_factor("2"), 2.0);
        assert_eq!(speed_factor("99"), 4.0);
        assert_eq!(speed_factor("nonsense"), 1.0);
        assert_eq!(flight_ms(900.0, 0.0), 1000, "a bad factor means normal");
    }

    #[test]
    fn polylines_are_walked_by_length() {
        let pts = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0)];
        assert_eq!(polyline_len(&pts), 20.0);
        assert_eq!(polyline_point(&pts, 0.25), Some((5.0, 0.0)));
        assert_eq!(polyline_point(&pts, 0.75), Some((10.0, 5.0)));
        assert_eq!(polyline_point(&pts, 2.0), Some((10.0, 10.0)));
        assert_eq!(polyline_point(&[], 0.5), None);
    }
}
