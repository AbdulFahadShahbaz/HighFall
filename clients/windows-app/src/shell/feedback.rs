//! What the user sees about their request, from the moment they press the
//! talk keys (or Send) until it is done or failed: one plain line, the
//! microphone's level while it listens, and what was heard. Pure: the
//! overlay's companion pill and the command box's header both show it.
//!
//! It answers right away, before the brain says anything: a press shows
//! "Listening… release to send" (or why it cannot listen: no brain yet),
//! the level shows that the microphone hears something, a release shows
//! "Got it — transcribing…", then what was heard, "Thinking…", the brain's
//! step words while it acts, and "Done" or a plain error. A quiet
//! microphone says so after [`QUIET_MS`]; a lost brain or a transcription
//! that never comes back ends in an error instead of silence.

use crate::contracts::{ConnStatus, HostEvent};
use crate::host::worker::{NOT_CONNECTED, TALK_AGAIN};

/// A level below this is no sound at all (the meter maps -50..0 dBFS).
pub const SOUND_LEVEL: f32 = 0.02;
/// No sound for this long while the keys are held: say so.
pub const QUIET_MS: u64 = 1_500;
/// Done stays this long, then the line goes.
pub const DONE_MS: u64 = 3_000;
/// An error stays this long.
pub const FAILED_MS: u64 = 7_000;
/// A neutral note (stopped, connected) stays this long.
pub const NOTE_MS: u64 = 4_000;
/// A recording the brain has not answered for this long has failed.
pub const TRANSCRIBE_WAIT_MS: u64 = 45_000;
/// A request that waited this long for the brain to connect has failed.
pub const CONNECT_WAIT_MS: u64 = 20_000;

pub const LISTENING: &str = "Listening… release to send";
pub const QUIET: &str = "No sound from the microphone";
pub const TRANSCRIBING: &str = "Got it — transcribing…";
pub const TRANSCRIBING_HERE: &str = "Transcribing on this PC…";
pub const THINKING: &str = "Thinking…";
pub const WORKING: &str = "Working…";
pub const WAITING: &str = "Waiting for you";
pub const DONE: &str = "Done";
pub const DONE_DRY_RUN: &str = "Done (dry run: nothing was really clicked or typed)";
pub const CONNECTING: &str = "Connecting to the brain…";
pub const CONNECTING_TALK: &str = "Connecting to the brain… press talk again in a moment";
pub const STOPPED: &str = "Stopped";
pub const TOOK_OVER: &str = "Paused: you took over";
pub const NO_ANSWER: &str = "The brain did not answer. Try again.";
pub const CONNECTED_AGAIN: &str = "Connected. Press talk again and say it.";
pub const LOST: &str = "The brain stopped. Freefall is reconnecting.";
pub const NO_BRAIN: &str = "Could not reach the brain. See Settings > Brain.";

/// Where the request is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// No session yet: the request waits for the brain.
    Connecting,
    /// The microphone is open (the talk keys are down).
    Listening,
    /// Released: the brain transcribes.
    Transcribing,
    /// The brain could not: Windows speech recognition on this PC.
    TranscribingHere,
    Thinking,
    /// The brain acts (its step words).
    Acting,
    /// A confirmation waits for the user.
    Waiting,
    Done,
    Failed,
    /// A neutral line (stopped, took over, connected).
    Note,
}

impl Stage {
    /// Something runs that Stop can end.
    pub fn stoppable(self) -> bool {
        matches!(self, Stage::Thinking | Stage::Acting | Stage::Waiting)
    }

    /// The request has ended (the line only lingers).
    pub fn ended(self) -> bool {
        matches!(self, Stage::Done | Stage::Failed | Stage::Note)
    }
}

/// What to show now.
#[derive(Clone, Debug, PartialEq)]
pub struct FeedbackView {
    pub stage: Stage,
    pub text: String,
    /// The microphone's level 0..1, only while listening.
    pub level: Option<f32>,
    /// What was heard (push to talk), once known.
    pub heard: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Talk,
    Typed,
}

#[derive(Clone, Debug, Default)]
pub struct Feedback {
    stage: Option<Stage>,
    text: String,
    kind: Option<Kind>,
    /// When this stage began.
    since: u64,
    /// When it goes by itself (ended stages).
    until: Option<u64>,
    level: f32,
    /// The loudest level of this press (for the app's log).
    peak: f32,
    /// Some sound came while the keys were held.
    sound: bool,
    /// The keys are down (a press that may not be listening).
    holding: bool,
    heard: Option<String>,
    /// A failure to show once where there is no companion (a balloon).
    alert: Option<String>,
}

impl Feedback {
    pub fn new() -> Self {
        Self::default()
    }

    /// What to show; None when there is nothing to say.
    pub fn view(&self) -> Option<FeedbackView> {
        let stage = self.stage?;
        Some(FeedbackView {
            stage,
            text: self.text.clone(),
            level: (stage == Stage::Listening).then_some(self.level),
            heard: self.heard.clone(),
        })
    }

    pub fn stage(&self) -> Option<Stage> {
        self.stage
    }

    /// The loudest level of the last press, 0..1.
    pub fn peak(&self) -> f32 {
        self.peak
    }

    /// A request is under way (not just a lingering line).
    pub fn active(&self) -> bool {
        self.stage.is_some_and(|s| !s.ended())
    }

    /// A failure not shown yet, for a balloon when there is no companion.
    pub fn take_alert(&mut self) -> Option<String> {
        self.alert.take()
    }

    fn set(&mut self, stage: Stage, text: &str, now: u64) {
        self.stage = Some(stage);
        self.text = text.to_string();
        self.since = now;
        self.until = match stage {
            Stage::Done => Some(now + DONE_MS),
            Stage::Failed => Some(now + FAILED_MS),
            Stage::Note => Some(now + NOTE_MS),
            _ => None,
        };
        if stage == Stage::Failed {
            self.alert = Some(text.to_string());
        }
    }

    fn clear(&mut self) {
        self.stage = None;
        self.text.clear();
        self.kind = None;
        self.until = None;
        self.heard = None;
    }

    pub fn fail(&mut self, text: &str, now: u64) {
        let t = text.trim();
        if t.is_empty() {
            return;
        }
        self.set(Stage::Failed, t, now);
    }

    fn not_connected(&mut self, conn: &ConnStatus, problem: Option<&str>, talk: bool, now: u64) {
        match (conn, problem) {
            (ConnStatus::Unreachable(why), _) => {
                let why = if why.trim().is_empty() {
                    problem.unwrap_or("")
                } else {
                    why
                };
                let text = if why.trim().is_empty() {
                    "The brain is not running".to_string()
                } else {
                    format!("The brain is not running: {}", why.trim())
                };
                self.fail(&text, now);
            }
            (_, Some(p)) if !p.trim().is_empty() => {
                self.fail(&format!("The brain is not running: {}", p.trim()), now);
            }
            _ => self.set(Stage::Connecting, if talk { CONNECTING_TALK } else { CONNECTING }, now),
        }
    }

    /// The talk keys went down (or the mic button opened). `conn` and
    /// `problem` are the session's status and why the brain is not there.
    pub fn talk_down(&mut self, conn: &ConnStatus, problem: Option<&str>, now: u64) {
        self.holding = true;
        self.kind = Some(Kind::Talk);
        self.heard = None;
        self.level = 0.0;
        self.peak = 0.0;
        self.sound = false;
        if *conn == ConnStatus::Ready {
            self.set(Stage::Listening, LISTENING, now);
        } else {
            self.not_connected(conn, problem, true, now);
        }
    }

    /// The microphone closed by itself while the keys were held (the
    /// 120 s cap, or a stall cut it off): what it heard went to the brain,
    /// so this is a release.
    pub fn mic_closed(&mut self, now: u64) {
        if self.stage == Some(Stage::Listening) {
            self.level = 0.0;
            self.set(Stage::Transcribing, TRANSCRIBING, now);
        }
    }

    /// The talk keys came up (or the mic button closed).
    pub fn talk_up(&mut self, now: u64) {
        self.holding = false;
        if self.stage == Some(Stage::Listening) {
            self.level = 0.0;
            self.set(Stage::Transcribing, TRANSCRIBING, now);
        }
    }

    /// The microphone's level for the last chunk.
    pub fn level(&mut self, lv: f32, now: u64) {
        if self.stage != Some(Stage::Listening) {
            return;
        }
        self.level = lv.clamp(0.0, 1.0);
        self.peak = self.peak.max(self.level);
        if self.level >= SOUND_LEVEL {
            self.sound = true;
            if self.text != LISTENING {
                self.text = LISTENING.to_string();
            }
        }
        self.tick(now);
    }

    /// No audio at all for a while (the stall watch).
    pub fn no_audio(&mut self) {
        if self.stage == Some(Stage::Listening) {
            self.text = QUIET.to_string();
        }
    }

    /// The microphone could not open, or voice reported a problem.
    pub fn voice_error(&mut self, short: &str, now: u64) {
        self.fail(short, now);
    }

    /// The brain could not transcribe: this PC does it.
    pub fn transcribing_here(&mut self, now: u64) {
        self.kind = Some(Kind::Talk);
        self.set(Stage::TranscribingHere, TRANSCRIBING_HERE, now);
    }

    /// The words this PC heard; they go to the brain as the request.
    pub fn transcript(&mut self, text: &str, now: u64) {
        let t = text.trim();
        if t.is_empty() {
            return;
        }
        self.heard = Some(t.to_string());
        self.set(Stage::Thinking, THINKING, now);
    }

    /// A typed request was sent.
    pub fn submitted(&mut self, conn: &ConnStatus, problem: Option<&str>, now: u64) {
        self.kind = Some(Kind::Typed);
        self.heard = None;
        if *conn == ConnStatus::Ready {
            self.set(Stage::Thinking, THINKING, now);
        } else {
            self.not_connected(conn, problem, false, now);
        }
    }

    /// About every 100 ms: the quiet microphone, the wait for the brain,
    /// and lines that have stayed long enough. Returns whether the view
    /// changed.
    pub fn tick(&mut self, now: u64) -> bool {
        let before = (self.stage, self.text.clone());
        match self.stage {
            Some(Stage::Listening) if !self.sound && now.saturating_sub(self.since) >= QUIET_MS => {
                self.text = QUIET.to_string();
            }
            Some(Stage::Transcribing | Stage::TranscribingHere)
                if now.saturating_sub(self.since) >= TRANSCRIBE_WAIT_MS =>
            {
                self.fail(NO_ANSWER, now);
            }
            Some(Stage::Connecting) if now.saturating_sub(self.since) >= CONNECT_WAIT_MS => {
                self.fail(NO_BRAIN, now);
            }
            Some(_) if self.until.is_some_and(|u| now >= u) => self.clear(),
            _ => {}
        }
        before != (self.stage, self.text.clone())
    }

    /// A host event. `dry_run`: the session acts in dry run (nothing is
    /// really clicked), which Done says.
    pub fn on_host_event(&mut self, e: &HostEvent, dry_run: bool, now: u64) {
        match e {
            HostEvent::Status(ConnStatus::Unreachable(why)) if self.active() => {
                let text = if why.trim().is_empty() {
                    LOST.to_string()
                } else {
                    format!("The brain stopped: {}", why.trim())
                };
                self.fail(&text, now);
            }
            HostEvent::Status(ConnStatus::Off) if self.active() && self.stage != Some(Stage::Connecting) => {
                self.fail(LOST, now);
            }
            HostEvent::Created(_) if self.stage == Some(Stage::Connecting) => match self.kind {
                // The worker sends a queued text now.
                Some(Kind::Typed) => self.set(Stage::Thinking, THINKING, now),
                _ if self.holding => {} // the release says to press again
                _ => self.set(Stage::Note, CONNECTED_AGAIN, now),
            },
            HostEvent::Label { label, detail } => match label.trim() {
                "Thinking" => {
                    // Before the release (talk keys still down) nothing
                    // the brain does changes what the user sees.
                    if self.stage != Some(Stage::Listening) && self.stage != Some(Stage::Thinking) {
                        self.set(Stage::Thinking, THINKING, now);
                    }
                }
                "Working" => {
                    if self.stage != Some(Stage::Listening) {
                        let words = detail
                            .as_deref()
                            .map(str::trim)
                            .filter(|d| !d.is_empty() && *d != "Working")
                            .map(str::to_string)
                            .unwrap_or_else(|| WORKING.to_string());
                        self.set(Stage::Acting, &words, now);
                    }
                }
                "Waiting for you" => {
                    if self.stage != Some(Stage::Listening) {
                        self.set(Stage::Waiting, WAITING, now);
                    }
                }
                "Paused" => {
                    if self.active() && self.stage != Some(Stage::Listening) {
                        self.set(Stage::Note, TOOK_OVER, now);
                    }
                }
                // The brain rests: a task that ran is over. Done unless
                // its outcome (done, an error, a stop) said more already.
                _ => {
                    if self.stage.is_some_and(Stage::stoppable) {
                        self.set(Stage::Done, if dry_run { DONE_DRY_RUN } else { DONE }, now);
                    }
                }
            },
            HostEvent::Task(u) => match u.state.as_str() {
                "active" => {
                    // A spoken request's title is what the brain heard.
                    if matches!(self.stage, Some(Stage::Transcribing | Stage::TranscribingHere))
                        || (self.kind == Some(Kind::Talk)
                            && self.heard.is_none()
                            && self.stage == Some(Stage::Thinking))
                    {
                        let t = u.title.trim();
                        if !t.is_empty() {
                            self.heard = Some(t.to_string());
                        }
                        if self.stage != Some(Stage::Thinking) {
                            self.set(Stage::Thinking, THINKING, now);
                        }
                    }
                }
                "done" if !matches!(self.stage, Some(Stage::Failed) | Some(Stage::Listening)) => {
                    self.set(Stage::Done, if dry_run { DONE_DRY_RUN } else { DONE }, now);
                }
                "stopped" if self.active() && self.stage != Some(Stage::Listening) => {
                    self.set(Stage::Note, STOPPED, now);
                }
                _ => {}
            },
            HostEvent::Confirm(_) if self.stage != Some(Stage::Listening) => self.set(Stage::Waiting, WAITING, now),
            HostEvent::ConfirmClosed { approved: true, .. } if self.stage == Some(Stage::Waiting) => {
                self.set(Stage::Acting, WORKING, now)
            }
            HostEvent::Error {
                code,
                message,
                speech_fallback,
            } => {
                // The speech fallback is shown by `transcribing_here` (the
                // app transcribes it); an error while the keys are down
                // belongs to the last request, not this one.
                if !*speech_fallback && self.stage != Some(Stage::Listening) {
                    let short = super::notices::error(code, message).short;
                    self.fail(&short, now);
                }
            }
            // A stop also ends a recording under way (voice aborts it and
            // sends nothing).
            HostEvent::Stopped { by_user }
                if self.stage != Some(Stage::Failed) && (self.stage.is_some() || *by_user) =>
            {
                self.set(Stage::Note, STOPPED, now);
            }
            HostEvent::TookOver => self.set(Stage::Note, TOOK_OVER, now),
            // The worker's answers to a talk that never reached the brain.
            HostEvent::Notice(n) if (n == NOT_CONNECTED || n == TALK_AGAIN) && self.stage != Some(Stage::Listening) => {
                self.fail(n, now);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ConfirmPrompt, SessionInfo, TaskUpdate};

    fn label(l: &str, d: Option<&str>) -> HostEvent {
        HostEvent::Label {
            label: l.into(),
            detail: d.map(String::from),
        }
    }

    fn task(state: &str, title: &str) -> HostEvent {
        HostEvent::Task(TaskUpdate {
            task_id: "t1".into(),
            state: state.into(),
            title: title.into(),
            notes: vec![],
            origin: Some("user".into()),
        })
    }

    fn err(code: &str, msg: &str, fallback: bool) -> HostEvent {
        HostEvent::Error {
            code: code.into(),
            message: msg.into(),
            speech_fallback: fallback,
        }
    }

    fn text(f: &Feedback) -> String {
        f.view().map(|v| v.text).unwrap_or_default()
    }

    fn stage(f: &Feedback) -> Option<Stage> {
        f.view().map(|v| v.stage)
    }

    #[test]
    fn a_press_listens_at_once_with_the_level_and_a_release_transcribes() {
        let mut f = Feedback::new();
        assert!(f.view().is_none());
        f.talk_down(&ConnStatus::Ready, None, 1_000);
        let v = f.view().unwrap();
        assert_eq!(
            (v.stage, v.text.as_str(), v.level),
            (Stage::Listening, LISTENING, Some(0.0))
        );
        f.level(0.6, 1_040);
        assert_eq!(f.view().unwrap().level, Some(0.6));
        f.level(0.2, 1_080);
        assert_eq!(f.peak(), 0.6);
        // Sound came: no quiet warning later.
        assert!(!f.tick(3_000));
        assert_eq!(text(&f), LISTENING);
        // The brain's own labels while the keys are down change nothing.
        f.on_host_event(&label("Thinking", None), false, 3_100);
        f.on_host_event(&err("audio", "old", false), false, 3_100);
        assert_eq!(stage(&f), Some(Stage::Listening));
        f.talk_up(3_200);
        let v = f.view().unwrap();
        assert_eq!(
            (v.stage, v.text.as_str(), v.level),
            (Stage::Transcribing, TRANSCRIBING, None)
        );
    }

    #[test]
    fn a_quiet_microphone_says_so_and_sound_takes_it_back() {
        let mut f = Feedback::new();
        f.talk_down(&ConnStatus::Ready, None, 0);
        f.level(0.0, 500);
        assert_eq!(text(&f), LISTENING);
        assert!(f.tick(QUIET_MS));
        assert_eq!(text(&f), QUIET);
        f.level(0.01, QUIET_MS + 40); // under SOUND_LEVEL: still nothing
        assert_eq!(text(&f), QUIET);
        f.level(0.3, QUIET_MS + 80);
        assert_eq!(text(&f), LISTENING);
        // The stall watch (no chunks at all) says it too.
        f.no_audio();
        assert_eq!(text(&f), QUIET);
    }

    #[test]
    fn the_brains_transcript_then_thinking_steps_and_done() {
        let mut f = Feedback::new();
        f.talk_down(&ConnStatus::Ready, None, 0);
        f.talk_up(2_000);
        f.on_host_event(&task("active", "open the start menu"), false, 2_500);
        let v = f.view().unwrap();
        assert_eq!(v.stage, Stage::Thinking);
        assert_eq!(v.heard.as_deref(), Some("open the start menu"));
        f.on_host_event(&label("Thinking", None), false, 2_600);
        assert_eq!(text(&f), THINKING);
        f.on_host_event(&label("Working", Some("Typing “notepad”")), false, 3_000);
        assert_eq!((stage(&f), text(&f)), (Some(Stage::Acting), "Typing “notepad”".into()));
        f.on_host_event(&label("Working", None), false, 3_100);
        assert_eq!(text(&f), WORKING);
        f.on_host_event(&task("done", "open the start menu"), false, 4_000);
        assert_eq!((stage(&f), text(&f)), (Some(Stage::Done), DONE.into()));
        assert_eq!(f.view().unwrap().heard.as_deref(), Some("open the start menu"));
        // The brain's resting label after it keeps Done.
        f.on_host_event(&label("Listening", None), false, 4_010);
        assert_eq!(text(&f), DONE);
        assert!(!f.active());
        assert!(f.tick(4_000 + DONE_MS));
        assert!(f.view().is_none());
    }

    #[test]
    fn done_in_dry_run_says_nothing_was_really_done() {
        let mut f = Feedback::new();
        f.submitted(&ConnStatus::Ready, None, 0);
        assert_eq!((stage(&f), text(&f)), (Some(Stage::Thinking), THINKING.into()));
        f.on_host_event(&task("active", "Open the Start menu"), true, 10);
        assert_eq!(f.view().unwrap().heard, None, "typed: the user knows what they typed");
        f.on_host_event(&task("done", "Open the Start menu"), true, 80);
        assert_eq!(text(&f), DONE_DRY_RUN);
        // A resting label with no task outcome also ends in Done.
        let mut f = Feedback::new();
        f.submitted(&ConnStatus::Ready, None, 0);
        f.on_host_event(&label("Working", Some("Clicking Start")), false, 10);
        f.on_host_event(&label("Listening", None), false, 20);
        assert_eq!(text(&f), DONE);
    }

    #[test]
    fn the_on_device_fallback_shows_its_transcript_then_thinking() {
        let mut f = Feedback::new();
        f.talk_down(&ConnStatus::Ready, None, 0);
        f.level(0.5, 40);
        f.talk_up(1_000);
        f.transcribing_here(1_100);
        assert_eq!(
            (stage(&f), text(&f)),
            (Some(Stage::TranscribingHere), TRANSCRIBING_HERE.into())
        );
        f.transcript("  open the start menu ", 1_500);
        let v = f.view().unwrap();
        assert_eq!((v.stage, v.text.as_str()), (Stage::Thinking, THINKING));
        assert_eq!(v.heard.as_deref(), Some("open the start menu"));
        // The brain's task for it keeps the heard words.
        f.on_host_event(&task("active", "open the start menu"), false, 1_600);
        assert_eq!(f.view().unwrap().heard.as_deref(), Some("open the start menu"));
        // "Didn't catch that": a plain error.
        let mut f = Feedback::new();
        f.talk_down(&ConnStatus::Ready, None, 0);
        f.talk_up(500);
        f.transcribing_here(600);
        f.voice_error("Didn't catch that", 900);
        assert_eq!((stage(&f), text(&f)), (Some(Stage::Failed), "Didn't catch that".into()));
        assert_eq!(f.take_alert().as_deref(), Some("Didn't catch that"));
        assert_eq!(f.take_alert(), None, "once");
    }

    #[test]
    fn brain_errors_are_plain_and_the_speech_fallback_error_is_not_shown() {
        let mut f = Feedback::new();
        f.talk_down(&ConnStatus::Ready, None, 0);
        f.talk_up(500);
        f.on_host_event(
            &err("audio", "Pick a speech model in Settings > Voice.", true),
            false,
            600,
        );
        assert_eq!(stage(&f), Some(Stage::Transcribing), "voice transcribes it instead");
        f.on_host_event(&err("audio", "No speech heard", false), false, 700);
        assert_eq!((stage(&f), text(&f)), (Some(Stage::Failed), "No speech heard".into()));
        assert!(!f.tick(700 + FAILED_MS - 1));
        assert!(f.tick(700 + FAILED_MS));
        assert!(f.view().is_none());
        // A task error, then the task's stopped state, keeps the error.
        f.submitted(&ConnStatus::Ready, None, 10_000);
        f.on_host_event(&err("provider", "ChatGPT sign-in is needed", false), false, 10_100);
        f.on_host_event(&task("stopped", "x"), false, 10_110);
        f.on_host_event(&HostEvent::Stopped { by_user: false }, false, 10_120);
        f.on_host_event(&label("Listening", None), false, 10_130);
        assert_eq!(text(&f), "ChatGPT sign-in is needed");
    }

    #[test]
    fn with_no_brain_a_press_or_send_says_so_at_once() {
        let mut f = Feedback::new();
        f.talk_down(&ConnStatus::Connecting, None, 0);
        assert_eq!((stage(&f), text(&f)), (Some(Stage::Connecting), CONNECTING_TALK.into()));
        f.talk_up(800);
        assert_eq!(stage(&f), Some(Stage::Connecting), "not transcribing: nothing was sent");
        // The worker's answer to that release.
        f.on_host_event(&HostEvent::Notice(NOT_CONNECTED.into()), false, 900);
        assert_eq!((stage(&f), text(&f)), (Some(Stage::Failed), NOT_CONNECTED.into()));
        // The brain is down: its reason, right away.
        let mut f = Feedback::new();
        f.talk_down(&ConnStatus::Unreachable("port 8765 refused".into()), None, 0);
        assert_eq!(text(&f), "The brain is not running: port 8765 refused");
        f.submitted(&ConnStatus::Off, Some("python was not found"), 10);
        assert_eq!(text(&f), "The brain is not running: python was not found");
        // A typed request while connecting runs when the session opens.
        let mut f = Feedback::new();
        f.submitted(&ConnStatus::Connecting, None, 0);
        assert_eq!(text(&f), CONNECTING);
        assert!(!f.tick(CONNECT_WAIT_MS - 1));
        f.on_host_event(&HostEvent::Created(SessionInfo::default()), false, 500);
        assert_eq!((stage(&f), text(&f)), (Some(Stage::Thinking), THINKING.into()));
        // A talk press while connecting: once released, press again.
        let mut f = Feedback::new();
        f.talk_down(&ConnStatus::Connecting, None, 0);
        f.on_host_event(&HostEvent::Created(SessionInfo::default()), false, 100);
        assert_eq!(stage(&f), Some(Stage::Connecting), "still held");
        f.on_host_event(&HostEvent::Notice(TALK_AGAIN.into()), false, 900);
        assert_eq!(text(&f), TALK_AGAIN);
        let mut f = Feedback::new();
        f.talk_down(&ConnStatus::Connecting, None, 0);
        f.talk_up(50);
        f.on_host_event(&HostEvent::Created(SessionInfo::default()), false, 100);
        assert_eq!((stage(&f), text(&f)), (Some(Stage::Note), CONNECTED_AGAIN.into()));
        // A brain that never comes: an error, not a wait forever.
        let mut f = Feedback::new();
        f.submitted(&ConnStatus::Off, None, 0);
        assert!(f.tick(CONNECT_WAIT_MS));
        assert_eq!((stage(&f), text(&f)), (Some(Stage::Failed), NO_BRAIN.into()));
    }

    #[test]
    fn a_lost_brain_or_a_silent_one_ends_in_an_error() {
        let mut f = Feedback::new();
        f.submitted(&ConnStatus::Ready, None, 0);
        f.on_host_event(&HostEvent::Status(ConnStatus::Unreachable("closed".into())), false, 10);
        assert_eq!(text(&f), "The brain stopped: closed");
        let mut f = Feedback::new();
        f.submitted(&ConnStatus::Ready, None, 0);
        f.on_host_event(&HostEvent::Status(ConnStatus::Off), false, 10);
        assert_eq!(text(&f), LOST);
        // Nothing ends a lingering line but time.
        f.on_host_event(&HostEvent::Status(ConnStatus::Off), false, 20);
        assert_eq!(text(&f), LOST);
        let mut f = Feedback::new();
        f.talk_down(&ConnStatus::Ready, None, 0);
        f.talk_up(1_000);
        assert!(!f.tick(1_000 + TRANSCRIBE_WAIT_MS - 1));
        assert!(f.tick(1_000 + TRANSCRIBE_WAIT_MS));
        assert_eq!(text(&f), NO_ANSWER);
    }

    #[test]
    fn confirmations_stops_and_takeovers() {
        let mut f = Feedback::new();
        f.submitted(&ConnStatus::Ready, None, 0);
        f.on_host_event(
            &HostEvent::Confirm(ConfirmPrompt {
                confirm_id: "c".into(),
                cmd_id: None,
                summary: "Click Send".into(),
                countdown_s: 3,
            }),
            false,
            10,
        );
        assert_eq!((stage(&f), text(&f)), (Some(Stage::Waiting), WAITING.into()));
        assert!(f.view().unwrap().stage.stoppable());
        f.on_host_event(
            &HostEvent::ConfirmClosed {
                confirm_id: "c".into(),
                approved: true,
                waited_ms: 5,
            },
            false,
            20,
        );
        assert_eq!(stage(&f), Some(Stage::Acting));
        f.on_host_event(&HostEvent::Stopped { by_user: true }, false, 30);
        assert_eq!((stage(&f), text(&f)), (Some(Stage::Note), STOPPED.into()));
        f.submitted(&ConnStatus::Ready, None, 100);
        f.on_host_event(&HostEvent::TookOver, false, 110);
        assert_eq!(text(&f), TOOK_OVER);
        f.submitted(&ConnStatus::Ready, None, 200);
        f.on_host_event(&label("Paused", None), false, 210);
        assert_eq!(text(&f), TOOK_OVER);
        // A stop while the keys are down closes the microphone and sends
        // nothing: the line says so, and the release does not transcribe.
        f.talk_down(&ConnStatus::Ready, None, 300);
        f.on_host_event(&HostEvent::Stopped { by_user: true }, false, 310);
        assert_eq!((stage(&f), text(&f)), (Some(Stage::Note), STOPPED.into()));
        f.mic_closed(320);
        f.talk_up(330);
        assert_eq!(stage(&f), Some(Stage::Note));
    }

    #[test]
    fn the_cap_or_a_stall_closing_the_microphone_is_a_release() {
        let mut f = Feedback::new();
        f.talk_down(&ConnStatus::Ready, None, 0);
        f.mic_closed(120_000);
        assert_eq!((stage(&f), text(&f)), (Some(Stage::Transcribing), TRANSCRIBING.into()));
        // The release after it changes nothing.
        f.talk_up(121_000);
        assert_eq!(stage(&f), Some(Stage::Transcribing));
        // After a normal release the closing microphone changes nothing.
        let mut f = Feedback::new();
        f.talk_down(&ConnStatus::Ready, None, 0);
        f.talk_up(500);
        f.on_host_event(&task("active", "x"), false, 600);
        f.mic_closed(610);
        assert_eq!(stage(&f), Some(Stage::Thinking));
        // A stall cut-off says why.
        let mut f = Feedback::new();
        f.talk_down(&ConnStatus::Ready, None, 0);
        f.mic_closed(12_000);
        f.voice_error("Microphone stopped: no sound", 12_000);
        assert_eq!(text(&f), "Microphone stopped: no sound");
    }

    #[test]
    fn the_resting_label_at_session_start_shows_nothing() {
        let mut f = Feedback::new();
        f.on_host_event(&HostEvent::Created(SessionInfo::default()), false, 0);
        f.on_host_event(&label("Listening", None), false, 1);
        f.on_host_event(&task("stopped", "old"), false, 2);
        assert!(f.view().is_none());
        // A microphone failure is a plain error.
        f.talk_down(&ConnStatus::Ready, None, 10);
        f.voice_error("Microphone unavailable", 20);
        assert_eq!(
            (stage(&f), text(&f)),
            (Some(Stage::Failed), "Microphone unavailable".into())
        );
        // A release after the failure does not transcribe.
        f.talk_up(30);
        assert_eq!(stage(&f), Some(Stage::Failed));
    }
}
