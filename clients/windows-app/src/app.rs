//! The glue between the packages (P0 phase B), OS-neutral and tested with
//! fakes: settings to the session and brain specs, the box's and the
//! shortcuts' actions to what the app does, the task book to the views,
//! and the brain thread. The Win32 message loop (`win_app`) only carries
//! these out.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread::JoinHandle;

use serde_json::{Map, Value, json};

use crate::contracts::{
    AppSettings, CaptureChoice, Features, HostCommand, Mode, OverlayStyle, SessionSpec, SettingsChange,
};
use crate::host::brain_manager::StartFailure;
use crate::host::{BrainManager, BrainSpec};
use crate::pages::settings_panes::{self, Effect as PageEffect, Pane};
use crate::pages::{HistoryStep, HistoryTask};
use crate::shell::command_box::CommandAction;
use crate::shell::hotkeys::ShellAction;
use crate::shell::modes::{self, ModeFix};
use crate::shell::{AppModel, RecentItem};
use crate::store::history::{TaskBook, TaskRecord};
use crate::store::memory::{MemoryStore, memory_set_text};
use crate::store::models;
use crate::voice::speech_models;

/// The Recent list's length in the command box.
pub const RECENT: usize = 3;

/// What the session shares: one app in Private mode (Background always
/// shares one app), else the chosen display. None: Private mode with no
/// app picked yet, so nothing can be shared until the user picks one.
pub fn capture_choice(s: &AppSettings) -> Option<CaptureChoice> {
    let private = s.capture_mode == "app" || s.mode == Mode::Background;
    if private {
        let app = s.private_app.trim();
        return (!app.is_empty()).then(|| CaptureChoice::App { exe: app.to_string() });
    }
    Some(CaptureChoice::WholeScreen {
        display: s.display.max(1),
    })
}

/// The mode the session asks for: the Demo model is always a dry run, and
/// Drive needs the Allow Drive consent (else Background).
pub fn session_mode(s: &AppSettings) -> Mode {
    models::effective_mode(s.mode, &s.provider, s.drive_consent)
}

/// The settings a session opens with: the saved ones, with a forced mode
/// on top while one holds (the onboarding practice's dry run, Mac
/// `AppState.forcedMode`). A forced mode is never saved: the mode the user
/// picked comes back as soon as the practice ends.
pub fn session_settings(s: &AppSettings, forced: Option<Mode>) -> AppSettings {
    let mut out = s.clone();
    if let Some(m) = forced {
        out.mode = m;
    }
    out
}

/// May a session open: after onboarding, or for the onboarding practice
/// (a forced dry run) before it is finished.
pub fn may_open_session(s: &AppSettings, forced: Option<Mode>) -> bool {
    s.onboarded || forced.is_some()
}

/// The onboarding practice: its dry run is the session's mode for one task,
/// and the saved settings are left as they are. Returns the forced mode.
pub fn practice_mode() -> Mode {
    Mode::DryRun
}

/// A task in the practice's session ended (done or stopped): the forced
/// mode ends with it (Mac `demoProgress`).
pub fn forced_mode_ends(forced: Option<Mode>, task_state: &str) -> bool {
    forced.is_some() && matches!(task_state, "done" | "stopped")
}

/// What may cancel the onboarding practice before its task ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PracticeEnd {
    /// Stop (the box's button, the stop shortcut, talk while busy) or Esc
    /// twice seen by the session.
    UserStop,
    /// The brain did not start.
    BrainFailed,
    /// The request line gave up on it (no brain within the wait).
    RequestFailed,
}

/// Does `e` cancel the practice? `pending`: its request still waits for
/// the session to open. A stop always ends the practice's forced dry run
/// (a stop is never undone: the held request must not go out when a
/// session opens later). A failure cancels a request that is still
/// waiting, so a request the user was told had failed never runs later
/// on its own.
pub fn practice_cancels(forced: Option<Mode>, pending: bool, e: PracticeEnd) -> bool {
    match e {
        PracticeEnd::UserStop => forced.is_some() || pending,
        PracticeEnd::BrainFailed | PracticeEnd::RequestFailed => pending,
    }
}

/// The Skydive speed tier from the Careful-Fast slider (`speed`, 0 to 1):
/// the fast end asks the brain for its fastest safe setup.
pub fn speed_tier(s: &AppSettings) -> &'static str {
    if s.speed >= 0.99 { "fastest" } else { "default" }
}

/// The look the user chose for the companion and its cards, sent as
/// session.create.overlay_style so the planner knows it (Skydive SKY-10/11).
pub fn overlay_style(s: &AppSettings) -> Value {
    let mut m = Map::new();
    if let Some(Value::Object(style)) = s.extra.get(settings_panes::STYLE_KEY) {
        // Only what the brain accepts (session.py overlay_style): a value it
        // refuses would refuse the whole session.
        for k in ["text", "background", "size"] {
            let ok = |v: &&str| {
                !v.is_empty()
                    && v.chars().count() <= 32
                    && !v.chars().any(char::is_control)
                    && (k != "size" || ["small", "normal", "large"].contains(v))
            };
            if let Some(v) = style.get(k).and_then(Value::as_str).filter(ok) {
                m.insert(k.into(), json!(v));
            }
        }
    }
    let pointer = match s.cursor_speed.as_str() {
        "slow" | "fast" => s.cursor_speed.as_str(),
        _ => "normal",
    };
    m.insert("pointer_speed".into(), json!(pointer));
    Value::Object(m)
}

/// A `style` line applied to the settings: the colours must stay readable
/// together (the Settings pane's WCAG floor), the pointer speed is the
/// companion's glide. Err says why nothing changed.
pub fn apply_style(s: &AppSettings, st: &OverlayStyle) -> Result<AppSettings, String> {
    let mut new = s.clone();
    let mut style = match new.extra.get(settings_panes::STYLE_KEY) {
        Some(Value::Object(m)) => m.clone(),
        _ => Map::new(),
    };
    for (k, v) in [("text", &st.text), ("background", &st.background), ("size", &st.size)] {
        if let Some(v) = v {
            style.insert(k.into(), json!(v));
        }
    }
    new.extra.insert(settings_panes::STYLE_KEY.into(), Value::Object(style));
    if let Some(p) = &st.pointer {
        new.cursor_speed = p.clone();
    }
    let (text, bg) = (
        settings_panes::style_color(&new, "text"),
        settings_panes::style_color(&new, "background"),
    );
    let ratio = settings_panes::contrast(settings_panes::rgb(&text), settings_panes::rgb(&bg));
    if ratio < settings_panes::MIN_CONTRAST {
        return Err(format!(
            "{text} on {bg} is hard to read (contrast {ratio:.1}:1), so the look stays as it was."
        ));
    }
    Ok(new)
}

/// The capabilities this app has now: drawing only while the overlay is
/// up, voice.out only while the speaker works.
pub fn features(overlay_up: bool, voice_out: bool) -> Features {
    Features {
        draw: overlay_up,
        draw_visible: overlay_up,
        live: true,
        voice_out,
        routines: false,
        style: overlay_up,
    }
}

/// status.json for `freefall doctor` (the Mac's readiness.json): the
/// microphone as Windows has it, whether the front window lets Freefall
/// act (an elevated one does not), and the talk shortcut's problem.
pub fn readiness(
    now_ms: u64,
    app_path: &std::path::Path,
    mic: crate::pages::MicAccess,
    elevated_foreground: bool,
    talk_problem: Option<String>,
) -> crate::store::report::Readiness {
    use crate::pages::MicAccess;
    let microphone = match mic {
        MicAccess::Allowed => "allowed",
        MicAccess::Denied => "denied",
        MicAccess::DeniedBySystem => "restricted",
        MicAccess::Unknown => "not-asked",
    };
    let mut r = crate::store::report::Readiness::new(now_ms, app_path, microphone);
    r.accessibility = !elevated_foreground;
    r.talk_shortcut_problem = talk_problem;
    r
}

/// What a change in the speaker's health does to voice.out, which is in
/// session.create: None, nothing now (no change, or a task, a question,
/// the microphone or Live is under way: looked at again later);
/// Some(reconnect) to record `works`, reopening an open session so the
/// brain learns it.
pub fn voice_out_update(advertised: bool, works: bool, session_open: bool, busy: bool) -> Option<bool> {
    if advertised == works || (session_open && busy) {
        return None;
    }
    Some(session_open)
}

/// session.create for these settings, on the brain at `url`. None when
/// there is nothing to share yet (Private mode without an app).
pub fn session_spec(
    s: &AppSettings,
    url: &str,
    token: Option<String>,
    features: Features,
    memory: Option<String>,
) -> Option<SessionSpec> {
    let capture = capture_choice(s)?;
    let mode = session_mode(s);
    Some(SessionSpec {
        brain_url: url.to_string(),
        owner_token: token,
        mode,
        drive_consent: mode == Mode::Drive && s.drive_consent,
        capture,
        confirmations: s.confirm_risky,
        confirm_cap_s: s.countdown.clamp(1, 10),
        include_own_windows: s.see_freefall,
        app_notes: true,
        features,
        memory,
        speed: Some(speed_tier(s).to_string()),
        overlay_style: Some(overlay_style(s)),
        pointer_tolerance: freefall_client_core::safety::PointerTolerance::parse(&s.pointer_tolerance),
    })
}

/// memory.set's text (empty when memory is off or holds nothing).
pub fn memory_text(s: &AppSettings, m: &MemoryStore) -> Option<String> {
    let t = memory_set_text(m, s.companion.memory_enabled);
    (!t.trim().is_empty()).then_some(t)
}

/// The brain the app starts for these settings: the chosen model, the
/// speech-to-text and language, and only the keys that model, the Live
/// model and the cloud voice need.
pub fn brain_spec(s: &AppSettings) -> BrainSpec {
    let (stt, stt_language) = speech_models::stt_args(s);
    BrainSpec {
        url: s.brain_url.clone(),
        app_provider: (!s.provider.trim().is_empty()).then(|| models::spec(&s.provider, &s.model)),
        stt,
        stt_language,
        key_accounts: brain_key_accounts(s),
    }
}

/// The vault accounts the brain gets: the model's key, the key of the
/// Live model live.start names (the default one when the setting is
/// empty, as the Mac's `LiveProviders.forApp`), and the OpenAI key.
pub fn brain_key_accounts(s: &AppSettings) -> Vec<String> {
    let live = crate::host::consent_bridge::live_provider(&s.live_provider);
    models::key_accounts(&s.provider, Some(&live))
}

/// What a settings change needs when the brain is someone else's (Start
/// the brain off): it cannot be restarted, so the session only reopens.
pub fn change_for_brain(change: SettingsChange, auto_start_brain: bool) -> SettingsChange {
    match change {
        SettingsChange::Restart if !auto_start_brain => SettingsChange::Reconnect,
        c => c,
    }
}

/// One thing the app does, decided here and carried out by the UI.
#[derive(Clone, Debug, PartialEq)]
pub enum Do {
    Host(HostCommand),
    /// Save these settings, then restart, reconnect or nothing.
    Save(Box<AppSettings>, SettingsChange, PageEffect),
    /// Drive was picked: the one-time consent dialog decides.
    AskDrive,
    /// Background needs an app: the picker.
    PickApp,
    OpenSettings(Pane),
    OpenHistory,
    Copy(String),
    CopyReport,
    /// Start (or restart) the brain and open the session again.
    Retry,
    /// Push to talk: open (true) or close (false) the microphone.
    Talk(bool),
    /// Live on (the voice-kept-local refusal, then the Live model's
    /// company must be accepted, then the microphone and live.start) or
    /// off (the microphone closes, live.stop).
    Live(bool),
    /// Esc: stop speaking and clear every drawing (the brain hears
    /// `cleared` by the user; protocol x-draw.user).
    Hush,
    /// Only stop speaking (the talk chord, a stop): drawings stay, as on
    /// the Mac (`startListening` calls only `stopSpeaking`).
    StopSpeech,
    ToggleBox,
    /// The user stopped: the model shows it, speech stops.
    UserStopped,
    /// Take the offered model (the box's offer card).
    AcceptOffer,
    /// A button of the box's card: the first (true) or the second. The
    /// card is the model offer or the mode card ([`card_click`]).
    Card(bool),
    Quit,
}

/// The command box's actions.
pub fn on_command(a: CommandAction, s: &AppSettings) -> Vec<Do> {
    use CommandAction as A;
    match a {
        A::Submit(text) => {
            let t = text.trim();
            if t.is_empty() {
                return vec![];
            }
            vec![Do::Host(HostCommand::SendText {
                text: t.to_string(),
                replay: false,
                spoken: false,
                pointer: None,
            })]
        }
        A::Retry => vec![Do::Retry],
        A::AcceptOffer => vec![Do::Card(true)],
        A::OtherModels => vec![Do::Card(false)],
        // The mic button toggles: the UI knows whether it is open.
        A::MicToggled => vec![],
        A::SetMode(m) => set_mode(s, m),
        // Drive without the consent yet: the Drive consent dialog asks.
        A::DriveLocked => set_mode(s, Mode::Drive),
        // Live goes through the voice package (the microphone, the
        // voice-kept-local refusal) after the consent check, never
        // straight to the host.
        A::SetLive(on) => vec![Do::Live(on)],
        A::CopyAnswer(t) => vec![Do::Copy(t)],
        A::InsertAnswer(t) => vec![Do::Host(HostCommand::InsertAnswer(t))],
        A::CopyReport => vec![Do::CopyReport],
        A::Dismiss | A::Closed => vec![],
        A::Stop => vec![Do::Host(HostCommand::Stop), Do::UserStopped],
        A::History => vec![Do::OpenHistory],
        A::Settings => vec![Do::OpenSettings(Pane::General)],
        A::Quit => vec![Do::Quit],
    }
}

/// The mode picker, with the Settings rules (Drive asks first, Background
/// shares one app and opens the picker when none is set).
pub fn set_mode(s: &AppSettings, m: Mode) -> Vec<Do> {
    let Some(b) = settings_panes::binding_for_key("mode") else {
        return vec![];
    };
    let value = serde_json::to_value(m).unwrap_or(Value::Null);
    match settings_panes::apply(s, b, value) {
        Ok(a) => {
            let mut out: Vec<Do> = a.commands.into_iter().map(Do::Host).collect();
            out.push(Do::Save(Box::new(a.settings), a.change, a.effect));
            if a.pick_app {
                out.push(Do::PickApp);
            }
            out
        }
        Err(settings_panes::Refused::NeedsDriveConsent { .. }) => vec![Do::AskDrive],
        Err(settings_panes::Refused::Problem(_)) => vec![],
    }
}

/// Holds back a request while no session can open (Background or Private
/// mode with no app picked): no text goes to the worker (it would answer
/// "not connected") and the microphone does not open for nothing. True
/// when a request was held, so the request line says why instead.
///
/// A release of the talk keys always goes through: a press that began
/// before the session was blocked (a mode change while held) must still
/// close the microphone and clear the talk keys' held state, and a release
/// with nothing open does nothing.
pub fn hold_when_blocked(dos: Vec<Do>, blocked: bool) -> (Vec<Do>, bool) {
    if !blocked {
        return (dos, false);
    }
    let mut held = false;
    let kept = dos
        .into_iter()
        .filter(|d| {
            let request = matches!(d, Do::Host(HostCommand::SendText { .. }) | Do::Talk(true));
            held |= request;
            !request
        })
        .collect();
    (kept, held)
}

/// A click on the box's card: the model offer's buttons (take its model,
/// or Settings > Models), else the mode card's fix (Drive through its
/// consent, Background, or the app picker).
pub fn card_click(m: &AppModel, primary: bool, s: &AppSettings) -> Vec<Do> {
    if m.offer.is_some() {
        return if primary {
            vec![Do::AcceptOffer]
        } else {
            vec![Do::OpenSettings(Pane::Models)]
        };
    }
    let Some(c) = &m.mode_card else {
        return vec![];
    };
    let fix = if primary {
        Some(c.primary.1)
    } else {
        c.secondary.as_ref().map(|x| x.1)
    };
    match fix.map(|f| (f, modes::fix_mode(f))) {
        Some((_, Some(mode))) => set_mode(s, mode),
        Some((ModeFix::PickApp, None)) => vec![Do::PickApp],
        _ => vec![],
    }
}

/// What turning Live on does, in the order [`turn_live_on`] runs it (the
/// app's dialog, consent store and voice; fakes in the tests).
pub trait LiveOnSteps {
    /// The disclosure for the recipients with Live's company: Ok only when
    /// all of them were accepted (asked now if one is new).
    fn consent(&mut self) -> Result<(), String>;
    /// Remember the accepted recipients in the settings.
    fn accept(&mut self);
    /// Voice's `start_live`: the microphone and live.start. With the voice
    /// kept on this computer it refuses with the reason and opens nothing.
    fn start(&mut self);
    /// Live stays off: say why.
    fn refuse(&mut self, why: &str);
}

/// Live on (Mac `startLive`): when the voice stays on this computer, voice
/// refuses before any consent is asked; otherwise nothing starts (no
/// microphone, no live.start) until every recipient, Live's company too,
/// was accepted, and a no starts nothing.
pub fn turn_live_on(kept_local: bool, steps: &mut dyn LiveOnSteps) {
    if kept_local {
        steps.start();
        return;
    }
    match steps.consent() {
        Ok(()) => {
            steps.accept();
            steps.start();
        }
        Err(e) => steps.refuse(&format!("Live stays off: {}", crate::host::plain_reason(&e))),
    }
}

/// The toast for a confirmation when no overlay can show the pill: a toast
/// has no button, and a timeout or a stop never approves, so it says the
/// step will be declined (the user can ask again).
pub fn confirm_without_pill(summary: &str) -> String {
    format!("{summary} Freefall cannot show its Allow button right now, so this step will be declined.")
}

/// A key edge from the low-level hook while the confirmation pill is up:
/// Some(false) for Esc (a no). Never a yes: the hook hears keys typed in
/// every app, so a Return meant for a chat or an editor must not approve
/// (Mac BuddyViews has no Return shortcut on the pill). A yes is a click.
pub fn confirm_key(vk: u32) -> Option<bool> {
    const VK_ESCAPE: u32 = 0x1B;
    (vk == VK_ESCAPE).then_some(false)
}

/// The shortcuts' and the hook's actions.
pub fn on_shell(a: ShellAction) -> Vec<Do> {
    match a {
        ShellAction::ToggleBox => vec![Do::ToggleBox],
        ShellAction::StopTask => vec![Do::Host(HostCommand::Stop), Do::StopSpeech, Do::UserStopped],
        ShellAction::TalkBegin => vec![Do::StopSpeech, Do::Talk(true)],
        ShellAction::TalkEnd => vec![Do::Talk(false)],
        ShellAction::Hush => vec![Do::Hush],
    }
}

/// One task of the book as History shows it.
pub fn history_task(r: &TaskRecord) -> HistoryTask {
    HistoryTask {
        id: r.id.clone(),
        title: r.title.clone(),
        state: r.state.clone(),
        mode: r.mode.clone(),
        started_ms: r.started_ms,
        ended_ms: r.ended_ms,
        notes: r.notes.clone(),
        live_id: None,
        steps: r
            .steps
            .iter()
            .map(|s| HistoryStep {
                line: s.line.clone(),
                text: s.line.clone(),
                ok: true,
                clocks: [s.see, s.send, s.think, s.act, s.app, s.check],
                waited_ms: s.waited_ms,
            })
            .collect(),
    }
}

/// Every task, newest first; while a session is open, its active and
/// queued ones carry the brain's task id (History's Run now, Mark done,
/// Dismiss). With no session nothing can be acted on.
pub fn history_tasks(b: &TaskBook, session_open: bool) -> Vec<HistoryTask> {
    b.recent(usize::MAX)
        .into_iter()
        .map(|r| HistoryTask {
            live_id: b.live_task_id(r).filter(|_| session_open),
            ..history_task(r)
        })
        .collect()
}

/// The command box's Recent list: finished tasks, newest first.
pub fn recent_items(b: &TaskBook, now_unix_ms: u64) -> Vec<RecentItem> {
    b.recent(usize::MAX)
        .into_iter()
        .filter(|r| r.finished())
        .take(RECENT)
        .map(|r| RecentItem {
            task_id: r.id.clone(),
            title: r.title.clone(),
            landed: r.landed(),
            started_ms: r.started_ms,
            duration_ms: r.ended_ms.unwrap_or(now_unix_ms).saturating_sub(r.started_ms),
        })
        .collect()
}

/// How often a lost session may ask the brain manager whether the app's
/// brain still runs (it starts a dead one again).
pub const REVIVE_EVERY_MS: u64 = 5_000;

/// Whether a session that became unreachable should have the app's brain
/// checked (and started again when it died; Mac `recover` runs
/// `ensureBrain` on every reconnect): only a brain this app started
/// (`owner_token`), with Start the brain automatically on, at most every
/// [`REVIVE_EVERY_MS`].
pub fn should_revive(s: &AppSettings, conn: Option<&(String, Option<String>)>, now_ms: u64, last_ms: u64) -> bool {
    s.onboarded
        && s.auto_start_brain
        && conn.is_some_and(|c| c.1.is_some())
        && now_ms.saturating_sub(last_ms) >= REVIVE_EVERY_MS
}

/// After a revive check: a new session is opened only when the brain moved
/// (a new URL or owner token: it was started again). The same brain means
/// it is alive, and the worker's own backoff keeps retrying.
pub fn revive_needs_connect(conn: Option<&(String, Option<String>)>, url: &str, token: &Option<String>) -> bool {
    conn.is_none_or(|(u, t)| u != url || t != token)
}

/// A ticket and what starting the brain gave: the URL, the owner token
/// (None: a brain this app did not start) and notes for the user.
pub type BrainAnswer = (u64, Result<(String, Option<String>, Vec<String>), StartFailure>);

/// An answer to ticket `ticket` arrived: whether it answers the revive in
/// flight. Any answer at or past the revive's ticket ends it (a newer
/// start, from Retry or a settings change, replaced it), so a revive is
/// never left pending and the next one may go out.
pub fn revive_answered(revive: &mut Option<u64>, ticket: u64) -> bool {
    match *revive {
        Some(t) if t <= ticket => {
            *revive = None;
            t == ticket
        }
        _ => false,
    }
}

/// Whether a failed start counts against the update (Installer
/// `record_brain`): only a real launch of the app's own brain that died or
/// never listened, from a user's start, not a revive's retry, a foreign
/// listener on the port or a bad URL.
pub fn counts_against_update(f: &StartFailure, revive: bool) -> bool {
    f.launched && !revive
}

#[derive(Debug, PartialEq)]
enum BrainReq {
    Ensure(u64, BrainSpec),
    Stop,
}

/// The requests waiting for the brain thread, merged: of Ensures with no
/// Stop between them only the newest runs (each restarts python, and only
/// the newest ticket's answer counts), so a backlog never builds up.
fn coalesce(reqs: Vec<BrainReq>) -> Vec<BrainReq> {
    let mut out: Vec<BrainReq> = Vec::with_capacity(reqs.len());
    for r in reqs {
        if matches!(r, BrainReq::Ensure(..)) && matches!(out.last(), Some(BrainReq::Ensure(..))) {
            out.pop();
        }
        out.push(r);
    }
    out
}

/// The brain manager on its own thread: starting a brain can take up to a
/// minute, which the UI thread must never wait for. Answers come through
/// `done` (a queue plus a window message in the app).
pub struct BrainService {
    tx: Sender<BrainReq>,
    join: Option<JoinHandle<()>>,
    next: u64,
}

impl BrainService {
    pub fn spawn(mut manager: BrainManager, done: Box<dyn Fn(BrainAnswer) + Send>) -> BrainService {
        let (tx, rx): (Sender<BrainReq>, Receiver<BrainReq>) = channel();
        let join = std::thread::Builder::new()
            .name("freefall-brain".into())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    let mut batch = vec![first];
                    batch.extend(rx.try_iter());
                    for req in coalesce(batch) {
                        match req {
                            BrainReq::Ensure(ticket, spec) => done((ticket, manager.ensure_checked(&spec))),
                            BrainReq::Stop => manager.stop(),
                        }
                    }
                }
                manager.stop();
            })
            .ok();
        BrainService { tx, join, next: 0 }
    }

    /// Ask for a brain for `spec`; the answer carries the returned ticket
    /// (only the newest ticket's answer counts).
    pub fn ensure(&mut self, spec: BrainSpec) -> u64 {
        self.next += 1;
        let _ = self.tx.send(BrainReq::Ensure(self.next, spec));
        self.next
    }

    /// The newest ticket handed out.
    pub fn latest(&self) -> u64 {
        self.next
    }

    /// Stop the brain and the thread (Quit).
    pub fn shutdown(mut self) {
        self.stop_thread();
    }

    fn stop_thread(&mut self) {
        let _ = self.tx.send(BrainReq::Stop);
        let (tx, _) = channel();
        // Dropping the only sender ends the thread's loop.
        self.tx = tx;
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for BrainService {
    fn drop(&mut self) {
        self.stop_thread();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{SecretStore, TaskUpdate};
    use crate::host::brain_manager::{BrainChild, BrainLauncher, Launch};
    use crate::store::MemVault;
    use freefall_client_core::owner::Place;
    use std::net::SocketAddr;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    fn settings() -> AppSettings {
        AppSettings {
            provider: "OpenAI".into(),
            model: "gpt-5.5".into(),
            ..AppSettings::default()
        }
    }

    #[test]
    fn capture_follows_the_mode_and_the_picked_app() {
        let mut s = settings();
        s.mode = Mode::Background;
        assert_eq!(capture_choice(&s), None, "Background needs an app");
        s.private_app = "notepad.exe".into();
        assert_eq!(
            capture_choice(&s),
            Some(CaptureChoice::App {
                exe: "notepad.exe".into()
            })
        );
        s.mode = Mode::DryRun;
        s.capture_mode = "screen".into();
        s.display = 0;
        assert_eq!(capture_choice(&s), Some(CaptureChoice::WholeScreen { display: 1 }));
        s.capture_mode = "app".into();
        assert!(matches!(capture_choice(&s), Some(CaptureChoice::App { .. })));
    }

    #[test]
    fn drive_needs_the_consent_and_the_demo_model_never_acts() {
        let mut s = settings();
        s.mode = Mode::Drive;
        s.capture_mode = "screen".into();
        assert_eq!(session_mode(&s), Mode::Background);
        s.drive_consent = true;
        assert_eq!(session_mode(&s), Mode::Drive);
        let spec = session_spec(&s, "ws://x", None, Features::default(), None).unwrap();
        assert!(spec.drive_consent && spec.mode == Mode::Drive);
        s.mode = Mode::DryRun;
        let spec = session_spec(&s, "ws://x", None, Features::default(), None).unwrap();
        assert!(!spec.drive_consent, "consent goes out only with Drive");
        s.provider = "Demo".into();
        s.mode = Mode::Drive;
        assert_eq!(session_mode(&s), Mode::DryRun);
    }

    #[test]
    fn the_practice_dry_run_is_never_saved() {
        // The user's report: onboarding's practice left settings.json in
        // "dry-run" for good. The practice forces the session's mode only.
        let mut s = settings();
        s.mode = Mode::Background;
        s.private_app = "notepad.exe".into();
        s.onboarded = false;
        let forced = Some(practice_mode());
        let practice = session_settings(&s, forced);
        assert_eq!(session_mode(&practice), Mode::DryRun);
        assert_eq!(s.mode, Mode::Background, "the saved mode is untouched");
        assert!(
            may_open_session(&s, forced),
            "the practice opens a session before onboarding ends"
        );
        assert!(!may_open_session(&s, None));
        s.onboarded = true;
        assert!(may_open_session(&s, None));
        assert_eq!(session_settings(&s, None), s);
        // The forced mode ends with the practice's task.
        assert!(!forced_mode_ends(forced, "active"));
        assert!(forced_mode_ends(forced, "done"));
        assert!(forced_mode_ends(forced, "stopped"));
        assert!(!forced_mode_ends(None, "done"));
        // A stop before the practice's session opened cancels its held
        // request, and a stop during it ends the forced dry run.
        assert!(practice_cancels(forced, true, PracticeEnd::UserStop));
        assert!(practice_cancels(forced, false, PracticeEnd::UserStop));
        assert!(!practice_cancels(None, false, PracticeEnd::UserStop));
        // A failure cancels only a request still waiting for its session.
        for e in [PracticeEnd::BrainFailed, PracticeEnd::RequestFailed] {
            assert!(practice_cancels(forced, true, e));
            assert!(!practice_cancels(forced, false, e), "a sent request ends with its task");
        }
        // A fresh install starts in the Mac's default mode.
        assert_eq!(AppSettings::default().mode, Mode::Background);
    }

    #[test]
    fn the_session_spec_carries_the_settings() {
        let mut s = settings();
        s.mode = Mode::Guide;
        s.capture_mode = "screen".into();
        s.display = 2;
        s.countdown = 40;
        s.see_freefall = true;
        s.speed = 1.0;
        s.cursor_speed = "slow".into();
        s.extra.insert(
            settings_panes::STYLE_KEY.into(),
            json!({"text": "white", "background": "navy", "size": ""}),
        );
        let spec = session_spec(
            &s,
            "ws://b",
            Some("tok".into()),
            features(true, false),
            Some("m".into()),
        )
        .unwrap();
        assert_eq!(spec.capture, CaptureChoice::WholeScreen { display: 2 });
        assert_eq!(spec.confirm_cap_s, 10);
        assert!(spec.include_own_windows && spec.confirmations && spec.app_notes);
        assert!(spec.features.draw && spec.features.style && !spec.features.voice_out);
        assert_eq!(spec.owner_token.as_deref(), Some("tok"));
        assert_eq!(spec.memory.as_deref(), Some("m"));
        assert_eq!(spec.speed.as_deref(), Some("fastest"));
        assert_eq!(
            spec.overlay_style,
            Some(json!({"text": "white", "background": "navy", "pointer_speed": "slow"}))
        );
        s.speed = 0.5;
        s.extra.clear();
        s.cursor_speed = "normal".into();
        let spec = session_spec(&s, "ws://b", None, features(false, true), None).unwrap();
        assert_eq!(spec.speed.as_deref(), Some("default"));
        assert_eq!(spec.overlay_style, Some(json!({"pointer_speed": "normal"})));
        assert!(!spec.features.draw && !spec.features.style && spec.features.voice_out);
    }

    #[test]
    fn the_overlay_style_sent_is_only_what_the_brain_accepts() {
        let mut s = settings();
        s.extra.insert(
            settings_panes::STYLE_KEY.into(),
            json!({"text": "x".repeat(40), "background": "navy", "size": "huge", "font": "serif"}),
        );
        s.cursor_speed = "2.5".into();
        assert_eq!(
            overlay_style(&s),
            json!({"background": "navy", "pointer_speed": "normal"})
        );
    }

    #[test]
    fn a_style_line_changes_the_look_only_when_readable() {
        let s = settings();
        let st = OverlayStyle {
            text: Some("black".into()),
            background: Some("white".into()),
            size: Some("large".into()),
            pointer: Some("slow".into()),
        };
        let n = apply_style(&s, &st).unwrap();
        assert_eq!(n.cursor_speed, "slow");
        assert_eq!(settings_panes::style_color(&n, "text"), "black");
        assert_eq!(overlay_style(&n)["size"], json!("large"));
        let bad = OverlayStyle {
            text: Some("white".into()),
            background: Some("yellow".into()),
            ..OverlayStyle::default()
        };
        assert!(apply_style(&n, &bad).unwrap_err().contains("hard to read"));
    }

    #[test]
    fn the_brain_spec_names_the_model_voice_and_keys() {
        let mut s = settings();
        s.voice_local = true;
        s.voice_language = "de".into();
        s.live_provider = "gemini-live".into();
        let b = brain_spec(&s);
        assert_eq!(b.url, s.brain_url);
        assert_eq!(b.app_provider.as_deref(), Some("openai:gpt-5.5"));
        assert_eq!(b.stt.as_deref(), Some(speech_models::LOCAL_STT));
        assert_eq!(b.stt_language.as_deref(), Some("de"));
        assert!(b.key_accounts.contains(&"OPENAI_API_KEY".to_string()));
        assert!(b.key_accounts.contains(&"GEMINI_API_KEY".to_string()));
        // The default Live model (an empty setting) gets its key too: it is
        // the provider live.start names.
        s.live_provider.clear();
        assert!(brain_spec(&s).key_accounts.contains(&"GEMINI_API_KEY".to_string()));
        s.live_provider = "openai-realtime".into();
        let keys = brain_spec(&s).key_accounts;
        assert!(!keys.contains(&"GEMINI_API_KEY".to_string()), "{keys:?}");
        s.provider.clear();
        assert_eq!(
            brain_spec(&s).app_provider,
            None,
            "no model chosen yet: the brain's own"
        );
        assert_eq!(
            change_for_brain(SettingsChange::Restart, false),
            SettingsChange::Reconnect
        );
        assert_eq!(change_for_brain(SettingsChange::Restart, true), SettingsChange::Restart);
    }

    #[test]
    fn box_actions_become_commands() {
        let s = settings();
        assert_eq!(on_command(CommandAction::Submit("  ".into()), &s), vec![]);
        assert!(matches!(
            &on_command(CommandAction::Submit(" open mail ".into()), &s)[..],
            [Do::Host(HostCommand::SendText { text, replay: false, spoken: false, pointer: None })] if text == "open mail"
        ));
        assert!(matches!(
            &on_command(CommandAction::Stop, &s)[..],
            [Do::Host(HostCommand::Stop), Do::UserStopped]
        ));
        // Live never bypasses the voice package (microphone, consent).
        assert_eq!(on_command(CommandAction::SetLive(true), &s), vec![Do::Live(true)]);
        assert_eq!(on_command(CommandAction::SetLive(false), &s), vec![Do::Live(false)]);
        assert_eq!(on_command(CommandAction::Quit, &s), vec![Do::Quit]);
        // Drive from the picker without the consent: the consent dialog.
        assert_eq!(on_command(CommandAction::DriveLocked, &s), vec![Do::AskDrive]);
        assert_eq!(on_command(CommandAction::AcceptOffer, &s), vec![Do::Card(true)]);
        assert_eq!(on_command(CommandAction::OtherModels, &s), vec![Do::Card(false)]);
        assert_eq!(
            on_command(CommandAction::CopyAnswer("a".into()), &s),
            vec![Do::Copy("a".into())]
        );
    }

    #[test]
    fn nothing_is_sent_or_heard_while_no_session_can_open() {
        let s = settings();
        let send = on_command(CommandAction::Submit("open notepad".into()), &s);
        let (kept, held) = hold_when_blocked(send.clone(), true);
        assert!(held && kept.is_empty(), "no text to a worker with no session");
        assert_eq!(hold_when_blocked(send.clone(), false), (send, false));
        let (kept, held) = hold_when_blocked(on_shell(ShellAction::TalkBegin), true);
        assert!(held, "the press is said");
        assert_eq!(kept, vec![Do::StopSpeech], "and the microphone stays closed");
        // A release always goes through: a press begun before the block
        // still closes the microphone (and a release of nothing is a no-op).
        let (kept, held) = hold_when_blocked(on_shell(ShellAction::TalkEnd), true);
        assert!(!held);
        assert_eq!(kept, on_shell(ShellAction::TalkEnd));
        assert!(kept.contains(&Do::Talk(false)));
        let (kept, held) = hold_when_blocked(on_shell(ShellAction::StopTask), true);
        assert!(!held && kept.len() == 3, "Stop still works");
    }

    #[test]
    fn the_card_offers_the_model_first_then_the_mode_fixes() {
        let mut s = settings();
        s.mode = Mode::DryRun;
        let mut m = AppModel::new();
        assert_eq!(card_click(&m, true, &s), vec![]);
        m.mode_card = modes::after_task(Mode::DryRun);
        // Switch to Drive goes through the Drive consent dialog.
        assert_eq!(card_click(&m, true, &s), vec![Do::AskDrive]);
        // Use Background with no app picked: saved, then the picker.
        let out = card_click(&m, false, &s);
        assert!(
            matches!(&out[..], [Do::Save(n, SettingsChange::Reconnect, _), Do::PickApp] if n.mode == Mode::Background)
        );
        m.mode_card = modes::blocked_card(Mode::Background, true);
        assert_eq!(card_click(&m, true, &s), vec![Do::PickApp]);
        s.drive_consent = true;
        assert!(matches!(&card_click(&m, false, &s)[..], [Do::Save(n, _, _)] if n.mode == Mode::Drive));
        m.offer = Some(crate::shell::ModelOffer {
            provider: None,
            title: "Pick a real model".into(),
            note: "No key".into(),
        });
        assert_eq!(card_click(&m, true, &s), vec![Do::AcceptOffer]);
        assert_eq!(card_click(&m, false, &s), vec![Do::OpenSettings(Pane::Models)]);
    }

    #[test]
    fn drive_from_the_picker_asks_first_and_background_picks_an_app() {
        let mut s = settings();
        assert_eq!(set_mode(&s, Mode::Drive), vec![Do::AskDrive]);
        s.drive_consent = true;
        s.mode = Mode::DryRun;
        assert!(matches!(
            &set_mode(&s, Mode::Drive)[..],
            [Do::Save(n, SettingsChange::Reconnect, _)] if n.mode == Mode::Drive
        ));
        let out = set_mode(&s, Mode::Background);
        assert!(matches!(&out[..], [Do::Save(n, _, _), Do::PickApp] if n.capture_mode == "app"));
    }

    #[test]
    fn shortcuts_stop_talk_and_hush() {
        assert_eq!(
            on_shell(ShellAction::StopTask),
            vec![Do::Host(HostCommand::Stop), Do::StopSpeech, Do::UserStopped]
        );
        // Talking about a drawing keeps it; only Esc clears them.
        assert_eq!(on_shell(ShellAction::TalkBegin), vec![Do::StopSpeech, Do::Talk(true)]);
        assert_eq!(on_shell(ShellAction::Hush), vec![Do::Hush]);
        assert_eq!(on_shell(ShellAction::TalkEnd), vec![Do::Talk(false)]);
        assert_eq!(on_shell(ShellAction::ToggleBox), vec![Do::ToggleBox]);
    }

    #[derive(Default)]
    struct LiveSteps {
        yes: bool,
        log: Vec<String>,
    }
    impl LiveOnSteps for LiveSteps {
        fn consent(&mut self) -> Result<(), String> {
            self.log.push("consent".into());
            if self.yes { Ok(()) } else { Err("not accepted".into()) }
        }
        fn accept(&mut self) {
            self.log.push("accept".into());
        }
        fn start(&mut self) {
            self.log.push("start".into());
        }
        fn refuse(&mut self, why: &str) {
            self.log.push(format!("refuse {why}"));
        }
    }

    #[test]
    fn live_starts_only_after_consent_and_never_after_a_no() {
        let mut yes = LiveSteps {
            yes: true,
            ..Default::default()
        };
        turn_live_on(false, &mut yes);
        assert_eq!(yes.log, vec!["consent", "accept", "start"], "consent first");
        let mut no = LiveSteps::default();
        turn_live_on(false, &mut no);
        assert_eq!(no.log.len(), 2, "{:?}", no.log);
        assert_eq!(no.log[0], "consent");
        assert!(no.log[1].starts_with("refuse Live stays off"), "{:?}", no.log);
        // Kept on this computer: voice refuses; nobody is asked.
        let mut local = LiveSteps {
            yes: true,
            ..Default::default()
        };
        turn_live_on(true, &mut local);
        assert_eq!(local.log, vec!["start"]);
    }

    #[test]
    fn a_confirmation_without_a_pill_says_it_is_declined() {
        let t = confirm_without_pill("Send the email?");
        assert!(t.starts_with("Send the email?") && t.contains("declined"), "{t}");
    }

    #[test]
    fn return_never_approves_the_pill_from_the_hook() {
        assert_eq!(confirm_key(0x0D), None, "Return typed in another app");
        assert_eq!(confirm_key(0x1B), Some(false));
        assert!((0..=0xFE).filter_map(confirm_key).all(|a| !a), "no key approves");
    }

    #[test]
    fn the_task_book_feeds_history_and_recent() {
        let mut b = TaskBook::in_memory();
        b.begin_session("dry-run", 1_000);
        let u = |id: &str, state: &str| TaskUpdate {
            task_id: id.into(),
            state: state.into(),
            title: format!("task {id}"),
            notes: vec![],
            origin: Some("user".into()),
        };
        b.on_task(&u("1", "active"), 1_000);
        b.on_task(&u("1", "done"), 3_000);
        b.on_task(&u("2", "active"), 4_000);
        b.on_task(&u("3", "queued"), 4_500);
        let h = history_tasks(&b, true);
        assert_eq!(h.len(), 3);
        assert!(
            h.iter()
                .any(|t| t.title == "task 1" && t.state == "done" && t.live_id.is_none())
        );
        let live = |title: &str| h.iter().find(|t| t.title == title).and_then(|t| t.live_id.clone());
        assert_eq!(live("task 2").as_deref(), Some("2"), "the brain's id, not the book's");
        assert_eq!(live("task 3").as_deref(), Some("3"));
        assert!(
            history_tasks(&b, false).iter().all(|t| t.live_id.is_none()),
            "the session closed: nothing to act on"
        );
        // A new session: the old ids mean nothing to the new brain session.
        b.begin_session("dry-run", 20_000);
        assert!(history_tasks(&b, true).iter().all(|t| t.live_id.is_none()));
        let r = recent_items(&b, 10_000);
        assert_eq!(r.len(), 1, "only finished tasks");
        assert_eq!(r[0].title, "task 1");
        assert!(r[0].landed);
    }

    struct FakeChild;
    impl BrainChild for FakeChild {
        fn alive(&mut self) -> bool {
            true
        }
        fn notes(&self) -> Vec<String> {
            vec![]
        }
        fn stop(&mut self) {}
    }
    struct FakeLauncher(Arc<Mutex<Vec<Vec<String>>>>);
    impl BrainLauncher for FakeLauncher {
        fn python(&self, _exe: &Path) -> Option<PathBuf> {
            Some(PathBuf::from("python.exe"))
        }
        fn place(&self, asked: SocketAddr) -> Result<Place, String> {
            Ok(Place::Start {
                addr: asked,
                moved: None,
            })
        }
        fn start(&mut self, launch: Launch) -> Result<Box<dyn BrainChild>, String> {
            self.0.lock().unwrap().push(launch.args);
            Ok(Box::new(FakeChild))
        }
    }

    #[test]
    fn queued_brain_starts_merge_to_the_newest() {
        let e = |t: u64| BrainReq::Ensure(t, brain_spec(&settings()));
        assert_eq!(coalesce(vec![e(1), e(2), e(3)]), vec![e(3)], "one start, the newest");
        assert_eq!(
            coalesce(vec![e(1), e(2), BrainReq::Stop, e(3), e(4)]),
            vec![e(2), BrainReq::Stop, e(4)],
            "a Stop keeps its place"
        );
        assert_eq!(coalesce(vec![BrainReq::Stop]), vec![BrainReq::Stop]);
    }

    #[test]
    fn one_revive_at_a_time_and_only_launches_count_against_an_update() {
        let mut revive = Some(5);
        assert!(!revive_answered(&mut revive, 4), "an older answer");
        assert_eq!(revive, Some(5), "still in flight");
        assert!(revive_answered(&mut revive, 5));
        assert_eq!(revive, None);
        let mut revive = Some(5);
        assert!(!revive_answered(&mut revive, 7), "a newer start replaced it");
        assert_eq!(revive, None, "never left pending");
        let launched = StartFailure {
            reason: "exited".into(),
            launched: true,
        };
        let port = StartFailure {
            reason: "port used".into(),
            launched: false,
        };
        assert!(counts_against_update(&launched, false));
        assert!(!counts_against_update(&launched, true), "a revive's retry");
        assert!(!counts_against_update(&port, false), "a foreign listener");
    }

    #[test]
    fn a_crashed_brain_is_started_again_and_the_session_follows() {
        let mut s = settings();
        s.onboarded = true;
        s.auto_start_brain = true;
        let ours = ("ws://127.0.0.1:8765/v1/session".to_string(), Some("tok".to_string()));
        assert!(should_revive(&s, Some(&ours), 10_000, 0));
        assert!(
            !should_revive(&s, Some(&ours), 10_000, 9_000),
            "not more than every 5 s"
        );
        let theirs = (ours.0.clone(), None);
        assert!(!should_revive(&s, Some(&theirs), 10_000, 0), "a brain the user started");
        assert!(!should_revive(&s, None, 10_000, 0));
        s.auto_start_brain = false;
        assert!(!should_revive(&s, Some(&ours), 10_000, 0));
        assert!(
            !revive_needs_connect(Some(&ours), &ours.0, &ours.1),
            "alive: keep the backoff"
        );
        assert!(revive_needs_connect(Some(&ours), &ours.0, &Some("new".into())));

        // The manager starts a dead child again, with a new owner token.
        struct Dead;
        impl BrainChild for Dead {
            fn alive(&mut self) -> bool {
                false
            }
            fn notes(&self) -> Vec<String> {
                vec![]
            }
            fn stop(&mut self) {}
        }
        struct DeadLauncher(Arc<Mutex<u32>>);
        impl BrainLauncher for DeadLauncher {
            fn python(&self, _exe: &Path) -> Option<PathBuf> {
                Some(PathBuf::from("python.exe"))
            }
            fn place(&self, asked: SocketAddr) -> Result<Place, String> {
                Ok(Place::Start {
                    addr: asked,
                    moved: None,
                })
            }
            fn start(&mut self, _launch: Launch) -> Result<Box<dyn BrainChild>, String> {
                *self.0.lock().unwrap() += 1;
                Ok(Box::new(Dead))
            }
        }
        let starts = Arc::new(Mutex::new(0));
        let vault: Arc<dyn SecretStore> = Arc::new(MemVault::new());
        let mut m = BrainManager::with_launcher(
            PathBuf::from("app.exe"),
            vault,
            std::env::temp_dir(),
            Box::new(DeadLauncher(starts.clone())),
        );
        let spec = brain_spec(&s);
        let (url, first, _) = m.ensure(&spec).unwrap();
        let (_, second, _) = m.ensure(&spec).unwrap();
        assert_eq!(*starts.lock().unwrap(), 2, "the dead brain was started again");
        assert_ne!(first, second);
        assert!(revive_needs_connect(Some(&(url.clone(), first)), &url, &second));
    }

    #[test]
    fn the_brain_starts_off_the_ui_thread_and_answers_with_its_ticket() {
        let starts = Arc::new(Mutex::new(vec![]));
        let vault: Arc<dyn SecretStore> = Arc::new(MemVault::new());
        let m = BrainManager::with_launcher(
            PathBuf::from("app.exe"),
            vault,
            std::env::temp_dir(),
            Box::new(FakeLauncher(starts.clone())),
        );
        let (tx, rx) = channel();
        let tx = Mutex::new(tx);
        let mut svc = BrainService::spawn(
            m,
            Box::new(move |a| {
                let _ = tx.lock().unwrap().send(a);
            }),
        );
        let t = svc.ensure(brain_spec(&settings()));
        let (ticket, r) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!((ticket, svc.latest()), (t, t));
        let (url, token, _) = r.unwrap();
        assert!(url.starts_with("ws://127.0.0.1:"));
        assert!(token.is_some());
        assert!(starts.lock().unwrap()[0].contains(&"--app-provider".to_string()));
        svc.shutdown();
    }

    #[test]
    fn voice_out_follows_the_speaker_when_nothing_is_under_way() {
        assert_eq!(voice_out_update(true, true, true, false), None);
        assert_eq!(voice_out_update(true, false, true, false), Some(true), "reconnect");
        assert_eq!(voice_out_update(true, false, true, true), None, "not during a task");
        assert_eq!(
            voice_out_update(true, false, false, true),
            Some(false),
            "no session: just record"
        );
        assert_eq!(voice_out_update(false, true, false, false), Some(false));
    }

    #[test]
    fn status_json_records_the_microphone_and_the_shortcut() {
        use crate::pages::MicAccess;
        let app = std::path::Path::new("C:/Program Files/Freefall/freefall-app.exe");
        let r = readiness(0, app, MicAccess::DeniedBySystem, false, None);
        assert_eq!((r.microphone.as_str(), r.accessibility), ("restricted", true));
        assert_eq!(
            readiness(0, app, MicAccess::Unknown, false, None).microphone,
            "not-asked"
        );
        let later = readiness(90_000, app, MicAccess::DeniedBySystem, false, None);
        assert!(r.same_as(&later), "only the time changed: not written again");
        let elevated = readiness(90_000, app, MicAccess::DeniedBySystem, true, None);
        assert!(!elevated.accessibility);
        assert!(!r.same_as(&elevated));
        let talk = readiness(0, app, MicAccess::Allowed, false, Some("Ctrl+Space is taken".into()));
        assert_eq!(talk.microphone, "allowed");
        assert!(!talk.same_as(&readiness(0, app, MicAccess::Allowed, false, None)));
    }
}
