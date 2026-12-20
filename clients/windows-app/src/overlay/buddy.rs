//! The companion ("the Drop", F24, RT-02, SKY-06; Mac `BuddyModel.swift`
//! and `BuddyState`): eight states from the brain's labels, the say bubble,
//! flights to targets (and gate previews), Guide points that hold, ink
//! tracing, and the spring that follows the pointer at rest. Advanced at
//! 60 Hz by the overlay; [`BuddyModel::tick`] returns what to draw. Pure:
//! physical virtual-screen pixels, milliseconds.

use super::flight::{Flight, polyline_point};

/// What the companion shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BuddyState {
    Idle,
    Listening,
    Thinking,
    Working,
    Waiting,
    Paused,
    Error,
    Done,
}

impl BuddyState {
    pub const ALL: [BuddyState; 8] = [
        BuddyState::Idle,
        BuddyState::Listening,
        BuddyState::Thinking,
        BuddyState::Working,
        BuddyState::Waiting,
        BuddyState::Paused,
        BuddyState::Error,
        BuddyState::Done,
    ];

    /// One mapping from protocol labels. "Listening" means the microphone is
    /// open; without it the companion is idle.
    pub fn from_label(label: &str, mic_open: bool) -> BuddyState {
        match label.trim() {
            "Listening" if mic_open => BuddyState::Listening,
            "Thinking" => BuddyState::Thinking,
            "Working" => BuddyState::Working,
            "Paused" => BuddyState::Paused,
            "Waiting for you" => BuddyState::Waiting,
            _ => BuddyState::Idle,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            BuddyState::Idle => "",
            BuddyState::Listening => "Listening",
            BuddyState::Thinking => "Thinking",
            BuddyState::Working => "Working",
            BuddyState::Waiting => "Waiting for you",
            BuddyState::Paused => "Paused",
            BuddyState::Error => "Error",
            BuddyState::Done => "Done",
        }
    }

    /// The label pill carries a Stop button (Skydive's on-screen stop) while
    /// something runs or waits.
    pub fn shows_stop(self) -> bool {
        matches!(self, BuddyState::Thinking | BuddyState::Working | BuddyState::Waiting)
    }

    /// The companion stays where it is instead of following the pointer.
    pub fn holds_still(self) -> bool {
        matches!(self, BuddyState::Working | BuddyState::Waiting)
    }
}

/// Where the companion rests relative to the pointer (logical pixels).
pub const REST_OFFSET: (f64, f64) = (24.0, 20.0);
pub const BREATH_PERIOD_MS: f64 = 3_600.0;
/// Error and Done go back to idle after this.
pub const STATE_RESET_MS: u64 = 4_000;
/// The longest label text on the pill.
pub const MAX_LABEL: usize = 40;

/// At most `max` characters, never cut mid-word (Mac `CompanionNotice.fit`).
pub fn fit(text: &str, max: usize) -> String {
    let t: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() <= max {
        return t;
    }
    let mut out = String::new();
    for w in t.split(' ') {
        let extra = if out.is_empty() { 0 } else { 1 };
        if out.chars().count() + extra + w.chars().count() > max - 1 {
            break;
        }
        if extra == 1 {
            out.push(' ');
        }
        out.push_str(w);
    }
    if out.is_empty() {
        out = t.chars().take(max - 1).collect();
    }
    out.push('…');
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bubble {
    pub text: String,
    /// Said (typed on, then fades) or a live transcript (stays).
    pub said: bool,
    pub start_ms: u64,
}

impl Bubble {
    fn typed_ms(&self) -> f64 {
        (22.0 * self.text.chars().count() as f64).min(900.0)
    }

    fn fade_start(&self) -> f64 {
        let words = self.text.split_whitespace().count() as f64;
        self.start_ms as f64 + self.typed_ms() + 3_000.0 + 40.0 * words
    }

    /// Characters visible (type-on 22 ms per char, capped at 0.9 s).
    pub fn visible(&self, now_ms: u64) -> usize {
        let n = self.text.chars().count();
        if !self.said {
            return n;
        }
        let per = 22.0f64.min(900.0 / n.max(1) as f64);
        (((now_ms.saturating_sub(self.start_ms)) as f64 / per) as usize).min(n)
    }

    pub fn opacity(&self, now_ms: u64) -> f64 {
        if !self.said {
            return 1.0;
        }
        let f = self.fade_start();
        if (now_ms as f64) < f {
            1.0
        } else {
            (1.0 - (now_ms as f64 - f) / 400.0).max(0.0)
        }
    }

    pub fn expired(&self, now_ms: u64) -> bool {
        self.said && now_ms as f64 > self.fade_start() + 400.0
    }
}

/// The bubble as drawn.
#[derive(Clone, Debug, PartialEq)]
pub struct BubbleView {
    pub text: String,
    pub opacity: f64,
}

/// One frame of the companion.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame2D {
    /// The tip, global pixels.
    pub tip: (f64, f64),
    pub tilt: f64,
    pub scale: f64,
    /// 0-1 idle breathing.
    pub breath: f64,
    /// Horizontal error shake, logical pixels.
    pub shake: f64,
    /// `(x, y, diameter, alpha)`, newest first.
    pub trail: Vec<(f64, f64, f64, f64)>,
    pub state: BuddyState,
    pub label: String,
    pub bubble: Option<BubbleView>,
    /// A click ripple at a point, 0-1 through its 0.6 s.
    pub ripple: Option<((f64, f64), f64)>,
    /// The Done burst, 0-1 through its 0.7 s.
    pub burst: Option<f64>,
    /// Still moving (a flight, a trace, a spring settling, an animation):
    /// the overlay keeps its 60 Hz tick.
    pub moving: bool,
}

/// An ink trace: points, start and duration (ms).
type Trace = (Vec<(f64, f64)>, u64, u64);

#[derive(Clone, Debug)]
pub struct BuddyModel {
    pub state: BuddyState,
    pub label_text: String,
    pub follow_cursor: bool,
    pub reduce_motion: bool,
    /// Flight speed factor (`flight::speed_factor`).
    pub speed_factor: f64,
    /// Physical pixels per logical pixel where the companion is.
    pub dpi_scale: f64,
    tip: (f64, f64),
    placed: bool,
    velocity: (f64, f64),
    last_tick: Option<u64>,
    now: u64,
    flight: Option<Flight>,
    flight_ripples: bool,
    previewing: bool,
    hold_until: Option<u64>,
    trace: Option<Trace>,
    last_state_change: u64,
    error_start: Option<u64>,
    state_reset: Option<u64>,
    bubble: Option<Bubble>,
    ripple: Option<((f64, f64), u64)>,
    burst_start: Option<u64>,
}

impl Default for BuddyModel {
    fn default() -> Self {
        BuddyModel::new()
    }
}

impl BuddyModel {
    pub fn new() -> Self {
        BuddyModel {
            state: BuddyState::Idle,
            label_text: String::new(),
            follow_cursor: true,
            reduce_motion: false,
            speed_factor: 1.0,
            dpi_scale: 1.0,
            tip: (0.0, 0.0),
            placed: false,
            velocity: (0.0, 0.0),
            last_tick: None,
            now: 0,
            flight: None,
            flight_ripples: true,
            previewing: false,
            hold_until: None,
            trace: None,
            last_state_change: 0,
            error_start: None,
            state_reset: None,
            bubble: None,
            ripple: None,
            burst_start: None,
        }
    }

    fn rest(&self, cursor: (f64, f64)) -> (f64, f64) {
        (
            cursor.0 + REST_OFFSET.0 * self.dpi_scale,
            cursor.1 + REST_OFFSET.1 * self.dpi_scale,
        )
    }

    pub fn tip(&self) -> (f64, f64) {
        self.tip
    }

    pub fn previewing(&self) -> bool {
        self.previewing
    }

    pub fn flying(&self) -> bool {
        self.flight.is_some()
    }

    /// A label from the brain (`agent.label`). Working shows its detail.
    pub fn on_label(&mut self, l: &str, mic_open: bool) {
        self.on_label_detail(l, None, mic_open);
    }

    pub fn on_label_detail(&mut self, l: &str, detail: Option<&str>, mic_open: bool) {
        let s = BuddyState::from_label(l, mic_open);
        let text = match s {
            BuddyState::Working => fit(detail.unwrap_or(l), 28),
            BuddyState::Idle => String::new(),
            _ => s.word().to_string(),
        };
        self.set_state(s, Some(text));
    }

    pub fn set_state(&mut self, s: BuddyState, text: Option<String>) {
        let now = self.now;
        if s != self.state {
            self.last_state_change = now;
        }
        self.state = s;
        self.label_text = text.unwrap_or_else(|| s.word().to_string());
        self.error_start = (s == BuddyState::Error).then_some(now);
        if s == BuddyState::Done {
            self.burst_start = Some(now);
        }
        self.state_reset = matches!(s, BuddyState::Error | BuddyState::Done).then_some(now + STATE_RESET_MS);
    }

    /// A few plain words on the pill: 40 characters at most.
    pub fn show_error(&mut self, text: &str) {
        self.set_state(BuddyState::Error, Some(fit(text, MAX_LABEL)));
    }

    /// The user moved the mouse or typed while the agent acted.
    pub fn took_over(&mut self) {
        self.cancel_preview();
        self.set_state(BuddyState::Paused, Some("Paused, you took over".into()));
    }

    pub fn say(&mut self, t: &str, now_ms: u64) {
        self.now = self.now.max(now_ms);
        // The same words again while they still show: kept, not typed anew.
        if self
            .bubble
            .as_ref()
            .is_some_and(|b| b.said && b.text == t.trim() && !b.expired(now_ms))
        {
            return;
        }
        self.bubble = Some(Bubble {
            text: t.trim().to_string(),
            said: true,
            start_ms: now_ms,
        });
    }

    pub fn transcript(&mut self, t: &str, now_ms: u64) {
        self.bubble = Some(Bubble {
            text: t.trim().to_string(),
            said: false,
            start_ms: now_ms,
        });
    }

    pub fn clear_bubble(&mut self) {
        self.bubble = None;
    }

    /// Fly the tip to a global point (an action's target). Lands with a
    /// click ripple.
    pub fn fly_to(&mut self, p: (f64, f64), now_ms: u64) {
        self.now = self.now.max(now_ms);
        self.hold_until = None;
        self.previewing = false;
        self.flight_ripples = true;
        self.trace = None;
        self.start_flight(p, now_ms);
    }

    fn start_flight(&mut self, p: (f64, f64), now_ms: u64) {
        if self.reduce_motion || !self.placed {
            self.tip = p;
            self.placed = true;
            self.flight = None;
            return;
        }
        self.flight = Some(Flight::plan(self.tip, p, now_ms, self.speed_factor));
    }

    /// Guide: fly to a target and stay there for `hold_ms` after landing.
    /// The user's real pointer never moves.
    pub fn point(&mut self, p: (f64, f64), hold_ms: u32, now_ms: u64) {
        self.fly_to(p, now_ms);
        let land = self.flight.map_or(now_ms, |f| f.end_ms());
        self.hold_until = Some(land + hold_ms as u64);
    }

    /// The gate is deciding a line that acts at `p`: fly there now as
    /// feedback only (no ripple); `cancel_preview` takes it back.
    pub fn preview(&mut self, p: (f64, f64)) {
        let now = self.now;
        self.fly_to(p, now);
        self.flight_ripples = false;
        self.previewing = true;
    }

    /// The previewed line will not run: go back toward the pointer (the
    /// next tick's spring takes it from wherever it is).
    pub fn cancel_preview(&mut self) {
        if !self.previewing {
            return;
        }
        self.previewing = false;
        self.hold_until = None;
        self.flight = None;
        self.flight_ripples = false;
        self.velocity = (0.0, 0.0);
    }

    /// Ink: fly to the start of `points`, then move along them for
    /// `duration_ms`, like a hand holding the pen. Returns when the ink
    /// starts (ms from now); 0 with reduced motion.
    pub fn trace(&mut self, points: &[(f64, f64)], duration_ms: u64, now_ms: u64) -> u64 {
        let Some(&first) = points.first() else { return 0 };
        if self.reduce_motion {
            return 0;
        }
        self.fly_to(first, now_ms);
        self.flight_ripples = false;
        let begin = self.flight.map_or(now_ms, |f| f.end_ms()) + 50;
        self.trace = Some((points.to_vec(), begin, duration_ms));
        self.hold_until = Some(begin + duration_ms + 1_500);
        begin - now_ms
    }

    /// Advance to `now_ms`, with the pointer at `cursor`.
    pub fn tick(&mut self, now_ms: u64, cursor: (f64, f64)) -> Frame2D {
        let dt = match self.last_tick {
            None => 1.0 / 60.0,
            Some(t) => (now_ms.saturating_sub(t) as f64 / 1000.0).min(0.05),
        };
        self.last_tick = Some(now_ms);
        self.now = now_ms;
        if !self.placed {
            self.tip = self.rest(cursor);
            self.placed = true;
        }
        let (mut tilt, mut scale, mut trail) = (0.0, 1.0, vec![]);
        let mut moving = false;
        let tracing = self
            .trace
            .as_ref()
            .is_some_and(|(_, start, _)| now_ms >= *start && self.flight.is_none_or(|f| f.finished(now_ms)));
        if tracing {
            self.flight = None;
            let (pts, start, dur) = self.trace.clone().unwrap_or_default();
            let done = now_ms >= start + dur;
            let u = if dur == 0 {
                1.0
            } else {
                (now_ms - start) as f64 / dur as f64
            };
            self.tip = if done {
                *pts.last().unwrap_or(&self.tip)
            } else {
                polyline_point(&pts, u).unwrap_or(self.tip)
            };
            if done {
                self.trace = None;
            }
            moving = !done;
        } else if let Some(f) = self.flight {
            let pz = f.pose(now_ms);
            self.tip = (pz.x, pz.y);
            tilt = pz.tilt;
            scale = pz.scale;
            trail = f.trail(now_ms);
            moving = true;
            if f.finished(now_ms) {
                self.flight = None;
                trail.clear();
                tilt = 0.0;
                scale = 1.0;
                self.velocity = (0.0, 0.0);
                if self.flight_ripples {
                    self.ripple = Some((f.end, now_ms));
                }
            }
        } else if self.follow_cursor
            && !self.state.holds_still()
            && !self.previewing
            && !self.hold_until.is_some_and(|h| now_ms < h)
            && self.trace.is_none()
        {
            let target = self.rest(cursor);
            if self.reduce_motion {
                self.tip = target;
                self.velocity = (0.0, 0.0);
            } else {
                // Critically damped-ish spring toward the pointer.
                let k: f64 = 120.0;
                let damp = 2.0 * k.sqrt() * 0.72;
                let ax = k * (target.0 - self.tip.0) - damp * self.velocity.0;
                let ay = k * (target.1 - self.tip.1) - damp * self.velocity.1;
                self.velocity = (self.velocity.0 + ax * dt, self.velocity.1 + ay * dt);
                self.tip = (self.tip.0 + self.velocity.0 * dt, self.tip.1 + self.velocity.1 * dt);
                let far = (target.0 - self.tip.0).hypot(target.1 - self.tip.1) > 0.5;
                moving = far || self.velocity.0.hypot(self.velocity.1) > 5.0;
            }
        }
        if let Some(h) = self.hold_until
            && now_ms >= h
        {
            self.hold_until = None;
            self.velocity = (0.0, 0.0);
        }
        let breath =
            if !self.reduce_motion && self.flight.is_none() && now_ms.saturating_sub(self.last_state_change) > 2_000 {
                let t = (now_ms - self.last_state_change - 2_000) as f64;
                (1.0 - (2.0 * std::f64::consts::PI * t / BREATH_PERIOD_MS).cos()) / 2.0
            } else {
                0.0
            };
        let shake = match self.error_start {
            Some(e) if !self.reduce_motion && now_ms.saturating_sub(e) < 400 => {
                let u = (now_ms - e) as f64 / 400.0;
                moving = true;
                6.0 * (u * 3.0 * 2.0 * std::f64::consts::PI).sin() * (1.0 - u)
            }
            _ => 0.0,
        };
        if let Some(r) = self.state_reset
            && now_ms > r
        {
            self.set_state(BuddyState::Idle, Some(String::new()));
        }
        if self.bubble.as_ref().is_some_and(|b| b.expired(now_ms)) {
            self.bubble = None;
        }
        let ripple = match self.ripple {
            Some((p, t)) if now_ms.saturating_sub(t) <= 600 => {
                moving = true;
                Some((p, (now_ms - t) as f64 / 600.0))
            }
            _ => {
                self.ripple = None;
                None
            }
        };
        let burst = match self.burst_start {
            Some(b) if now_ms.saturating_sub(b) <= 700 && !self.reduce_motion => {
                moving = true;
                Some((now_ms - b) as f64 / 700.0)
            }
            _ => {
                self.burst_start = None;
                None
            }
        };
        let bubble = self.bubble.as_ref().map(|b| {
            if b.said && b.visible(now_ms) < b.text.chars().count() {
                moving = true;
            }
            BubbleView {
                text: b.text.chars().take(b.visible(now_ms)).collect(),
                opacity: b.opacity(now_ms),
            }
        });
        Frame2D {
            tip: self.tip,
            tilt,
            scale,
            breath,
            shake,
            trail,
            state: self.state,
            label: self.label_text.clone(),
            bubble,
            ripple,
            burst,
            moving,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_map_to_states_and_listening_needs_the_mic() {
        assert_eq!(BuddyState::from_label("Listening", true), BuddyState::Listening);
        assert_eq!(BuddyState::from_label("Listening", false), BuddyState::Idle);
        assert_eq!(BuddyState::from_label("Thinking", false), BuddyState::Thinking);
        assert_eq!(BuddyState::from_label("Working", false), BuddyState::Working);
        assert_eq!(BuddyState::from_label("Paused", false), BuddyState::Paused);
        assert_eq!(BuddyState::from_label("Waiting for you", false), BuddyState::Waiting);
        assert_eq!(BuddyState::from_label("Something else", true), BuddyState::Idle);
        assert_eq!(BuddyState::ALL.len(), 8);
        for s in BuddyState::ALL {
            if s != BuddyState::Idle && s != BuddyState::Error && s != BuddyState::Done {
                assert_eq!(BuddyState::from_label(s.word(), true), s);
            }
        }
        assert!(BuddyState::Working.shows_stop() && !BuddyState::Idle.shows_stop());
    }

    #[test]
    fn working_shows_its_detail_and_errors_reset() {
        let mut b = BuddyModel::new();
        b.tick(0, (0.0, 0.0));
        b.on_label_detail("Working", Some("Opening the settings page of the browser"), false);
        assert_eq!(b.state, BuddyState::Working);
        assert!(b.label_text.chars().count() <= 28, "{}", b.label_text);
        b.show_error("The brain could not be reached because the port is taken by another app");
        assert_eq!(b.state, BuddyState::Error);
        assert!(b.label_text.chars().count() <= MAX_LABEL);
        let f = b.tick(100, (0.0, 0.0));
        assert!(f.shake != 0.0, "errors shake");
        b.tick(4_001, (0.0, 0.0));
        assert_eq!(b.state, BuddyState::Idle);
        b.took_over();
        assert_eq!(
            (b.state, b.label_text.as_str()),
            (BuddyState::Paused, "Paused, you took over")
        );
    }

    #[test]
    fn a_flight_lands_on_its_target_with_a_ripple() {
        let mut b = BuddyModel::new();
        b.tick(0, (100.0, 100.0));
        b.fly_to((900.0, 400.0), 0);
        let f = b.tick(10, (100.0, 100.0));
        assert!(f.moving);
        let end = b.tick(5_000, (100.0, 100.0));
        assert_eq!(end.tip, (900.0, 400.0));
        assert!(end.ripple.is_some());
        assert_eq!(end.tilt, 0.0);
    }

    #[test]
    fn previews_have_no_ripple_and_cancel_goes_home() {
        let mut b = BuddyModel::new();
        b.tick(0, (0.0, 0.0));
        b.preview((500.0, 500.0));
        assert!(b.previewing());
        let f = b.tick(5_000, (0.0, 0.0));
        assert_eq!(f.tip, (500.0, 500.0), "parks on the target while previewing");
        assert!(f.ripple.is_none());
        let f = b.tick(5_016, (0.0, 0.0));
        assert_eq!(f.tip, (500.0, 500.0), "stays parked");
        b.cancel_preview();
        let mut last = b.tick(5_032, (0.0, 0.0));
        for t in 0..200 {
            last = b.tick(5_048 + t * 16, (0.0, 0.0));
        }
        assert!(
            (last.tip.0 - 24.0).abs() < 1.0 && (last.tip.1 - 20.0).abs() < 1.0,
            "{:?}",
            last.tip
        );
    }

    #[test]
    fn guide_points_hold_then_follow_the_pointer() {
        let mut b = BuddyModel::new();
        b.tick(0, (0.0, 0.0));
        b.point((300.0, 300.0), 1_000, 0);
        let landed = b.tick(1_300, (0.0, 0.0));
        assert_eq!(landed.tip, (300.0, 300.0));
        let held = b.tick(1_316, (0.0, 0.0));
        assert_eq!(held.tip, (300.0, 300.0), "holds after landing");
        let mut f = b.tick(2_400, (0.0, 0.0));
        for t in 0..200 {
            f = b.tick(2_416 + t * 16, (0.0, 0.0));
        }
        assert!(f.tip.0 < 30.0, "back by the pointer: {:?}", f.tip);
    }

    #[test]
    fn reduced_motion_jumps_and_does_not_breathe() {
        let mut b = BuddyModel::new();
        b.reduce_motion = true;
        b.tick(0, (0.0, 0.0));
        b.set_state(BuddyState::Working, None);
        b.fly_to((700.0, 10.0), 0);
        let f = b.tick(1, (0.0, 0.0));
        assert_eq!(f.tip, (700.0, 10.0), "jumps, and holds while working");
        assert!(f.trail.is_empty());
        b.set_state(BuddyState::Idle, None);
        let f = b.tick(10_000, (50.0, 50.0));
        assert_eq!(f.breath, 0.0);
        assert_eq!(f.tip, (74.0, 70.0), "follows at once");
        assert_eq!(b.trace(&[(0.0, 0.0), (10.0, 0.0)], 500, 10_000), 0);
    }

    #[test]
    fn the_say_bubble_types_on_and_fades() {
        let mut b = BuddyModel::new();
        b.tick(0, (0.0, 0.0));
        b.say("Hello there", 0);
        let f = b.tick(22, (0.0, 0.0));
        assert_eq!(f.bubble.as_ref().unwrap().text, "H");
        let f = b.tick(1_000, (0.0, 0.0));
        assert_eq!(f.bubble.as_ref().unwrap().text, "Hello there");
        assert_eq!(f.bubble.as_ref().unwrap().opacity, 1.0);
        let f = b.tick(10_000, (0.0, 0.0));
        assert!(f.bubble.is_none());
        b.transcript("live words", 10_000);
        let f = b.tick(60_000, (0.0, 0.0));
        assert_eq!(f.bubble.unwrap().text, "live words", "a transcript stays");
    }

    #[test]
    fn ink_is_traced_after_the_flight() {
        let mut b = BuddyModel::new();
        b.tick(0, (0.0, 0.0));
        let begin = b.trace(&[(100.0, 100.0), (200.0, 100.0)], 1_000, 0);
        assert!(begin > 50);
        let mid = b.tick(begin + 500, (0.0, 0.0));
        assert!((mid.tip.0 - 150.0).abs() < 1.0, "{:?}", mid.tip);
        let end = b.tick(begin + 1_000, (0.0, 0.0));
        assert_eq!(end.tip, (200.0, 100.0));
    }

    #[test]
    fn text_fits_without_cutting_words() {
        assert_eq!(fit("short", 40), "short");
        let f = fit("one two three four five six seven eight nine ten", 20);
        assert!(f.ends_with('…') && f.chars().count() <= 20, "{f}");
        assert!(!f.contains("fiv…"));
        assert_eq!(fit("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", 10).chars().count(), 10);
    }
}
