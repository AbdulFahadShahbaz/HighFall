//! The app model (F06): everything the tray icon, its tooltip and the
//! command box show, as one reducer over [`HostEvent`]s. The UI thread owns
//! it; `apply` returns the side effects (speak, show the confirm pill, a
//! notice, flush speech, record a confirmation wait) for the integrator to
//! route to the overlay (P5), voice (P6) and the task book (P2). Pure.
//!
//! Mirrors `AppState.wire` and `MenuBarActivity` in
//! `app/Sources/FreefallApp/AppState.swift`.

use crate::contracts::{
    Chord, ConfirmPrompt, ConnStatus, HostEvent, LiveActivity, LiveState, Mode, SessionInfo, TaskUpdate,
};
use freefall_client_core::protocol::brain::Speaker;

use super::feedback::Feedback;
use super::modes::{self, ModeCard};
use super::notices::{self, Notice};
use super::shortcuts;

/// How many finished tasks the command box lists.
pub const RECENT: usize = 3;
/// The tray tooltip's limit (NOTIFYICONDATAW.szTip, without the NUL).
pub const TIP_MAX: usize = 127;
/// An identical notice within this many ms is shown once.
pub const NOTICE_DEDUP_MS: u64 = 2000;

/// The brain's activity labels (`BuddyState` on the Mac).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activity {
    Idle,
    Listening,
    Thinking,
    Working,
    Waiting,
    Paused,
}

impl Activity {
    pub fn from_label(label: &str) -> Self {
        match label {
            "Listening" => Activity::Listening,
            "Thinking" => Activity::Thinking,
            "Working" => Activity::Working,
            "Waiting for you" => Activity::Waiting,
            "Paused" => Activity::Paused,
            _ => Activity::Idle,
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Activity::Idle => "",
            Activity::Listening => "Listening",
            Activity::Thinking => "Thinking",
            Activity::Working => "Working",
            Activity::Waiting => "Waiting for you",
            Activity::Paused => "Paused",
        }
    }

    /// A task is running (the tray shows the busy dot).
    pub fn is_task(self) -> bool {
        matches!(self, Activity::Thinking | Activity::Working | Activity::Waiting)
    }
}

/// The tray icon's variant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayState {
    Idle,
    Busy,
    Listening,
}

/// Side effects of one host event.
#[derive(Clone, Debug)]
pub enum Effect {
    /// Speak this answer (voice decides whether speech is on).
    Speak(String),
    /// Show the confirm pill (overlay) or its toast fallback.
    ShowConfirm(ConfirmPrompt),
    /// A short notice: the overlay label when the companion shows, else a
    /// toast or balloon.
    Notice(String),
    /// Stop speaking and playing now (stop, take over, barge-in).
    Flush,
    /// How long the user took to answer a confirmation (History).
    RecordWait { cmd_id: String, ms: u64 },
}

/// One step of the Now card.
#[derive(Clone, Debug, PartialEq)]
pub struct NowStep {
    pub cmd_id: String,
    pub text: String,
    pub status: StepStatus,
    /// The six clocks summed, in ms (0 until clock.report).
    pub total_ms: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepStatus {
    Active,
    Waiting,
    Done,
    Failed,
}

/// The running task.
#[derive(Clone, Debug, PartialEq)]
pub struct NowCard {
    pub task_id: String,
    pub title: String,
    pub started_ms: u64,
    pub steps: Vec<NowStep>,
}

/// The model offer card: the selected model cannot do real work.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelOffer {
    /// The provider to switch to; None opens Settings > Models.
    pub provider: Option<String>,
    /// The button.
    pub title: String,
    /// One plain sentence above it.
    pub note: String,
}

/// One line of Recent.
#[derive(Clone, Debug, PartialEq)]
pub struct RecentItem {
    pub task_id: String,
    pub title: String,
    pub landed: bool,
    pub started_ms: u64,
    pub duration_ms: u64,
}

/// What the session shares.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Share {
    Screen,
    /// Private mode; the app's display name, empty when none is picked.
    App(String),
}

/// A confirmation waiting for the user.
#[derive(Clone, Debug)]
pub struct PendingConfirm {
    pub prompt: ConfirmPrompt,
    pub since_ms: u64,
    /// When it is denied by itself: min(countdown setting, countdown_s).
    pub deadline_ms: u64,
}

#[derive(Clone, Debug)]
pub struct AppModel {
    pub status: ConnStatus,
    pub label: Option<(String, Option<String>)>,
    pub activity: Activity,
    pub answer: Option<String>,
    /// The answer card says what went wrong ("What happened"): Copy a
    /// report instead of Insert.
    pub answer_is_problem: bool,
    /// A line under the answer card ("Inserted", "Insert did not run").
    pub answer_note: Option<String>,
    pub now: Option<NowCard>,
    pub offer: Option<ModelOffer>,
    /// Why the brain is not there (shown with Retry while not Ready).
    pub problem: Option<String>,
    /// The microphone is open for push to talk.
    pub listening: bool,
    pub live: bool,
    pub live_detail: Option<String>,
    /// The last Live transcript line ("You: ...", "Freefall: ...").
    pub live_line: Option<String>,
    pub busy: bool,
    pub session: Option<SessionInfo>,
    pub confirm: Option<PendingConfirm>,
    pub recent: Vec<RecentItem>,
    pub mode: Mode,
    pub drive_allowed: bool,
    pub share: Share,
    pub talk: Option<Chord>,
    /// The countdown setting (1-10 s).
    pub confirm_cap_s: u32,
    /// A shortcut problem under the talk hint.
    pub shortcut_note: Option<String>,
    /// Reconnect tries since the connection was lost (0: never lost).
    pub reconnect_attempt: u32,
    /// What the user sees about their request right now (the companion's
    /// pill and the box's header).
    pub feedback: Feedback,
    /// Why no session can open with these settings (not a brain problem):
    /// Background with no app picked ([`modes::blocked`]).
    pub blocked: Option<String>,
    /// The model cannot plan (the brain's `provider` error, e.g. the
    /// ChatGPT plan not signed in): kept until the next connection, so the
    /// box and the tray menu keep saying it after the notice has gone.
    pub model_problem: Option<String>,
    /// What the mode in force cannot do, with one-click fixes.
    pub mode_card: Option<ModeCard>,
    last_notice: Option<(String, u64)>,
}

impl Default for AppModel {
    fn default() -> Self {
        AppModel {
            status: ConnStatus::Off,
            label: None,
            activity: Activity::Idle,
            answer: None,
            answer_is_problem: false,
            answer_note: None,
            now: None,
            offer: None,
            problem: None,
            listening: false,
            live: false,
            live_detail: None,
            live_line: None,
            busy: false,
            session: None,
            confirm: None,
            recent: Vec::new(),
            mode: Mode::Background,
            drive_allowed: false,
            share: Share::Screen,
            talk: Some(shortcuts::DEFAULT_TALK),
            confirm_cap_s: 3,
            shortcut_note: None,
            reconnect_attempt: 0,
            feedback: Feedback::new(),
            blocked: None,
            model_problem: None,
            mode_card: None,
            last_notice: None,
        }
    }
}

fn clock_total(c: &crate::contracts::ClockReport) -> f64 {
    [c.obs, c.net, c.inf, c.disp, c.app, c.fb].iter().flatten().sum()
}

/// "A and B", "A, B and C".
pub fn list(names: &[String]) -> String {
    match names.len() {
        0 => String::new(),
        1 => names[0].clone(),
        n => format!("{} and {}", names[..n - 1].join(", "), names[n - 1]),
    }
}

/// Cut `s` to at most `max` UTF-16 units, ending in "…" when cut.
pub fn clip_utf16(s: &str, max: usize) -> String {
    if s.encode_utf16().count() <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut n = 0;
    for ch in s.chars() {
        let w = ch.len_utf16();
        if n + w > max.saturating_sub(1) {
            break;
        }
        out.push(ch);
        n += w;
    }
    out.push('…');
    out
}

impl AppModel {
    pub fn new() -> Self {
        Self::default()
    }

    /// The menu-bar activity (Mac `MenuBarActivity.displayLabel`): the
    /// brain says Listening between tasks even with the microphone closed,
    /// so Listening shows only while the microphone is open.
    pub fn display_activity(&self) -> Activity {
        let label = if self.status == ConnStatus::Ready {
            self.activity
        } else {
            Activity::Idle
        };
        let mic = self.listening || self.live;
        match label {
            Activity::Idle | Activity::Listening if mic => Activity::Listening,
            Activity::Idle | Activity::Listening => Activity::Idle,
            other => other,
        }
    }

    /// Something is happening that the user should see: the microphone is
    /// open or a task runs.
    pub fn is_active(&self) -> bool {
        self.listening || self.live || self.display_activity().is_task()
    }

    /// Busy for updates and for the talk shortcut's stop: a task, a
    /// confirmation or the microphone.
    pub fn is_busy(&self) -> bool {
        self.busy || self.now.is_some() || self.confirm.is_some() || self.listening
    }

    /// A task runs, so a press of the talk shortcut stops it (SKY-12).
    pub fn task_running(&self) -> bool {
        self.busy || self.now.is_some() || self.confirm.is_some()
    }

    pub fn tray_state(&self) -> TrayState {
        if self.listening || self.live {
            TrayState::Listening
        } else if self.display_activity().is_task() || self.now.is_some() {
            TrayState::Busy
        } else {
            TrayState::Idle
        }
    }

    /// "Screen → OpenAI" (Mac `Disclosure.menuBarTitle`).
    pub fn share_title(&self, recipients: &[String]) -> String {
        if let Share::App(a) = &self.share
            && a.is_empty()
        {
            return "Private: no app picked".into();
        }
        if recipients.is_empty() {
            return "Stays on this PC".into();
        }
        if !self.is_active() {
            return format!("Shared with {} when you ask", list(recipients));
        }
        let what = match &self.share {
            Share::Screen => "Screen",
            Share::App(a) => a.as_str(),
        };
        format!("{what} → {}", recipients.join(", "))
    }

    /// The indicator sentence (command box, Settings): what is sent and to
    /// whom (Mac `Disclosure.indicator`).
    pub fn sending_text(&self, recipients: &[String]) -> String {
        let voice_local = self.session.as_ref().is_some_and(|s| s.voice_local);
        let stays = if voice_local {
            "; your voice stays on this PC"
        } else {
            ""
        };
        let who = list(recipients);
        let active = self.is_active();
        match &self.share {
            Share::Screen => {
                if recipients.is_empty() {
                    "Your screen, voice and app text stay on this PC".into()
                } else if voice_local {
                    if active {
                        format!("Sending your screen and app text to {who}{stays}")
                    } else {
                        format!("Shared with {who} when you ask: your screen and app text{stays}")
                    }
                } else if active {
                    format!("Sending your screen, voice and app text to {who}")
                } else {
                    format!("Shared with {who} when you ask: your screen, voice and app text")
                }
            }
            Share::App(a) if a.is_empty() => "Private mode: pick an app to share in Settings".into(),
            Share::App(a) => {
                if recipients.is_empty() {
                    format!("Private: only {a}, and it stays on this PC")
                } else if active {
                    format!("Private: sending only {a} to {who}{stays}")
                } else {
                    format!("Private: {a} only, shared with {who} when you ask{stays}")
                }
            }
        }
    }

    /// The tray tooltip, at most [`TIP_MAX`] UTF-16 units.
    pub fn tooltip(&self, recipients: &[String]) -> String {
        let talk = self.talk.as_ref().map(shortcuts::display);
        let word = match self.display_activity() {
            Activity::Idle => String::new(),
            a => format!(", {}", a.word()),
        };
        let text = if self.status == ConnStatus::Ready {
            let hint = talk.map(|t| format!("\nHold {t} to talk.")).unwrap_or_default();
            format!("Freefall{word}: {}{hint}", self.share_title(recipients))
        } else {
            let state = match &self.status {
                ConnStatus::Connecting => "Connecting",
                ConnStatus::Unreachable(_) => "Not reachable",
                _ => "Not sending anything",
            };
            match talk {
                Some(t) => format!("Freefall: hold {t} to talk. {state}."),
                None => format!("Freefall. {state}."),
            }
        };
        clip_utf16(&text, TIP_MAX)
    }

    /// The header's status word.
    pub fn status_text(&self) -> String {
        match &self.status {
            ConnStatus::Off => "Not connected".into(),
            ConnStatus::Connecting => "Connecting".into(),
            ConnStatus::Unreachable(_) => "Not reachable".into(),
            ConnStatus::Ready => match self.display_activity() {
                Activity::Idle => "Ready".into(),
                a => a.word().into(),
            },
        }
    }

    /// Seconds left on the pending confirmation.
    pub fn confirm_remaining_s(&self, now_ms: u64) -> Option<u32> {
        self.confirm
            .as_ref()
            .map(|c| (c.deadline_ms.saturating_sub(now_ms)).div_ceil(1000) as u32)
    }

    fn notice(&mut self, n: &str, now_ms: u64, out: &mut Vec<Effect>) {
        if let Some((last, at)) = &self.last_notice
            && last == n
            && now_ms.saturating_sub(*at) < NOTICE_DEDUP_MS
        {
            return;
        }
        self.last_notice = Some((n.to_string(), now_ms));
        out.push(Effect::Notice(n.to_string()));
    }

    fn show_problem(&mut self, text: &str) {
        let t = text.trim();
        if t.is_empty() {
            return;
        }
        self.answer = Some(t.to_string());
        self.answer_is_problem = true;
        self.answer_note = None;
    }

    fn show_notice(&mut self, n: &Notice, now_ms: u64, out: &mut Vec<Effect>) {
        self.notice(&n.short, now_ms, out);
        if n.has_more() {
            self.show_problem(&n.full);
        }
    }

    fn end_task(&mut self, landed: bool, now_ms: u64) {
        if let Some(t) = self.now.take() {
            self.push_recent(RecentItem {
                task_id: t.task_id,
                title: t.title,
                landed,
                started_ms: t.started_ms,
                duration_ms: now_ms.saturating_sub(t.started_ms),
            });
        }
    }

    fn push_recent(&mut self, r: RecentItem) {
        self.recent
            .retain(|x| x.task_id != r.task_id || x.started_ms != r.started_ms);
        self.recent.insert(0, r);
        self.recent.truncate(RECENT);
    }

    fn step_mut(&mut self, cmd_id: &str) -> Option<&mut NowStep> {
        self.now.as_mut()?.steps.iter_mut().find(|s| s.cmd_id == cmd_id)
    }

    fn ensure_step(&mut self, cmd_id: &str, text: Option<&str>, status: StepStatus) {
        let Some(now) = self.now.as_mut() else {
            return;
        };
        let n = now.steps.len() + 1;
        match now.steps.iter_mut().find(|s| s.cmd_id == cmd_id) {
            Some(s) => {
                s.status = status;
                if let Some(t) = text {
                    s.text = t.to_string();
                }
            }
            None => now.steps.push(NowStep {
                cmd_id: cmd_id.to_string(),
                text: text.map_or_else(|| format!("Step {n}"), str::to_string),
                status,
                total_ms: 0.0,
            }),
        }
    }

    fn on_task(&mut self, u: &TaskUpdate, now_ms: u64) {
        match u.state.as_str() {
            "active" => match &mut self.now {
                Some(t) if t.task_id == u.task_id => t.title = u.title.clone(),
                _ => {
                    // A new request: the card about the last one goes (a
                    // card about picking an app stays until one is picked).
                    if self
                        .mode_card
                        .as_ref()
                        .is_some_and(|c| c.primary.1 != modes::ModeFix::PickApp)
                    {
                        self.mode_card = None;
                    }
                    self.end_task(false, now_ms);
                    self.now = Some(NowCard {
                        task_id: u.task_id.clone(),
                        title: u.title.clone(),
                        started_ms: now_ms,
                        steps: Vec::new(),
                    });
                }
            },
            "done" | "stopped" => {
                let landed = u.state == "done";
                if self.mode_card.is_none() {
                    self.mode_card = modes::after_task(self.mode);
                }
                if self.now.as_ref().is_some_and(|t| t.task_id == u.task_id) {
                    self.end_task(landed, now_ms);
                } else if !self.recent.iter().any(|r| r.task_id == u.task_id) {
                    self.push_recent(RecentItem {
                        task_id: u.task_id.clone(),
                        title: u.title.clone(),
                        landed,
                        started_ms: now_ms,
                        duration_ms: 0,
                    });
                }
            }
            _ => {} // queued: shown when it becomes active
        }
    }

    fn on_live(&mut self, s: &LiveState, now_ms: u64, out: &mut Vec<Effect>) {
        self.live = s.on;
        self.live_detail = s.error.clone().or_else(|| {
            s.provider.as_ref().map(|p| {
                let short = p.rsplit(':').next().unwrap_or(p);
                format!("{short} · {} fps", s.fps.unwrap_or(1.0).round() as i64)
            })
        });
        if let Some(e) = &s.error {
            let n = Notice::new(e, e);
            self.show_notice(&n, now_ms, out);
        }
        if !s.on {
            self.live_line = None;
        }
    }

    fn on_activity(&mut self, a: &LiveActivity, out: &mut Vec<Effect>) {
        // Barge-in: the user started talking over the agent.
        if a.who == Speaker::User && (a.active || a.interrupted == Some(true)) {
            out.push(Effect::Flush);
        }
    }

    /// Apply one host event; returns what the UI must do besides redrawing.
    pub fn apply(&mut self, e: &HostEvent, now_ms: u64) -> Vec<Effect> {
        let mut out = Vec::new();
        self.feedback.on_host_event(e, self.mode == Mode::DryRun, now_ms);
        match e {
            HostEvent::Status(s) => {
                let was_ready = self.status == ConnStatus::Ready;
                self.status = s.clone();
                match s {
                    ConnStatus::Ready => {
                        self.problem = None;
                        if self.reconnect_attempt > 0 {
                            self.reconnect_attempt = 0;
                            self.show_notice(&notices::reconnected(), now_ms, &mut out);
                        }
                    }
                    ConnStatus::Unreachable(why) => {
                        self.problem = Some(why.clone());
                        self.busy = false;
                        self.activity = Activity::Idle;
                        self.confirm = None;
                        self.live = false;
                        if self.now.is_some() {
                            self.end_task(false, now_ms);
                        }
                        if was_ready || self.reconnect_attempt > 0 {
                            self.reconnect_attempt += 1;
                            let n = notices::reconnecting(why, self.reconnect_attempt);
                            self.show_notice(&n, now_ms, &mut out);
                        }
                    }
                    ConnStatus::Connecting => self.model_problem = None,
                    ConnStatus::Off => {
                        self.busy = false;
                        self.activity = Activity::Idle;
                        self.confirm = None;
                        self.live = false;
                        self.reconnect_attempt = 0;
                        self.problem = None;
                    }
                }
            }
            HostEvent::Created(info) => {
                self.session = Some(info.clone());
                let back = self.reconnect_attempt > 0;
                self.status = ConnStatus::Ready;
                self.problem = None;
                if back {
                    self.reconnect_attempt = 0;
                    self.show_notice(&notices::reconnected(), now_ms, &mut out);
                }
            }
            HostEvent::Label { label, detail } => {
                self.label = Some((label.clone(), detail.clone()));
                self.activity = Activity::from_label(label);
                self.busy = self.activity.is_task();
                if matches!(self.activity, Activity::Paused | Activity::Listening | Activity::Idle) {
                    // Core denies a pending confirmation on Paused/Listening.
                    self.confirm = None;
                }
                if self.activity == Activity::Paused {
                    self.end_task(false, now_ms);
                }
            }
            HostEvent::Say(t) => {
                let t = t.trim();
                if !t.is_empty() {
                    self.answer = Some(t.to_string());
                    self.answer_is_problem = false;
                    self.answer_note = None;
                    out.push(Effect::Speak(t.to_string()));
                }
            }
            HostEvent::Task(u) => self.on_task(u, now_ms),
            HostEvent::Clock(c) => {
                let total = clock_total(c);
                if let Some(s) = self.step_mut(&c.cmd_id) {
                    s.total_ms = total;
                }
            }
            HostEvent::Confirm(p) => {
                let cap = self.confirm_cap_s.clamp(1, 10);
                let wait = if p.countdown_s == 0 {
                    cap
                } else {
                    cap.min(p.countdown_s)
                };
                self.confirm = Some(PendingConfirm {
                    prompt: p.clone(),
                    since_ms: now_ms,
                    deadline_ms: now_ms + wait as u64 * 1000,
                });
                if let Some(cmd) = &p.cmd_id {
                    self.ensure_step(cmd, Some(&p.summary), StepStatus::Waiting);
                }
                out.push(Effect::ShowConfirm(p.clone()));
            }
            HostEvent::ConfirmClosed {
                confirm_id,
                approved,
                waited_ms,
            } => {
                let pending = self.confirm.take_if(|c| c.prompt.confirm_id == *confirm_id);
                if let Some(cmd) = pending.and_then(|c| c.prompt.cmd_id) {
                    let status = if *approved {
                        StepStatus::Active
                    } else {
                        StepStatus::Failed
                    };
                    self.ensure_step(&cmd, None, status);
                    out.push(Effect::RecordWait {
                        cmd_id: cmd,
                        ms: *waited_ms,
                    });
                }
            }
            HostEvent::SafetyStarted { cmd_id, .. } => self.ensure_step(cmd_id, None, StepStatus::Active),
            HostEvent::SafetyFinished {
                cmd_id,
                outcome,
                reason,
                withdrawn,
            } => {
                let blocked = outcome.as_deref() == Some("block") || *withdrawn;
                let status = if blocked { StepStatus::Failed } else { StepStatus::Done };
                let text = if outcome.as_deref() == Some("block") {
                    reason.as_deref().map(|r| format!("Blocked: {r}"))
                } else {
                    None
                };
                self.ensure_step(cmd_id, text.as_deref(), status);
            }
            HostEvent::Draw(_) | HostEvent::VoicePcm(_) => {}
            HostEvent::Live(s) => self.on_live(s, now_ms, &mut out),
            HostEvent::Transcript(t) => {
                let who = match t.role {
                    Speaker::User => "You",
                    Speaker::Agent => "Freefall",
                };
                self.live_line = Some(format!("{who}: {}", t.text.trim()));
            }
            HostEvent::Activity(a) => self.on_activity(a, &mut out),
            HostEvent::Error {
                code,
                message,
                speech_fallback,
            } => {
                if notices::ends_insert(code) {
                    self.answer_note = Some("Insert did not run".into());
                }
                if notices::opens_offer(code) && self.offer.is_none() {
                    self.offer = Some(ModelOffer {
                        provider: None,
                        title: "Pick a real model".into(),
                        note: message.trim().to_string(),
                    });
                }
                if code == "provider" && !message.trim().is_empty() {
                    self.model_problem = Some(message.trim().to_string());
                }
                if !speech_fallback {
                    let n = notices::error(code, message);
                    self.show_notice(&n, now_ms, &mut out);
                    if self.mode_card.is_none() && notices::mode_may_be_why(code) {
                        self.mode_card = modes::after_background_error(self.mode);
                    }
                }
            }
            HostEvent::Stopped { by_user } => {
                self.busy = false;
                self.confirm = None;
                self.end_task(false, now_ms);
                out.push(Effect::Flush);
                if *by_user {
                    self.notice(&notices::stopped().short, now_ms, &mut out);
                }
            }
            HostEvent::TookOver => {
                self.busy = false;
                self.confirm = None;
                out.push(Effect::Flush);
                self.notice(&notices::took_over().short, now_ms, &mut out);
            }
            HostEvent::Notice(s) => self.notice(s, now_ms, &mut out),
            // The look is the overlay's and the settings' business.
            HostEvent::Style(_) => {}
        }
        out
    }

    // --- UI-side changes -------------------------------------------------

    /// The microphone opened or closed (push to talk).
    pub fn set_listening(&mut self, on: bool) {
        self.listening = on;
    }

    pub fn dismiss_answer(&mut self) {
        self.answer = None;
        self.answer_is_problem = false;
        self.answer_note = None;
    }

    /// The user pressed Stop: the Now card goes at once (the host's
    /// Stopped follows).
    pub fn user_stopped(&mut self, now_ms: u64) {
        self.busy = false;
        self.confirm = None;
        self.end_task(false, now_ms);
    }

    /// Recent from the task book (P2), newest first.
    pub fn set_recent(&mut self, mut items: Vec<RecentItem>) {
        items.truncate(RECENT);
        self.recent = items;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ClockReport, LiveTranscript};

    fn label(l: &str) -> HostEvent {
        HostEvent::Label {
            label: l.into(),
            detail: None,
        }
    }

    fn task(id: &str, state: &str, title: &str) -> HostEvent {
        HostEvent::Task(TaskUpdate {
            task_id: id.into(),
            state: state.into(),
            title: title.into(),
            notes: vec![],
            origin: Some("user".into()),
        })
    }

    fn ready() -> AppModel {
        let mut m = AppModel::new();
        m.apply(&HostEvent::Created(SessionInfo::default()), 0);
        m
    }

    fn notices_of(fx: &[Effect]) -> Vec<String> {
        fx.iter()
            .filter_map(|e| match e {
                Effect::Notice(n) => Some(n.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_label_makes_it_busy() {
        let mut m = ready();
        assert_eq!(m.tray_state(), TrayState::Idle);
        assert!(!m.is_busy());
        m.apply(&label("Thinking"), 1);
        assert!(m.busy && m.is_busy());
        assert_eq!(m.tray_state(), TrayState::Busy);
        assert_eq!(m.status_text(), "Thinking");
        m.apply(&label("Waiting for you"), 2);
        assert_eq!(m.status_text(), "Waiting for you");
        m.apply(&label("Listening"), 3);
        assert!(!m.busy);
        // The brain's resting Listening shows only with the microphone open.
        assert_eq!(m.display_activity(), Activity::Idle);
        assert_eq!(m.status_text(), "Ready");
        m.set_listening(true);
        assert_eq!(m.display_activity(), Activity::Listening);
        assert_eq!(m.tray_state(), TrayState::Listening);
        assert!(m.is_busy());
    }

    #[test]
    fn say_fills_the_answer_and_speaks() {
        let mut m = ready();
        let fx = m.apply(&HostEvent::Say("  The button saves the file. ".into()), 1);
        assert_eq!(m.answer.as_deref(), Some("The button saves the file."));
        assert!(!m.answer_is_problem);
        assert!(matches!(&fx[..], [Effect::Speak(s)] if s == "The button saves the file."));
        assert!(m.apply(&HostEvent::Say("  ".into()), 2).is_empty());
        m.dismiss_answer();
        assert_eq!(m.answer, None);
    }

    #[test]
    fn a_task_makes_the_now_card_and_then_recent() {
        let mut m = ready();
        m.apply(&task("1", "queued", "later"), 0);
        assert!(m.now.is_none());
        m.apply(&task("1", "active", "Search for Jev"), 1000);
        let now = m.now.clone().unwrap();
        assert_eq!(
            (now.task_id.as_str(), now.title.as_str(), now.started_ms),
            ("1", "Search for Jev", 1000)
        );
        assert!(m.task_running());
        m.apply(
            &HostEvent::SafetyStarted {
                cmd_id: "0001".into(),
                target: None,
            },
            1100,
        );
        m.apply(
            &HostEvent::Clock(ClockReport {
                cmd_id: "0001".into(),
                obs: Some(12.5),
                net: Some(1.0),
                inf: Some(300.0),
                line: Some(20.0),
                disp: Some(3.0),
                app: None,
                fb: None,
            }),
            1200,
        );
        m.apply(
            &HostEvent::SafetyFinished {
                cmd_id: "0001".into(),
                outcome: Some("allow".into()),
                reason: None,
                withdrawn: false,
            },
            1300,
        );
        m.apply(
            &HostEvent::SafetyStarted {
                cmd_id: "0002".into(),
                target: None,
            },
            1400,
        );
        m.apply(
            &HostEvent::SafetyFinished {
                cmd_id: "0002".into(),
                outcome: Some("block".into()),
                reason: Some("payment page".into()),
                withdrawn: false,
            },
            1500,
        );
        let steps = &m.now.as_ref().unwrap().steps;
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].status, StepStatus::Done);
        assert_eq!(steps[0].text, "Step 1");
        assert!((steps[0].total_ms - 316.5).abs() < 1e-9);
        assert_eq!(steps[1].status, StepStatus::Failed);
        assert_eq!(steps[1].text, "Blocked: payment page");
        m.apply(&task("1", "done", "Search for Jev"), 4000);
        assert!(m.now.is_none());
        assert_eq!(m.recent.len(), 1);
        assert!(m.recent[0].landed);
        assert_eq!(m.recent[0].duration_ms, 3000);
        // Recent keeps three, newest first.
        for i in 2..=5 {
            let id = i.to_string();
            m.apply(&task(&id, "active", &format!("t{i}")), 5000);
            m.apply(&task(&id, "stopped", &format!("t{i}")), 6000);
        }
        assert_eq!(m.recent.len(), RECENT);
        assert_eq!(m.recent[0].title, "t5");
        assert!(!m.recent[0].landed);
    }

    #[test]
    fn paused_clears_the_now_card() {
        let mut m = ready();
        m.apply(&task("7", "active", "Fill the form"), 0);
        m.apply(&label("Working"), 1);
        m.apply(&label("Paused"), 2);
        assert!(m.now.is_none());
        assert!(!m.busy);
        assert_eq!(m.recent[0].title, "Fill the form");
    }

    #[test]
    fn a_model_that_cannot_plan_stays_said_until_the_next_connection() {
        let mut m = AppModel::new();
        m.apply(&HostEvent::Created(SessionInfo::default()), 0);
        let msg = "The ChatGPT plan is not ready: the Codex CLI is not signed in. Run `codex login`.";
        let fx = m.apply(
            &HostEvent::Error {
                code: "provider".into(),
                message: msg.into(),
                speech_fallback: false,
            },
            10,
        );
        assert!(matches!(&fx[..], [Effect::Notice(n)] if n == "The model is not ready"));
        assert_eq!(m.model_problem.as_deref(), Some(msg));
        assert_eq!(m.answer.as_deref(), Some(msg), "the card has the brain's words");
        m.apply(
            &HostEvent::Label {
                label: "Listening".into(),
                detail: None,
            },
            20,
        );
        assert!(m.model_problem.is_some(), "still said while the session is up");
        m.apply(&HostEvent::Status(ConnStatus::Connecting), 30);
        assert_eq!(m.model_problem, None, "a new connection asks the brain again");
    }

    #[test]
    fn a_task_in_a_mode_that_never_acts_offers_drive() {
        let task = |state: &str| {
            HostEvent::Task(TaskUpdate {
                task_id: "t".into(),
                state: state.into(),
                title: "open the start menu".into(),
                notes: vec![],
                origin: None,
            })
        };
        let mut m = AppModel::new();
        m.mode = Mode::DryRun;
        m.apply(&HostEvent::Created(SessionInfo::default()), 0);
        m.apply(&task("active"), 1);
        assert_eq!(m.mode_card, None);
        m.apply(&task("done"), 2);
        let c = m.mode_card.clone().unwrap();
        assert_eq!(c.primary.1, modes::ModeFix::Drive);
        assert!(c.note.contains("Nothing was clicked"));
        // The next request takes the card away.
        m.apply(
            &HostEvent::Task(TaskUpdate {
                task_id: "t2".into(),
                state: "active".into(),
                title: "again".into(),
                notes: vec![],
                origin: None,
            }),
            3,
        );
        assert_eq!(m.mode_card, None);
        // Drive: no card.
        let mut d = AppModel::new();
        d.mode = Mode::Drive;
        d.apply(&task("active"), 1);
        d.apply(&task("done"), 2);
        assert_eq!(d.mode_card, None);
        // Background: a refusal offers Drive.
        let mut b = AppModel::new();
        b.mode = Mode::Background;
        b.apply(
            &HostEvent::Error {
                code: "stuck".into(),
                message: String::new(),
                speech_fallback: false,
            },
            1,
        );
        assert_eq!(b.mode_card.unwrap().primary.1, modes::ModeFix::Drive);
    }

    #[test]
    fn an_error_opens_the_offer_card() {
        let mut m = ready();
        let fx = m.apply(
            &HostEvent::Error {
                code: "missing_key".into(),
                message: "No key saved for OpenAI. Add one in Settings > Models now.".into(),
                speech_fallback: false,
            },
            1,
        );
        let offer = m.offer.clone().unwrap();
        assert_eq!(offer.provider, None);
        assert!(offer.note.starts_with("No key saved"));
        assert_eq!(notices_of(&fx), vec!["The model needs a key".to_string()]);
        assert!(m.answer_is_problem);
        // A set offer (P2's real one) is kept.
        m.offer = Some(ModelOffer {
            provider: Some("OpenAI".into()),
            title: "Use OpenAI".into(),
            note: "saved".into(),
        });
        m.apply(
            &HostEvent::Error {
                code: "dry_run_only".into(),
                message: "x".into(),
                speech_fallback: false,
            },
            5000,
        );
        assert_eq!(m.offer.as_ref().unwrap().title, "Use OpenAI");
        // Insert failures mark the answer card; a speech fallback says nothing.
        let fx = m.apply(
            &HostEvent::Error {
                code: "insert".into(),
                message: "no field".into(),
                speech_fallback: false,
            },
            9000,
        );
        assert_eq!(m.answer_note.as_deref(), Some("Insert did not run"));
        assert_eq!(notices_of(&fx), vec!["no field".to_string()]);
        let fx = m.apply(
            &HostEvent::Error {
                code: "audio".into(),
                message: "No key for OpenAI speech.".into(),
                speech_fallback: true,
            },
            9100,
        );
        assert!(fx.is_empty());
    }

    #[test]
    fn a_confirmation_is_an_effect_and_its_wait_is_recorded() {
        let mut m = ready();
        m.confirm_cap_s = 5;
        m.apply(&task("1", "active", "Pay"), 0);
        let p = ConfirmPrompt {
            confirm_id: "c1".into(),
            cmd_id: Some("0003".into()),
            summary: "Press Pay".into(),
            countdown_s: 30,
        };
        let fx = m.apply(&HostEvent::Confirm(p), 1000);
        assert!(matches!(&fx[..], [Effect::ShowConfirm(c)] if c.confirm_id == "c1"));
        assert_eq!(m.confirm_remaining_s(1000), Some(5));
        assert_eq!(m.confirm_remaining_s(4500), Some(2));
        assert_eq!(m.confirm_remaining_s(9000), Some(0));
        let step = &m.now.as_ref().unwrap().steps[0];
        assert_eq!((step.text.as_str(), step.status), ("Press Pay", StepStatus::Waiting));
        // Another id does not close it.
        let fx = m.apply(
            &HostEvent::ConfirmClosed {
                confirm_id: "other".into(),
                approved: true,
                waited_ms: 1,
            },
            1500,
        );
        assert!(fx.is_empty() && m.confirm.is_some());
        let fx = m.apply(
            &HostEvent::ConfirmClosed {
                confirm_id: "c1".into(),
                approved: false,
                waited_ms: 2400,
            },
            3400,
        );
        assert!(matches!(&fx[..], [Effect::RecordWait { cmd_id, ms: 2400 }] if cmd_id == "0003"));
        assert!(m.confirm.is_none());
        assert_eq!(m.now.as_ref().unwrap().steps[0].status, StepStatus::Failed);
        // The brain's own countdown is shorter than the setting.
        m.apply(
            &HostEvent::Confirm(ConfirmPrompt {
                confirm_id: "c2".into(),
                cmd_id: None,
                summary: "x".into(),
                countdown_s: 2,
            }),
            0,
        );
        assert_eq!(m.confirm_remaining_s(0), Some(2));
        m.apply(&label("Listening"), 1);
        assert!(m.confirm.is_none());
    }

    #[test]
    fn stop_and_take_over_flush_speech() {
        let mut m = ready();
        m.apply(&task("1", "active", "x"), 0);
        m.apply(&label("Working"), 0);
        let fx = m.apply(&HostEvent::Stopped { by_user: true }, 10);
        assert!(matches!(fx[0], Effect::Flush));
        assert_eq!(notices_of(&fx), vec!["Stopped".to_string()]);
        assert!(m.now.is_none() && !m.busy);
        let fx = m.apply(&HostEvent::TookOver, 5000);
        assert!(matches!(fx[0], Effect::Flush));
        assert_eq!(notices_of(&fx), vec!["Paused, you took over".to_string()]);
        let fx = m.apply(&HostEvent::Stopped { by_user: false }, 9000);
        assert!(notices_of(&fx).is_empty());
    }

    #[test]
    fn reconnect_notices_and_dedup() {
        let mut m = ready();
        let fx = m.apply(
            &HostEvent::Status(ConnStatus::Unreachable("connection refused".into())),
            100,
        );
        assert_eq!(notices_of(&fx), vec!["Lost the brain. Reconnecting".to_string()]);
        assert_eq!(m.problem.as_deref(), Some("connection refused"));
        assert_eq!(m.status_text(), "Not reachable");
        // A second failed try notices again only after the dedup window.
        let fx = m.apply(
            &HostEvent::Status(ConnStatus::Unreachable("connection refused".into())),
            200,
        );
        assert!(notices_of(&fx).is_empty());
        assert_eq!(m.reconnect_attempt, 2);
        m.apply(&HostEvent::Status(ConnStatus::Connecting), 300);
        let fx = m.apply(&HostEvent::Created(SessionInfo::default()), 400);
        assert_eq!(notices_of(&fx), vec!["Back online".to_string()]);
        assert_eq!(m.status, ConnStatus::Ready);
        assert_eq!(m.problem, None);
        // A first connection that fails says nothing (the header shows it).
        let mut fresh = AppModel::new();
        let fx = fresh.apply(&HostEvent::Status(ConnStatus::Unreachable("refused".into())), 0);
        assert!(notices_of(&fx).is_empty());
        // Host notices are deduplicated too.
        let fx = m.apply(&HostEvent::Notice("hello".into()), 10_000);
        assert_eq!(notices_of(&fx).len(), 1);
        assert!(m.apply(&HostEvent::Notice("hello".into()), 10_500).is_empty());
        assert_eq!(m.apply(&HostEvent::Notice("hello".into()), 13_000).len(), 1);
    }

    #[test]
    fn live_state_transcripts_and_barge_in() {
        let mut m = ready();
        m.apply(
            &HostEvent::Live(LiveState {
                on: true,
                provider: Some("openai:gpt-realtime".into()),
                fps: Some(2.0),
                audio_rate: None,
                error: None,
            }),
            0,
        );
        assert!(m.live);
        assert_eq!(m.live_detail.as_deref(), Some("gpt-realtime · 2 fps"));
        assert_eq!(m.tray_state(), TrayState::Listening);
        m.apply(
            &HostEvent::Transcript(LiveTranscript {
                role: Speaker::User,
                text: "open mail ".into(),
                is_final: Some(true),
            }),
            1,
        );
        assert_eq!(m.live_line.as_deref(), Some("You: open mail"));
        let fx = m.apply(
            &HostEvent::Activity(LiveActivity {
                who: Speaker::User,
                active: true,
                interrupted: Some(true),
            }),
            2,
        );
        assert!(matches!(&fx[..], [Effect::Flush]));
        let fx = m.apply(
            &HostEvent::Activity(LiveActivity {
                who: Speaker::Agent,
                active: true,
                interrupted: None,
            }),
            3,
        );
        assert!(fx.is_empty());
        m.apply(
            &HostEvent::Live(LiveState {
                on: false,
                provider: None,
                fps: None,
                audio_rate: None,
                error: None,
            }),
            4,
        );
        assert!(!m.live && m.live_line.is_none());
    }

    #[test]
    fn tooltip_text() {
        let who = vec!["OpenAI".to_string()];
        let mut m = AppModel::new();
        assert_eq!(
            m.tooltip(&who),
            "Freefall: hold Ctrl+Space to talk. Not sending anything."
        );
        m.apply(&HostEvent::Status(ConnStatus::Connecting), 0);
        assert_eq!(m.tooltip(&who), "Freefall: hold Ctrl+Space to talk. Connecting.");
        m.apply(&HostEvent::Created(SessionInfo::default()), 0);
        assert_eq!(
            m.tooltip(&who),
            "Freefall: Shared with OpenAI when you ask\nHold Ctrl+Space to talk."
        );
        m.apply(&label("Working"), 0);
        let two = vec!["OpenAI".to_string(), "Anthropic".to_string()];
        assert_eq!(
            m.tooltip(&two),
            "Freefall, Working: Screen → OpenAI, Anthropic\nHold Ctrl+Space to talk."
        );
        m.share = Share::App("Notepad".into());
        assert!(m.tooltip(&who).contains("Notepad → OpenAI"));
        m.share = Share::App(String::new());
        assert!(m.tooltip(&who).contains("Private: no app picked"));
        m.share = Share::Screen;
        assert!(m.tooltip(&[]).contains("Stays on this PC"));
        m.talk = None;
        assert!(!m.tooltip(&who).contains("Hold"));
        let many: Vec<String> = (0..40).map(|i| format!("Company number {i}")).collect();
        let tip = m.tooltip(&many);
        assert!(tip.encode_utf16().count() <= TIP_MAX);
        assert!(tip.ends_with('…'));
    }

    #[test]
    fn sending_text_names_what_leaves() {
        let who = vec!["OpenAI".to_string(), "Deepgram".to_string(), "Anthropic".to_string()];
        let mut m = ready();
        assert_eq!(
            m.sending_text(&who),
            "Shared with OpenAI, Deepgram and Anthropic when you ask: your screen, voice and app text"
        );
        m.apply(&label("Working"), 0);
        assert_eq!(
            m.sending_text(&who[..1]),
            "Sending your screen, voice and app text to OpenAI"
        );
        m.session = Some(SessionInfo {
            voice_local: true,
            ..Default::default()
        });
        assert_eq!(
            m.sending_text(&who[..1]),
            "Sending your screen and app text to OpenAI; your voice stays on this PC"
        );
        m.share = Share::App("Excel".into());
        assert_eq!(
            m.sending_text(&who[..1]),
            "Private: sending only Excel to OpenAI; your voice stays on this PC"
        );
        assert_eq!(m.sending_text(&[]), "Private: only Excel, and it stays on this PC");
        m.share = Share::Screen;
        assert_eq!(m.sending_text(&[]), "Your screen, voice and app text stay on this PC");
    }

    #[test]
    fn clip_and_list() {
        assert_eq!(clip_utf16("abc", 3), "abc");
        assert_eq!(clip_utf16("abcd", 3), "ab…");
        assert_eq!(clip_utf16("😀😀😀", 4), "😀…");
        assert_eq!(list(&[]), "");
        assert_eq!(list(&["A".into(), "B".into()]), "A and B");
    }
}
