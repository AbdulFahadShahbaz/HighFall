//! The long-lived session host (F02, Mac `AppState.openSession/wire`): one
//! worker thread owns the session (`Client` is not Send) and serves many
//! tasks. The UI talks to it with [`HostCommand`]s on a channel and hears
//! back through a [`UiSink`].
//!
//! Each turn of the loop, in order: the UI's commands; the user's input
//! (`poll_user`); one brain message (`pump`, 50 ms) mapped to a
//! [`HostEvent`]; the confirmation waiting for the user; a frame when the
//! cadence says so; `client.state` when it changed.
//!
//! Opening a session: session.create, the disclosure (consent) before
//! anything else goes out, memory.set, then the text typed while
//! connecting. A session that drops reconnects with backoff (1, 2, 4 … 30 s)
//! and says so when it is back. A new mode or scope closes the session and
//! opens a new one.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use freefall_client_core::Client;
use freefall_client_core::consent;
use freefall_client_core::plan::Mapping;
use freefall_client_core::protocol::brain::{InkDraw, InkShape, SafetyEvent};
use freefall_client_core::protocol::{BrainEvent, DrawBy, DrawEvent, DrawKind, Mode, Point};
use freefall_client_core::session::InputFlags;

use super::cadence::Cadence;
use super::consent_bridge::{self, ConsentAsker};
use super::factory::{SessionFactory, same_session};
use super::reconnect::{Backoff, plain_reason};
use super::state_poll::{StatePoll, StateProbe, build_state, diff_state};
use crate::contracts::{
    Clock, ConfirmPrompt, ConfirmSource, ConnStatus, DrawOp, GlobalPoint, HostApi, HostCommand, HostEvent, SessionInfo,
    SessionSpec, TaskUpdate, UiSink,
};

/// What the UI says when it reconnected (Mac `CompanionNotice.reconnected`).
pub const RECONNECTED: &str = "Reconnected to the brain.";
/// Said when the shared app closed in Private mode.
pub const TARGET_GONE: &str =
    "The app you shared closed. Freefall waits for it to open again and never shares the full screen instead.";
/// Said when audio or a request arrives with no session at all.
pub const NOT_CONNECTED: &str = "Freefall is not connected to the brain yet.";
/// A push to talk begun before the session opened: none of it was sent.
pub const TALK_AGAIN: &str = "Freefall connected while you were talking; press talk again and say it once more.";
/// Ink lasts this long when the brain gives no `ttl_ms`.
pub const INK_TTL_MS: u32 = 1500;
/// Ink's colour when the brain gives none.
pub const INK_COLOR: &str = "#4285ff";
/// The most text requests kept while connecting.
pub const QUEUE_LIMIT: usize = 16;

/// Tunables of the worker (tests shorten them).
#[derive(Debug, Clone)]
pub struct HostOptions {
    /// Where accepted recipients are kept (`~/.freefall/client-consent.json`).
    pub consent_path: Option<PathBuf>,
    /// How long session.create waits for session.created.
    pub start_timeout: Duration,
    /// How long one `pump` waits for a brain message.
    pub pump: Duration,
    /// How long the loop waits for a command with no session open.
    pub idle_wait: Duration,
}

impl Default for HostOptions {
    fn default() -> Self {
        HostOptions {
            consent_path: consent::default_path(),
            start_timeout: Duration::from_secs(10),
            pump: Duration::from_millis(50),
            idle_wait: Duration::from_millis(250),
        }
    }
}

/// A confirmation the UI was shown.
#[derive(Debug, Clone)]
struct Shown {
    confirm_id: String,
    asked_ms: u64,
    /// The UI's own deadline: min(setting, the brain's countdown).
    deadline_ms: u64,
}

/// An open, consented session.
struct Live<T: freefall_client_core::transport::Transport> {
    client: Client<T>,
    probe: Box<dyn StateProbe>,
    cadence: Cadence,
    poll: StatePoll,
    last_state: Option<freefall_client_core::protocol::ClientState>,
    task_active: bool,
    live_fps: Option<f64>,
    /// Live is on (live.state on): its audio still flows after a stop, as
    /// on the Mac; push-to-talk audio does not.
    live_on: bool,
    just_acked: bool,
    shown: Option<Shown>,
    /// The stop the UI already heard of (so Esc twice is said once).
    stop_said: bool,
    takeover_said: bool,
    /// The last command finished (`ax_focus.after_cmd`). The client's own
    /// lists (log, said, labels, results) are emptied every turn, so a
    /// session that lasts all day does not grow.
    last_cmd: Option<String>,
    /// The last capture error said (said once until it changes).
    capture_error: Option<String>,
}

/// One text the user sent while no session was open.
#[derive(Debug, Clone)]
struct Queued {
    text: String,
    flags: InputFlags,
}

/// The session host's state; `Host::spawn` runs it on its own thread.
/// Tests drive [`Worker::handle`] and [`Worker::tick`] directly.
pub struct Worker<F: SessionFactory> {
    factory: F,
    sink: Box<dyn UiSink>,
    clock: Box<dyn Clock>,
    asker: Rc<dyn ConsentAsker>,
    opts: HostOptions,
    spec: Option<SessionSpec>,
    live: Option<Live<F::T>>,
    queue: VecDeque<Queued>,
    backoff: Backoff,
    /// When to (re)open the session; None: not wanted now.
    retry_at: Option<u64>,
    /// A session was open before this one: say so when it is back.
    was_ready: bool,
    status: Arc<Mutex<ConnStatus>>,
    /// How many texts wait for a session (the queue's length), shared with
    /// the UI: installing or rolling back now would lose them.
    queued: Arc<AtomicUsize>,
    /// The push to talk under way began with no session (its press only
    /// asked for one): none of it is sent, even if the session opens while
    /// it records, so the brain never plans from the tail of what was said
    /// (or from what a stop before the session should have cut).
    talk_unheard: bool,
    /// Commands or ticks that panicked so far ([`Worker::recover`]).
    panics: u32,
    done: bool,
}

/// Runs one command or tick; a panic goes to [`Worker::recover`].
pub fn guarded<F: SessionFactory>(w: &mut Worker<F>, f: impl FnOnce(&mut Worker<F>)) {
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&mut *w))).is_err() {
        w.recover();
    }
}

/// After this many panics the session stays closed (each one reopened it).
pub const MAX_PANICS: u32 = 3;
/// Why the session closed after a panic (the panic is in Logs/app.log).
pub const INTERNAL_ERROR: &str = "the session hit an internal error (details in Logs/app.log)";

fn point(p: Option<(f64, f64)>) -> Option<Point> {
    p.map(|(x, y)| Point { x, y })
}

/// A new request after a stop (Esc twice, Stop): the session may capture
/// and act again, and the next stop is said again.
fn resume_after_stop<T: freefall_client_core::transport::Transport>(l: &mut Live<T>) {
    if l.client.stopped() {
        l.client.resume();
        l.stop_said = false;
        l.takeover_said = false;
    }
}

/// Frame pixels of the frame `m` describes to global pixels.
fn frame_to_global(m: &Mapping, x: f64, y: f64) -> (f64, f64) {
    let sx = m.region[2] / m.frame[0].max(1) as f64;
    let sy = m.region[3] / m.frame[1].max(1) as f64;
    (m.region[0] + x * sx, m.region[1] + y * sy)
}

/// `ink.draw`'s rect `[x, y, w, h]` in frame pixels, as the Mac app reads
/// it (`ClientSession.ink`): x and y (0 when absent), w (or twice r, else
/// 40) and h (else w).
pub fn ink_rect(ink: &InkDraw) -> [f64; 4] {
    let n = |k: &str| ink.params.get(k).and_then(|v| v.as_f64()).filter(|v| v.is_finite());
    let w = n("w")
        .or_else(|| {
            ink.params
                .get("r")
                .map(|r| r.as_f64().filter(|v| v.is_finite()).unwrap_or(10.0) * 2.0)
        })
        .unwrap_or(40.0);
    [n("x").unwrap_or(0.0), n("y").unwrap_or(0.0), w, n("h").unwrap_or(w)]
}

/// The overlay op for `ink.draw`, its rect mapped to global pixels with `m`
/// (the newest frame). None before any frame was sent (as the Mac app).
pub fn ink_op(ink: &InkDraw, m: Option<&Mapping>) -> Option<DrawOp> {
    if ink.shape == InkShape::Clear {
        return Some(DrawOp::Clear);
    }
    let m = m?;
    let [x, y, w, h] = ink_rect(ink);
    let (gx, gy) = frame_to_global(m, x, y);
    let (ex, ey) = frame_to_global(m, x + w, y + h);
    let rect = [gx, gy, ex - gx, ey - gy];
    let shape = serde_json::to_value(ink.shape)
        .ok()
        .and_then(|v| v.as_str().map(str::to_string))
        .unwrap_or_default();
    Some(DrawOp::Ink {
        shape,
        rect,
        color: ink.color.clone().unwrap_or_else(|| INK_COLOR.into()),
        ttl_ms: ink.ttl_ms.map(|t| t.min(u32::MAX as u64) as u32).unwrap_or(INK_TTL_MS),
        text: ink
            .params
            .get("text")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(str::to_string),
    })
}

/// `draw.event` from the UI's words; None for a kind the protocol lacks.
pub fn draw_event(kind: &str, ids: Vec<String>, by_user: bool) -> Option<DrawEvent> {
    let kind: DrawKind = serde_json::from_value(serde_json::Value::String(kind.to_string())).ok()?;
    Some(DrawEvent {
        kind,
        ids: (!ids.is_empty()).then_some(ids),
        by: Some(if by_user { DrawBy::User } else { DrawBy::Client }),
    })
}

/// Whether an answer from `source` may count as a yes: only the user's own
/// click or accessibility action, never a key (the global hook hears keys
/// typed in every app), a timeout or a stop.
pub fn counts_as_yes(source: ConfirmSource) -> bool {
    matches!(source, ConfirmSource::Click | ConfirmSource::Accessibility)
}

/// The countdown the UI shows: the brain's, capped by the setting (1-10 s).
pub fn shown_countdown(brain_s: f64, cap_s: u32) -> u32 {
    let brain = if brain_s.is_finite() {
        brain_s.max(0.0).ceil() as u32
    } else {
        0
    };
    brain.min(cap_s.clamp(1, 10))
}

impl<F: SessionFactory> Worker<F> {
    pub fn new(
        factory: F,
        sink: Box<dyn UiSink>,
        clock: Box<dyn Clock>,
        asker: Box<dyn ConsentAsker>,
        opts: HostOptions,
    ) -> Self {
        Worker {
            factory,
            sink,
            clock,
            asker: Rc::from(asker),
            opts,
            spec: None,
            live: None,
            queue: VecDeque::new(),
            backoff: Backoff::new(),
            retry_at: None,
            was_ready: false,
            status: Arc::new(Mutex::new(ConnStatus::Off)),
            queued: Arc::new(AtomicUsize::new(0)),
            talk_unheard: false,
            panics: 0,
            done: false,
        }
    }

    /// How many texts wait for a session, shared with [`Host`].
    pub fn queued_handle(&self) -> Arc<AtomicUsize> {
        self.queued.clone()
    }

    fn sync_queued(&self) {
        self.queued.store(self.queue.len(), Ordering::SeqCst);
    }

    /// The status the UI last heard, shared with [`Host`].
    pub fn status_handle(&self) -> Arc<Mutex<ConnStatus>> {
        self.status.clone()
    }

    pub fn is_done(&self) -> bool {
        self.done
    }

    pub fn is_open(&self) -> bool {
        self.live.is_some()
    }

    /// How long the loop may wait for a command before the next `tick`.
    pub fn wait_hint(&self) -> Duration {
        if self.live.is_some() {
            return Duration::ZERO; // `pump` waits
        }
        match self.retry_at {
            Some(at) => Duration::from_millis(at.saturating_sub(self.clock.now_ms())).min(self.opts.idle_wait),
            None => self.opts.idle_wait,
        }
    }

    fn post(&self, e: HostEvent) {
        self.sink.post(e);
    }

    fn set_status(&self, s: ConnStatus) {
        if let Ok(mut g) = self.status.lock() {
            if *g == s {
                return;
            }
            *g = s.clone();
        }
        self.post(HostEvent::Status(s));
    }

    /// A command or a tick panicked (the panic hook wrote it to app.log):
    /// the session closes with its input released, then opens again after
    /// the backoff, as for a lost connection. After [`MAX_PANICS`] it stays
    /// closed and says why, so a fault that repeats never loops. The thread
    /// lives on: a dead worker would drop every later command in silence.
    pub fn recover(&mut self) {
        self.panics += 1;
        if self.panics <= MAX_PANICS {
            let lost = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.lost(INTERNAL_ERROR)));
            if lost.is_ok() {
                return;
            }
        }
        // The input first: a session that cannot even close still lets go.
        if let Some(mut l) = self.live.take() {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| l.client.release_input()));
            std::mem::forget(l); // its drop may be what panicked
        }
        self.spec = None;
        self.retry_at = None;
        self.queue.clear();
        self.sync_queued();
        self.set_status(ConnStatus::Unreachable(INTERNAL_ERROR.into()));
    }

    /// One command from the UI.
    pub fn handle(&mut self, c: HostCommand) {
        self.handle_command(c);
        self.sync_queued();
    }

    fn handle_command(&mut self, c: HostCommand) {
        let now = self.clock.now_ms();
        match c {
            HostCommand::Connect(spec) => {
                let same = self.live.is_some() && self.spec.as_ref().is_some_and(|old| same_session(old, &spec));
                let memory_changed = self.spec.as_ref().map(|s| &s.memory) != Some(&spec.memory);
                self.spec = Some(spec);
                if same {
                    if memory_changed {
                        self.send_memory();
                    }
                    return;
                }
                self.close();
                self.backoff.reset();
                self.was_ready = false;
                self.retry_at = Some(now);
            }
            HostCommand::Disconnect => {
                self.close();
                self.spec = None;
                self.queue.clear();
                self.retry_at = None;
                self.was_ready = false;
                self.set_status(ConnStatus::Off);
            }
            HostCommand::Shutdown => {
                self.close();
                self.done = true;
            }
            HostCommand::SendText {
                text,
                replay,
                spoken,
                pointer: p,
            } => {
                let flags = InputFlags {
                    replay,
                    spoken,
                    routine_only: false,
                    pointer: point(p),
                };
                if self.live.is_some() {
                    self.send_text(&text, flags);
                } else {
                    if self.queue.len() >= QUEUE_LIMIT {
                        self.queue.pop_front();
                    }
                    self.queue.push_back(Queued { text, flags });
                    if self.spec.is_none() {
                        self.post(HostEvent::Notice(NOT_CONNECTED.into()));
                    } else if self.retry_at.is_none() {
                        self.retry_at = Some(now);
                    }
                }
            }
            HostCommand::Stop => {
                self.queue.clear();
                if let Some(l) = self.live.as_mut() {
                    let r = l.client.user_stop();
                    l.stop_said = true;
                    l.task_active = false;
                    self.post(HostEvent::Stopped { by_user: true });
                    self.check(r);
                }
            }
            HostCommand::ConfirmReply {
                confirm_id,
                approved,
                source,
            } => {
                let Some(l) = self.live.as_mut() else { return };
                let approved = approved && counts_as_yes(source);
                if l.client.reply_confirm(&confirm_id, approved).is_ok() {
                    let waited_ms = l
                        .shown
                        .take()
                        .filter(|s| s.confirm_id == confirm_id)
                        .map_or(0, |s| now.saturating_sub(s.asked_ms));
                    self.post(HostEvent::ConfirmClosed {
                        confirm_id,
                        approved,
                        waited_ms,
                    });
                }
            }
            HostCommand::TaskAction { kind, task_id } => {
                self.with_client(|c| c.task_action(kind, &task_id));
            }
            HostCommand::AudioBegin => {
                // The user pressed talk: a new request (Mac `startListening`
                // -> `resumeInput`). Only this resumes; AudioEnd never does.
                // With no session, it is tried now (Mac `connect()`), and
                // this recording waits for the next press.
                self.talk_unheard = self.live.is_none();
                match self.live.as_mut() {
                    Some(l) => resume_after_stop(l),
                    None if self.spec.is_some() && self.retry_at.is_none() => self.retry_at = Some(now),
                    None => {}
                }
            }
            HostCommand::AudioChunk(pcm) => {
                let Some(l) = self.live.as_ref() else {
                    return; // the talk ends with AudioEnd, which says so
                };
                if self.talk_unheard && !l.live_on {
                    return; // begun before the session: AudioEnd says so
                }
                if l.client.stopped() && !l.live_on {
                    return; // a recording the user stopped goes nowhere
                }
                self.with_client(|c| c.send_audio(&pcm));
            }
            HostCommand::AudioEnd { pointer: p } => {
                if std::mem::take(&mut self.talk_unheard) && self.live.is_some() {
                    // The session opened while it recorded: only part of it
                    // reached the brain, so nothing is planned from it.
                    self.post(HostEvent::Notice(TALK_AGAIN.into()));
                    return;
                }
                let Some(l) = self.live.as_mut() else {
                    self.post(HostEvent::Notice(NOT_CONNECTED.into()));
                    return;
                };
                if l.client.stopped() {
                    // Stopped since the press (Esc twice, Stop, a takeover):
                    // an automatic end (the cap, a stall, the release) is not
                    // a new request, so nothing is planned from it.
                    return;
                }
                l.task_active = true;
                self.with_client(|c| c.audio_end(point(p)));
            }
            HostCommand::LiveStart { provider, speak } => {
                self.talk_unheard = false; // Live's audio is its own
                // Live after a stop: the user asked again, so frames and
                // commands flow again (Mac `startLive` clears `stopped`).
                if let Some(l) = self.live.as_mut() {
                    resume_after_stop(l);
                }
                self.with_client(|c| c.live_start(provider.as_deref(), speak));
            }
            HostCommand::LiveStop => {
                if let Some(l) = self.live.as_mut() {
                    l.live_fps = None;
                    l.live_on = false;
                }
                self.with_client(|c| c.live_stop());
            }
            HostCommand::SetMemory(text) => {
                if let Some(s) = self.spec.as_mut() {
                    s.memory = Some(text);
                }
                self.send_memory();
            }
            HostCommand::InsertAnswer(text) => {
                // Insert after a stop is a new request (Mac `insertAnswer`
                // calls `resumeInput`).
                if let Some(l) = self.live.as_mut() {
                    resume_after_stop(l);
                }
                self.with_client(|c| c.insert_answer(&text));
            }
            HostCommand::DrawEvent { kind, ids, by_user } => match draw_event(&kind, ids, by_user) {
                Some(e) => self.with_client(|c| c.draw_event(&e)),
                None => self.post(HostEvent::Notice(format!("unknown drawing event {kind:?}"))),
            },
            HostCommand::SetDriveConsent(on) => self.set_drive_consent(on, now),
        }
    }

    /// Run `f` on the open client; a send error ends the session.
    fn with_client(&mut self, f: impl FnOnce(&mut Client<F::T>) -> Result<(), String>) {
        if let Some(l) = self.live.as_mut() {
            let r = f(&mut l.client);
            self.check(r);
        }
    }

    /// A failed send means the connection is gone.
    fn check(&mut self, r: Result<(), String>) {
        if let Err(e) = r {
            self.lost(&e);
        }
    }

    fn send_text(&mut self, text: &str, flags: InputFlags) {
        let Some(l) = self.live.as_mut() else { return };
        // New text after a stop: the next task may act again.
        resume_after_stop(l);
        match l.client.send_input(text, flags) {
            Ok(()) => l.task_active = true,
            Err(e) if e.contains("never go together") => self.post(HostEvent::Error {
                code: "bad_input".into(),
                message: e,
                speech_fallback: false,
            }),
            Err(e) => {
                // The connection is gone: the request waits for the next
                // session instead of being lost.
                self.queue.push_front(Queued {
                    text: text.to_string(),
                    flags,
                });
                self.lost(&e);
            }
        }
    }

    fn send_memory(&mut self) {
        let memory = self.spec.as_ref().and_then(|s| s.memory.clone());
        if let Some(m) = memory {
            self.with_client(|c| c.set_memory(&m));
        }
    }

    fn set_drive_consent(&mut self, on: bool, now: u64) {
        let Some(spec) = self.spec.as_mut() else { return };
        if spec.drive_consent == on {
            return;
        }
        spec.drive_consent = on;
        if spec.mode != Mode::Drive {
            return;
        }
        if !on {
            // Revoked: the brain hears it at once, then the session falls
            // back to Background.
            spec.mode = Mode::Background;
            if let Some(l) = self.live.as_mut() {
                l.client.cfg.drive_consent = false;
                let _ = l.client.release_input();
                let mut state = build_state(
                    l.probe.sample(),
                    &l.client.cfg.scope,
                    l.client.frames_held(),
                    l.last_cmd.as_deref(),
                );
                state.drive_consent = Some(false);
                let _ = l.client.send_client_state(state);
            }
        }
        if self.live.is_some() {
            self.close();
            self.retry_at = Some(now);
        }
    }

    /// End the open session (if any): a shown confirmation closes as a no,
    /// the client lets go of what it holds as it drops.
    fn close(&mut self) {
        if let Some(mut l) = self.live.take() {
            if let Some(s) = l.shown.take() {
                self.post(HostEvent::ConfirmClosed {
                    confirm_id: s.confirm_id,
                    approved: false,
                    waited_ms: self.clock.now_ms().saturating_sub(s.asked_ms),
                });
            }
            let _ = l.client.release_input();
        }
    }

    /// The connection dropped: close, say why, try again after the backoff.
    fn lost(&mut self, why: &str) {
        let had = self.live.is_some();
        self.close();
        if self.spec.is_none() {
            self.set_status(ConnStatus::Off);
            return;
        }
        self.was_ready |= had;
        self.set_status(ConnStatus::Unreachable(plain_reason(why)));
        let wait = self.backoff.next().as_millis() as u64;
        self.retry_at = Some(self.clock.now_ms() + wait);
    }

    /// One turn of the loop after the commands.
    pub fn tick(&mut self) {
        self.tick_once();
        self.sync_queued();
    }

    fn tick_once(&mut self) {
        if self.live.is_none() {
            if let Some(at) = self.retry_at
                && self.clock.now_ms() >= at
                && self.spec.is_some()
            {
                self.retry_at = None;
                self.connect();
            }
            return;
        }
        self.session_turn();
    }

    fn connect(&mut self) {
        let Some(spec) = self.spec.clone() else { return };
        self.set_status(ConnStatus::Connecting);
        let opened = match self.factory.open(&spec) {
            Ok(o) => o,
            Err(e) => return self.lost(&e),
        };
        let mut client = opened.client;
        let created = match client.start(self.opts.start_timeout) {
            Ok(c) => c,
            Err(e) => return self.lost(&e),
        };
        self.post(HostEvent::Created(SessionInfo {
            provider: created.provider.clone(),
            decider: created.decider.clone(),
            stt: created.stt.clone(),
            voice_local: created.voice_local.unwrap_or(false),
            routines: created.routines.unwrap_or(false),
        }));
        // Nothing more goes out before the user accepted the recipients.
        if let Err(why) = consent_bridge::check(
            self.opts.consent_path.clone(),
            &created,
            &spec.brain_url,
            &spec.capture,
            self.asker.clone(),
        ) {
            drop(client);
            self.retry_at = None;
            self.queue.clear();
            self.set_status(ConnStatus::Off);
            self.post(HostEvent::Error {
                code: "consent".into(),
                message: plain_reason(&why),
                speech_fallback: false,
            });
            return;
        }
        self.live = Some(Live {
            client,
            probe: opened.probe,
            cadence: Cadence::new(),
            poll: StatePoll::default(),
            last_state: None,
            task_active: false,
            live_fps: None,
            live_on: false,
            just_acked: false,
            shown: None,
            stop_said: false,
            takeover_said: false,
            last_cmd: None,
            capture_error: None,
        });
        // memory.set first, then what was typed while connecting.
        self.send_memory();
        while self.live.is_some() {
            let Some(q) = self.queue.pop_front() else { break };
            self.send_text(&q.text, q.flags);
        }
        if self.live.is_none() {
            return; // the connection dropped while flushing
        }
        self.backoff.reset();
        self.set_status(ConnStatus::Ready);
        if self.was_ready {
            self.post(HostEvent::Notice(RECONNECTED.into()));
        }
        self.was_ready = true;
    }

    fn session_turn(&mut self) {
        let now = self.clock.now_ms();
        let pump = self.opts.pump;
        let Some(l) = self.live.as_mut() else { return };
        if let Err(e) = l.client.poll_user() {
            return self.lost(&e);
        }
        let event = match l.client.pump(pump) {
            Ok(e) => e,
            Err(e) => return self.lost(&e),
        };
        if let Some(e) = event {
            self.on_brain(e);
        }
        let Some(l) = self.live.as_mut() else { return };
        // Esc twice or a takeover seen by the session itself.
        if l.client.stopped() && !l.stop_said {
            l.stop_said = true;
            l.task_active = false;
            self.sink.post(HostEvent::Stopped { by_user: true });
        }
        if l.client.takeover_pending() && !l.takeover_said {
            l.takeover_said = true;
            self.sink.post(HostEvent::TookOver);
        } else if !l.client.takeover_pending() {
            l.takeover_said = false;
        }
        if let Some(r) = l.client.results.last() {
            l.last_cmd = Some(r.cmd_id.clone());
        }
        l.client.results.clear();
        l.client.said.clear();
        l.client.labels.clear();
        self.confirm_turn(now);
        self.capture_turn(now);
        self.state_turn(now);
        // The session's local notes were read (capture_turn): drop them, so
        // a session that lasts all day does not grow.
        if let Some(l) = self.live.as_mut() {
            l.client.log.clear();
        }
    }

    /// Forward a waiting confirmation once, enforce the UI's shorter
    /// countdown, and close one the session denied by itself.
    fn confirm_turn(&mut self, now: u64) {
        let cap = self.spec.as_ref().map_or(10, |s| s.confirm_cap_s);
        let Some(l) = self.live.as_mut() else { return };
        let pending = l
            .client
            .pending_confirm()
            .map(|p| (p.confirm_id.clone(), p.cmd_id.clone(), p.summary.clone(), p.countdown_s));
        let mut closed = None;
        let mut prompt = None;
        let mut deny = None;
        match (pending, l.shown.clone()) {
            (Some((id, cmd_id, summary, secs)), shown) if shown.as_ref().map(|s| &s.confirm_id) != Some(&id) => {
                if let Some(s) = shown {
                    closed = Some((s.confirm_id, now.saturating_sub(s.asked_ms)));
                }
                let countdown_s = shown_countdown(secs, cap);
                l.shown = Some(Shown {
                    confirm_id: id.clone(),
                    asked_ms: now,
                    deadline_ms: now + countdown_s as u64 * 1000,
                });
                prompt = Some(ConfirmPrompt {
                    confirm_id: id,
                    cmd_id,
                    summary,
                    countdown_s,
                });
            }
            (Some(_), Some(s)) if now >= s.deadline_ms => deny = Some(s),
            (None, Some(s)) => {
                l.shown = None;
                closed = Some((s.confirm_id, now.saturating_sub(s.asked_ms)));
            }
            _ => {}
        }
        if let Some((confirm_id, waited_ms)) = closed {
            self.post(HostEvent::ConfirmClosed {
                confirm_id,
                approved: false,
                waited_ms,
            });
        }
        if let Some(p) = prompt {
            self.post(HostEvent::Confirm(p));
        }
        if let Some(s) = deny {
            self.handle(HostCommand::ConfirmReply {
                confirm_id: s.confirm_id,
                approved: false,
                source: ConfirmSource::Timeout,
            });
        }
    }

    fn capture_turn(&mut self, now: u64) {
        let Some(l) = self.live.as_mut() else { return };
        if l.client.stopped() || !l.cadence.next_capture(now, l.task_active, l.live_fps, l.just_acked) {
            return;
        }
        l.just_acked = false;
        let r = l.client.capture_once();
        // A Private-mode app that closed trips the frame guard for good:
        // reopen (binding the new instance) instead of sharing anything else.
        let gone = l.client.log.iter().any(|e| e.starts_with("capture stopped"));
        match r {
            Ok(_) => l.capture_error = None,
            Err(e) if l.capture_error.as_ref() != Some(&e) => {
                l.capture_error = Some(e.clone());
                self.post(HostEvent::Error {
                    code: "capture".into(),
                    message: e,
                    speech_fallback: false,
                });
            }
            Err(_) => {}
        }
        if gone {
            self.post(HostEvent::Notice(TARGET_GONE.into()));
            self.lost("the shared app closed");
        }
    }

    fn state_turn(&mut self, now: u64) {
        let Some(l) = self.live.as_mut() else { return };
        if !l.poll.due(now) {
            return;
        }
        let mut state = build_state(
            l.probe.sample(),
            &l.client.cfg.scope,
            l.client.frames_held(),
            l.last_cmd.as_deref(),
        );
        state.drive_consent = (l.client.cfg.mode == Mode::Drive).then_some(l.client.cfg.drive_consent);
        let Some(state) = diff_state(&l.last_state, state) else {
            return;
        };
        l.last_state = Some(state.clone());
        let r = l.client.send_client_state(state);
        self.check(r);
    }

    /// Map one brain event to what the UI hears.
    fn on_brain(&mut self, e: BrainEvent) {
        let Some(l) = self.live.as_mut() else { return };
        let out = match e {
            BrainEvent::Label(label) => {
                if matches!(label.label.as_str(), "Paused" | "Listening") {
                    l.task_active = false;
                }
                Some(HostEvent::Label {
                    label: label.label,
                    detail: label.detail,
                })
            }
            BrainEvent::Say(s) => Some(HostEvent::Say(s.text)),
            BrainEvent::TaskUpdated(t) => {
                if t.state == "active" {
                    l.task_active = true;
                }
                Some(HostEvent::Task(TaskUpdate {
                    task_id: t.task_id,
                    state: t.state,
                    title: t.title,
                    notes: t.notes,
                    origin: t.origin,
                }))
            }
            BrainEvent::ClockReport(c) => Some(HostEvent::Clock(c)),
            BrainEvent::SafetyStarted(s) => Some(safety_started(&l.client, s)),
            BrainEvent::SafetyFinished(s) => Some(HostEvent::SafetyFinished {
                cmd_id: s.cmd_id,
                outcome: s
                    .outcome
                    .and_then(|o| serde_json::to_value(o).ok())
                    .and_then(|v| v.as_str().map(str::to_string)),
                reason: s.reason,
                withdrawn: s.withdrawn.unwrap_or(false),
            }),
            BrainEvent::InkDraw(ink) => ink_op(&ink, l.client.latest_mapping().as_ref()).map(HostEvent::Draw),
            BrainEvent::LiveState(s) => {
                l.live_fps = if s.on { s.fps } else { None };
                l.live_on = s.on;
                Some(HostEvent::Live(s))
            }
            BrainEvent::LiveTranscript(t) => Some(HostEvent::Transcript(t)),
            BrainEvent::LiveActivity(a) => Some(HostEvent::Activity(a)),
            BrainEvent::VoiceOut(pcm) => Some(HostEvent::VoicePcm(pcm)),
            BrainEvent::Error(e) => Some(HostEvent::Error {
                code: e.code,
                message: e.message,
                speech_fallback: e.speech_fallback.unwrap_or(false),
            }),
            BrainEvent::Commands(_) => {
                // Results went out: look again at once, so the next frame
                // shows what the commands did.
                l.just_acked = true;
                l.task_active = true;
                None
            }
            BrainEvent::SessionCreated(_)
            | BrainEvent::ConfirmRequest(_)
            | BrainEvent::AxQuery(_)
            | BrainEvent::Other(_) => None,
        };
        if let Some(e) = out {
            self.post(e);
        }
    }
}

/// The flight preview's target: frame pixels of `frame_seq` (or the newest
/// frame) in global pixels.
fn safety_started<T: freefall_client_core::transport::Transport>(c: &Client<T>, s: SafetyEvent) -> HostEvent {
    let target = s.target.as_ref().and_then(|t| {
        let mapped = match s.frame_seq {
            Some(seq) => c.to_global(seq, t.x, t.y),
            None => c.latest_mapping().map(|m| frame_to_global(&m, t.x, t.y)),
        };
        mapped.map(|(x, y)| GlobalPoint { x, y })
    });
    HostEvent::SafetyStarted {
        cmd_id: s.cmd_id,
        target,
    }
}

/// The session worker on its own thread.
pub struct Host {
    tx: Sender<HostCommand>,
    join: Option<JoinHandle<()>>,
    status: Arc<Mutex<ConnStatus>>,
    queued: Arc<AtomicUsize>,
}

impl Host {
    /// Start the worker with the default options (consent kept in
    /// `~/.freefall/client-consent.json`).
    pub fn spawn<F: SessionFactory>(
        f: F,
        sink: Box<dyn UiSink>,
        clock: Box<dyn Clock>,
        consent: Box<dyn ConsentAsker>,
    ) -> Host {
        Host::spawn_with(f, sink, clock, consent, HostOptions::default())
    }

    pub fn spawn_with<F: SessionFactory>(
        f: F,
        sink: Box<dyn UiSink>,
        clock: Box<dyn Clock>,
        consent: Box<dyn ConsentAsker>,
        opts: HostOptions,
    ) -> Host {
        let (tx, rx) = channel::<HostCommand>();
        let status = Arc::new(Mutex::new(ConnStatus::Off));
        let shared = status.clone();
        let queued = Arc::new(AtomicUsize::new(0));
        let shared_queued = queued.clone();
        let join = std::thread::Builder::new()
            .name("freefall-session".into())
            .spawn(move || {
                let mut w = Worker::new(f, sink, clock, consent, opts);
                w.status = shared;
                w.queued = shared_queued;
                // Each command and tick on its own: a panic closes the
                // session (input released) instead of ending this thread.
                while !w.is_done() {
                    match rx.recv_timeout(w.wait_hint()) {
                        Ok(c) => {
                            guarded(&mut w, |w| w.handle(c));
                            while let Ok(c) = rx.try_recv() {
                                guarded(&mut w, |w| w.handle(c));
                            }
                        }
                        Err(RecvTimeoutError::Timeout) => {}
                        Err(RecvTimeoutError::Disconnected) => w.handle(HostCommand::Shutdown),
                    }
                    if w.is_done() {
                        break;
                    }
                    guarded(&mut w, |w| w.tick());
                }
            })
            .ok();
        Host {
            tx,
            join,
            status,
            queued,
        }
    }

    pub fn send(&self, c: HostCommand) {
        let _ = self.tx.send(c);
    }

    /// Stop the session (input released) and wait for the worker.
    pub fn shutdown(mut self) {
        self.stop_worker();
    }

    fn stop_worker(&mut self) {
        let _ = self.tx.send(HostCommand::Shutdown);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop_worker();
    }
}

/// A cloneable way to reach the worker (voice, pages, the overlay): the
/// command channel and the status, without the join handle.
#[derive(Clone)]
pub struct HostHandle {
    tx: Sender<HostCommand>,
    status: Arc<Mutex<ConnStatus>>,
    queued: Arc<AtomicUsize>,
}

impl Host {
    pub fn handle(&self) -> HostHandle {
        HostHandle {
            tx: self.tx.clone(),
            status: self.status.clone(),
            queued: self.queued.clone(),
        }
    }
}

impl HostApi for HostHandle {
    fn send(&self, c: HostCommand) {
        let _ = self.tx.send(c);
    }
    fn status(&self) -> ConnStatus {
        self.status.lock().map(|s| s.clone()).unwrap_or(ConnStatus::Off)
    }
    fn pending_text(&self) -> bool {
        self.queued.load(Ordering::SeqCst) > 0
    }
}

impl HostApi for Host {
    fn send(&self, c: HostCommand) {
        Host::send(self, c);
    }
    fn status(&self) -> ConnStatus {
        self.status.lock().map(|s| s.clone()).unwrap_or(ConnStatus::Off)
    }
    fn pending_text(&self) -> bool {
        self.queued.load(Ordering::SeqCst) > 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{CaptureChoice, ChannelSink, Features};
    use crate::host::consent_bridge::FixedAnswer;
    use crate::host::factory::{Opened, client_config};
    use crate::host::logs::tests::scratch;
    use crate::host::state_poll::StillProbe;
    use freefall_client_core::fakes;
    use freefall_client_core::privacy::CaptureScope;
    use freefall_client_core::protocol::ev;
    use freefall_client_core::transport::{Incoming, MemTransport, Transport, mem_pair};
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
    use std::sync::mpsc::Receiver;

    const T: Duration = Duration::from_millis(500);
    const APP: freefall_client_core::privacy::TargetBinding = freefall_client_core::privacy::TargetBinding {
        pid: 4242,
        start_time: 1,
    };

    thread_local! {
        static HANDLES: std::cell::RefCell<Option<fakes::FakeHandles>> = const { std::cell::RefCell::new(None) };
    }

    #[derive(Clone, Default)]
    struct FakeClock(Arc<AtomicU64>);
    impl Clock for FakeClock {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }
    impl FakeClock {
        fn advance(&self, ms: u64) {
            self.0.fetch_add(ms, Ordering::SeqCst);
        }
    }

    /// The brain's end of one session.
    struct Brain(MemTransport);

    impl Brain {
        fn say(&mut self, kind: &str, data: Value) {
            let env = json!({"type": kind, "id": "evt_b", "session": "s_1", "ts": 1.0, "data": data});
            self.0.send_text(env.to_string()).unwrap();
        }
        /// The next text event, skipping frames and the state.
        fn next(&mut self) -> (String, Value) {
            loop {
                match self.0.recv(T).unwrap().expect("the client sent nothing") {
                    Incoming::Text(t) => {
                        let v: Value = serde_json::from_str(&t).unwrap();
                        let kind = v["type"].as_str().unwrap().to_string();
                        if kind == ev::FRAME_META || kind == ev::CLIENT_STATE {
                            continue;
                        }
                        return (kind, v["data"].clone());
                    }
                    Incoming::Binary(_) => continue,
                    Incoming::Closed => panic!("closed"),
                }
            }
        }
        fn expect(&mut self, kind: &str) -> Value {
            let (k, d) = self.next();
            assert_eq!(k, kind, "{d}");
            d
        }
        /// Everything sent so far, frames and states included.
        fn drain(&mut self) -> Vec<(String, Value)> {
            let mut out = Vec::new();
            while let Ok(Some(m)) = self.0.recv(Duration::from_millis(20)) {
                match m {
                    Incoming::Text(t) => {
                        let v: Value = serde_json::from_str(&t).unwrap();
                        out.push((v["type"].as_str().unwrap().to_string(), v["data"].clone()));
                    }
                    Incoming::Binary(_) => out.push(("media".into(), Value::Null)),
                    Incoming::Closed => {
                        out.push(("closed".into(), Value::Null));
                        break;
                    }
                }
            }
            out
        }
        fn closed(&mut self) -> bool {
            for _ in 0..50 {
                match self.0.recv(Duration::from_millis(20)) {
                    Ok(Some(Incoming::Closed)) => return true,
                    Ok(_) => continue,
                    Err(_) => return true,
                }
            }
            false
        }
    }

    /// Opens sessions over an in-memory pair; the brain end goes to the test.
    struct MemFactory {
        brains: Sender<Brain>,
        fail: Arc<AtomicU32>,
    }

    impl SessionFactory for MemFactory {
        type T = MemTransport;
        fn open(&mut self, spec: &SessionSpec) -> Result<Opened<MemTransport>, String> {
            let fails = self.fail.load(Ordering::SeqCst);
            if fails > 0 {
                self.fail.store(fails - 1, Ordering::SeqCst);
                return Err("cannot reach the brain: connection refused (os error 10061)".into());
            }
            let (client_end, brain_end) = mem_pair();
            let mut brain = Brain(brain_end);
            brain.say(ev::SESSION_CREATED, json!({"session": "s_1", "brain": "freefall/0.3"}));
            let _ = self.brains.send(brain);
            let (scope, binding) = match &spec.capture {
                CaptureChoice::WholeScreen { display } => (CaptureScope::FullScreen { display: *display }, None),
                CaptureChoice::App { exe } => (
                    CaptureScope::Private {
                        display: 1,
                        binding: APP,
                        name: exe.clone(),
                    },
                    Some(APP),
                ),
            };
            let (backends, handles) = fakes::backends(binding);
            // The worker runs on the test's thread: the test reaches the
            // fakes (Rc, not Send) through a thread local.
            HANDLES.with(|h| *h.borrow_mut() = Some(handles));
            Ok(Opened {
                client: Client::new(client_config(spec, scope), client_end, backends),
                probe: Box::new(StillProbe),
            })
        }
    }

    struct Rig {
        w: Worker<MemFactory>,
        brains: Receiver<Brain>,
        events: Receiver<HostEvent>,
        clock: FakeClock,
        fail: Arc<AtomicU32>,
        dir: PathBuf,
    }

    impl Rig {
        fn new(name: &str, consent: bool) -> Rig {
            let (btx, brains) = channel();
            let (etx, events) = channel();
            let fail = Arc::new(AtomicU32::new(0));
            let clock = FakeClock::default();
            clock.advance(1_000_000);
            let dir = scratch(name);
            let opts = HostOptions {
                consent_path: Some(dir.join("client-consent.json")),
                start_timeout: Duration::from_secs(2),
                pump: Duration::from_millis(20),
                idle_wait: Duration::from_millis(20),
            };
            let w = Worker::new(
                MemFactory {
                    brains: btx,
                    fail: fail.clone(),
                },
                Box::new(ChannelSink(Mutex::new(etx))),
                Box::new(clock.clone()),
                Box::new(FixedAnswer(consent)),
                opts,
            );
            Rig {
                w,
                brains,
                events,
                clock,
                fail,
                dir,
            }
        }
        fn brain(&self) -> Brain {
            self.brains.recv_timeout(T).expect("no session opened")
        }
        fn events(&self) -> Vec<HostEvent> {
            self.events.try_iter().collect()
        }
        fn ticks(&mut self, n: usize) {
            for _ in 0..n {
                self.w.tick();
            }
        }
        /// Connect with `spec` and return the brain, past session.create.
        fn open(&mut self, spec: SessionSpec) -> (Brain, Value) {
            self.w.handle(HostCommand::Connect(spec));
            self.w.tick();
            let mut b = self.brain();
            let create = b.expect(ev::SESSION_CREATE);
            (b, create)
        }
    }

    impl Drop for Rig {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn spec() -> SessionSpec {
        SessionSpec {
            brain_url: "ws://127.0.0.1:8765/v1/session".into(),
            owner_token: None,
            mode: Mode::DryRun,
            drive_consent: false,
            capture: CaptureChoice::WholeScreen { display: 1 },
            confirmations: true,
            confirm_cap_s: 10,
            include_own_windows: false,
            app_notes: true,
            features: Features {
                voice_out: true,
                ..Features::default()
            },
            memory: Some("likes tea".into()),
            speed: None,
            overlay_style: None,
            pointer_tolerance: Default::default(),
        }
    }

    fn statuses(events: &[HostEvent]) -> Vec<ConnStatus> {
        events
            .iter()
            .filter_map(|e| match e {
                HostEvent::Status(s) => Some(s.clone()),
                _ => None,
            })
            .collect()
    }

    fn text(t: &str) -> HostCommand {
        HostCommand::SendText {
            text: t.into(),
            replay: false,
            spoken: false,
            pointer: None,
        }
    }

    #[test]
    fn a_panic_closes_the_session_and_reopens_it_a_few_times_only() {
        let mut r = Rig::new("panic", true);
        let (_b, _) = r.open(spec());
        r.events();
        guarded(&mut r.w, |_| panic!("a bug in a command"));
        assert_eq!(
            statuses(&r.events()),
            [ConnStatus::Unreachable(plain_reason(INTERNAL_ERROR))],
            "said, and the session is retried after the backoff"
        );
        assert!(r.w.retry_at.is_some() && r.w.spec.is_some());
        // The worker still takes commands.
        r.w.handle(HostCommand::Disconnect);
        assert_eq!(statuses(&r.events()), [ConnStatus::Off]);
        // A fault that repeats stops the retries.
        r.w.handle(HostCommand::Connect(spec()));
        for _ in 0..MAX_PANICS {
            guarded(&mut r.w, |_| panic!("again"));
        }
        assert!(r.w.spec.is_none() && r.w.retry_at.is_none(), "no loop");
        assert_eq!(
            r.w.status_handle().lock().unwrap().clone(),
            ConnStatus::Unreachable(INTERNAL_ERROR.into())
        );
    }

    #[test]
    fn a_stop_or_disconnect_empties_the_shared_queue_count() {
        let mut r = Rig::new("queue-count", true);
        let queued = r.w.queued_handle();
        r.w.handle(text("one"));
        assert_eq!(queued.load(Ordering::SeqCst), 1);
        r.w.handle(HostCommand::Stop);
        assert_eq!(queued.load(Ordering::SeqCst), 0, "a stop drops waiting text");
        r.w.handle(text("two"));
        r.w.handle(HostCommand::Disconnect);
        assert_eq!(queued.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn queued_text_goes_out_after_memory_once_the_session_opens() {
        let mut r = Rig::new("queue", true);
        let queued = r.w.queued_handle();
        r.w.handle(text("before any spec"));
        assert!(matches!(&r.events()[..], [HostEvent::Notice(n)] if n == NOT_CONNECTED));
        r.w.handle(text("open notepad"));
        // The UI's install gate sees the waiting text (Mac `pendingText`).
        assert_eq!(queued.load(Ordering::SeqCst), 2);
        let (mut b, create) = r.open(spec());
        assert_eq!(queued.load(Ordering::SeqCst), 0, "sent once the session opened");
        assert_eq!(
            create["client"].as_str().unwrap().split('/').next(),
            Some("freefall-app")
        );
        assert_eq!(create["platform"], "windows");
        assert_eq!(create["confirmations"], true);
        assert!(create["capabilities"].as_array().unwrap().contains(&json!("voice.out")));
        assert_eq!(b.expect(ev::MEMORY_SET)["text"], "likes tea");
        assert_eq!(b.expect(ev::INPUT_TEXT_APPEND)["text"], "before any spec");
        assert_eq!(b.expect(ev::INPUT_TEXT_APPEND)["text"], "open notepad");
        let ev = r.events();
        assert_eq!(statuses(&ev), [ConnStatus::Connecting, ConnStatus::Ready]);
        assert!(ev.iter().any(|e| matches!(e, HostEvent::Created(_))));
        assert!(!ev.iter().any(|e| matches!(e, HostEvent::Notice(n) if n == RECONNECTED)));
        // The first turn looks at the screen and reports the state.
        r.ticks(1);
        let sent = b.drain();
        assert!(sent.iter().any(|(k, _)| k == "media"), "{sent:?}");
        assert!(sent.iter().any(|(k, _)| k == ev::FRAME_META));
        assert!(sent.iter().any(|(k, _)| k == ev::CLIENT_STATE));
        assert_eq!(r.w.status_handle().lock().unwrap().clone(), ConnStatus::Ready);
    }

    #[test]
    fn one_session_serves_many_tasks() {
        let mut r = Rig::new("tasks", true);
        let (mut b, _) = r.open(spec());
        b.expect(ev::MEMORY_SET);
        r.ticks(1);
        b.drain();
        for (i, words) in ["first task", "second task"].iter().enumerate() {
            r.w.handle(text(words));
            assert_eq!(b.expect(ev::INPUT_TEXT_APPEND)["text"], *words);
            b.say(ev::LABEL_UPDATED, json!({"label": "Working", "detail": "step 1"}));
            b.say(
                ev::TASK_UPDATED,
                json!({"task_id": i + 1, "state": "active", "title": words, "origin": "user"}),
            );
            b.say(ev::SAY, json!({"text": "done"}));
            b.say(
                ev::TASK_UPDATED,
                json!({"task_id": i + 1, "state": "done", "title": words, "notes": "ok"}),
            );
            b.say(ev::LABEL_UPDATED, json!({"label": "Paused"}));
            r.ticks(8);
        }
        assert!(r.brains.try_recv().is_err(), "no second session");
        let ev = r.events();
        let tasks: Vec<(String, String)> = ev
            .iter()
            .filter_map(|e| match e {
                HostEvent::Task(t) => Some((t.task_id.clone(), t.state.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(
            tasks,
            [
                ("1".into(), "active".into()),
                ("1".into(), "done".into()),
                ("2".into(), "active".into()),
                ("2".into(), "done".into())
            ]
        );
        assert_eq!(
            ev.iter()
                .filter(|e| matches!(e, HostEvent::Say(s) if s == "done"))
                .count(),
            2
        );
        assert!(ev.iter().any(|e| matches!(e, HostEvent::Label { label, detail } if label == "Working" && detail.as_deref() == Some("step 1"))));
        let notes = ev.iter().find_map(|e| match e {
            HostEvent::Task(t) if t.state == "done" => Some(t.notes.clone()),
            _ => None,
        });
        assert_eq!(notes.unwrap(), ["ok"]);
    }

    #[test]
    fn confirmations_round_trip_with_the_ui_countdown() {
        let mut s = spec();
        s.confirm_cap_s = 3;
        let mut r = Rig::new("confirm", true);
        let (mut b, _) = r.open(s);
        b.expect(ev::MEMORY_SET);
        r.ticks(1);
        b.drain();
        r.events();
        // The user clicks Now.
        b.say(
            ev::CONFIRM_REQUEST,
            json!({"confirm_id": "k1", "cmd_id": "c1", "summary": "Send it?", "countdown_s": 30}),
        );
        r.ticks(2);
        let ev = r.events();
        let p = ev
            .iter()
            .find_map(|e| match e {
                HostEvent::Confirm(p) => Some(p.clone()),
                _ => None,
            })
            .expect("the UI was asked");
        assert_eq!((p.confirm_id.as_str(), p.countdown_s), ("k1", 3));
        assert_eq!(p.summary, "Send it?");
        r.clock.advance(1200);
        r.w.handle(HostCommand::ConfirmReply {
            confirm_id: "k1".into(),
            approved: true,
            source: ConfirmSource::Click,
        });
        let reply = b.expect(ev::CONFIRM_REPLY);
        assert_eq!(
            (reply["confirm_id"].as_str(), reply["approved"].as_bool()),
            (Some("k1"), Some(true))
        );
        assert!(r.events().iter().any(|e| matches!(e,
            HostEvent::ConfirmClosed { confirm_id, approved: true, waited_ms: 1200 } if confirm_id == "k1")));
        // A yes from a timeout never counts.
        b.say(
            ev::CONFIRM_REQUEST,
            json!({"confirm_id": "k2", "summary": "Again?", "countdown_s": 30}),
        );
        r.ticks(2);
        r.w.handle(HostCommand::ConfirmReply {
            confirm_id: "k2".into(),
            approved: true,
            source: ConfirmSource::Timeout,
        });
        assert_eq!(b.expect(ev::CONFIRM_REPLY)["approved"], false);
        // Nor does one from a key: the global hook hears every app's keys.
        b.say(
            ev::CONFIRM_REQUEST,
            json!({"confirm_id": "k2b", "summary": "Again?", "countdown_s": 30}),
        );
        r.ticks(2);
        r.clock.advance(1200);
        r.w.handle(HostCommand::ConfirmReply {
            confirm_id: "k2b".into(),
            approved: true,
            source: ConfirmSource::Key,
        });
        assert_eq!(b.expect(ev::CONFIRM_REPLY)["approved"], false);
        // Nobody answers: the UI's 3 s run out first and it is a no.
        b.say(
            ev::CONFIRM_REQUEST,
            json!({"confirm_id": "k3", "summary": "Pay?", "countdown_s": 30}),
        );
        r.ticks(2);
        r.events();
        r.clock.advance(3000);
        r.ticks(1);
        let reply = b.expect(ev::CONFIRM_REPLY);
        assert_eq!(
            (reply["confirm_id"].as_str(), reply["approved"].as_bool()),
            (Some("k3"), Some(false))
        );
        assert!(r.events().iter().any(|e| matches!(e,
            HostEvent::ConfirmClosed { confirm_id, approved: false, waited_ms: 3000 } if confirm_id == "k3")));
        // The task ends while one waits: the session denies it, the UI hears.
        b.say(
            ev::CONFIRM_REQUEST,
            json!({"confirm_id": "k4", "summary": "Delete?", "countdown_s": 30}),
        );
        r.ticks(2);
        b.say(ev::LABEL_UPDATED, json!({"label": "Paused"}));
        r.ticks(3);
        assert_eq!(b.expect(ev::CONFIRM_REPLY)["approved"], false);
        assert!(r.events().iter().any(|e| matches!(e,
            HostEvent::ConfirmClosed { confirm_id, approved: false, .. } if confirm_id == "k4")));
    }

    #[test]
    fn a_dropped_session_reconnects_with_backoff() {
        let mut r = Rig::new("reconnect", true);
        let (b, _) = r.open(spec());
        r.events();
        drop(b);
        r.ticks(2);
        let ev = r.events();
        assert!(
            matches!(statuses(&ev).last(), Some(ConnStatus::Unreachable(why)) if why.contains("closed")),
            "{ev:?}"
        );
        assert!(!r.w.is_open());
        // Not before the first second.
        r.clock.advance(999);
        r.ticks(1);
        assert!(r.brains.try_recv().is_err());
        // The brain refuses once: the next wait is two seconds.
        r.fail.store(1, Ordering::SeqCst);
        r.clock.advance(1);
        r.ticks(1);
        assert!(
            matches!(statuses(&r.events()).last(), Some(ConnStatus::Unreachable(why)) if why.contains("not running"))
        );
        r.clock.advance(1999);
        r.ticks(1);
        assert!(r.brains.try_recv().is_err());
        r.clock.advance(1);
        r.ticks(1);
        let mut b = r.brain();
        b.expect(ev::SESSION_CREATE);
        b.expect(ev::MEMORY_SET);
        let ev = r.events();
        assert_eq!(statuses(&ev), [ConnStatus::Connecting, ConnStatus::Ready]);
        assert!(ev.iter().any(|e| matches!(e, HostEvent::Notice(n) if n == RECONNECTED)));
        // Text typed while it was down waits for the session, then goes out.
        drop(b);
        r.ticks(2);
        r.w.handle(text("still there?"));
        r.clock.advance(1000);
        r.ticks(1);
        let mut b = r.brain();
        b.expect(ev::SESSION_CREATE);
        b.expect(ev::MEMORY_SET);
        assert_eq!(b.expect(ev::INPUT_TEXT_APPEND)["text"], "still there?");
    }

    #[test]
    fn stop_nacks_then_the_next_text_resumes() {
        let mut r = Rig::new("stop", true);
        let (mut b, _) = r.open(spec());
        b.expect(ev::MEMORY_SET);
        r.ticks(1);
        let seq = b
            .drain()
            .iter()
            .find(|(k, _)| k == ev::FRAME_META)
            .map(|(_, d)| d["seq"].as_u64().unwrap())
            .unwrap();
        r.events();
        r.w.handle(HostCommand::Stop);
        let nack = b.expect(ev::INPUT_NACK);
        assert_eq!(nack["scope"], "escape");
        assert!(
            r.events()
                .iter()
                .any(|e| matches!(e, HostEvent::Stopped { by_user: true }))
        );
        // Stopped: commands are refused and no frame goes out.
        b.say(
            ev::COMMANDS,
            json!({"cmds": [{"cmd_id": "c1", "line": "click 5 5", "frame_seq": seq}]}),
        );
        r.ticks(2);
        let results = b.expect(ev::COMMAND_RESULTS);
        assert_eq!(results["results"][0]["ok"], false);
        r.clock.advance(5000);
        r.ticks(1);
        assert!(!b.drain().iter().any(|(k, _)| k == "media"), "no frame while stopped");
        // New text clears the stop.
        r.w.handle(text("try again"));
        assert_eq!(b.expect(ev::INPUT_TEXT_APPEND)["text"], "try again");
        b.say(
            ev::COMMANDS,
            json!({"cmds": [{"cmd_id": "c2", "line": "click 5 5", "frame_seq": seq}]}),
        );
        r.ticks(2);
        let results = b.expect(ev::COMMAND_RESULTS);
        assert_eq!(results["results"][0]["ok"], true, "{results}");
        assert_eq!(results["results"][0]["observed"]["via"], "dry-run");
        // An ack makes the next look come at once.
        r.clock.advance(150);
        r.ticks(1);
        assert!(b.drain().iter().any(|(k, _)| k == "media"));
    }

    /// Opens a session, stops it, and returns the brain and a frame seq.
    fn stopped(r: &mut Rig) -> (Brain, u64) {
        let (mut b, _) = r.open(spec());
        b.expect(ev::MEMORY_SET);
        r.ticks(1);
        let seq = b
            .drain()
            .iter()
            .find(|(k, _)| k == ev::FRAME_META)
            .map(|(_, d)| d["seq"].as_u64().unwrap())
            .unwrap();
        r.w.handle(HostCommand::Stop);
        b.expect(ev::INPUT_NACK);
        r.events();
        (b, seq)
    }

    #[test]
    fn a_stop_during_push_to_talk_is_not_undone_by_audio_end() {
        let mut r = Rig::new("talk-stop", true);
        let (mut b, _) = r.open(spec());
        b.expect(ev::MEMORY_SET);
        r.ticks(1);
        let seq = b
            .drain()
            .iter()
            .find(|(k, _)| k == ev::FRAME_META)
            .map(|(_, d)| d["seq"].as_u64().unwrap())
            .unwrap();
        // The mic button (a toggle) records; then Esc twice / Stop.
        r.w.handle(HostCommand::AudioBegin);
        r.w.handle(HostCommand::AudioChunk(vec![0; 1920]));
        assert!(b.drain().iter().any(|(k, _)| k == "media"), "talk audio flows");
        r.w.handle(HostCommand::Stop);
        b.expect(ev::INPUT_NACK);
        r.events();
        // Audio after the stop and an automatic end (the 120 s cap, a
        // stall, the release) neither reach the brain nor resume.
        r.w.handle(HostCommand::AudioChunk(vec![0; 1920]));
        r.w.handle(HostCommand::AudioEnd { pointer: None });
        r.ticks(1);
        let sent = b.drain();
        assert!(!sent.iter().any(|(k, _)| k == "media"), "{sent:?}");
        assert!(!sent.iter().any(|(k, _)| k == ev::INPUT_AUDIO_END), "{sent:?}");
        // Commands are still refused: the session did not resume.
        b.say(
            ev::COMMANDS,
            json!({"cmds": [{"cmd_id": "c1", "line": "click 5 5", "frame_seq": seq}]}),
        );
        r.ticks(2);
        let results = b.expect(ev::COMMAND_RESULTS);
        assert_eq!(results["results"][0]["ok"], false, "{results}");
        // A new press is a new request: audio and its end flow again.
        r.w.handle(HostCommand::AudioBegin);
        r.w.handle(HostCommand::AudioChunk(vec![0; 1920]));
        r.w.handle(HostCommand::AudioEnd { pointer: None });
        let sent = b.drain();
        assert!(sent.iter().any(|(k, _)| k == "media"), "{sent:?}");
        assert!(sent.iter().any(|(k, _)| k == ev::INPUT_AUDIO_END), "{sent:?}");
    }

    #[test]
    fn a_talk_begun_before_the_session_is_never_planned_from_its_tail() {
        let mut r = Rig::new("talk-unsessioned", true);
        // A spec, but no session yet (the brain is still starting).
        r.fail.store(1, Ordering::SeqCst);
        r.w.handle(HostCommand::Connect(spec()));
        r.w.tick();
        r.events();
        // The press asks for a session; its first chunks go nowhere.
        r.w.handle(HostCommand::AudioBegin);
        r.w.handle(HostCommand::AudioChunk(vec![0; 1920]));
        // The session opens while the user is still talking.
        r.clock.advance(60_000);
        r.ticks(1);
        let mut b = r.brain();
        b.expect(ev::SESSION_CREATE);
        b.drain();
        r.events();
        // The rest of that recording and its end are not sent: the brain
        // would plan from the tail of what was said.
        r.w.handle(HostCommand::AudioChunk(vec![0; 1920]));
        r.w.handle(HostCommand::AudioEnd { pointer: None });
        let sent = b.drain();
        assert!(!sent.iter().any(|(k, _)| k == "media"), "{sent:?}");
        assert!(!sent.iter().any(|(k, _)| k == ev::INPUT_AUDIO_END), "{sent:?}");
        assert!(
            r.events()
                .iter()
                .any(|e| matches!(e, HostEvent::Notice(n) if n == TALK_AGAIN))
        );
        // The next press, with the session open, is heard.
        r.w.handle(HostCommand::AudioBegin);
        r.w.handle(HostCommand::AudioChunk(vec![0; 1920]));
        r.w.handle(HostCommand::AudioEnd { pointer: None });
        let sent = b.drain();
        assert!(sent.iter().any(|(k, _)| k == "media"), "{sent:?}");
        assert!(sent.iter().any(|(k, _)| k == ev::INPUT_AUDIO_END), "{sent:?}");
        // Live's audio is never held back by a talk begun without a session.
        r.w.handle(HostCommand::Disconnect);
        r.w.handle(HostCommand::AudioBegin);
        let (mut b, _) = r.open(spec());
        b.drain();
        r.w.handle(HostCommand::LiveStart {
            provider: Some("gemini-live".into()),
            speak: true,
        });
        b.expect(ev::LIVE_START);
        r.w.handle(HostCommand::AudioChunk(vec![0; 1920]));
        assert!(b.drain().iter().any(|(k, _)| k == "media"), "Live audio flows");
    }

    #[test]
    fn insert_after_a_stop_runs_again() {
        let mut r = Rig::new("insert-stop", true);
        let (mut b, seq) = stopped(&mut r);
        r.w.handle(HostCommand::InsertAnswer("hello".into()));
        assert_eq!(b.expect(ev::ANSWER_INSERT)["text"], "hello");
        // The brain runs the insert as a command: it is not refused.
        b.say(
            ev::COMMANDS,
            json!({"cmds": [{"cmd_id": "c1", "line": "click 5 5", "frame_seq": seq}]}),
        );
        r.ticks(2);
        let results = b.expect(ev::COMMAND_RESULTS);
        assert_eq!(results["results"][0]["ok"], true, "{results}");
        assert!(!results.to_string().contains("stopped by the user"));
    }

    #[test]
    fn live_after_a_stop_sends_frames_again() {
        let mut r = Rig::new("live-stop", true);
        let (mut b, _) = stopped(&mut r);
        r.clock.advance(5000);
        r.ticks(1);
        assert!(!b.drain().iter().any(|(k, _)| k == "media"), "no frame while stopped");
        r.w.handle(HostCommand::LiveStart {
            provider: Some("gemini-live".into()),
            speak: true,
        });
        assert_eq!(b.expect(ev::LIVE_START)["provider"], "gemini-live");
        r.clock.advance(5000);
        r.ticks(1);
        assert!(b.drain().iter().any(|(k, _)| k == "media"), "frames flow again");
    }

    #[test]
    fn a_new_mode_opens_a_new_session_and_the_same_spec_does_not() {
        let mut r = Rig::new("mode", true);
        let (mut first, create) = r.open(spec());
        assert_eq!(create["mode"], "dry-run");
        first.expect(ev::MEMORY_SET);
        let mut same = spec();
        same.memory = Some("likes coffee".into());
        r.w.handle(HostCommand::Connect(same));
        r.ticks(1);
        assert!(r.brains.try_recv().is_err(), "the same session");
        assert_eq!(first.expect(ev::MEMORY_SET)["text"], "likes coffee");
        let mut guide = spec();
        guide.mode = Mode::Guide;
        let (mut second, create) = r.open(guide);
        assert_eq!(create["mode"], "guide");
        assert!(first.closed(), "the old session ended");
        second.expect(ev::MEMORY_SET);
    }

    #[test]
    fn revoking_drive_consent_says_so_and_falls_back_to_background() {
        let mut s = spec();
        s.mode = Mode::Drive;
        s.drive_consent = true;
        let mut r = Rig::new("drive", true);
        let (mut b, create) = r.open(s);
        assert_eq!(
            (create["mode"].as_str(), create["drive_consent"].as_bool()),
            (Some("drive"), Some(true))
        );
        b.expect(ev::MEMORY_SET);
        r.w.handle(HostCommand::SetDriveConsent(false));
        let state = b
            .drain()
            .into_iter()
            .find(|(k, _)| k == ev::CLIENT_STATE)
            .expect("client.state at once");
        assert_eq!(state.1["drive_consent"], false);
        r.ticks(1);
        let mut b2 = r.brain();
        assert_eq!(b2.expect(ev::SESSION_CREATE)["mode"], "background");
    }

    #[test]
    fn a_refused_disclosure_shares_nothing_and_does_not_retry() {
        let mut r = Rig::new("refused", false);
        r.w.handle(text("hello"));
        let (mut b, _) = r.open(spec());
        let after: Vec<String> = b.drain().into_iter().map(|(k, _)| k).collect();
        assert_eq!(
            after,
            ["closed"],
            "nothing after session.create: no memory, text or frame"
        );
        let ev = r.events();
        assert!(
            ev.iter()
                .any(|e| matches!(e, HostEvent::Error { code, .. } if code == "consent")),
            "{ev:?}"
        );
        assert_eq!(statuses(&ev).last(), Some(&ConnStatus::Off));
        r.clock.advance(60_000);
        r.ticks(2);
        assert!(r.brains.try_recv().is_err(), "no retry after a no");
        // A talk press is a new request: the session is tried again (and
        // the disclosure asked again), as typed text does.
        r.w.handle(HostCommand::AudioBegin);
        r.ticks(1);
        assert!(r.brains.try_recv().is_ok(), "the press opens a session");
    }

    #[test]
    fn brain_feedback_reaches_the_ui() {
        let mut r = Rig::new("feedback", true);
        let (mut b, _) = r.open(spec());
        b.expect(ev::MEMORY_SET);
        r.ticks(1);
        let meta = b
            .drain()
            .into_iter()
            .find(|(k, _)| k == ev::FRAME_META)
            .map(|(_, d)| d)
            .unwrap();
        let seq = meta["seq"].as_u64().unwrap();
        r.events();
        b.say(
            "computer.safety.started",
            json!({"cmd_id": "c1", "target": {"x": 10, "y": 20}, "frame_seq": seq}),
        );
        b.say(
            "computer.safety.finished",
            json!({"cmd_id": "c1", "outcome": "block", "reason": "payment", "withdrawn": true}),
        );
        b.say(
            "ink.draw",
            json!({"shape": "rect", "params": {"x": 10, "y": 10, "w": 40, "h": 20}}),
        );
        b.say("ink.draw", json!({"shape": "clear", "params": {}}));
        b.say("live.state", json!({"on": true, "fps": 4.0}));
        b.say(
            "error",
            json!({"code": "audio_empty", "message": "nothing heard", "speech_fallback": true}),
        );
        b.say("clock.report", json!({"cmd_id": "c1", "obs": 1.0}));
        b.0.send_binary(freefall_client_core::media::encode(
            freefall_client_core::media::MediaKind::VoiceOut,
            1.0,
            1,
            &[1, 2, 3, 4],
        ))
        .unwrap();
        r.ticks(10);
        let ev = r.events();
        assert!(
            ev.iter()
                .any(|e| matches!(e, HostEvent::SafetyStarted { cmd_id, target: Some(_) } if cmd_id == "c1")),
            "{ev:?}"
        );
        assert!(ev.iter().any(|e| matches!(e, HostEvent::SafetyFinished { outcome: Some(o), reason: Some(_), withdrawn: true, .. } if o == "block")));
        assert!(
            ev.iter().any(
                |e| matches!(e, HostEvent::Draw(DrawOp::Ink { shape, ttl_ms: INK_TTL_MS, .. }) if shape == "rect")
            )
        );
        assert!(ev.iter().any(|e| matches!(e, HostEvent::Draw(DrawOp::Clear))));
        assert!(ev.iter().any(|e| matches!(e, HostEvent::Live(s) if s.on)));
        assert!(
            ev.iter()
                .any(|e| matches!(e, HostEvent::Error { code, speech_fallback: true, .. } if code == "audio_empty"))
        );
        assert!(ev.iter().any(|e| matches!(e, HostEvent::Clock(_))));
        assert!(
            ev.iter()
                .any(|e| matches!(e, HostEvent::VoicePcm(p) if p == &[1, 2, 3, 4]))
        );
        // Senders reach the brain.
        r.w.handle(HostCommand::AudioChunk(vec![0; 1920]));
        r.w.handle(HostCommand::AudioEnd {
            pointer: Some((5.0, 6.0)),
        });
        r.w.handle(HostCommand::LiveStart {
            provider: Some("gemini-live".into()),
            speak: true,
        });
        r.w.handle(HostCommand::LiveStop);
        r.w.handle(HostCommand::InsertAnswer("hello".into()));
        r.w.handle(HostCommand::TaskAction {
            kind: crate::contracts::TaskActionKind::Finish,
            task_id: "3".into(),
        });
        r.w.handle(HostCommand::DrawEvent {
            kind: "cleared".into(),
            ids: vec![],
            by_user: true,
        });
        let sent: Vec<(String, Value)> = b.drain().into_iter().filter(|(k, _)| k != ev::CLIENT_STATE).collect();
        let kinds: Vec<&str> = sent.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            kinds,
            [
                "media",
                ev::INPUT_AUDIO_END,
                ev::LIVE_START,
                ev::LIVE_STOP,
                ev::ANSWER_INSERT,
                ev::TASK_FINISH,
                ev::DRAW_EVENT
            ]
        );
        assert_eq!(sent[1].1["pointer"], json!({"x": 5.0, "y": 6.0}));
        assert_eq!(sent[6].1, json!({"kind": "cleared", "by": "user"}));
        r.w.handle(HostCommand::DrawEvent {
            kind: "exploded".into(),
            ids: vec![],
            by_user: false,
        });
        assert!(r.events().iter().any(|e| matches!(e, HostEvent::Notice(_))));
    }

    #[test]
    fn a_shared_app_that_closes_reopens_private_mode_never_the_full_screen() {
        let mut s = spec();
        s.capture = CaptureChoice::App {
            exe: "FixtureApp".into(),
        };
        s.mode = Mode::Background;
        let mut r = Rig::new("private", true);
        let (mut b, create) = r.open(s);
        assert_eq!(
            (create["capture"].as_str(), create["target_app"].as_str()),
            (Some("app"), Some("FixtureApp"))
        );
        b.expect(ev::MEMORY_SET);
        r.ticks(1);
        assert!(
            b.drain().iter().any(|(k, _)| k == ev::FRAME_META),
            "the app's first frame"
        );
        r.events();
        // The app exits: the guard trips, no frame goes out, the session reopens.
        HANDLES.with(|h| h.borrow().as_ref().unwrap().alive.borrow_mut().clear());
        r.clock.advance(1000);
        r.ticks(1);
        assert!(
            !b.drain().iter().any(|(k, _)| k == "media"),
            "no frame from a closed app"
        );
        let ev = r.events();
        assert!(
            ev.iter().any(|e| matches!(e, HostEvent::Notice(n) if n == TARGET_GONE)),
            "{ev:?}"
        );
        assert!(!r.w.is_open());
        r.clock.advance(1000);
        r.ticks(1);
        let mut b2 = r.brain();
        let again = b2.expect(ev::SESSION_CREATE);
        assert_eq!(again["capture"], "app", "Private mode again, never the screen");
        b2.expect(ev::MEMORY_SET);
        assert!(
            r.events()
                .iter()
                .any(|e| matches!(e, HostEvent::Notice(n) if n == RECONNECTED))
        );
    }

    #[test]
    fn a_failed_send_keeps_the_request_for_the_next_session() {
        let mut r = Rig::new("resend", true);
        let (b, _) = r.open(spec());
        drop(b);
        // The client has not noticed yet: the send fails, the text waits.
        r.w.handle(text("do not lose me"));
        assert!(!r.w.is_open());
        r.clock.advance(1000);
        r.ticks(1);
        let mut b2 = r.brain();
        b2.expect(ev::SESSION_CREATE);
        b2.expect(ev::MEMORY_SET);
        assert_eq!(b2.expect(ev::INPUT_TEXT_APPEND)["text"], "do not lose me");
    }

    #[test]
    fn pure_helpers() {
        assert_eq!(shown_countdown(30.0, 10), 10);
        assert_eq!(shown_countdown(2.2, 10), 3);
        assert_eq!(shown_countdown(5.0, 0), 1, "the setting is 1 to 10 s");
        assert_eq!(shown_countdown(f64::NAN, 5), 0);
        assert!(counts_as_yes(ConfirmSource::Click) && counts_as_yes(ConfirmSource::Accessibility));
        for no in [ConfirmSource::Key, ConfirmSource::Timeout, ConfirmSource::Stop] {
            assert!(!counts_as_yes(no), "{no:?} never approves");
        }
        let ink: InkDraw = serde_json::from_value(
            json!({"shape": "arrow", "params": {"x": 0, "y": 0, "w": 50, "h": 25, "text": " Here "}, "ttl_ms": 900, "color": "#fff"}),
        )
        .unwrap();
        let m = Mapping {
            region: [100.0, 200.0, 200.0, 100.0],
            frame: [100, 50],
        };
        match ink_op(&ink, Some(&m)).unwrap() {
            DrawOp::Ink {
                shape,
                rect,
                color,
                ttl_ms,
                text,
            } => {
                assert_eq!(shape, "arrow");
                assert_eq!(text.as_deref(), Some("Here"));
                assert_eq!(rect, [100.0, 200.0, 100.0, 50.0]);
                assert_eq!((color.as_str(), ttl_ms), ("#fff", 900));
            }
            other => panic!("{other:?}"),
        }
        // The Mac app's defaults: w from r (or 40), h from w.
        let dot: InkDraw =
            serde_json::from_value(json!({"shape": "circle", "params": {"x": 2, "y": 4, "r": 5}})).unwrap();
        assert_eq!(ink_rect(&dot), [2.0, 4.0, 10.0, 10.0]);
        let bare: InkDraw = serde_json::from_value(json!({"shape": "text", "params": {"text": "hi"}})).unwrap();
        assert_eq!(ink_rect(&bare), [0.0, 0.0, 40.0, 40.0]);
        assert!(ink_op(&bare, None).is_none(), "no frame yet: nothing to map to");
        let clear: InkDraw = serde_json::from_value(json!({"shape": "clear", "params": {}})).unwrap();
        assert!(matches!(ink_op(&clear, None), Some(DrawOp::Clear)));
        let e = draw_event("moved", vec!["d1".into()], false).unwrap();
        assert_eq!(e.ids.unwrap(), ["d1"]);
        assert_eq!(e.by, Some(DrawBy::Client));
        assert!(draw_event("nope", vec![], true).is_none());
    }

    #[test]
    fn the_host_thread_runs_and_shuts_down() {
        let (btx, brains) = channel();
        let (etx, events) = channel();
        let dir = scratch("thread");
        let opts = HostOptions {
            consent_path: Some(dir.join("client-consent.json")),
            start_timeout: Duration::from_secs(2),
            pump: Duration::from_millis(20),
            idle_wait: Duration::from_millis(20),
        };
        let host = Host::spawn_with(
            MemFactory {
                brains: btx,
                fail: Arc::new(AtomicU32::new(0)),
            },
            Box::new(ChannelSink(Mutex::new(etx))),
            Box::new(crate::contracts::SystemClock),
            Box::new(FixedAnswer(true)),
            opts,
        );
        assert_eq!(HostApi::status(&host), ConnStatus::Off);
        host.send(HostCommand::Connect(spec()));
        host.send(text("hi"));
        let mut b = brains.recv_timeout(Duration::from_secs(5)).unwrap();
        b.expect(ev::SESSION_CREATE);
        b.expect(ev::MEMORY_SET);
        assert_eq!(b.expect(ev::INPUT_TEXT_APPEND)["text"], "hi");
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while HostApi::status(&host) != ConnStatus::Ready && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(HostApi::status(&host), ConnStatus::Ready);
        host.shutdown();
        assert!(b.closed(), "the session ended with the host");
        assert!(events.try_iter().any(|e| matches!(e, HostEvent::Created(_))));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
