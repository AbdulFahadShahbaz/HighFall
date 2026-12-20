//! P5 OVERLAY: the companion that flies to targets in eight states, the
//! confirmation pill (countdown, Cancel, Now), Skydive's on-screen Stop
//! button, the say bubble, the drawing layer (shapes, ink, Guide points),
//! and our own windows kept out of captures (F24, F25, F26, F08's pill).
//!
//! - [`OverlayCore`] is the logic, OS-neutral and tested with fakes: it
//!   takes host events, user clicks and keys, and gives back what to draw
//!   and the [`HostCommand`]s to send (Stop, ConfirmReply, DrawEvent).
//! - [`DrawGate`](draw_gate::DrawGate) is the session's
//!   `core::session::Overlay` (on the worker thread); it shares the drawing
//!   store with the core through [`DrawShared`](draw_gate::DrawShared).
//! - [`Overlay`] (Windows) puts the core on screen: a moving layered window
//!   for the companion and its pills, and one click-through drawing layer
//!   per monitor, software-rendered (`render.rs`) and shown with
//!   `UpdateLayeredWindow`; it drives itself from a window timer.

pub mod buddy;
pub mod confirm_logic;
pub mod draw_gate;
pub mod draw_store;
pub mod flight;
pub mod hit_test;
pub mod pill;
pub mod render;
pub mod track;
#[cfg(windows)]
pub mod window;

use std::sync::Arc;

use serde_json::Value;

use crate::contracts::{
    AppSettings, Clock, ConfirmSource, DrawOp, HostCommand, HostEvent, OverlaySink, SystemClock, TaskUpdate, UiSink,
};
use buddy::{BuddyModel, BuddyState, Frame2D};
use confirm_logic::ConfirmLogic;
use draw_gate::{DrawGate, DrawShared};
use draw_store::DrawItem;
use pill::PillButton;
use render::Rgba;
use track::{Change, RectOf, Tracker};

use crate::shell::feedback::{FeedbackView, Stage};

/// The longest request line on the pill.
pub const MAX_FEEDBACK: usize = 60;

/// The companion's look for a request's stage.
pub fn stage_state(s: Stage) -> BuddyState {
    match s {
        Stage::Listening => BuddyState::Listening,
        Stage::Connecting | Stage::Waiting => BuddyState::Waiting,
        Stage::Transcribing | Stage::TranscribingHere | Stage::Thinking => BuddyState::Thinking,
        Stage::Acting => BuddyState::Working,
        Stage::Done => BuddyState::Done,
        Stage::Failed => BuddyState::Error,
        Stage::Note => BuddyState::Idle,
    }
}

/// Settings keys of the overlay's own colours (beside the Mac keys).
pub const TEXT_COLOR_KEY: &str = "overlayTextColor";
pub const BACKGROUND_COLOR_KEY: &str = "overlayBackgroundColor";
/// Dark overlay surfaces (`true`/`false`; absent: light).
pub const DARK_KEY: &str = "overlayDark";

/// How the overlay looks and moves (Settings, plus the system's
/// accessibility switches).
#[derive(Clone, Debug, PartialEq)]
pub struct OverlayPrefs {
    pub show_buddy: bool,
    pub follow_cursor: bool,
    /// Flight speed factor (`flight::speed_factor` of `cursorSpeed`).
    pub speed_factor: f64,
    pub reduce_motion: bool,
    pub high_contrast: bool,
    pub dark: bool,
    /// "Let the model see Freefall": the companion stays in captures.
    pub see_freefall: bool,
    /// Drawing turned on (off: lines are refused with draw_paused).
    pub drawing_on: bool,
    /// draw.visible: the drawing layer stays in captures.
    pub drawings_visible: bool,
    /// The user's overlay text and background colours (Skydive).
    pub text_color: Option<Rgba>,
    pub background_color: Option<Rgba>,
    /// The confirmation countdown setting, seconds (1-10).
    pub countdown_s: u32,
    /// overlayStyle.size as a factor on the pill, bubble, labels and the
    /// companion ([`size_factor`]).
    pub size_factor: f64,
}

/// The factor of an overlay size (Settings > Companion colours: Size, or a
/// `style size=` line): small 0.85, normal 1, large 1.25.
pub fn size_factor(size: &str) -> f64 {
    match size {
        "small" => 0.85,
        "large" => 1.25,
        _ => 1.0,
    }
}

impl Default for OverlayPrefs {
    fn default() -> Self {
        OverlayPrefs {
            show_buddy: true,
            follow_cursor: true,
            speed_factor: 1.0,
            reduce_motion: false,
            high_contrast: false,
            dark: false,
            see_freefall: false,
            drawing_on: true,
            drawings_visible: true,
            text_color: None,
            background_color: None,
            countdown_s: 3,
            size_factor: 1.0,
        }
    }
}

impl OverlayPrefs {
    /// From the settings (Mac keys, plus the overlay colour keys kept in
    /// `extra`). Reduced motion and high contrast come from the system.
    pub fn from_settings(s: &AppSettings) -> Self {
        // The Settings pane and `style` lines keep the look under
        // overlayStyle {text, background}; the flat keys are older.
        let style = |k: &str| {
            s.extra
                .get(crate::pages::settings_panes::STYLE_KEY)
                .and_then(|v| v.get(k))
                .and_then(Value::as_str)
                .and_then(Rgba::parse)
        };
        let colour = |k: &str| {
            let nested = if k == TEXT_COLOR_KEY {
                style("text")
            } else {
                style("background")
            };
            nested.or_else(|| s.extra.get(k).and_then(Value::as_str).and_then(Rgba::parse))
        };
        OverlayPrefs {
            show_buddy: s.show_buddy,
            follow_cursor: s.follow_cursor,
            speed_factor: flight::speed_factor(&s.cursor_speed),
            see_freefall: s.see_freefall,
            drawing_on: s.drawing_on,
            drawings_visible: s.drawings_visible,
            text_color: colour(TEXT_COLOR_KEY),
            background_color: colour(BACKGROUND_COLOR_KEY),
            dark: s.extra.get(DARK_KEY).and_then(Value::as_bool).unwrap_or(false),
            countdown_s: s.countdown.clamp(confirm_logic::MIN_S, confirm_logic::MAX_S),
            size_factor: s
                .extra
                .get(crate::pages::settings_panes::STYLE_KEY)
                .and_then(|v| v.get("size"))
                .and_then(Value::as_str)
                .map_or(1.0, size_factor),
            ..OverlayPrefs::default()
        }
    }

    pub fn palette(&self) -> render::Palette {
        render::Palette::new(self.dark, self.high_contrast, self.text_color, self.background_color)
    }
}

/// The pill to show next to the companion.
#[derive(Clone, Debug, PartialEq)]
pub enum PillView {
    None,
    Label {
        text: String,
        stop: bool,
        state: BuddyState,
        /// The microphone meter (push to talk is listening).
        level: Option<f32>,
    },
    Confirm {
        summary: String,
        secs: u32,
        fraction: f64,
    },
}

/// One tick's result.
#[derive(Clone, Debug, PartialEq)]
pub struct CoreFrame {
    pub buddy: Frame2D,
    pub pill: PillView,
    /// The drawings changed (or animate) since the last tick.
    pub draw_dirty: bool,
    /// Something moves: keep the 60 Hz tick.
    pub animating: bool,
}

/// The overlay's logic.
pub struct OverlayCore {
    pub buddy: BuddyModel,
    pub confirm: Option<ConfirmLogic>,
    shared: Arc<DrawShared>,
    prefs: OverlayPrefs,
    clock: Box<dyn Clock>,
    out: Vec<HostCommand>,
    mic_open: bool,
    /// What the user's request is doing: wins over the brain's label.
    feedback: Option<FeedbackView>,
    /// The heard words last put in the bubble.
    heard_shown: Option<String>,
    previews: Vec<String>,
    tracker: Tracker,
    drawn_gen: Option<u64>,
    /// Drawings that moved with their window, by key, and when they last
    /// did: the brain hears one `moved` once they stand still.
    moved_at: std::collections::HashMap<String, u64>,
    /// Why approvals were ignored (for the local log), newest last.
    pub log: Vec<String>,
}

/// A moved drawing is reported once it stood still this long (Mac `settle`).
pub const MOVED_SETTLE_MS: u64 = 500;

impl OverlayCore {
    pub fn new(shared: Arc<DrawShared>, prefs: OverlayPrefs, clock: Box<dyn Clock>) -> Self {
        let mut c = OverlayCore {
            buddy: BuddyModel::new(),
            confirm: None,
            shared,
            prefs: OverlayPrefs::default(),
            clock,
            out: vec![],
            mic_open: false,
            feedback: None,
            heard_shown: None,
            previews: vec![],
            tracker: Tracker::new(),
            drawn_gen: None,
            moved_at: Default::default(),
            log: vec![],
        };
        c.set_prefs(prefs);
        c
    }

    pub fn shared(&self) -> &Arc<DrawShared> {
        &self.shared
    }

    pub fn prefs(&self) -> &OverlayPrefs {
        &self.prefs
    }

    pub fn now(&self) -> u64 {
        self.clock.now_ms()
    }

    pub fn set_prefs(&mut self, p: OverlayPrefs) {
        self.buddy.follow_cursor = p.follow_cursor;
        self.buddy.reduce_motion = p.reduce_motion;
        self.buddy.speed_factor = p.speed_factor;
        if p.drawing_on != !self.shared.paused() {
            self.set_drawing_paused(!p.drawing_on);
        }
        self.prefs = p;
        self.drawn_gen = None;
    }

    /// The microphone opened or closed ("Listening" shows only while open).
    pub fn set_mic_open(&mut self, open: bool) {
        self.mic_open = open;
    }

    /// What the user's request is doing (shell::feedback), shown on the
    /// pill over the brain's label, even when the companion is hidden.
    /// The words heard go in the bubble once.
    pub fn set_feedback(&mut self, f: Option<FeedbackView>) {
        let heard = f.as_ref().and_then(|v| v.heard.clone());
        match &heard {
            Some(h) if self.heard_shown.as_ref() != Some(h) => {
                let now = self.now();
                self.buddy.say(&format!("Heard: “{h}”"), now);
            }
            _ => {}
        }
        if heard.is_some() || f.as_ref().is_some_and(|v| v.stage == Stage::Listening) {
            self.heard_shown = heard;
        }
        self.feedback = f;
    }

    pub fn feedback(&self) -> Option<&FeedbackView> {
        self.feedback.as_ref()
    }

    /// The commands to send to the host since the last call.
    pub fn take_commands(&mut self) -> Vec<HostCommand> {
        std::mem::take(&mut self.out)
    }

    fn reply(&mut self, approved: bool, source: ConfirmSource) {
        if let Some(c) = &self.confirm {
            self.out.push(HostCommand::ConfirmReply {
                confirm_id: c.confirm_id.clone(),
                approved,
                source,
            });
        }
        if !approved {
            self.buddy.cancel_preview();
        }
        self.confirm = None;
        self.buddy.set_state(
            if approved {
                BuddyState::Working
            } else {
                BuddyState::Idle
            },
            None,
        );
    }

    fn answer(&mut self, approve: bool, injected: bool, source: ConfirmSource) {
        let now = self.now();
        let Some(c) = self.confirm.as_mut() else { return };
        match c.on_input(approve, injected, now) {
            Some(a) => {
                self.log.push(format!(
                    "confirmation {} {} ({source:?})",
                    c.confirm_id,
                    if a { "approved" } else { "declined" }
                ));
                self.reply(a, source);
            }
            None => {
                if let Some(why) = c.last_refusal.clone() {
                    self.log.push(format!(
                        "confirmation {}: approval by {source:?} ignored: {why}",
                        c.confirm_id
                    ));
                }
            }
        }
    }

    /// A click on a pill button. `injected`: Windows or our own tag says
    /// software made it.
    pub fn press(&mut self, b: PillButton, injected: bool) {
        match b {
            PillButton::Stop => {
                // A stop is never refused, wherever it comes from.
                self.out.push(HostCommand::Stop);
                if self.confirm.is_some() {
                    self.reply(false, ConfirmSource::Stop);
                }
            }
            PillButton::Cancel => self.answer(false, injected, ConfirmSource::Click),
            PillButton::Now => self.answer(true, injected, ConfirmSource::Click),
        }
    }

    /// Esc while the pill is up (P3's keyboard handling): a no. A key never
    /// approves (the global hook hears keys typed in every app; the Mac's
    /// pill has no Return shortcut), so there is no way to say yes here.
    pub fn decline_key(&mut self, injected: bool) {
        self.answer(false, injected, ConfirmSource::Key);
    }

    /// Accessibility "press" on Now / Cancel.
    pub fn answer_accessibility(&mut self, approve: bool) {
        self.answer(approve, false, ConfirmSource::Accessibility);
    }

    fn draw_event(&mut self, kind: &str, names: Vec<String>, by_user: bool) {
        let mut ids = names;
        ids.truncate(32);
        self.out.push(HostCommand::DrawEvent {
            kind: kind.into(),
            ids,
            by_user,
        });
    }

    /// Esc (once) or Clear: every drawing goes; the brain hears `cleared`.
    pub fn user_clear(&mut self) {
        let had = !self.shared.store().is_empty();
        let names = self.shared.store().clear();
        self.buddy.clear_bubble();
        if had {
            self.draw_event("cleared", names, true);
        }
    }

    /// A click on a drawing dismisses it. Returns whether one was hit.
    pub fn user_click(&mut self, p: (f64, f64)) -> bool {
        let gone = {
            let mut st = self.shared.store();
            let key = st.hit(p);
            key.and_then(|k| st.dismiss(&k))
        };
        match gone {
            Some(item) => {
                self.draw_event("dismissed", item.name.into_iter().collect(), true);
                true
            }
            None => false,
        }
    }

    /// The user paused or resumed drawing: paused drawing refuses new lines
    /// (draw_paused) and clears the screen.
    pub fn set_drawing_paused(&mut self, paused: bool) {
        if paused == self.shared.paused() {
            return;
        }
        self.shared.set_paused(paused);
        if paused {
            self.shared.store().clear();
        }
        self.prefs.drawing_on = !paused;
        self.draw_event(if paused { "paused" } else { "resumed" }, vec![], true);
    }

    /// The drawings to paint now.
    pub fn drawings(&self) -> Vec<DrawItem> {
        self.shared.store().items().to_vec()
    }

    pub fn on_event(&mut self, e: &HostEvent) {
        let now = self.now();
        match e {
            HostEvent::Label { label, detail } => {
                self.buddy.on_label_detail(label, detail.as_deref(), self.mic_open);
                if self.confirm.is_some() && matches!(label.as_str(), "Paused" | "Listening") {
                    // The core denies on its own; the pill goes.
                    self.confirm = None;
                    self.buddy.cancel_preview();
                } else if self.confirm.is_some() {
                    self.buddy
                        .set_state(BuddyState::Waiting, Some("Waiting for you".into()));
                }
            }
            HostEvent::Say(t) => self.buddy.say(t, now),
            HostEvent::Transcript(t) => self.buddy.transcript(&t.text, now),
            HostEvent::Confirm(p) => {
                self.confirm = Some(ConfirmLogic::new(p, self.prefs.countdown_s, now));
                self.buddy
                    .set_state(BuddyState::Waiting, Some("Waiting for you".into()));
            }
            HostEvent::ConfirmClosed {
                confirm_id, approved, ..
            } => {
                if self.confirm.as_ref().is_some_and(|c| &c.confirm_id == confirm_id) {
                    self.confirm = None;
                    if !approved {
                        self.buddy.cancel_preview();
                    }
                    if self.buddy.state == BuddyState::Waiting {
                        self.buddy.set_state(BuddyState::Idle, None);
                    }
                }
            }
            HostEvent::SafetyStarted {
                cmd_id,
                target: Some(p),
            } => {
                self.previews.push(cmd_id.clone());
                self.previews.truncate(16);
                self.buddy.preview((p.x, p.y));
            }
            HostEvent::SafetyFinished {
                cmd_id,
                outcome,
                reason,
                withdrawn,
            } => {
                let blocked = outcome.as_deref() == Some("block");
                if *withdrawn || blocked {
                    if self.previews.contains(cmd_id) {
                        self.buddy.cancel_preview();
                    }
                    if blocked && let Some(r) = reason {
                        self.buddy.show_error(&format!("Blocked: {r}"));
                    }
                }
                self.previews.retain(|c| c != cmd_id);
            }
            HostEvent::Draw(op) => self.on_draw(op.clone(), now),
            HostEvent::Stopped { .. } => {
                self.confirm = None;
                self.previews.clear();
                self.buddy.cancel_preview();
                self.buddy.clear_bubble();
                self.buddy.set_state(BuddyState::Idle, None);
            }
            HostEvent::TookOver => self.buddy.took_over(),
            // A notice for the user (not connected, microphone problems,
            // the speech fallback): said in the bubble.
            HostEvent::Notice(t) => self.buddy.say(t, now),
            HostEvent::Error { message, .. } => self.buddy.show_error(message),
            HostEvent::Task(TaskUpdate { state, .. }) if state == "done" || state == "finished" => {
                self.buddy.set_state(BuddyState::Done, None)
            }
            HostEvent::Status(
                st @ (crate::contracts::ConnStatus::Off | crate::contracts::ConnStatus::Unreachable(_)),
            ) => {
                self.confirm = None;
                self.buddy.cancel_preview();
                self.buddy.set_state(BuddyState::Idle, None);
                // The session ended: its drawings go with it (the brain is
                // not told; there is no one to tell). A dropped connection
                // keeps them for the reconnect.
                if matches!(st, crate::contracts::ConnStatus::Off) {
                    self.shared.store().clear();
                    self.moved_at.clear();
                }
            }
            _ => {}
        }
    }

    fn on_draw(&mut self, op: DrawOp, now: u64) {
        match &op {
            // The companion flies; the gate drew the label and outline.
            DrawOp::Point { at, hold_ms, .. } => self.buddy.point((at.x, at.y), *hold_ms, now),
            DrawOp::Add { verb, args, .. } if matches!(draw_gate::base_verb(verb), "pen" | "marker") => {
                if let Ok(p) = serde_json::from_value::<draw_store::Placed>(args.clone()) {
                    self.buddy.trace(&p.pts(), p.draw_ms, now);
                }
            }
            // `ink.draw` from the brain (the host's own op): drawn here.
            DrawOp::Ink { .. } => {
                if self.shared.paused() {
                    return;
                }
                if let Err(e) = self.shared.store().apply(op, now) {
                    self.log.push(format!("drawing dropped: {e}"));
                }
            }
            // Add, Erase and Clear come from the draw gate, which already
            // changed the shared store (it is their only writer, so a late
            // replay can never bring back a drawing the user cleared).
            _ => {}
        }
    }

    /// Advance to now, with the pointer at `cursor`. `rect_of` reads the
    /// rects of the windows drawings follow.
    pub fn tick(&mut self, cursor: (f64, f64), rect_of: RectOf) -> CoreFrame {
        let now = self.now();
        if let Some(c) = self.confirm.as_mut()
            && c.tick(now) == Some(false)
        {
            self.reply(false, ConfirmSource::Timeout);
        }
        let changes = {
            let anchors = self.shared.store().anchors();
            self.tracker.poll(&anchors, now, rect_of)
        };
        for ch in changes {
            match ch {
                Change::Moved { hwnd, dx, dy } => {
                    for k in self.shared.store().moved(hwnd, dx, dy) {
                        self.moved_at.insert(k, now);
                    }
                }
                Change::Gone { hwnd } => {
                    let gone = self.shared.store().window_gone(hwnd);
                    let names: Vec<String> = gone.into_iter().filter_map(|i| i.name).collect();
                    if !names.is_empty() {
                        self.draw_event("dismissed", names, false);
                    }
                }
            }
        }
        self.settle_moves(now);
        let (generation, animating_draw) = {
            let mut st = self.shared.store();
            st.expire(now);
            (st.generation, st.animating(now))
        };
        let draw_dirty = self.drawn_gen != Some(generation) || animating_draw;
        self.drawn_gen = Some(generation);
        let mut buddy = self.buddy.tick(now, cursor);
        let pill = match (&self.confirm, &self.feedback) {
            (Some(c), _) => PillView::Confirm {
                summary: c.summary.clone(),
                secs: c.remaining_s(now),
                fraction: c.fraction_left(now),
            },
            (None, Some(f)) => {
                buddy.state = stage_state(f.stage);
                PillView::Label {
                    text: buddy::fit(&f.text, MAX_FEEDBACK),
                    stop: f.stage.stoppable(),
                    state: buddy.state,
                    level: f.level,
                }
            }
            (None, None) if !buddy.label.is_empty() || buddy.state.shows_stop() => PillView::Label {
                text: buddy.label.clone(),
                stop: buddy.state.shows_stop(),
                state: buddy.state,
                level: None,
            },
            (None, None) => PillView::None,
        };
        // The same words on the pill and in the bubble: the pill's only.
        if let PillView::Label { text, .. } = &pill
            && buddy.bubble.as_ref().is_some_and(|b| b.text.trim() == text.trim())
        {
            buddy.bubble = None;
        }
        let animating = buddy.moving || animating_draw || self.confirm.is_some();
        CoreFrame {
            buddy,
            pill,
            draw_dirty,
            animating,
        }
    }

    /// Report drawings that moved and have settled: one event for the named
    /// ones and one for unnamed ones.
    fn settle_moves(&mut self, now: u64) {
        if self.moved_at.is_empty() {
            return;
        }
        let settled: Vec<String> = self
            .moved_at
            .iter()
            .filter(|(_, t)| now.saturating_sub(**t) >= MOVED_SETTLE_MS)
            .map(|(k, _)| k.clone())
            .collect();
        if settled.is_empty() {
            return;
        }
        for k in &settled {
            self.moved_at.remove(k);
        }
        let (names, unnamed) = {
            let st = self.shared.store();
            let items: Vec<&DrawItem> = st.items().iter().filter(|i| settled.contains(&i.key)).collect();
            (
                items.iter().filter_map(|i| i.name.clone()).collect::<Vec<_>>(),
                items.iter().any(|i| i.name.is_none()),
            )
        };
        if !names.is_empty() {
            self.draw_event("moved", names, false);
        }
        if unnamed {
            self.draw_event("moved", vec![], false);
        }
    }

    /// Hover over the confirmation pill holds its countdown.
    pub fn hover_pill(&mut self, inside: bool) {
        let now = self.now();
        if let Some(c) = self.confirm.as_mut() {
            c.hover(inside, now);
        }
    }

    /// A draw gate sharing this overlay's drawings.
    pub fn draw_gate(&self, ui: Box<dyn UiSink>) -> DrawGate {
        DrawGate::new(self.shared.clone(), ui, Box::new(SystemClock))
    }
}

impl OverlaySink for OverlayCore {
    fn on_host_event(&mut self, e: &HostEvent) {
        self.on_event(e);
    }

    fn set_visible_to_capture(&mut self, companion: bool, drawings: bool) {
        self.prefs.see_freefall = companion;
        self.prefs.drawings_visible = drawings;
    }
}

#[cfg(windows)]
pub use win::Overlay;

#[cfg(windows)]
mod win {
    //! The overlay on screen.

    use std::cell::RefCell;
    use std::rc::Rc;
    use std::sync::Arc;

    use freefall_windows::own_windows;

    use super::hit_test;
    use super::pill::{self, PillButton, PillLayout};
    use super::render::{self, Canvas, Ctx};
    use super::window::{self, GdiText, LayeredWindow, MonitorInfo, Ticker};
    use super::{CoreFrame, OverlayCore, OverlayPrefs, PillView};
    use crate::contracts::{HostCommand, HostEvent, OverlaySink, SystemClock, UiSink};
    use crate::overlay::draw_gate::{DrawGate, DrawShared};

    /// Room around the tip for the Drop, its trail and the ripple (logical px).
    const BUDDY_REACH: (f64, f64) = (170.0, 120.0);
    /// The pill's offset from the tip (Mac `pillGap`).
    const PILL_GAP: (f64, f64) = (34.0, 30.0);
    const BUBBLE_W: f64 = 300.0;
    const FAST_MS: u32 = 16;
    const IDLE_MS: u32 = 50;
    /// The drawing layers repaint at most this often while animating.
    const LAYER_MS: u64 = 33;
    const SOURCE: &str = "freefall-overlay-pill";

    struct Layer {
        mon: MonitorInfo,
        win: LayeredWindow,
        canvas: Canvas,
    }

    struct Inner {
        core: OverlayCore,
        /// Events that came while the overlay was busy (re-entrant calls).
        pending: Rc<RefCell<Vec<HostEvent>>>,
        sink: Box<dyn Fn(HostCommand)>,
        companion: LayeredWindow,
        canvas: Canvas,
        layers: Vec<Layer>,
        text: GdiText,
        pill: Option<PillLayout>,
        hover: Option<PillButton>,
        drawings_shown: bool,
        last_layer_paint: u64,
        /// The layers need a repaint (kept until the rate cap allows it).
        layer_dirty: bool,
        errors: Vec<String>,
    }

    /// The companion, its pills and the drawing layers, on screen.
    ///
    /// The `sink` must not block or call back into the overlay (send on a
    /// channel); events that arrive while it runs are queued, not lost.
    pub struct Overlay {
        inner: Rc<RefCell<Inner>>,
        pending: Rc<RefCell<Vec<HostEvent>>>,
        shared: Arc<DrawShared>,
    }

    impl Overlay {
        /// Create the windows (hidden until there is something to show):
        /// the companion and one drawing layer per monitor. Commands the
        /// user gives on the overlay (Stop, Cancel, Now, draw events) go to
        /// `sink`. Must run on the UI thread (it owns the windows), which
        /// must pump messages: the overlay drives itself from a timer.
        pub fn create_per_monitor(sink: Box<dyn Fn(HostCommand)>) -> Result<Self, String> {
            Self::with_shared(sink, DrawShared::new(), OverlayPrefs::default())
        }

        pub fn with_shared(
            sink: Box<dyn Fn(HostCommand)>,
            shared: Arc<DrawShared>,
            mut prefs: OverlayPrefs,
        ) -> Result<Self, String> {
            prefs.reduce_motion |= window::reduce_motion();
            prefs.high_contrast |= window::high_contrast();
            let companion = LayeredWindow::create("Freefall companion", prefs.see_freefall)?;
            let core = OverlayCore::new(shared.clone(), prefs, Box::new(SystemClock));
            let pending = Rc::new(RefCell::new(vec![]));
            let inner = Rc::new(RefCell::new(Inner {
                core,
                pending: pending.clone(),
                sink,
                companion,
                canvas: Canvas::new(0, 0),
                layers: vec![],
                text: GdiText::new()?,
                pill: None,
                hover: None,
                drawings_shown: false,
                last_layer_paint: 0,
                layer_dirty: true,
                errors: vec![],
            }));
            inner.borrow_mut().refresh_monitors()?;
            let hwnd = inner.borrow().companion.hwnd();
            let dyn_rc: Rc<RefCell<dyn Ticker>> = inner.clone();
            window::start_ticker(hwnd, Rc::downgrade(&dyn_rc), FAST_MS);
            Ok(Overlay { inner, pending, shared })
        }

        /// The session's `core::session::Overlay`, sharing these drawings;
        /// it runs on the worker and posts through `ui`. Install the
        /// password-field check with `DrawGate::with_secure_check`.
        pub fn draw_gate(&self, ui: Box<dyn UiSink>) -> DrawGate {
            DrawGate::new(self.shared(), ui, Box::new(SystemClock))
                .with_pointer(Box::new(window::cursor_pos))
                .with_window_at(Box::new(window::window_at))
        }

        pub fn shared(&self) -> Arc<DrawShared> {
            self.shared.clone()
        }

        /// Run `f` on the overlay. A call made while the overlay is busy
        /// (from inside the sink) is dropped, except host events, which
        /// are queued.
        fn with(&self, f: impl FnOnce(&mut Inner)) {
            if let Ok(mut i) = self.inner.try_borrow_mut() {
                i.drain();
                f(&mut i);
                i.flush();
            }
        }

        /// A host event. Never lost: queued when the overlay is busy.
        pub fn on_host_event(&mut self, e: &HostEvent) {
            self.pending.borrow_mut().push(e.clone());
            self.with(|_| {});
        }

        /// Our windows in captures: the companion ("Let the model see
        /// Freefall") and the drawing layer (draw.visible), each on its own.
        pub fn set_visible_to_capture(&mut self, companion: bool, drawings: bool) {
            self.with(|i| {
                i.core.set_visible_to_capture(companion, drawings);
                i.apply_capture();
            });
        }

        pub fn set_style(&mut self, s: &OverlayPrefs) {
            let mut p = s.clone();
            p.reduce_motion |= window::reduce_motion();
            p.high_contrast |= window::high_contrast();
            self.with(|i| {
                i.core.set_prefs(p);
                i.apply_capture();
                i.layer_dirty = true;
            });
        }

        /// The microphone opened or closed ("Listening" only while open).
        pub fn set_mic_open(&mut self, open: bool) {
            self.with(|i| i.core.set_mic_open(open));
        }

        /// What the user's request is doing (see [`OverlayCore::set_feedback`]).
        pub fn set_feedback(&mut self, f: Option<crate::shell::feedback::FeedbackView>) {
            self.with(|i| i.core.set_feedback(f));
        }

        /// Esc once: drawings go (the brain hears `cleared`).
        pub fn user_clear(&mut self) {
            self.with(|i| i.core.user_clear());
        }

        pub fn set_drawing_paused(&mut self, paused: bool) {
            self.with(|i| i.core.set_drawing_paused(paused));
        }

        /// Esc while the confirmation pill is up: a no (never a yes).
        pub fn decline_key(&mut self, injected: bool) {
            self.with(|i| i.core.decline_key(injected));
        }

        /// A user click at a global point (from P3's mouse hook): dismisses
        /// the drawing there. Returns whether one was hit.
        pub fn user_click(&mut self, p: (f64, f64)) -> bool {
            let mut hit = false;
            self.with(|i| hit = i.core.user_click(p));
            hit
        }

        /// Displays changed (the overlay also notices WM_DISPLAYCHANGE).
        pub fn refresh_monitors(&mut self) -> Result<(), String> {
            let mut r = Ok(());
            self.with(|i| r = i.refresh_monitors());
            r
        }

        /// Problems met while drawing (for diagnostics), since the last call.
        pub fn take_errors(&mut self) -> Vec<String> {
            let mut v = vec![];
            self.with(|i| v = std::mem::take(&mut i.errors));
            v
        }

        /// Why approvals were ignored, and dropped drawings (local log).
        pub fn take_log(&mut self) -> Vec<String> {
            let mut v = vec![];
            self.with(|i| v = std::mem::take(&mut i.core.log));
            v
        }

        /// One frame now (the timer does this on its own).
        pub fn tick(&mut self) -> u32 {
            match self.inner.try_borrow_mut() {
                Ok(mut i) => i.tick(),
                Err(_) => FAST_MS,
            }
        }
    }

    impl OverlaySink for Overlay {
        fn on_host_event(&mut self, e: &HostEvent) {
            Overlay::on_host_event(self, e);
        }

        fn set_visible_to_capture(&mut self, companion: bool, drawings: bool) {
            Overlay::set_visible_to_capture(self, companion, drawings);
        }
    }

    impl Drop for Overlay {
        fn drop(&mut self) {
            own_windows::set_taking_clicks(SOURCE, vec![]);
        }
    }

    fn rect_i(r: [f64; 4]) -> [i32; 4] {
        r.map(|v| v.round() as i32)
    }

    fn monitor_of(mons: &[MonitorInfo], p: (f64, f64)) -> [f64; 4] {
        let as_f = |m: &MonitorInfo| m.rect.map(|v| v as f64);
        mons.iter()
            .map(as_f)
            .find(|r| hit_test::contains(*r, p))
            .or_else(|| mons.first().map(as_f))
            .unwrap_or([0.0, 0.0, 1920.0, 1080.0])
    }

    impl Inner {
        fn drain(&mut self) {
            let events = std::mem::take(&mut *self.pending.borrow_mut());
            for e in &events {
                self.core.on_event(e);
            }
        }

        fn flush(&mut self) {
            for c in self.core.take_commands() {
                (self.sink)(c);
            }
        }

        fn refresh_monitors(&mut self) -> Result<(), String> {
            let visible = self.core.prefs().drawings_visible;
            let mons = window::monitors();
            if !self.layers.is_empty() && self.layers.iter().map(|l| l.mon).eq(mons.iter().copied()) {
                return Ok(()); // nothing changed: keep the windows
            }
            self.layers.clear();
            for m in mons {
                self.layers.push(Layer {
                    mon: m,
                    win: LayeredWindow::create("Freefall drawings", visible)?,
                    canvas: Canvas::new(0, 0),
                });
            }
            self.drawings_shown = false;
            self.last_layer_paint = 0;
            self.layer_dirty = true;
            Ok(())
        }

        fn apply_capture(&mut self) {
            let p = self.core.prefs().clone();
            if let Err(e) = self.companion.set_visible_to_capture(p.see_freefall) {
                self.errors.push(e);
            }
            for l in &mut self.layers {
                if let Err(e) = l.win.set_visible_to_capture(p.drawings_visible) {
                    self.errors.push(e);
                }
            }
        }

        fn handle_clicks(&mut self) {
            for c in window::take_clicks() {
                if c.hwnd != self.companion.hwnd() {
                    continue;
                }
                if let Some(b) = self.pill.as_ref().and_then(|l| l.hit((c.x, c.y))) {
                    self.core.press(b, c.injected);
                }
            }
        }

        fn paint_companion(&mut self, f: &CoreFrame, cursor: (f64, f64)) {
            let prefs = self.core.prefs().clone();
            let tip = f.buddy.tip;
            // The monitor's DPI times the size the user (or a style line) chose.
            let scale = window::scale_at(tip) * prefs.size_factor;
            self.core.buddy.dpi_scale = scale;
            let mons: Vec<MonitorInfo> = self.layers.iter().map(|l| l.mon).collect();
            let screen = monitor_of(&mons, tip);
            let palette = prefs.palette();
            // Lay the pill out at (0, 0), then put it beside the tip, on
            // the screen (flipped at the right and bottom edges).
            let local = match &f.pill {
                PillView::None => None,
                PillView::Label {
                    text,
                    stop,
                    state,
                    level,
                } => pill::label_pill_with(
                    text,
                    *stop,
                    *level,
                    (0.0, 0.0),
                    scale,
                    Some(palette.state(*state)),
                    &self.text,
                ),
                PillView::Confirm {
                    summary,
                    secs,
                    fraction,
                } => Some(pill::confirm_pill(
                    summary,
                    *secs,
                    *fraction,
                    (0.0, 0.0),
                    scale,
                    &self.text,
                )),
            };
            let gap = (PILL_GAP.0 * scale, PILL_GAP.1 * scale);
            let global = local.map(|l| {
                let (x, y) = hit_test::place_beside(tip, gap, (l.pill[2], l.pill[3]), screen);
                l.moved(x, y)
            });
            let bubble = f
                .buddy
                .bubble
                .as_ref()
                .filter(|b| !b.text.is_empty() && b.opacity > 0.0)
                .map(|b| {
                    let (_, _, size) = render::bubble_layout(&self.text, &b.text, BUBBLE_W * scale, scale);
                    let rect = match &global {
                        Some(g) => {
                            let below = (g.pill[0], g.pill[1] + g.pill[3] + 8.0 * scale);
                            let mut r = [below.0, below.1, size.0, size.1];
                            if r[1] + r[3] > screen[1] + screen[3] {
                                r[1] = g.pill[1] - 8.0 * scale - size.1; // above the pill
                            }
                            hit_test::clamp_into(r, screen)
                        }
                        None => {
                            let (x, y) = hit_test::place_beside(tip, gap, size, screen);
                            [x, y, size.0, size.1]
                        }
                    };
                    (b.clone(), rect)
                });
            let show = prefs.show_buddy || global.is_some() || bubble.is_some();
            if !show {
                self.companion.hide();
                self.pill = None;
                self.hover = None;
                own_windows::set_taking_clicks(SOURCE, vec![]);
                return;
            }
            // The canvas holds exactly what is shown.
            let mut parts = vec![];
            if prefs.show_buddy {
                let (rx, ry) = (BUDDY_REACH.0 * scale, BUDDY_REACH.1 * scale);
                parts.push([tip.0 - rx, tip.1 - ry, 2.0 * rx, 2.0 * ry]);
            }
            if let Some(g) = &global {
                parts.push(hit_test::inflate(g.pill, 4.0 * scale));
            }
            if let Some((_, r)) = &bubble {
                parts.push(hit_test::inflate(*r, 4.0 * scale));
            }
            let Some(area) = hit_test::union(&parts) else { return };
            let origin = (area[0].floor(), area[1].floor());
            let (w, h) = ((area[2].ceil() + 2.0) as usize, (area[3].ceil() + 2.0) as usize);
            self.canvas.resize(w, h);
            self.canvas.clear();
            let ctx = Ctx {
                origin,
                scale,
                palette: &palette,
                text: &self.text,
                reduce_motion: prefs.reduce_motion,
                bounds: None,
            };
            if prefs.show_buddy {
                render::paint_buddy(&mut self.canvas, &f.buddy, &ctx);
            }
            self.hover = global.as_ref().and_then(|g| g.hit(cursor));
            let over_pill = global.as_ref().is_some_and(|g| g.contains(cursor));
            self.core
                .hover_pill(over_pill && matches!(f.pill, PillView::Confirm { .. }));
            if let Some(g) = &global {
                render::paint_pill(&mut self.canvas, &g.moved(-origin.0, -origin.1), &ctx, self.hover);
            }
            if let Some((b, r)) = &bubble {
                let at = ctx.local((r[0], r[1]));
                render::paint_bubble(&mut self.canvas, &b.text, b.opacity, at, BUBBLE_W * scale, &ctx);
            }
            // Clicks land only on the buttons; everywhere else passes through.
            let rects: Vec<[i32; 4]> = global
                .as_ref()
                .map(|g| g.button_rects().into_iter().map(rect_i).collect())
                .unwrap_or_default();
            own_windows::set_taking_clicks(SOURCE, rects);
            self.companion.set_click_through(self.hover.is_none());
            self.pill = global;
            if let Err(e) = self.companion.present(&self.canvas, origin.0 as i32, origin.1 as i32) {
                self.errors.push(e);
            }
        }

        /// Repaint the drawing layers: each covers only the area of its
        /// monitor where drawings are, not the whole monitor.
        fn paint_drawings(&mut self) {
            let items = self.core.drawings();
            let now = self.core.now();
            self.last_layer_paint = now;
            let prefs = self.core.prefs().clone();
            let palette = prefs.palette();
            if items.is_empty() {
                if self.drawings_shown {
                    for l in &mut self.layers {
                        l.win.hide();
                        l.canvas = Canvas::new(0, 0); // free the buffer
                    }
                    self.drawings_shown = false;
                }
                return;
            }
            for l in &mut self.layers {
                let mr = l.mon.rect.map(|v| v as f64);
                let s = l.mon.scale;
                // What a drawing may cover: its shape, its label below the
                // anchor, a card to the right of it.
                let reach = |i: &&crate::overlay::draw_store::DrawItem| {
                    let a = i.placed.anchor;
                    let w = i.placed.width.unwrap_or(14.0) * s + 24.0 * s;
                    hit_test::union(&[
                        hit_test::inflate(i.placed.rect, w),
                        [a[0] - 220.0 * s, a[1] - 60.0 * s, 600.0 * s, 520.0 * s],
                    ])
                };
                let parts: Vec<[f64; 4]> = items
                    .iter()
                    .filter_map(|i| reach(&i))
                    .filter(|r| hit_test::intersects(*r, mr))
                    .collect();
                let Some(u) = hit_test::union(&parts) else {
                    l.win.hide();
                    continue;
                };
                // Clipped to the monitor.
                let x0 = u[0].max(mr[0]).floor();
                let y0 = u[1].max(mr[1]).floor();
                let x1 = (u[0] + u[2]).min(mr[0] + mr[2]).ceil();
                let y1 = (u[1] + u[3]).min(mr[1] + mr[3]).ceil();
                if x1 <= x0 || y1 <= y0 {
                    l.win.hide();
                    continue;
                }
                let area = [x0, y0, x1 - x0, y1 - y0];
                l.canvas.resize(area[2] as usize, area[3] as usize);
                l.canvas.clear();
                let ctx = Ctx {
                    origin: (area[0], area[1]),
                    scale: s,
                    palette: &palette,
                    text: &self.text,
                    reduce_motion: prefs.reduce_motion,
                    bounds: Some(area),
                };
                for i in &items {
                    render::paint_drawing(&mut l.canvas, i, now, &ctx);
                }
                if let Err(e) = l.win.present(&l.canvas, area[0] as i32, area[1] as i32) {
                    self.errors.push(e);
                }
            }
            self.drawings_shown = true;
        }
    }

    impl Ticker for Inner {
        fn tick(&mut self) -> u32 {
            self.drain();
            if window::take_display_changed()
                && let Err(e) = self.refresh_monitors()
            {
                self.errors.push(e);
            }
            self.handle_clicks();
            let cursor = window::cursor_pos();
            let f = self.core.tick(cursor, &super::track::window_rect);
            self.paint_companion(&f, cursor);
            let now = self.core.now();
            self.layer_dirty |= f.draw_dirty;
            if self.layer_dirty && (self.last_layer_paint == 0 || now >= self.last_layer_paint + LAYER_MS) {
                self.layer_dirty = false;
                self.paint_drawings();
            }
            self.flush();
            if f.animating || self.layer_dirty || self.hover.is_some() {
                FAST_MS
            } else {
                IDLE_MS
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ConfirmPrompt, GlobalPoint};
    use std::sync::atomic::{AtomicU64, Ordering};

    #[derive(Clone)]
    struct FakeClock(Arc<AtomicU64>);
    impl Clock for FakeClock {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn core() -> (OverlayCore, Arc<AtomicU64>) {
        let t = Arc::new(AtomicU64::new(1_000));
        let c = OverlayCore::new(
            DrawShared::new(),
            OverlayPrefs::default(),
            Box::new(FakeClock(t.clone())),
        );
        (c, t)
    }

    fn no_windows(_: isize) -> Option<[i32; 4]> {
        None
    }

    fn prompt() -> HostEvent {
        HostEvent::Confirm(ConfirmPrompt {
            confirm_id: "c9".into(),
            cmd_id: Some("k1".into()),
            summary: "Click Send".into(),
            countdown_s: 10,
        })
    }

    #[test]
    fn prefs_come_from_settings_with_the_users_colours() {
        let mut s = AppSettings {
            cursor_speed: "fast".into(),
            countdown: 50,
            ..AppSettings::default()
        };
        s.extra.insert(TEXT_COLOR_KEY.into(), Value::from("#102030"));
        s.extra.insert(BACKGROUND_COLOR_KEY.into(), Value::from("black"));
        let p = OverlayPrefs::from_settings(&s);
        assert_eq!(p.speed_factor, 1.6);
        assert_eq!(p.countdown_s, 10);
        assert_eq!(p.text_color, Some(Rgba::hex(0x102030)));
        let pal = p.palette();
        assert_eq!(pal.surface, Rgba::hex(0));
        assert_eq!(pal.text, Rgba::hex(0x102030));
        assert_eq!(p.size_factor, 1.0);
    }

    #[test]
    fn the_overlay_size_scales_the_pill_and_companion() {
        let mut s = AppSettings::default();
        s.extra.insert(
            crate::pages::settings_panes::STYLE_KEY.into(),
            serde_json::json!({"size": "large"}),
        );
        assert_eq!(OverlayPrefs::from_settings(&s).size_factor, 1.25);
        assert_eq!(size_factor("small"), 0.85);
        assert_eq!(size_factor("normal"), 1.0);
        assert_eq!(size_factor("huge"), 1.0);
    }

    #[test]
    fn the_confirm_pill_answers_once_and_times_out_as_no() {
        let (mut c, t) = core();
        c.on_event(&prompt());
        assert_eq!(c.buddy.state, BuddyState::Waiting);
        let f = c.tick((0.0, 0.0), &no_windows);
        assert!(matches!(f.pill, PillView::Confirm { secs: 3, .. }), "{:?}", f.pill);
        c.press(PillButton::Now, false);
        assert!(c.take_commands().is_empty(), "too soon after the pill appeared");
        t.store(1_600, Ordering::SeqCst);
        c.press(PillButton::Now, true);
        assert!(c.take_commands().is_empty(), "injected");
        assert!(c.log.iter().any(|l| l.contains("ignored")));
        c.press(PillButton::Now, false);
        let cmds = c.take_commands();
        assert!(
            matches!(&cmds[..], [HostCommand::ConfirmReply { approved: true, source: ConfirmSource::Click, confirm_id }] if confirm_id == "c9")
        );
        assert!(c.confirm.is_none());
        // A second prompt times out.
        c.on_event(&prompt());
        t.store(1_600 + 3_000, Ordering::SeqCst);
        c.tick((0.0, 0.0), &no_windows);
        let cmds = c.take_commands();
        assert!(matches!(
            &cmds[..],
            [HostCommand::ConfirmReply {
                approved: false,
                source: ConfirmSource::Timeout,
                ..
            }]
        ));
    }

    #[test]
    fn a_key_only_declines_and_the_pill_shows_without_the_buddy() {
        let (mut c, t) = core();
        c.set_prefs(OverlayPrefs {
            show_buddy: false,
            ..OverlayPrefs::default()
        });
        c.on_event(&prompt());
        // The companion is hidden, but the pending confirmation still has
        // its pill (with Now and Cancel), as the Mac always shows it.
        let f = c.tick((0.0, 0.0), &no_windows);
        assert!(matches!(f.pill, PillView::Confirm { .. }), "{:?}", f.pill);
        t.store(5_000, Ordering::SeqCst);
        c.decline_key(false);
        let cmds = c.take_commands();
        assert!(
            matches!(
                &cmds[..],
                [HostCommand::ConfirmReply {
                    approved: false,
                    source: ConfirmSource::Key,
                    ..
                }]
            ),
            "{cmds:?}"
        );
    }

    fn fb(stage: Stage, text: &str, level: Option<f32>, heard: Option<&str>) -> Option<FeedbackView> {
        Some(FeedbackView {
            stage,
            text: text.into(),
            level,
            heard: heard.map(String::from),
        })
    }

    #[test]
    fn the_request_line_shows_over_the_label_with_the_meter_and_the_heard_words() {
        let (mut c, t) = core();
        // The companion is hidden: the pill still shows (paint_companion
        // shows whenever there is a pill).
        c.set_prefs(OverlayPrefs {
            show_buddy: false,
            ..OverlayPrefs::default()
        });
        assert_eq!(c.tick((0.0, 0.0), &no_windows).pill, PillView::None);
        c.set_feedback(fb(Stage::Listening, "Listening… release to send", Some(0.4), None));
        let f = c.tick((0.0, 0.0), &no_windows);
        assert_eq!(
            f.pill,
            PillView::Label {
                text: "Listening… release to send".into(),
                stop: false,
                state: BuddyState::Listening,
                level: Some(0.4),
            }
        );
        assert_eq!(f.buddy.state, BuddyState::Listening);
        // The brain's resting label does not hide it.
        c.on_event(&HostEvent::Label {
            label: "Listening".into(),
            detail: None,
        });
        assert!(matches!(
            c.tick((0.0, 0.0), &no_windows).pill,
            PillView::Label { level: Some(_), .. }
        ));
        // Heard words go in the bubble once; Thinking has Stop.
        c.set_feedback(fb(Stage::Thinking, "Thinking…", None, Some("open the start menu")));
        t.store(1_900, Ordering::SeqCst); // typed on
        let f = c.tick((0.0, 0.0), &no_windows);
        assert!(matches!(
            f.pill,
            PillView::Label {
                stop: true,
                state: BuddyState::Thinking,
                level: None,
                ..
            }
        ));
        assert_eq!(f.buddy.bubble.unwrap().text, "Heard: “open the start menu”");
        c.buddy.clear_bubble();
        c.set_feedback(fb(Stage::Acting, "Clicking Start", None, Some("open the start menu")));
        let f = c.tick((0.0, 0.0), &no_windows);
        assert!(f.buddy.bubble.is_none(), "not said twice");
        assert_eq!(f.buddy.state, BuddyState::Working);
        // A confirmation wins over the request line.
        t.store(2_500, Ordering::SeqCst);
        c.on_event(&prompt());
        assert!(matches!(c.tick((0.0, 0.0), &no_windows).pill, PillView::Confirm { .. }));
        c.confirm = None;
        c.set_feedback(fb(Stage::Failed, "No speech heard", None, None));
        let f = c.tick((0.0, 0.0), &no_windows);
        assert!(matches!(
            f.pill,
            PillView::Label {
                state: BuddyState::Error,
                stop: false,
                ..
            }
        ));
        // Nothing to say: the companion's own label again.
        c.set_feedback(None);
        assert!(matches!(
            c.tick((0.0, 0.0), &no_windows).pill,
            PillView::Label { ref text, .. } if text == "Waiting for you"
        ));
        // A new press may hear the same words again.
        c.set_feedback(fb(Stage::Listening, "Listening… release to send", Some(0.0), None));
        c.set_feedback(fb(Stage::Thinking, "Thinking…", None, Some("open the start menu")));
        t.store(3_500, Ordering::SeqCst);
        assert!(c.tick((0.0, 0.0), &no_windows).buddy.bubble.is_some());
    }

    #[test]
    fn notices_are_said_in_the_bubble_once_and_not_twice_beside_the_pill() {
        let (mut c, t) = core();
        c.on_event(&HostEvent::Notice("Microphone unavailable: no device".into()));
        t.store(2_000, Ordering::SeqCst);
        let f = c.tick((0.0, 0.0), &no_windows);
        assert_eq!(f.buddy.bubble.unwrap().text, "Microphone unavailable: no device");
        // The same words on the pill: shown there only.
        c.set_feedback(fb(Stage::Failed, "Microphone unavailable: no device", None, None));
        let f = c.tick((0.0, 0.0), &no_windows);
        assert!(f.buddy.bubble.is_none());
        assert!(matches!(f.pill, PillView::Label { .. }));
    }

    #[test]
    fn stop_on_the_pill_stops_and_denies() {
        let (mut c, _t) = core();
        c.on_event(&HostEvent::Label {
            label: "Working".into(),
            detail: Some("Typing".into()),
        });
        let f = c.tick((0.0, 0.0), &no_windows);
        assert!(matches!(f.pill, PillView::Label { stop: true, .. }));
        c.press(PillButton::Stop, true);
        assert!(
            matches!(c.take_commands()[..], [HostCommand::Stop]),
            "a stop is never refused"
        );
        c.on_event(&prompt());
        c.press(PillButton::Stop, false);
        let cmds = c.take_commands();
        assert!(matches!(cmds[0], HostCommand::Stop));
        assert!(matches!(
            cmds[1],
            HostCommand::ConfirmReply {
                approved: false,
                source: ConfirmSource::Stop,
                ..
            }
        ));
    }

    #[test]
    fn a_closed_confirmation_and_a_pause_remove_the_pill_without_a_reply() {
        let (mut c, _t) = core();
        c.on_event(&prompt());
        c.on_event(&HostEvent::ConfirmClosed {
            confirm_id: "c9".into(),
            approved: false,
            waited_ms: 3_000,
        });
        assert!(c.confirm.is_none());
        c.on_event(&prompt());
        c.on_event(&HostEvent::Label {
            label: "Paused".into(),
            detail: None,
        });
        assert!(c.confirm.is_none());
        assert!(c.take_commands().is_empty());
    }

    #[test]
    fn safety_previews_fly_and_blocks_show_why() {
        let (mut c, _t) = core();
        c.tick((0.0, 0.0), &no_windows);
        c.on_event(&HostEvent::SafetyStarted {
            cmd_id: "k1".into(),
            target: Some(GlobalPoint { x: 500.0, y: 300.0 }),
        });
        assert!(c.buddy.previewing());
        c.on_event(&HostEvent::SafetyFinished {
            cmd_id: "k1".into(),
            outcome: Some("block".into()),
            reason: Some("payment page".into()),
            withdrawn: false,
        });
        assert!(!c.buddy.previewing());
        assert_eq!(c.buddy.state, BuddyState::Error);
        assert!(c.buddy.label_text.contains("payment page"));
        c.on_event(&HostEvent::TookOver);
        assert_eq!(c.buddy.label_text, "Paused, you took over");
    }

    #[test]
    fn drawings_report_clears_dismissals_moves_and_pauses() {
        let (mut c, t) = core();
        let (tx, rx) = std::sync::mpsc::channel();
        let mut gate = c.draw_gate(Box::new(crate::contracts::ChannelSink(std::sync::Mutex::new(tx))));
        use freefall_client_core::session::Overlay as _;
        let m = freefall_client_core::plan::Mapping {
            region: [0.0, 0.0, 1000.0, 1000.0],
            frame: [1000, 1000],
        };
        gate.line(
            "box",
            "box 100 100 200 100 @save",
            &m,
            None,
            crate::contracts::Mode::Guide,
        )
        .unwrap();
        for e in rx.try_iter() {
            c.on_event(&e); // applying the gate's line again changes nothing
        }
        assert_eq!(c.drawings().len(), 1);
        assert!(c.user_click((100.0, 150.0)));
        assert!(
            matches!(&c.take_commands()[..], [HostCommand::DrawEvent { kind, ids, by_user: true }] if kind == "dismissed" && ids == &["save"])
        );
        assert!(!c.user_click((100.0, 150.0)));
        gate.line("box", "box 100 100 200 100 @a", &m, None, crate::contracts::Mode::Guide)
            .unwrap();
        c.user_clear();
        assert!(
            matches!(&c.take_commands()[..], [HostCommand::DrawEvent { kind, ids, .. }] if kind == "cleared" && ids == &["a"])
        );
        c.set_drawing_paused(true);
        assert!(
            gate.line("box", "box 1 1 2 2", &m, None, crate::contracts::Mode::Guide)
                .unwrap_err()
                .starts_with("draw_paused")
        );
        c.set_drawing_paused(false);
        let kinds: Vec<_> = c
            .take_commands()
            .into_iter()
            .filter_map(|x| match x {
                HostCommand::DrawEvent { kind, .. } => Some(kind),
                _ => None,
            })
            .collect();
        assert_eq!(kinds, vec!["paused", "resumed"]);
        // A drawing on a window follows it; a closed window takes it.
        let host_add = DrawOp::Add {
            id: Some("w".into()),
            verb: "box".into(),
            args: serde_json::json!({"shape": "box", "rect": [0.0, 0.0, 10.0, 10.0], "key": "host1"}),
            rect: [0.0, 0.0, 10.0, 10.0],
            keep: false,
            anchor: Some(crate::contracts::Anchor {
                hwnd: 9,
                element_runtime_id: None,
            }),
        };
        c.on_event(&HostEvent::Draw(host_add.clone()));
        assert!(c.drawings().is_empty(), "only the gate writes its lines");
        c.shared().store().apply(host_add, 1_000).unwrap();
        let rect = std::cell::Cell::new(Some([0, 0, 50, 50]));
        let of = |_h: isize| rect.get();
        c.tick((0.0, 0.0), &of);
        rect.set(Some([5, 0, 50, 50]));
        t.store(2_000, Ordering::SeqCst);
        c.tick((0.0, 0.0), &of);
        assert!(c.take_commands().is_empty(), "not while it is still moving");
        t.store(2_200, Ordering::SeqCst);
        rect.set(Some([9, 0, 50, 50]));
        c.tick((0.0, 0.0), &of);
        t.store(2_600, Ordering::SeqCst);
        c.tick((0.0, 0.0), &of);
        assert!(c.take_commands().is_empty(), "settling");
        t.store(2_700, Ordering::SeqCst);
        c.tick((0.0, 0.0), &of);
        assert!(
            matches!(&c.take_commands()[..], [HostCommand::DrawEvent { kind, ids, by_user: false }] if kind == "moved" && ids == &["w"]),
            "one event once it stood still"
        );
        assert_eq!(c.drawings()[0].placed.rect[0], 9.0, "it followed the window");
        rect.set(None);
        t.store(3_000, Ordering::SeqCst);
        c.tick((0.0, 0.0), &of);
        assert!(
            matches!(&c.take_commands()[..], [HostCommand::DrawEvent { kind, by_user: false, .. }] if kind == "dismissed")
        );
        assert!(c.drawings().is_empty());
    }

    #[test]
    fn points_fly_and_ink_from_the_host_is_drawn() {
        let (mut c, _t) = core();
        c.tick((0.0, 0.0), &no_windows);
        c.on_event(&HostEvent::Draw(DrawOp::Point {
            at: GlobalPoint { x: 400.0, y: 400.0 },
            label: Some("Here".into()),
            hold_ms: 1_000,
        }));
        assert!(c.buddy.flying());
        c.on_event(&HostEvent::Draw(DrawOp::Ink {
            shape: "circle".into(),
            rect: [0.0, 0.0, 20.0, 20.0],
            color: "red".into(),
            ttl_ms: 3_000,
            text: None,
        }));
        assert_eq!(c.drawings().len(), 1);
        let f = c.tick((0.0, 0.0), &no_windows);
        assert!(f.draw_dirty && f.animating);
        c.on_event(&HostEvent::Stopped { by_user: true });
        assert_eq!(c.buddy.state, BuddyState::Idle);
        c.on_event(&HostEvent::Status(crate::contracts::ConnStatus::Unreachable(
            "x".into(),
        )));
        assert_eq!(c.drawings().len(), 1, "kept for the reconnect");
        c.on_event(&HostEvent::Status(crate::contracts::ConnStatus::Off));
        assert!(c.drawings().is_empty(), "the session's drawings end with it");
        let mut sink_core = c;
        OverlaySink::set_visible_to_capture(&mut sink_core, true, false);
        assert!(sink_core.prefs().see_freefall && !sink_core.prefs().drawings_visible);
    }
}
