//! The app on Windows (P0 phase B): one hidden top-level window owns the
//! tray icon and receives every wake-up (host events, tray clicks, the
//! command box, key edges from the hook thread, the consent question, the
//! brain thread, voice events, overlay commands). The decisions are in
//! [`crate::app`]; this file carries them out on the UI thread.
//!
//! Threads: the UI thread (STA, OleInitialize) owns the windows, the
//! overlay and the voice package; the session worker owns `win::*` (MTA)
//! and the hooks; the brain thread starts the brain. They meet only
//! through channels and PostMessageW.
//!
//! Re-entrancy: modal windows (the disclosure, the app picker, the Drive
//! dialog) and page windows that call back into the app run with the app
//! state released. Every handler borrows the state with `try_borrow_mut`;
//! a message that finds it busy is posted again, and its data waits in its
//! queue.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetForegroundWindow, GetMessageW,
    KillTimer, MSG, PostMessageW, PostQuitMessage, RegisterClassExW, SetTimer, TranslateMessage, WM_COPYDATA,
    WM_DESTROY, WM_DISPLAYCHANGE, WM_HOTKEY, WM_SETTINGCHANGE, WM_TIMER, WNDCLASSEXW, WS_EX_TOOLWINDOW, WS_POPUP,
};
use windows::core::PCWSTR;

use freefall_windows::hooks::{self, KeyEdge};

use crate::app::{self, BrainAnswer, BrainService, Do};
use crate::contracts::{
    AppSettings, ConnStatus, HostApi, HostCommand, HostEvent, Mode, SecretStore, SessionInfo, SettingsChange, StoreApi,
    SystemClock, UiSink, VoiceControl,
};
use crate::host::consent_bridge::{ANSWER_WAIT, ConsentQuestion};
use crate::host::jobs::{Job, Queue, drain, queue};
use crate::host::win_factory::WinFactory;
use crate::host::{BrainManager, Host, HostHandle, channel_asker};
use crate::overlay::draw_gate::{DrawGate, DrawShared};
use crate::overlay::{Overlay, OverlayPrefs};
use crate::pages::settings_panes::{Action, Effect as PageEffect, OptionList, Pane};
use crate::pages::{self, DisclosureAnswer, HistoryCallbacks, PagesHost};
use crate::shell::command_box::{CommandBox, WM_APP_BOX};
use crate::shell::hotkeys::{HotkeyId, Hotkeys, KeyRouter};
use crate::shell::tray::{self, Tray, TrayClick, WM_APP_TRAY};
use crate::shell::ui_sink::{Inbox, WM_APP_HOST, WinUiSink};
use crate::shell::{AppModel, Effect, single_instance, theme};
use crate::store::history::{TaskBook, unix_ms};
use crate::store::memory::MemoryStore;
use crate::store::{self, Paths, Store};
use crate::system;
use crate::system::update_flow::{UpdateAct, UpdateFlow};
use crate::system::updates::UpdateInfo;
use crate::voice::{self, Generation, Speaker, Voice, VoiceDeps, VoiceEvent};
use crate::{AppArgs, shell::ui_kit::wide};

const WM_APP_KEYS: u32 = 0x8000 + 16;
const WM_APP_CONSENT: u32 = 0x8000 + 17;
const WM_APP_BRAIN: u32 = 0x8000 + 18;
const WM_APP_VOICE: u32 = 0x8000 + 19;
const WM_APP_OVERLAY: u32 = 0x8000 + 20;
const WM_APP_LATER: u32 = 0x8000 + 21;
const WM_APP_JOB: u32 = 0x8000 + 22;
/// The registered TaskbarCreated message (0 until the window exists).
static TASKBAR_CREATED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
const TIMER_TICK: usize = 1;
const TIMER_SLOW: usize = 2;
const TICK_MS: u32 = 100;
const SLOW_MS: u32 = 1000;

/// Runs `work` on its own thread (a key check over the network, the
/// brain's CLI, an update download), never on the UI thread, which also
/// runs the overlay's Stop button and the confirmation pill; then `done`
/// on the UI thread (with the app state released: it borrows it itself,
/// and may update pages). `done` always runs: with Err when the work
/// panicked or its thread did not start, so it must clear what its job
/// set in either case.
fn spawn_job<T: Send + 'static>(
    jobs: &Queue<Job>,
    hwnd: HWND,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(Result<T, String>) + Send + 'static,
) {
    let target = hwnd.0 as isize;
    crate::host::jobs::spawn(
        jobs,
        Arc::new(move || wake(target, WM_APP_JOB)),
        crate::host::jobs::thread_starter,
        work,
        done,
    );
}

/// Posts `msg` to the app window from any thread.
fn wake(hwnd: isize, msg: u32) {
    // SAFETY: posting to a window handle is allowed from any thread; a
    // closed window makes it a no-op error.
    unsafe {
        let _ = PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(0), LPARAM(0));
    }
}

/// A UiSink that can be cloned into every session's draw gate.
#[derive(Clone)]
struct SharedSink(Arc<Mutex<Box<dyn UiSink>>>);

impl UiSink for SharedSink {
    fn post(&self, e: HostEvent) {
        if let Ok(s) = self.0.lock() {
            s.post(e);
        }
    }
}

/// Work done with the app state released (modals, pages).
enum Later {
    Do(Do),
    Consent(ConsentQuestion),
    Onboarding {
        restart: bool,
    },
    /// The tray menu (TrackPopupMenu runs its own message loop).
    Menu {
        x: i32,
        y: i32,
    },
    /// Reload an open History window (it reads the task book back).
    RefreshHistory,
    /// An update question (Download? / Restart and install?).
    UpdateAsk(UpdateAct),
}

/// "Use my ChatGPT plan" under way (`App::chatgpt_sign_in`).
struct ChatGptSignIn {
    cancel: crate::host::Cancel,
    /// The sign-in page Codex printed, once it did.
    url: Arc<Mutex<Option<String>>>,
    /// A click opened that page (the next click cancels).
    opened: bool,
}

struct App {
    hwnd: HWND,
    paths: Paths,
    store: Store,
    vault: Arc<dyn SecretStore>,
    book: TaskBook,
    memory: MemoryStore,
    model: AppModel,
    host: Option<Host>,
    handle: HostHandle,
    inboxes: Vec<Inbox>,
    consent_tx: Option<Sender<bool>>,
    consent_q: Queue<ConsentQuestion>,
    brain: Option<BrainService>,
    brain_q: Queue<BrainAnswer>,
    /// The brain the session connects to: URL and owner token.
    conn: Option<(String, Option<String>)>,
    session: Option<SessionInfo>,
    tray: Option<Tray>,
    cbox: Option<CommandBox>,
    overlay: Option<Overlay>,
    overlay_q: Rc<RefCell<VecDeque<HostCommand>>>,
    voice: Voice,
    voice_q: Queue<VoiceEvent>,
    voice_out: bool,
    keys_rx: Receiver<KeyEdge>,
    /// The low-level hooks, owned for the app's lifetime (sessions reuse
    /// them through the factory's clone).
    _hooks: crate::host::hooks_owner::HookOwner<freefall_windows::win::monitor::Monitor>,
    router: KeyRouter,
    later: VecDeque<Later>,
    elevation: system::elevation::ElevationWatch,
    /// Explorer restarted and the tray icon is not back yet (retried on
    /// the slow timer, and when the menu hands the tray back).
    tray_lost: bool,
    dark: bool,
    quitting: bool,
    /// Seconds since start (the slow timer), for retries.
    slow_ticks: u64,
    /// The tray menu is open (it holds the tray).
    menu_open: bool,
    /// The brain check a lost session asked for (its ticket), and when.
    revive: Option<u64>,
    revive_at: u64,
    /// The "go back to the last version" notice was shown (once per run).
    rollback_offered: bool,
    /// Background jobs' results for the UI thread.
    jobs: Queue<Job>,
    /// The app notes (`freefall notes --json list`), read off the UI
    /// thread, and their reads and changes in order.
    notes: store::notes::NotesCache,
    /// The update flow and the folder of its MSIs and state.
    updates: UpdateFlow,
    installer: system::updates::Installer,
    /// The running update check or download's Stop (Quit presses it).
    update_cancel: Option<crate::host::Cancel>,
    /// An install or rollback is being verified and staged on a job thread.
    install_job: bool,
    /// On-device speech models: what is here, the download's Stop, and
    /// whether their status was read.
    speech: Arc<Mutex<voice::speech_models::SpeechInstall>>,
    speech_cancel: Option<crate::host::Cancel>,
    speech_checked: bool,
    /// A speech model being removed (after the brain lets go of it).
    speech_removal: Option<voice::speech_models::PendingRemoval>,
    /// "Use my ChatGPT plan" in progress: its Stop, the sign-in page
    /// Codex printed, and whether a click opened it.
    chatgpt: Option<ChatGptSignIn>,
    first_look_running: bool,
    /// What status.json says now (written again only on a change).
    status_written: Option<store::report::Readiness>,
    /// The companion's last painting failure noted in app.log.
    overlay_error: Option<String>,
    /// The brain's last start failure shown (each new reason once).
    brain_error: Option<String>,
    /// A mode the session uses instead of the saved one, never saved: the
    /// onboarding practice's dry run (Mac `forcedMode`).
    forced_mode: Option<Mode>,
    /// The practice's request, sent once its session is open (sent before,
    /// the worker would only answer "not connected").
    practice_text: Option<String>,
    /// "Freefall recovered from an internal error" was said (once a run).
    recovered_said: bool,
}

/// How long `speech-model status|remove` may take.
const SPEECH_STATUS_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// The brain's CLI for the speech-model commands; its Cancel is the one
/// the commands check.
struct BrainCli {
    python: std::path::PathBuf,
    cancel: crate::host::Cancel,
}

impl voice::speech_models::CliRunner for BrainCli {
    fn run(
        &self,
        args: &[String],
        _cancel: &std::sync::atomic::AtomicBool,
        on_line: &mut dyn FnMut(&str),
    ) -> Result<i32, String> {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        crate::host::brain_cli(&self.python, &args, &[], &self.cancel, on_line)
    }
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// Runs `f` on the app state; None when it is busy (a re-entrant message)
/// or gone.
fn with_app<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    APP.with(|a| match a.try_borrow_mut() {
        Ok(mut g) => g.as_mut().map(f),
        Err(_) => None,
    })
}

/// The app's entry on Windows: single instance, the windows, the loop.
pub fn run(ctx: crate::context::AppContext, raw: &[String]) -> i32 {
    let args = ctx.args;
    let _ = system::minimal_dumps();
    let logs = crate::store::paths::paths().logs;
    let Some(_guard) = single_instance::acquire_single_instance(raw) else {
        let _ = system::crash_log::note(&logs, "a second launch handed over to the running Freefall");
        return 0;
    };
    // A panic leaves its reason and a backtrace in Logs/app.log, beside
    // brain.log.
    system::crash_log::install(logs.clone());
    let _ = system::crash_log::note(&logs, &format!("started {}", crate::CLIENT_NAME));
    // SAFETY: once, on this (the UI) thread, before any window: STA for
    // TaskDialog, the clipboard and WinRT toasts. win::init (MTA) runs on
    // the session worker only.
    unsafe {
        let _ = OleInitialize(None);
    }
    let _ = crate::shell::ui_kit::init_common_controls();
    let _ = crate::shell::notify::set_app_id();
    TASKBAR_CREATED.store(tray::taskbar_created_message(), std::sync::atomic::Ordering::Relaxed);
    let hwnd = match create_window() {
        Ok(h) => h,
        Err(e) => {
            let _ = system::crash_log::note(&logs, &format!("could not create the main window: {e}"));
            let _ = crate::shell::notify::toast("Freefall could not start", &e);
            return 1;
        }
    };
    let app = match App::new(hwnd, &args) {
        Ok(a) => a,
        Err(e) => {
            let _ = system::crash_log::note(&logs, &format!("could not start: {e}"));
            let _ = crate::shell::notify::toast("Freefall could not start", &e);
            // SAFETY: our own window.
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return 1;
        }
    };
    APP.with(|a| *a.borrow_mut() = Some(app));
    // SAFETY: timers on our own window.
    unsafe {
        SetTimer(Some(hwnd), TIMER_TICK, TICK_MS, None);
        SetTimer(Some(hwnd), TIMER_SLOW, SLOW_MS, None);
    }
    start(&args);
    if args.shot.is_none() {
        with_app(|a| a.refine_model());
    }
    if let Some(name) = &args.shot {
        shot(name);
    }
    let mut msg = MSG::default();
    // SAFETY: the standard message loop on the thread that owns the windows.
    unsafe {
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let boxed = with_app(|a| a.cbox.as_ref().is_some_and(|b| b.translate(&msg))).unwrap_or(false);
            if boxed || pages::page_message(&msg) {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    APP.with(|a| a.borrow_mut().take());
    let _ = system::crash_log::note(&logs, "message loop ended");
    0
}

fn create_window() -> Result<HWND, String> {
    let profile = std::env::var("FREEFALL_PROFILE").ok().filter(|p| !p.trim().is_empty());
    let class = wide(&single_instance::window_class(profile.as_deref()));
    let title = wide("Freefall");
    // SAFETY: a class of our own with a static window procedure; the
    // strings outlive the calls.
    unsafe {
        let inst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        // A hidden top-level window (not message-only): only top-level
        // windows hear TaskbarCreated and WM_SETTINGCHANGE broadcasts.
        CreateWindowExW(
            WS_EX_TOOLWINDOW,
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(inst.into()),
            None,
        )
        .map_err(|e| e.to_string())
    }
}

impl App {
    fn new(hwnd: HWND, args: &AppArgs) -> Result<App, String> {
        let paths = store::paths();
        let mut store = Store::open(&paths);
        let vault = store::default_vault();
        // A fresh install gets its first model (Mac FirstModel): saved keys
        // and the bundled picks; the slower checks refine it later.
        let mut s = store.settings();
        let picks = store::models::ModelPicks::bundled();
        if store::settle_provider(&mut s, &vault.accounts(), &picks) {
            let _ = store.update(s);
        }
        let installer = system::updates::Installer::new(paths.updates.clone());
        installer.record_launch(system::updates::CURRENT);
        let mut book = TaskBook::load(&paths.history);
        let offset = utc_offset_min();
        book.set_utc_offset_min(offset);
        let memory = MemoryStore::load(&paths.memory);
        let target = hwnd.0 as isize;

        // The worker's events, and the draw gate's.
        let (sink, inbox) = WinUiSink::create(hwnd);
        let (draw_sink, draw_inbox) = WinUiSink::create(hwnd);
        let draw_sink = SharedSink(Arc::new(Mutex::new(draw_sink)));

        // The overlay first: the session's draw gate shares its drawings.
        let overlay_q: Rc<RefCell<VecDeque<HostCommand>>> = Rc::new(RefCell::new(VecDeque::new()));
        let q = overlay_q.clone();
        let made = make_overlay(target, q, DrawShared::new(), &store.settings());
        let overlay_note = made.as_ref().err().cloned();
        let overlay = made.ok();
        if let Some(o) = overlay.as_ref() {
            share_look(o, &store.settings());
        }
        let shared = overlay.as_ref().map(|o| o.shared());

        // Key edges from the hook thread: a channel send and a wake only.
        // The hooks start now and live as long as the app (the Mac's global
        // monitor): the talk chord, Esc and Esc twice work before any
        // session opens. Sessions reuse them.
        let (keys_tx, keys_rx) = channel::<KeyEdge>();
        let keys_tx = Mutex::new(keys_tx);
        let hooks = crate::host::win_factory::app_hooks(std::sync::Arc::new(move |e| {
            if let Ok(tx) = keys_tx.lock() {
                let _ = tx.send(e);
            }
            wake(target, WM_APP_KEYS);
        }));
        let hooks_note = hooks.ensure().err();
        let mut factory = WinFactory::new();
        factory.hooks = Some(hooks.clone());
        if let Some(shared) = shared {
            let s2 = draw_sink.clone();
            factory.overlay = Some(Box::new(move || {
                Box::new(draw_gate(shared.clone(), s2.clone())) as Box<dyn freefall_client_core::backend::Overlay>
            }));
        }
        factory.opener = Some(Box::new(system::seams::opener));
        factory.clipboard = Some(Box::new(system::seams::clipboard));
        // F27: the password mask on every frame; if it cannot start, every
        // frame is held rather than sent unmasked.
        factory.filter = Some(Box::new(|| match system::seams::mask_filter() {
            Ok(f) => f,
            Err(e) => Box::new(move |_, _| Err(format!("{}{e}", freefall_client_core::backend::HELD_PREFIX))),
        }));

        let consent_q: Queue<ConsentQuestion> = queue();
        let cq = consent_q.clone();
        let (asker, consent_tx) = channel_asker(
            Box::new(move |q| {
                if let Ok(mut g) = cq.lock() {
                    g.push_back(q);
                }
                wake(target, WM_APP_CONSENT);
            }),
            ANSWER_WAIT,
        );
        let opts = crate::host::HostOptions {
            consent_path: Some(paths.consent.clone()),
            ..Default::default()
        };
        let host = Host::spawn_with(factory, sink, Box::new(SystemClock), Box::new(asker), opts);
        let handle = host.handle();

        // The brain thread (only when the app starts the brain).
        let brain_q: Queue<BrainAnswer> = queue();
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let bq = brain_q.clone();
        let brain = Some(BrainService::spawn(
            BrainManager::new(exe, vault.clone(), paths.logs.clone()),
            Box::new(move |a| {
                if let Ok(mut g) = bq.lock() {
                    g.push_back(a);
                }
                wake(target, WM_APP_BRAIN);
            }),
        ));

        // Voice: microphone, speech and playback.
        let voice_q: Queue<VoiceEvent> = queue();
        let vq = voice_q.clone();
        let events: voice::Events = Arc::new(move |e| {
            if let Ok(mut g) = vq.lock() {
                g.push_back(e);
            }
            wake(target, WM_APP_VOICE);
        });
        let (voice, voice_out) = build_voice(&store.settings(), handle.clone(), vault.as_ref(), events);

        let s = store.settings();
        let dark = theme::is_dark_taskbar();
        let mut model = AppModel::new();
        sync_model(&mut model, &s);
        let tray = Tray::create(hwnd, model.tray_state(), dark).ok();
        let mut cbox = CommandBox::create(hwnd, s.see_freefall).ok();
        if let Some(b) = cbox.as_mut() {
            b.set_palette(theme::current_palette());
        }
        let _ = args;
        let mut app = App {
            hwnd,
            paths,
            store,
            vault,
            book,
            memory,
            model,
            host: Some(host),
            handle,
            inboxes: vec![inbox, draw_inbox],
            consent_tx: Some(consent_tx),
            consent_q,
            brain,
            brain_q,
            conn: None,
            session: None,
            tray,
            cbox,
            overlay,
            overlay_q,
            voice,
            voice_q,
            voice_out,
            keys_rx,
            _hooks: hooks,
            router: KeyRouter::new(s.companion.talk),
            later: VecDeque::new(),
            elevation: Default::default(),
            tray_lost: false,
            dark,
            quitting: false,
            slow_ticks: 0,
            menu_open: false,
            revive: None,
            revive_at: 0,
            rollback_offered: false,
            jobs: queue(),
            notes: Default::default(),
            updates: UpdateFlow::new(),
            update_cancel: None,
            install_job: false,
            installer,
            speech: Arc::new(Mutex::new(voice::speech_models::SpeechInstall::new())),
            speech_cancel: None,
            speech_checked: false,
            speech_removal: None,
            chatgpt: None,
            first_look_running: false,
            status_written: None,
            overlay_error: None,
            brain_error: None,
            forced_mode: None,
            practice_text: None,
            recovered_said: false,
        };
        app.apply_shortcuts(&s);
        app.refresh_recent();
        app.apply_visibility(&s);
        app.write_status();
        app.diag(&match &overlay_note {
            None => "companion overlay created".to_string(),
            Some(e) => format!("companion overlay failed: {e} (failures go to balloons)"),
        });
        app.diag(match &hooks_note {
            None => "keyboard hook started",
            Some(_) => "keyboard hook not started",
        });
        if let Some(e) = hooks_note {
            app.diag(&format!("keyboard hook failed: {e}"));
            app.notice(&format!(
                "Freefall cannot watch the keyboard, so the talk shortcut and Esc twice do not work yet: {e}"
            ));
        }
        Ok(app)
    }

    fn settings(&self) -> AppSettings {
        self.store.settings()
    }

    // ---- the brain and the session

    /// Start (or restart) the brain, then open the session.
    fn start_brain(&mut self) {
        let s = self.settings();
        if !app::may_open_session(&s, self.forced_mode) {
            return;
        }
        if s.auto_start_brain && self.brain.is_some() {
            self.model.apply(&HostEvent::Status(ConnStatus::Connecting), now());
            let spec = app::brain_spec(&s);
            self.diag(&format!(
                "starting the brain (model {})",
                spec.app_provider.as_deref().unwrap_or("default")
            ));
            if let Some(b) = self.brain.as_mut() {
                b.ensure(spec);
            }
            self.refresh();
            return;
        }
        self.conn = Some((s.brain_url.clone(), None));
        self.connect();
    }

    /// The session is lost: is the app's brain still running? The brain
    /// thread starts a dead one again; its answer reopens the session only
    /// when the brain moved (see [`app::revive_needs_connect`]).
    fn revive_brain(&mut self) {
        let s = self.settings();
        let now = now();
        // One revive in flight at most: each Unreachable would queue another
        // start behind a hanging one.
        if self.revive.is_some() || !app::should_revive(&s, self.conn.as_ref(), now, self.revive_at) {
            return;
        }
        self.revive_at = now;
        if let Some(b) = self.brain.as_mut() {
            self.revive = Some(b.ensure(app::brain_spec(&s)));
        }
    }

    fn on_brain(&mut self, (ticket, r): BrainAnswer) {
        // Any answer from the restart on: the old brain let go of the files
        // of the speech model being removed.
        if self.speech_removal.as_mut().is_some_and(|p| p.brain_answered(ticket)) {
            self.run_speech_removal();
        }
        // Before the stale check: an answer that replaced the revive ends it.
        let revive = app::revive_answered(&mut self.revive, ticket);
        if self.brain.as_ref().is_some_and(|b| b.latest() != ticket) {
            return; // an older start: a newer one is on its way
        }
        match r {
            Ok((url, token, _)) if revive && !app::revive_needs_connect(self.conn.as_ref(), &url, &token) => {
                // Alive: the session's own retries carry on.
            }
            Ok((url, token, notes)) => {
                self.diag(&format!(
                    "brain ready at {url} ({})",
                    if token.is_some() {
                        "started by the app"
                    } else {
                        "one the app did not start"
                    }
                ));
                self.brain_error = None;
                if token.is_some() {
                    self.brain_health(true);
                }
                for n in notes {
                    self.notice(&n);
                }
                self.conn = Some((url, token));
                self.connect();
            }
            Err(f) => {
                if app::counts_against_update(&f, revive) {
                    self.brain_health(false);
                }
                let reason = crate::host::plain_reason(&f.reason);
                self.diag(&format!("brain did not start: {reason}"));
                let new_reason = self.brain_error.as_deref() != Some(reason.as_str());
                self.brain_error = Some(reason.clone());
                let notices: Vec<String> = self
                    .model
                    .apply(&HostEvent::Status(ConnStatus::Unreachable(reason.clone())), now())
                    .into_iter()
                    .filter_map(|e| match e {
                        Effect::Notice(n) => Some(n),
                        _ => None,
                    })
                    .collect();
                // The model says it after a lost session; a first start
                // that failed is said here, once per new reason.
                if notices.is_empty() && new_reason {
                    self.notice(&format!("Freefall's brain did not start: {reason}"));
                }
                for n in notices {
                    self.notice(&n);
                }
                self.cancel_practice(app::PracticeEnd::BrainFailed);
                self.push_feedback();
                self.refresh();
            }
        }
    }

    /// Open (or reopen) the session with the current settings.
    fn connect(&mut self) {
        let s = app::session_settings(&self.settings(), self.forced_mode);
        if !app::may_open_session(&s, self.forced_mode) {
            return;
        }
        let Some((url, token)) = self.conn.clone() else {
            self.start_brain();
            return;
        };
        let features = app::features(self.overlay.is_some(), self.voice_out);
        match app::session_spec(&s, &url, token, features, app::memory_text(&s, &self.memory)) {
            Some(spec) => self.handle.send(HostCommand::Connect(spec)),
            None => {
                // Nothing may be shared yet: the session in the old mode
                // (or with the old app) must not carry on, and a press of
                // talk says why instead of waiting for a brain never asked.
                self.handle.send(HostCommand::Disconnect);
                let why = crate::shell::modes::blocked(app::session_mode(&s), true).unwrap_or_default();
                self.diag(&format!("no session: {why}"));
                self.notice(&why);
                self.queue_pick_app();
            }
        }
    }

    /// The app picker, once (a mode change and its reconnect both ask).
    fn queue_pick_app(&mut self) {
        if !self.later.iter().any(|l| matches!(l, Later::Do(Do::PickApp))) {
            self.later.push_back(Later::Do(Do::PickApp));
        }
        wake(self.hwnd.0 as isize, WM_APP_LATER);
    }

    /// The practice's request to its open session.
    fn send_practice(&mut self, text: String) {
        self.handle.send(HostCommand::SendText {
            text,
            replay: false,
            spoken: false,
            pointer: None,
        });
        self.model.feedback.submitted(&ConnStatus::Ready, None, now());
        self.push_feedback();
    }

    /// The practice ends early (a stop, the brain failing, the request line
    /// giving up): its held request is dropped so it never goes out when a
    /// session opens later, and the session leaves the forced dry run. The
    /// worker may hold the practice's session spec already, so it gets the
    /// saved mode's spec (onboarded, with a brain address), or closes
    /// (before onboarding ends nothing may run). Never starts the brain, so
    /// a failed start cannot loop through here.
    fn cancel_practice(&mut self, why: app::PracticeEnd) {
        if !app::practice_cancels(self.forced_mode, self.practice_text.is_some(), why) {
            return;
        }
        self.diag(&format!("practice cancelled: {why:?}"));
        self.end_forced_mode(false);
        if !self.settings().onboarded {
            self.handle.send(HostCommand::Disconnect);
        } else if self.conn.is_some() {
            self.connect();
        }
    }

    /// The practice's forced mode ends: the session goes back to the saved
    /// mode (reopened when `reopen` and onboarding is done; closed while it
    /// is not, as nothing may run before it ends).
    fn end_forced_mode(&mut self, reopen: bool) {
        self.practice_text = None;
        if self.forced_mode.take().is_none() {
            return;
        }
        let s = self.settings();
        sync_model(&mut self.model, &s);
        if !reopen {
            return;
        }
        if s.onboarded {
            self.connect();
        } else {
            self.handle.send(HostCommand::Disconnect);
        }
    }

    /// Save settings and do what the change needs.
    fn save(&mut self, new: AppSettings, change: SettingsChange, effect: PageEffect) -> Result<(), String> {
        let old = self.settings();
        let mut classified = self.store.update(new.clone())?;
        // The speed tier is in session.create: crossing it reconnects.
        if classified == SettingsChange::Nothing && app::speed_tier(&old) != app::speed_tier(&new) {
            classified = SettingsChange::Reconnect;
        }
        let change = match (change, classified) {
            (SettingsChange::Restart, _) | (_, SettingsChange::Restart) => SettingsChange::Restart,
            (SettingsChange::Reconnect, _) | (_, SettingsChange::Reconnect) => SettingsChange::Reconnect,
            _ => SettingsChange::Nothing,
        };
        self.apply_local(&old, &new, effect);
        if !old.onboarded && new.onboarded {
            // Onboarding is over: the practice's dry run with it.
            self.end_forced_mode(false);
            self.start_brain();
            return Ok(());
        }
        match app::change_for_brain(change, new.auto_start_brain) {
            SettingsChange::Restart => self.start_brain(),
            SettingsChange::Reconnect => self.connect(),
            SettingsChange::Nothing => {}
        }
        Ok(())
    }

    /// The local effects of a settings change (overlay, voice, shortcuts,
    /// memory, own windows).
    fn apply_local(&mut self, old: &AppSettings, new: &AppSettings, effect: PageEffect) {
        sync_model(&mut self.model, &app::session_settings(new, self.forced_mode));
        if let Some(o) = self.overlay.as_mut() {
            o.set_style(&OverlayPrefs::from_settings(new));
            share_look(o, new);
        }
        self.apply_visibility(new);
        let speech = old.voice_on != new.voice_on
            || old.voice_engine != new.voice_engine
            || old.voice_name != new.voice_name
            || old.voice_rate != new.voice_rate
            || effect == PageEffect::Speech;
        if speech {
            let engine = speech_engine(new, self.vault.as_ref(), self.voice_sink(), self.voice_gen());
            self.voice.set_speech_engine(engine);
            self.refresh_voice_out();
        }
        self.voice.set_device(new.companion.microphone_id.clone());
        self.voice.set_language(&new.voice_language);
        self.voice
            .set_voice_kept_local(voice::speech_models::voice_kept_local(new));
        if old.companion != new.companion || effect == PageEffect::Shortcuts {
            self.apply_shortcuts(new);
        }
        if effect == PageEffect::Memory || old.companion.memory_enabled != new.companion.memory_enabled {
            let text = app::memory_text(new, &self.memory).unwrap_or_default();
            self.handle.send(HostCommand::SetMemory(text));
        }
        self.refresh();
    }

    fn apply_visibility(&mut self, s: &AppSettings) {
        if let Some(o) = self.overlay.as_mut() {
            o.set_visible_to_capture(s.see_freefall, s.drawings_visible);
        }
        if let Some(b) = self.cbox.as_mut() {
            b.set_visible_to_capture(s.see_freefall);
        }
    }

    fn apply_shortcuts(&mut self, s: &AppSettings) {
        let talk = s
            .companion
            .talk
            .or_else(|| Some(crate::shell::default_talk(crate::shell::hotkeys::has_ime_keyboard())));
        Hotkeys::unregister_all(self.hwnd);
        let mut problems = vec![];
        for (id, r) in Hotkeys::register(self.hwnd, s.companion.open, s.companion.stop) {
            if let Err(e) = r {
                problems.push(format!("{id:?}: {e}"));
            }
        }
        let talk_result = Hotkeys::register_talk(self.hwnd, talk);
        self.diag(&format!(
            "talk shortcut {}: {}",
            talk.as_ref()
                .map(crate::shell::display)
                .unwrap_or_else(|| "none".into()),
            match &talk_result {
                Some(Ok(())) => "registered".to_string(),
                Some(Err(e)) => e.clone(),
                None => "off".to_string(),
            }
        ));
        if let Some(Err(e)) = talk_result {
            problems.push(e);
        }
        // The hook must not take the talk chord for the user taking over.
        hooks::set_talk_chord(talk.map(|c| (c.vk, c.mod_bits())));
        for a in self.router.set_talk(talk) {
            self.run(app::on_shell(a));
        }
        self.model.talk = talk;
        self.model.shortcut_note = problems.into_iter().next();
    }

    fn voice_sink(&self) -> voice::speaker::Sink {
        self.voice.sink()
    }

    fn voice_gen(&self) -> Generation {
        self.voice.generation()
    }

    // ---- events

    fn on_host_events(&mut self) {
        let events: Vec<HostEvent> = self.inboxes.iter().flat_map(|i| i.drain()).collect();
        for e in events {
            self.on_host_event(e);
        }
        self.refresh();
    }

    fn on_host_event(&mut self, e: HostEvent) {
        let now_ms = now();
        let s = self.settings();
        let mut practice_over = false;
        let mut stopped_by_user = false;
        match &e {
            // Esc twice seen by the session, or the answer to a Stop.
            HostEvent::Stopped { by_user: true } => stopped_by_user = true,
            HostEvent::Created(info) => {
                self.diag(&format!(
                    "session open ({})",
                    app::session_mode(&app::session_settings(&s, self.forced_mode)).as_str()
                ));
                self.session = Some(info.clone());
                if let Some(t) = self.practice_text.take().filter(|_| self.forced_mode.is_some()) {
                    self.send_practice(t);
                }
                let mode = app::session_mode(&app::session_settings(&s, self.forced_mode));
                self.book.begin_session(mode.as_str(), unix_ms());
                let (recipients, _) = recipients_for(info, self.conn.as_ref().map(|c| c.0.as_str()));
                if let Some(b) = self.cbox.as_mut() {
                    b.set_recipients(recipients);
                }
            }
            HostEvent::Task(u) => {
                // After the model has seen it (its Done says "dry run").
                practice_over = app::forced_mode_ends(self.forced_mode, &u.state);
                self.book.on_task(u, unix_ms());
                let first_run = !s.onboarded;
                if store::memory::remembers(u, s.companion.memory_enabled, first_run) {
                    let _ = self.memory.record(&u.title, unix_ms());
                }
                let _ = self.book.save();
                self.refresh_recent();
                self.later_once(Later::RefreshHistory);
            }
            HostEvent::Clock(c) => {
                self.book.on_clock(c);
                self.later_once(Later::RefreshHistory);
            }
            HostEvent::Error {
                code,
                speech_fallback: false,
                ..
            } => {
                // The code only: messages may quote what is on screen.
                self.diag(&format!("brain error: {code}"));
            }
            HostEvent::Style(st) => match app::apply_style(&s, st) {
                Ok(new) => {
                    let _ = self.save(new, SettingsChange::Nothing, PageEffect::Overlay);
                }
                Err(why) => self.notice(&why),
            },
            HostEvent::Status(st) => {
                match st {
                    ConnStatus::Off if self.session.is_some() => {
                        self.diag("session closed");
                        self.session = None;
                        self.later_once(Later::RefreshHistory);
                    }
                    ConnStatus::Off => {
                        self.session = None;
                        // History's task buttons need an open session.
                        self.later_once(Later::RefreshHistory);
                    }
                    ConnStatus::Unreachable(why) => {
                        self.diag(&format!("brain unreachable: {}", why.trim()));
                        self.revive_brain()
                    }
                    _ => {}
                }
                self.write_status();
            }
            _ => {}
        }
        // The voice package speaks `say` itself and plays voice_out. It
        // takes the speech fallback's error (this PC transcribes the
        // recording): neither the companion nor the model shows that error,
        // the request line says "Transcribing on this PC…" instead.
        if self.voice.on_host_event(&e) {
            self.diag("the brain has no speech-to-text: transcribing on this PC");
            self.model.feedback.transcribing_here(now_ms);
            self.push_feedback();
            return;
        }
        if let Some(o) = self.overlay.as_mut() {
            o.on_host_event(&e);
        }
        for fx in self.model.apply(&e, now_ms) {
            match fx {
                Effect::Speak(_) => {} // spoken by the voice package from the same event
                Effect::ShowConfirm(p) => {
                    // The pill (with Now and Cancel) shows whenever the
                    // overlay is up, the companion hidden or not, as on the
                    // Mac. No overlay (it failed at startup): try once more,
                    // so the user has something to click.
                    if self.overlay.is_none()
                        && let Ok(o) = make_overlay(self.hwnd.0 as isize, self.overlay_q.clone(), DrawShared::new(), &s)
                    {
                        share_look(&o, &s);
                        self.overlay = Some(o);
                        self.apply_visibility(&s);
                        if let Some(o) = self.overlay.as_mut() {
                            o.on_host_event(&e);
                        }
                    }
                    if self.overlay.is_none() {
                        let _ = crate::shell::notify::toast("Freefall asks", &app::confirm_without_pill(&p.summary));
                    }
                }
                Effect::Notice(n) => self.notice(&n),
                Effect::Flush => self.voice.hush(),
                Effect::RecordWait { cmd_id, ms } => self.book.on_confirm_waited(&cmd_id, ms),
            }
        }
        self.voice.set_busy(self.model.task_running());
        self.push_feedback();
        if practice_over {
            self.end_forced_mode(true);
        } else if stopped_by_user {
            self.cancel_practice(app::PracticeEnd::UserStop);
        }
    }

    /// One line in Logs/app.log: what push to talk did, so a live test
    /// shows where a press stopped (levels and states only, never words or
    /// audio).
    fn diag(&self, words: &str) {
        let _ = system::crash_log::note(&self.paths.logs, words);
    }

    /// The request line (shell::feedback) to the companion. With no
    /// companion, a failure goes to a balloon once.
    fn push_feedback(&mut self) {
        let alert = self.model.feedback.take_alert();
        if let Some(a) = &alert {
            self.diag(&format!("request failed: {a}"));
        }
        let mode = self.model.mode;
        let view = self.model.feedback.view().map(|mut v| {
            if v.stage != crate::shell::feedback::Stage::Failed {
                v.text = crate::shell::modes::tagged(mode, &v.text);
            }
            v
        });
        match self.overlay.as_mut() {
            Some(o) => o.set_feedback(view),
            None => {
                if let (Some(a), Some(t)) = (alert, self.tray.as_ref()) {
                    t.balloon("Freefall", &a);
                }
            }
        }
    }

    fn on_keys(&mut self) {
        let task = self.model.task_running();
        let confirm = self.model.confirm.is_some();
        while let Ok(e) = self.keys_rx.try_recv() {
            // The hook hears keys typed in every app: only Esc answers the
            // pill (no), never Return (Mac BuddyViews).
            if confirm
                && let KeyEdge::Down { vk, injected, .. } = e
                && app::confirm_key(vk) == Some(false)
                && let Some(o) = self.overlay.as_mut()
            {
                o.decline_key(injected);
            }
            for a in self.router.on_edge(e, task) {
                self.run_request(app::on_shell(a));
            }
        }
    }

    fn on_voice(&mut self) {
        let now_ms = now();
        // Levels come once per 40 ms chunk: only the newest counts.
        let mut level = None;
        for e in drain(&self.voice_q) {
            match e {
                VoiceEvent::Listening(on) => {
                    self.diag(if on { "microphone open" } else { "microphone closed" });
                    if !on {
                        // Closed by the cap or a stall while still held.
                        self.model.feedback.mic_closed(now_ms);
                    }
                    self.model.set_listening(on);
                    if let Some(o) = self.overlay.as_mut() {
                        o.set_mic_open(on);
                    }
                }
                VoiceEvent::Level(l) => level = Some(l),
                VoiceEvent::Notice(n) => self.notice(&n),
                // The request line says it (a balloon with no companion).
                VoiceEvent::Error { short, .. } => self.model.feedback.voice_error(&short, now_ms),
                VoiceEvent::Stalled => {
                    if self.model.feedback.stage() == Some(crate::shell::feedback::Stage::Listening) {
                        self.model.feedback.no_audio();
                    } else {
                        self.notice("No sound from the microphone.");
                    }
                }
                // The speech fallback's words, sent as the request.
                VoiceEvent::Transcript(t) => self.model.feedback.transcript(&t, now_ms),
                VoiceEvent::Recovered | VoiceEvent::Fps(_) => {}
            }
        }
        if let Some(l) = level {
            self.model.feedback.level(l, now_ms);
        }
        self.push_feedback();
        self.refresh();
    }

    /// The talk keys (or the mic button) went down: the request line says
    /// Listening at once, or why it cannot (no brain yet). Live keeps its
    /// own microphone, so a press there only silences.
    fn feedback_talk_down(&mut self) {
        if self.voice.live_on() {
            return;
        }
        let problem = self.model.problem.clone();
        self.diag(&format!("talk pressed; brain: {}", self.model.status_text()));
        self.model
            .feedback
            .talk_down(&self.model.status, problem.as_deref(), now());
        self.push_feedback();
    }

    /// The talk keys (or the mic button) came up.
    fn feedback_talk_up(&mut self) {
        self.model.feedback.talk_up(now());
        self.diag(&format!(
            "talk released; loudest level {:.2}",
            self.model.feedback.peak()
        ));
    }

    fn on_overlay(&mut self) {
        let cmds: Vec<HostCommand> = self.overlay_q.borrow_mut().drain(..).collect();
        for c in cmds {
            if c == HostCommand::Stop {
                self.voice.hush();
                self.model.user_stopped(now());
            }
            self.handle.send(c);
        }
        self.refresh();
    }

    fn on_tray(&mut self, w: WPARAM, l: LPARAM) {
        match tray::decode_callback(w.0, l.0) {
            TrayClick::Toggle => self.toggle_box(),
            TrayClick::Menu { x, y } => self.later.push_back(Later::Menu { x, y }),
            TrayClick::Balloon => self.toggle_box(),
            TrayClick::None => {}
        }
    }

    fn on_box(&mut self) {
        let actions = self.cbox.as_mut().map(|b| b.take_actions()).unwrap_or_default();
        let s = self.settings();
        for a in actions {
            if a == crate::shell::command_box::CommandAction::MicToggled {
                if !self.voice.listening() && self.say_blocked() {
                    continue;
                }
                // One click is a whole press: never latched (talk.rs toggle).
                let was_listening = self.voice.listening();
                if was_listening {
                    self.feedback_talk_up();
                } else if !self.model.task_running() {
                    self.feedback_talk_down();
                }
                if let Err(e) = self.voice.toggle_talk(cursor()) {
                    self.mic_failed(&e);
                }
                self.push_feedback();
                continue;
            }
            if let crate::shell::command_box::CommandAction::Submit(t) = &a
                && !t.trim().is_empty()
            {
                let problem = self.model.problem.clone();
                self.model
                    .feedback
                    .submitted(&self.model.status, problem.as_deref(), now());
                self.push_feedback();
            }
            if a == crate::shell::command_box::CommandAction::Dismiss {
                self.model.dismiss_answer();
            }
            self.run_request(app::on_command(a, &s));
        }
        self.refresh();
    }

    fn on_hotkey(&mut self, w: WPARAM) {
        if let Some(a) = HotkeyId::from_wparam(w.0).and_then(crate::shell::hotkeys::on_hotkey) {
            self.run_request(app::on_shell(a));
        }
    }

    /// No session can open (no app picked): the request line says why, at
    /// once. True when blocked.
    fn say_blocked(&mut self) -> bool {
        let Some(why) = self.model.blocked.clone() else {
            return false;
        };
        self.diag("request held: no app picked for the session");
        self.model.feedback.fail(&why, now());
        self.push_feedback();
        true
    }

    /// `run`, holding back typed and spoken requests while no session can
    /// open (they would only meet "not connected"); the line says why.
    fn run_request(&mut self, dos: Vec<Do>) {
        let (kept, held) = app::hold_when_blocked(dos, self.model.blocked.is_some());
        if held {
            self.say_blocked();
        }
        self.run(kept);
    }

    /// Every second: the elevated-window notice in Drive, the speaker's
    /// health for voice.out.
    fn on_slow_tick(&mut self) {
        self.slow_ticks = self.slow_ticks.wrapping_add(1);
        // A handler that panicked was caught (and is in app.log): say so,
        // so a part that stopped working is not a mystery.
        if system::crash_log::take_caught() > 0 && !std::mem::replace(&mut self.recovered_said, true) {
            self.notice("Freefall recovered from an internal error. If something stopped working, quit and open it again (details in Logs/app.log).");
        }
        self.refresh_voice_out();
        if (self.tray.is_none() || self.tray_lost) && self.slow_ticks % 5 == 0 {
            self.ensure_tray();
        }
        if self.slow_ticks % 60 == 30 {
            self.daily_update_check();
        }
        if self.slow_ticks % 30 == 15 {
            self.write_status();
        }
        if app::session_mode(&self.settings()) == Mode::Drive && self.session.is_some() {
            // SAFETY: a plain read of the foreground window.
            let fg = unsafe { GetForegroundWindow() }.0 as isize;
            let blocked = system::elevation::foreground_elevated();
            if self.elevation.on_foreground(fg, blocked) == Some(true) {
                self.notice(&system::elevation::notice(None));
            }
        }
        // Drawing errors go to the brain as acks; a companion that cannot
        // paint is noted once per new reason.
        let errors = self.overlay.as_mut().map(|o| o.take_errors()).unwrap_or_default();
        if let Some(e) = errors.first()
            && self.overlay_error.as_deref() != Some(e.as_str())
        {
            self.diag(&format!(
                "companion overlay could not paint ({} times): {e}",
                errors.len()
            ));
            self.overlay_error = Some(e.clone());
        }
    }

    /// status.json for `freefall doctor`: at start, when the connection
    /// changes, and every half minute, written only when it changed.
    fn write_status(&mut self) {
        let p = pages::permission_status();
        let exe = std::env::current_exe().unwrap_or_default();
        let r = app::readiness(
            unix_ms(),
            &exe,
            p.mic,
            p.elevated_foreground,
            self.model.shortcut_note.clone(),
        );
        if self.status_written.as_ref().is_some_and(|w| w.same_as(&r)) {
            return;
        }
        if store::report::write_status(&self.paths.status, &r).is_ok() {
            self.status_written = Some(r);
        }
    }

    /// voice.out is advertised only while the speaker works (an output
    /// device that went away for good stops it); a change reopens the
    /// session when nothing is under way.
    fn refresh_voice_out(&mut self) {
        let works = self.voice.sink().lock().map(|s| s.works()).unwrap_or(false);
        let busy =
            self.model.task_running() || self.model.confirm.is_some() || self.voice.listening() || self.voice.live_on();
        if let Some(reconnect) = app::voice_out_update(self.voice_out, works, self.session.is_some(), busy) {
            self.voice_out = works;
            if reconnect {
                self.connect();
            }
        }
    }

    // ---- doing things

    fn run(&mut self, dos: Vec<Do>) {
        for d in dos {
            match d {
                Do::Host(c) => self.handle.send(c),
                Do::Save(new, change, effect) => {
                    if let Err(e) = self.save(*new, change, effect) {
                        self.notice(&e);
                    }
                }
                Do::Copy(t) => {
                    let _ = crate::shell::clipboard::copy_text(&t);
                }
                Do::CopyReport => self.copy_report(),
                Do::Retry => {
                    self.conn = None;
                    self.start_brain();
                }
                Do::Talk(on) => {
                    let input = if on {
                        self.feedback_talk_down();
                        voice::TalkInput::ChordDown
                    } else {
                        self.feedback_talk_up();
                        voice::TalkInput::ChordUp { pointer: cursor() }
                    };
                    if let Err(e) = self.voice.on_talk(input) {
                        self.mic_failed(&e);
                    }
                    self.push_feedback();
                }
                Do::Hush => {
                    self.voice.hush();
                    if let Some(o) = self.overlay.as_mut() {
                        o.user_clear();
                    }
                }
                Do::StopSpeech => self.voice.hush(),
                Do::Live(false) => {
                    self.voice.stop_live();
                    self.refresh();
                }
                // The consent question is a modal: with the state released.
                Do::Live(true) => self.later.push_back(Later::Do(Do::Live(true))),
                Do::ToggleBox => self.toggle_box(),
                Do::Card(primary) => {
                    let s = self.settings();
                    let dos = app::card_click(&self.model, primary, &s);
                    self.run(dos);
                }
                Do::UserStopped => {
                    self.model.user_stopped(now());
                    // A stop also cancels the practice's held request.
                    self.cancel_practice(app::PracticeEnd::UserStop);
                }
                Do::AcceptOffer => {
                    let s = self.settings();
                    match self.model.offer.clone().and_then(|o| o.provider) {
                        Some(p) => {
                            let mut n = s.clone();
                            n.provider = p.clone();
                            n.model = store::models::provider(&p).default_model.to_string();
                            store::models::user_chose(&mut n);
                            self.model.offer = None;
                            let _ = self.save(n, SettingsChange::Restart, PageEffect::None);
                        }
                        None => self.later.push_back(Later::Do(Do::OpenSettings(Pane::Models))),
                    }
                }
                // Windows and modals: with the state released.
                Do::PickApp => self.queue_pick_app(),
                d @ (Do::AskDrive | Do::OpenSettings(_) | Do::OpenHistory | Do::Quit) => {
                    self.later.push_back(Later::Do(d))
                }
            }
        }
        if !self.later.is_empty() {
            wake(self.hwnd.0 as isize, WM_APP_LATER);
        }
    }

    /// Queue `l` (once) for when the app state is released.
    fn later_once(&mut self, l: Later) {
        let dup = matches!(l, Later::RefreshHistory) && self.later.iter().any(|x| matches!(x, Later::RefreshHistory));
        if !dup {
            self.later.push_back(l);
        }
        wake(self.hwnd.0 as isize, WM_APP_LATER);
    }

    /// Adds the tray icon when it is missing (a failed first add) or
    /// Explorer lost it (`tray_lost`); the open menu holds the tray.
    fn ensure_tray(&mut self) {
        let fixed = match tray::repair(self.tray.is_some(), self.tray_lost, self.menu_open, self.quitting) {
            tray::Repair::Nothing => return,
            tray::Repair::Create => {
                self.tray = Tray::create(self.hwnd, self.model.tray_state(), self.dark).ok();
                self.tray.is_some()
            }
            tray::Repair::Readd => self.tray.as_mut().is_some_and(|t| t.readd().is_ok()),
        };
        if fixed {
            self.tray_lost = false;
            self.refresh();
        }
    }

    /// TaskbarCreated: Explorer (re)started and every icon is gone.
    fn on_taskbar_created(&mut self) {
        self.tray_lost = true;
        self.ensure_tray();
    }

    fn toggle_box(&mut self) {
        let anchor: Option<RECT> = self.tray.as_ref().and_then(|t| t.anchor_rect());
        if let Some(b) = self.cbox.as_mut() {
            b.toggle(&self.model, anchor);
        }
    }

    /// The microphone did not open. Voice reports why as an event too;
    /// this covers a failure that sent none.
    fn mic_failed(&mut self, e: &str) {
        if self.model.feedback.stage() == Some(crate::shell::feedback::Stage::Listening) {
            self.model.feedback.voice_error(e, now());
        }
    }

    fn notice(&mut self, text: &str) {
        let shown_on_overlay = self.overlay.is_some() && self.settings().show_buddy;
        if !shown_on_overlay {
            if let Some(t) = self.tray.as_ref() {
                t.balloon("Freefall", text);
            }
        } else if let Some(o) = self.overlay.as_mut() {
            o.on_host_event(&HostEvent::Notice(text.to_string()));
        }
    }

    fn copy_report(&mut self) {
        let s = self.settings();
        let secrets: Vec<String> = self.vault.accounts().iter().filter_map(|a| self.vault.get(a)).collect();
        let status = format!("{:?}", self.handle.status());
        let report = store::diagnostic_report(&self.paths, &s, &status, &secrets);
        match crate::shell::clipboard::copy_text(&report) {
            Ok(()) => self.notice("A report is on the clipboard (keys and tokens removed)."),
            Err(e) => self.notice(&e),
        }
    }

    // ---- updates (F20): the flow decides (system::update_flow), this
    // carries it out: jobs for the check and the download, Yes/No boxes
    // for the questions (with the state released), the install gate.

    /// The tray item or Settings > Check for updates.
    fn update_click(&mut self) {
        let act = self.updates.clicked();
        self.run_update(act);
    }

    fn update_python(&self) -> Option<std::path::PathBuf> {
        let exe = std::env::current_exe().ok()?;
        crate::host::brain_manager::find_python(&exe)
    }

    fn run_update(&mut self, act: UpdateAct) {
        match act {
            UpdateAct::None => {}
            UpdateAct::Tell(line) => self.notice(&line),
            UpdateAct::Check => {
                let Some(python) = self.update_python() else {
                    let act = self.updates.checked(UpdateInfo::NoBuild(
                        "Updates come with the installed Freefall (no bundled brain here).".into(),
                    ));
                    return self.run_update(act);
                };
                let mut s = self.settings();
                s.update_last_check = Some(unix_ms() / 1000);
                let _ = self.store.update(s);
                let cancel = crate::host::Cancel::new();
                self.update_cancel = Some(cancel.clone());
                spawn_job(
                    &self.jobs,
                    self.hwnd,
                    move || {
                        let mut r = system::updates::PythonRunner {
                            python,
                            env: vec![],
                            cancel,
                        };
                        system::updates::check(&mut r, system::updates::CURRENT)
                    },
                    |info| {
                        let info = info.unwrap_or_else(|message| UpdateInfo::Failed {
                            message,
                            releases_url: None,
                        });
                        with_app(|a| {
                            a.update_cancel = None;
                            let act = a.updates.checked(info);
                            a.run_update(act);
                        });
                    },
                );
            }
            ask @ (UpdateAct::AskDownload(_) | UpdateAct::AskRestart(_)) => {
                self.later.push_back(Later::UpdateAsk(ask));
            }
            UpdateAct::Download(_) => {
                let Some(python) = self.update_python() else {
                    let act = self.updates.downloaded(UpdateInfo::NoBuild(
                        "Updates come with the installed Freefall (no bundled brain here).".into(),
                    ));
                    return self.run_update(act);
                };
                let dir = self.installer.downloads_dir();
                let (jobs, target) = (self.jobs.clone(), self.hwnd.0 as isize);
                let cancel = crate::host::Cancel::new();
                self.update_cancel = Some(cancel.clone());
                spawn_job(
                    &self.jobs,
                    self.hwnd,
                    move || {
                        let mut r = system::updates::PythonRunner {
                            python,
                            env: vec![],
                            cancel,
                        };
                        let mut last = None;
                        system::updates::download(&mut r, system::updates::CURRENT, &dir, &mut |done, total| {
                            let pct = system::updates::percent(done, total);
                            if last != Some(pct) {
                                last = Some(pct);
                                if let Ok(mut g) = jobs.lock() {
                                    g.push_back(Box::new(move || {
                                        with_app(|a| a.updates.progress(done, total));
                                    }));
                                }
                                wake(target, WM_APP_JOB);
                            }
                        })
                    },
                    |info| {
                        let info = info.unwrap_or_else(|message| UpdateInfo::Failed {
                            message,
                            releases_url: None,
                        });
                        with_app(|a| {
                            a.update_cancel = None;
                            let act = a.updates.downloaded(info);
                            a.run_update(act);
                        });
                    },
                );
            }
            UpdateAct::Install(offer) => {
                // The gate here, then the signature checks (they fetch
                // revocation lists) and staging on a job thread, then the
                // gate again and the scheduled msiexec back here.
                let busy = self.install_busy();
                let gate = match self.install_job {
                    true => Err(system::updates::INSTALL_UNDER_WAY),
                    false => {
                        system::updates::install_gate(busy.task, busy.confirm_open, busy.held_keys, busy.pending_text)
                    }
                };
                if let Err(e) = gate {
                    let act = self.updates.install_failed(e);
                    return self.run_update(act);
                }
                self.install_job = true;
                let inst = self.installer.clone();
                spawn_job(
                    &self.jobs,
                    self.hwnd,
                    move || {
                        let running = system::win_trust::running_signer();
                        system::updates::prepare_install(&offer, busy, &inst, &running, &mut |msi, publisher| {
                            system::verify_msi(msi, publisher)
                        })
                    },
                    |r| {
                        with_app(|a| {
                            a.install_job = false;
                            let r = r.and_then(|r| r).and_then(|staged| {
                                a.finish_install(&staged).inspect_err(|_| {
                                    // Put off (a task started meanwhile):
                                    // the next try starts from the kept file.
                                    a.updates.install_staged(&staged.msi.display().to_string());
                                })
                            });
                            match r {
                                Ok(()) => {
                                    a.notice(
                                        "Freefall quits now; Windows installs the update and Freefall opens again.",
                                    );
                                    a.later.push_back(Later::Do(Do::Quit));
                                    wake(a.hwnd.0 as isize, WM_APP_LATER);
                                }
                                Err(e) => {
                                    if e != system::updates::STOP_TASK_FIRST {
                                        a.installer.clean_downloads();
                                    }
                                    let act = a.updates.install_failed(&e);
                                    a.run_update(act);
                                }
                            }
                        });
                    },
                );
            }
        }
        if !self.later.is_empty() {
            wake(self.hwnd.0 as isize, WM_APP_LATER);
        }
    }

    // ---- on-device speech models (F13): status, download, remove, all
    // through the brain's CLI on job threads.

    /// Reads which speech models are here, once (when the Voice pane
    /// first lists them).
    fn refresh_speech(&mut self) {
        if self.speech_checked || self.speech_cancel.is_some() {
            return;
        }
        self.speech_checked = true;
        let Some(python) = self.update_python() else { return };
        let start = self.speech.lock().map(|f| f.clone()).unwrap_or_default();
        spawn_job(
            &self.jobs,
            self.hwnd,
            move || {
                let mut f = start;
                let cli = BrainCli {
                    python,
                    cancel: crate::host::Cancel::after(SPEECH_STATUS_WAIT),
                };
                let r = voice::speech_models::refresh(&mut f, &cli, &cli.cancel.0);
                (r, f)
            },
            |res| {
                let (line, f) = match res {
                    Ok((r, f)) => (r.err().or_else(|| voice::speech_models::status_text(&f)), Some(f)),
                    Err(e) => (Some(e), None),
                };
                with_app(|a| match f {
                    Some(f) => {
                        if a.speech_cancel.is_none()
                            && let Ok(mut g) = a.speech.lock()
                        {
                            *g = f;
                        }
                    }
                    // Lost: read them again the next time they are listed.
                    None => a.speech_checked = false,
                });
                pages::background_done(line.as_deref());
            },
        );
    }

    /// Downloads `id`, showing progress in Settings; once it is ready the
    /// settings switch to it and the brain restarts with `--stt`.
    fn install_speech(&mut self, id: &'static str) -> Result<(), String> {
        if self.speech_cancel.is_some() {
            return Err("A speech model is already downloading.".into());
        }
        if self.speech_removal.is_some() {
            return Err(voice::speech_models::REMOVING.into());
        }
        let python = self
            .update_python()
            .ok_or("Speech models come with the installed Freefall (its brain).")?;
        let cancel = crate::host::Cancel::new();
        self.speech_cancel = Some(cancel.clone());
        let shared = self.speech.clone();
        let start = shared.lock().map(|f| f.clone()).unwrap_or_default();
        let (jobs, target) = (self.jobs.clone(), self.hwnd.0 as isize);
        spawn_job(
            &self.jobs,
            self.hwnd,
            move || {
                let cli = BrainCli { python, cancel };
                let mut f = start;
                let mut last: Option<String> = None;
                let got = voice::speech_models::install(&mut f, id, &cli, &cli.cancel.0, &mut |s| {
                    if let Ok(mut g) = shared.lock() {
                        *g = s.clone();
                    }
                    let line = voice::speech_models::status_text(s);
                    if line.is_some() && line != last {
                        last = line.clone();
                        if let (Ok(mut q), Some(line)) = (jobs.lock(), line) {
                            q.push_back(Box::new(move || pages::background_status(&line)));
                        }
                        wake(target, WM_APP_JOB);
                    }
                });
                (got, voice::speech_models::ended_text(&f, id, got.is_some()))
            },
            |res| {
                let lost = res.is_err();
                let (got, text) = res.unwrap_or_else(|e| (None, e));
                with_app(|a| {
                    a.speech_cancel = None;
                    if lost && let Ok(mut g) = a.speech.lock() {
                        g.cancel(); // the model being downloaded is missing again
                    }
                    if let Some(id) = got {
                        let mut n = a.settings();
                        let change = voice::speech_models::use_model(&mut n, id);
                        let _ = a.save(n, change, PageEffect::None);
                    }
                });
                pages::background_done(Some(&text));
            },
        );
        Ok(())
    }

    /// Settings > Remove the speech model: stop using it (the brain
    /// restarts without it), then, once the brain thread answered that
    /// restart (the old brain has exited), delete its files.
    fn remove_speech(&mut self) -> Result<Option<String>, String> {
        let s = self.settings();
        let m = voice::speech_models::named(&s.speech_model).ok_or("No speech model is chosen.")?;
        if self.speech_cancel.is_some() {
            return Err("A speech model is downloading.".into());
        }
        if self.speech_removal.is_some() {
            return Err(voice::speech_models::REMOVING.into());
        }
        if self.update_python().is_none() {
            return Err("Speech models come with the installed Freefall (its brain).".into());
        }
        let mut n = s.clone();
        let _ = voice::speech_models::use_model(&mut n, "");
        let before = self.brain.as_ref().map(BrainService::latest);
        self.save(n, SettingsChange::Restart, PageEffect::None)?;
        let after = self.brain.as_ref().map(BrainService::latest);
        let mut pending = voice::speech_models::PendingRemoval::new(m, before, after);
        let now = pending.start_now();
        self.speech_removal = Some(pending);
        if now {
            self.run_speech_removal();
        }
        Ok(Some(format!("Removing {}\u{2026}", m.name)))
    }

    /// The remove command of [`Self::remove_speech`], on a job thread.
    fn run_speech_removal(&mut self) {
        let Some(p) = self.speech_removal.clone() else { return };
        let Some(python) = self.update_python() else {
            self.speech_removal = None;
            return;
        };
        let shared = self.speech.clone();
        let start = shared.lock().map(|f| f.clone()).unwrap_or_default();
        let (id, name) = (p.id, p.name);
        spawn_job(
            &self.jobs,
            self.hwnd,
            move || {
                let mut f = start;
                let cli = BrainCli {
                    python,
                    cancel: crate::host::Cancel::after(SPEECH_STATUS_WAIT),
                };
                let r = voice::speech_models::remove(&mut f, id, &cli, &cli.cancel.0);
                if r.is_ok()
                    && let Ok(mut g) = shared.lock()
                {
                    g.removed(id);
                }
                r
            },
            move |r| {
                with_app(|a| a.speech_removal = None);
                let line = match r.and_then(|r| r) {
                    Ok(()) => format!("{name} was removed."),
                    Err(e) => e,
                };
                pages::background_done(Some(&line));
            },
        );
    }

    /// "Go back to vX" (offered after the new build's brain failed twice).
    /// The signature check (revocation lists over the network) runs on a
    /// job thread, as for an update; the gate is checked before and again
    /// right before quitting.
    fn rollback(&mut self) {
        let busy = self.install_busy();
        let gate = match self.install_job || *self.updates.phase() == system::updates::Phase::Installing {
            true => Err(system::updates::INSTALL_UNDER_WAY),
            false => system::updates::install_gate(busy.task, busy.confirm_open, busy.held_keys, busy.pending_text),
        };
        if let Err(e) = gate {
            return self.notice(e);
        }
        self.install_job = true;
        let inst = self.installer.clone();
        spawn_job(
            &self.jobs,
            self.hwnd,
            move || {
                let running = system::win_trust::running_signer();
                system::updates::prepare_rollback(busy, &inst, &running, &mut |msi, publisher| {
                    system::verify_msi(msi, publisher)
                })
            },
            |r| {
                with_app(|a| {
                    a.install_job = false;
                    match r
                        .and_then(|r| r)
                        .and_then(|staged| a.finish_install(&staged).map(|()| staged.version))
                    {
                        Ok(v) => {
                            a.notice(&format!(
                                "Freefall quits now; Windows installs Freefall {v} and it opens again."
                            ));
                            a.later.push_back(Later::Do(Do::Quit));
                            wake(a.hwnd.0 as isize, WM_APP_LATER);
                        }
                        Err(e) => a.notice(&e),
                    }
                });
            },
        );
    }

    /// What an install or a rollback waits for (`updates::install_gate`).
    fn install_busy(&self) -> system::updates::Busy {
        system::updates::Busy {
            task: self.model.task_running(),
            confirm_open: self.model.confirm.is_some(),
            held_keys: self.voice.listening(),
            pending_text: self.handle.pending_text(),
        }
    }

    /// The quick half of an install, on the UI thread: the gate again (a
    /// task may have started while the signature was checked), then the
    /// msiexec that runs after this process exits. Ok: the caller quits.
    fn finish_install(&mut self, staged: &system::updates::Staged) -> Result<(), String> {
        if self.quitting {
            return Err("Freefall is quitting; the update waits for the next start.".into());
        }
        let exe = std::env::current_exe().map_err(|_| "Freefall cannot find itself to open again after the update.")?;
        let busy = self.install_busy();
        system::updates::finish_install(staged, busy, &mut |msi, expect| {
            system::schedule_install(msi, &exe, expect)
        })
    }

    /// The daily check (Settings: Check for updates once a day; off by
    /// default), from the slow timer.
    fn daily_update_check(&mut self) {
        let s = self.settings();
        let last = s.update_last_check;
        let act = self.updates.daily(s.update_daily_check, last, unix_ms() / 1000);
        self.run_update(act);
    }

    /// A provider the app picked for a fresh install is refined with the
    /// slow checks (the Codex CLI's sign-in, Ollama's pulled models) on a
    /// job thread; the better pick is saved, restarting the brain, unless
    /// the user chose a provider meanwhile (Mac FirstModel.refine).
    fn refine_model(&mut self) {
        let picks = store::models::ModelPicks::bundled();
        if !store::models::should_refine(&self.settings(), &picks) {
            return;
        }
        let saved = self.vault.accounts();
        spawn_job(
            &self.jobs,
            self.hwnd,
            move || {
                let codex = store::agent_cli::account_status(store::AgentCli::Codex);
                let ollama = store::models::ollama_models(&store::keycheck::LoopbackHttp);
                store::first_working(
                    &saved,
                    codex == store::agent_cli::AgentAccount::SignedIn,
                    &ollama,
                    &picks,
                )
            },
            |pick| {
                let Ok(pick) = pick else { return };
                with_app(|a| {
                    let mut n = a.settings();
                    if store::models::refine_first_model(&mut n, &pick) {
                        let _ = a.save(n, SettingsChange::Restart, PageEffect::None);
                    }
                });
            },
        );
    }

    /// "Use my ChatGPT plan": `codex login` when Codex is not signed in
    /// with ChatGPT (on a job thread), then the ChatGPT plan provider.
    /// Clicks while it runs alternate (`agent_cli::sign_in_click`): the
    /// sign-in page Codex printed is opened on the first click after it
    /// appears, and any other click stops the sign-in.
    fn chatgpt_sign_in(&mut self) -> Result<Option<String>, String> {
        use store::agent_cli::{SignInClick, sign_in_click};
        let url = self
            .chatgpt
            .as_ref()
            .and_then(|c| c.url.lock().ok().and_then(|u| u.clone()));
        let opened = self.chatgpt.as_ref().is_some_and(|c| c.opened);
        match sign_in_click(self.chatgpt.is_some(), url.as_deref(), opened) {
            SignInClick::OpenPage(u) => {
                pages::permissions::open_link(&u)?;
                if let Some(c) = self.chatgpt.as_mut() {
                    c.opened = true;
                }
                return Ok(Some(store::agent_cli::SIGN_IN_PAGE_OPENED.into()));
            }
            SignInClick::Cancel => {
                if let Some(c) = &self.chatgpt {
                    c.cancel.cancel();
                }
                return Ok(Some(store::agent_cli::SIGN_IN_CANCELLING.into()));
            }
            SignInClick::Start => {}
        }
        let cancel = crate::host::Cancel::new();
        let url: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        self.chatgpt = Some(ChatGptSignIn {
            cancel: cancel.clone(),
            url: url.clone(),
            opened: false,
        });
        let (jobs, target) = (self.jobs.clone(), self.hwnd.0 as isize);
        spawn_job(
            &self.jobs,
            self.hwnd,
            move || {
                store::agent_cli::chatgpt_sign_in(&cancel, &mut |u| {
                    if let Ok(mut g) = url.lock() {
                        *g = Some(u);
                    }
                    if let Ok(mut q) = jobs.lock() {
                        q.push_back(Box::new(|| {
                            pages::background_status(store::agent_cli::SIGN_IN_URL_READY)
                        }));
                    }
                    wake(target, WM_APP_JOB);
                })
            },
            |r| {
                let line = with_app(|a| {
                    a.chatgpt = None;
                    match r.and_then(|r| r) {
                        Ok(()) => {
                            let mut n = a.settings();
                            n.provider = store::models::CHATGPT_PLAN.into();
                            n.model = store::models::provider(store::models::CHATGPT_PLAN)
                                .default_model
                                .into();
                            store::models::user_chose(&mut n);
                            match a.save(n, SettingsChange::Restart, PageEffect::None) {
                                Ok(()) => "Freefall now plans with your ChatGPT plan.".to_string(),
                                Err(e) => e,
                            }
                        }
                        Err(why) => why,
                    }
                })
                .unwrap_or_else(|| "Freefall is busy; try again.".into());
                pages::background_done(Some(&line));
            },
        );
        Ok(Some(store::agent_cli::SIGN_IN_STARTED.into()))
    }

    /// The first look (onboarding's agent page): its own brain with the
    /// Demo model and no keys, a session that captures nothing, in Dry
    /// run, on a job thread; the agent page shows what it planned.
    fn first_look(&mut self) -> Result<(), String> {
        let s = self.settings();
        let open = !matches!(self.handle.status(), ConnStatus::Off);
        if !pages::onboarding::OnboardingFlow::first_look_allowed(s.auto_start_brain, &s.brain_url, open) {
            return Err("The first look needs Freefall to start its own brain on this PC, with no session open (Settings > Models).".into());
        }
        if self.first_look_running {
            return Err("The first look is already running.".into());
        }
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let logs = store::paths().logs;
        self.first_look_running = true;
        spawn_job(
            &self.jobs,
            self.hwnd,
            move || system::first_look::run_with_own_brain(exe, logs, &|| false),
            |r| {
                with_app(|a| a.first_look_running = false);
                let line = match r.and_then(|r| r) {
                    Ok(d) => system::first_look::summary(&d),
                    Err(e) => e,
                };
                pages::background_done(Some(&line));
            },
        );
        Ok(())
    }

    /// How the app's brain started after an update (rollback health).
    fn brain_health(&mut self, ok: bool) {
        let health = self.installer.record_brain(ok, system::updates::CURRENT);
        if let system::updates::Health::OfferRollback(v) = health
            && !std::mem::replace(&mut self.rollback_offered, true)
        {
            self.notice(&format!(
                "Freefall's brain failed to start twice since the update. Go back to Freefall {v} from the tray menu."
            ));
        }
    }

    fn refresh_recent(&mut self) {
        self.model.set_recent(app::recent_items(&self.book, unix_ms()));
    }

    /// The tray and the box show the model.
    fn refresh(&mut self) {
        let mut recipients: Vec<String> = self
            .session
            .as_ref()
            .map(|i| recipients_for(i, self.conn.as_ref().map(|c| c.0.as_str())).0)
            .unwrap_or_default();
        // While Live is on, its model's company receives data too.
        if self.model.live {
            // The company Live actually streams to, not a changed setting.
            let running = self.voice.live_provider();
            let spec =
                crate::host::consent_bridge::shown_live_provider(running.as_deref(), &self.settings().live_provider);
            recipients = crate::host::consent_bridge::live_recipients(&recipients, &spec);
        }
        let tip = self.model.tooltip(&recipients);
        if let Some(t) = self.tray.as_mut() {
            t.update(self.model.tray_state(), &tip);
        }
        if let Some(b) = self.cbox.as_mut()
            && b.is_visible()
        {
            b.set_recipients(recipients);
            b.refresh(&self.model);
        }
    }

    /// Quit: answer a pending question no, stop the session (input
    /// released), the brain, the hooks; then save and end the loop.
    fn quit(&mut self) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        let _ = system::crash_log::note(&self.paths.logs, "quit");
        // Background commands stop with the app (their job objects would
        // end them at exit anyway).
        for c in [&self.update_cancel, &self.speech_cancel]
            .into_iter()
            .flatten()
            .chain(self.chatgpt.as_ref().map(|c| &c.cancel))
        {
            c.cancel();
        }
        self.consent_tx = None;
        self.voice.hush();
        self.handle.send(HostCommand::Disconnect);
        if let Some(h) = self.host.take() {
            h.shutdown();
        }
        if let Some(b) = self.brain.take() {
            b.shutdown();
        }
        Hotkeys::unregister_all(self.hwnd);
        let _ = self.book.save();
        let _ = self.memory.save();
        self.overlay = None;
        self.cbox = None;
        self.tray = None;
        // SAFETY: our own window; WM_DESTROY ends the loop.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// The model's copies of the settings it shows.
fn sync_model(m: &mut AppModel, s: &AppSettings) {
    let mode = app::session_mode(s);
    if m.mode != mode {
        m.mode_card = None; // a card about the old mode
    }
    m.mode = mode;
    let app_missing = app::capture_choice(s).is_none();
    m.blocked = crate::shell::modes::blocked(mode, app_missing);
    if m.blocked.is_some() {
        m.mode_card = crate::shell::modes::blocked_card(mode, app_missing);
    } else if m
        .mode_card
        .as_ref()
        .is_some_and(|c| c.primary.1 == crate::shell::modes::ModeFix::PickApp)
    {
        m.mode_card = None; // an app is picked now
    }
    m.drive_allowed = s.drive_consent;
    m.confirm_cap_s = s.countdown.clamp(1, 10);
    m.share = match app::capture_choice(s) {
        Some(crate::contracts::CaptureChoice::App { exe }) => crate::shell::Share::App(exe),
        None => crate::shell::Share::App(String::new()),
        Some(_) => crate::shell::Share::Screen,
    };
}

/// Who receives data (for the box and the disclosure), from the brain's
/// session.created.
fn recipients_for(info: &SessionInfo, url: Option<&str>) -> (Vec<String>, String) {
    let created: freefall_client_core::protocol::SessionCreated = match serde_json::from_value(serde_json::json!({
        "session": "s", "brain": "freefall",
        "provider": info.provider, "decider": info.decider, "stt": info.stt, "voice_local": info.voice_local,
    })) {
        Ok(c) => c,
        Err(_) => return (vec![], String::new()),
    };
    let who = crate::host::consent_bridge::recipients(&created, url.unwrap_or(""));
    let line = freefall_client_core::disclosure::line(&created, &freefall_client_core::disclosure::env_base_url);
    (who, line)
}

/// The look the gate checks `style` lines against (their contrast).
/// The overlay (companion, pills, drawings); its commands go to `q`.
fn make_overlay(
    target: isize,
    q: Rc<RefCell<VecDeque<HostCommand>>>,
    shared: Arc<DrawShared>,
    s: &AppSettings,
) -> Result<Overlay, String> {
    Overlay::with_shared(
        Box::new(move |c| {
            q.borrow_mut().push_back(c);
            wake(target, WM_APP_OVERLAY);
        }),
        shared,
        OverlayPrefs::from_settings(s),
    )
}

fn share_look(o: &Overlay, s: &AppSettings) {
    use crate::pages::settings_panes::style_color;
    o.shared()
        .set_look(&style_color(s, "text"), &style_color(s, "background"));
}

fn draw_gate(shared: Arc<DrawShared>, sink: SharedSink) -> DrawGate {
    DrawGate::new(shared, Box::new(sink), Box::new(SystemClock))
        .with_pointer(Box::new(crate::overlay::window::cursor_pos))
        .with_window_at(Box::new(crate::overlay::window::window_at))
        .with_secure_check(system::seams::secure_check())
}

/// The voice package with the real microphone, speaker and recognizer.
fn build_voice(s: &AppSettings, host: HostHandle, vault: &dyn SecretStore, events: voice::Events) -> (Voice, bool) {
    let player = voice::Player::new();
    let works = player.as_ref().is_ok_and(|p| p.works());
    let sink: voice::speaker::Sink = match player {
        Ok(p) => Arc::new(Mutex::new(p)),
        Err(_) => Arc::new(Mutex::new(voice::PcmRing::default())),
    };
    let gid = Generation::new();
    let engine = speech_engine(s, vault, sink.clone(), gid.clone());
    let host: voice::SharedHost = Arc::new(Mutex::new(Box::new(host) as Box<dyn HostApi>));
    let mut v = Voice::new(VoiceDeps {
        host,
        mic: Box::new(voice::WasapiMic),
        sink,
        speaker: Speaker::new(gid, engine),
        recognizer: Some(Arc::new(voice::SapiRecognizer)),
        access: Box::new(voice::mic_access),
        clock: Arc::new(SystemClock),
        events,
    });
    v.set_device(s.companion.microphone_id.clone());
    v.set_language(&s.voice_language);
    v.set_voice_kept_local(voice::speech_models::voice_kept_local(s));
    (v, works)
}

/// Spoken replies as the settings ask (Mac Speech.make): off, the
/// on-device voice, or OpenAI with the on-device voice behind it.
fn speech_engine(
    s: &AppSettings,
    vault: &dyn SecretStore,
    sink: voice::speaker::Sink,
    gid: Generation,
) -> Option<Box<dyn voice::SpeechEngine>> {
    let key = vault.get("OPENAI_API_KEY").filter(|k| !k.is_empty());
    match voice::choose_engine(s, key.is_some()) {
        voice::EngineChoice::Off => None,
        voice::EngineChoice::System { voice, rate } => voice::SystemTts::new(voice.as_deref(), rate, gid, sink)
            .ok()
            .map(|t| Box::new(t) as Box<dyn voice::SpeechEngine>),
        voice::EngineChoice::OpenAi {
            voice,
            rate,
            fallback_voice,
        } => {
            let fallback = voice::SystemTts::new(fallback_voice.as_deref(), rate, gid.clone(), sink.clone())
                .ok()
                .map(|t| Arc::new(Mutex::new(Box::new(t) as Box<dyn voice::SpeechEngine>)));
            let cloud = voice::openai_tts::CloudVoice {
                key: key.unwrap_or_default(),
                voice,
                rate,
            };
            Some(Box::new(voice::openai_tts::OpenAiTts::new(
                cloud,
                gid,
                sink,
                Box::new(voice::openai_tts::WinHttpFetch),
                fallback,
                Arc::new(|_e: String| {}),
            )))
        }
    }
}

fn now() -> u64 {
    freefall_windows::injected::now_ms()
}

fn cursor() -> Option<(f64, f64)> {
    let mut p = POINT::default();
    // SAFETY: a plain read into a local.
    unsafe { GetCursorPos(&mut p) }.ok().map(|_| (p.x as f64, p.y as f64))
}

/// Minutes east of UTC (History's Today and Yesterday).
fn utc_offset_min() -> i32 {
    use windows::Win32::System::Time::{GetTimeZoneInformation, TIME_ZONE_INFORMATION};
    let mut tz = TIME_ZONE_INFORMATION::default();
    // SAFETY: fills a local struct.
    let id = unsafe { GetTimeZoneInformation(&mut tz) };
    let daylight = id == 2; // TIME_ZONE_ID_DAYLIGHT
    -(tz.Bias + if daylight { tz.DaylightBias } else { tz.StandardBias })
}

// ---- with the state released

/// First run: onboarding (then the disclosure, asked by the worker before
/// the first frame). Later runs: the brain and the session.
fn start(args: &AppArgs) {
    let onboarded = with_app(|a| a.settings().onboarded).unwrap_or(true);
    if onboarded {
        with_app(|a| a.start_brain());
    } else if !args.background {
        run_later(Later::Onboarding { restart: false });
    }
}

fn run_pending() {
    loop {
        let next = with_app(|a| a.later.pop_front()).flatten();
        let Some(l) = next else { break };
        run_later(l);
    }
}

fn run_later(l: Later) {
    let hwnd = with_app(|a| a.hwnd);
    let host: Rc<dyn PagesHost> = Rc::new(AppPages);
    match l {
        Later::Onboarding { restart } => {
            let _ = pages::open_onboarding(hwnd, host, restart);
        }
        Later::Consent(q) => ask_consent(hwnd, q),
        Later::RefreshHistory => pages::refresh_history(),
        Later::UpdateAsk(ask) => {
            let (question, restart) = match &ask {
                UpdateAct::AskDownload(o) => (system::updates::download_question(o), false),
                UpdateAct::AskRestart(o) => (system::updates::restart_question(o), true),
                _ => return,
            };
            // Later (No) is the default answer. Owned by Settings when it
            // is open (the question may come from its button).
            let owner = pages::settings_window::open_hwnd().or(hwnd);
            let yes = pages::win::confirm_box(owner, "Freefall update", &format!("{}\n\n{}", question.0, question.1));
            with_app(|a| {
                let next = if restart {
                    a.updates.answer_restart(yes)
                } else {
                    a.updates.answer_download(yes)
                };
                a.run_update(next);
            });
        }
        Later::Menu { x, y } => {
            let Some(tray) = with_app(|a| {
                let t = a.tray.take();
                a.menu_open = t.is_some();
                t
            })
            .flatten() else {
                return;
            };
            let (title, enabled, back, status) = with_app(|a| {
                let (t, e) = a.updates.menu();
                let s = a.settings();
                let status = tray::menu_status(&a.model, &s.provider, &s.model);
                (
                    t,
                    e,
                    a.installer.rollback(system::updates::CURRENT).map(|(v, _, _)| v),
                    Some(status),
                )
            })
            .unwrap_or_else(|| ("Check for Updates\u{2026}".into(), false, None, None));
            let items = match &status {
                Some(st) => tray::menu_with_status(st, Some((title.as_str(), enabled)), back.as_deref()),
                None => tray::menu(Some((title.as_str(), enabled)), back.as_deref()),
            };
            let picked = tray.show_menu(&items, x, y);
            with_app(|a| {
                a.tray = Some(tray);
                a.menu_open = false;
                // Explorer restarted while the menu held the tray.
                if a.tray_lost {
                    a.ensure_tray();
                }
            });
            match picked {
                Some(tray::ID_SETTINGS) => run_later(Later::Do(Do::OpenSettings(Pane::General))),
                Some(tray::ID_OPEN_BOX) => {
                    with_app(|a| {
                        let anchor = a.tray.as_ref().and_then(|t| t.anchor_rect());
                        if let Some(b) = a.cbox.as_mut() {
                            b.open(&a.model, anchor);
                        }
                    });
                }
                Some(tray::ID_RETRY) => {
                    with_app(|a| a.run(vec![Do::Retry]));
                }
                Some(tray::ID_DRIVE) => {
                    with_app(|a| {
                        let s = a.settings();
                        a.run(app::set_mode(&s, Mode::Drive));
                    });
                    run_pending();
                }
                Some(tray::ID_QUIT) => run_later(Later::Do(Do::Quit)),
                Some(tray::ID_ROLLBACK) => {
                    let v = with_app(|a| a.installer.rollback(system::updates::CURRENT).map(|(v, _, _)| v)).flatten();
                    if let Some(v) = v
                        && pages::win::confirm_box(
                            hwnd,
                            "Freefall",
                            &format!("Go back to Freefall {v}? Freefall quits and Windows installs it."),
                        )
                    {
                        with_app(|a| a.rollback());
                    }
                }
                Some(tray::ID_CHECK_UPDATES) => {
                    with_app(|a| a.update_click());
                }
                _ => {}
            }
        }
        Later::Do(Do::OpenSettings(pane)) => {
            let _ = pages::open_settings(hwnd, pane, host);
        }
        Later::Do(Do::OpenHistory) => open_history(hwnd),
        Later::Do(Do::PickApp) => {
            let Some(s) = with_app(|a| a.settings()) else { return };
            if let Some(exe) = pages::pick_app(hwnd, &s.private_app, s.see_freefall) {
                let mut n = s.clone();
                n.private_app = exe;
                n.capture_mode = "app".into();
                with_app(|a| a.save(n, SettingsChange::Reconnect, PageEffect::None));
            }
        }
        Later::Do(Do::Live(true)) => live_on(hwnd),
        Later::Do(Do::AskDrive) => {
            let Some(s) = with_app(|a| a.settings()) else { return };
            let target = Some(s.private_app.clone()).filter(|p| !p.is_empty());
            let (n, change) =
                pages::drive_consent::select_drive(&s, &mut || pages::ask_drive_consent(hwnd, target.as_deref()));
            with_app(|a| a.save(n, change, PageEffect::None));
        }
        Later::Do(Do::Quit) => {
            with_app(|a| a.quit());
        }
        Later::Do(d) => {
            with_app(|a| a.run(vec![d]));
        }
    }
}

/// The disclosure before the first frame (asked by the session worker).
fn ask_consent(hwnd: Option<HWND>, q: ConsentQuestion) {
    let Some(s) = with_app(|a| a.settings()) else { return };
    let voice_local = with_app(|a| a.session.as_ref().is_some_and(|i| i.voice_local)).unwrap_or(false);
    let view = pages::disclosure::view(
        &q.recipients,
        &q.sharing,
        &s.capture_mode,
        &s.private_app,
        voice_local,
        s.disclosure_recipients.as_deref(),
    );
    let answer = pages::ask_disclosure(hwnd, &view, s.see_freefall);
    let yes = answer == DisclosureAnswer::Understand && pages::disclosure::may_accept(&s.capture_mode, &s.private_app);
    with_app(|a| {
        if let Some(tx) = &a.consent_tx {
            let _ = tx.send(yes);
        }
        if yes {
            let n = pages::disclosure::accept_into(&s, &q.recipients);
            let _ = a.store.update(n);
        }
    });
    if matches!(
        answer,
        DisclosureAnswer::UsePrivate | DisclosureAnswer::ShareWholeScreen
    ) {
        let n = pages::disclosure::switch_scope(&s, answer);
        let needs_app = n.capture_mode == "app" && n.private_app.trim().is_empty();
        with_app(|a| a.save(n, SettingsChange::Reconnect, PageEffect::None));
        if needs_app {
            run_later(Later::Do(Do::PickApp));
        }
    }
}

/// Live on, in the Mac's order (AppState.setLive): refused while the voice
/// stays on this computer; the Live model's company must be in what the
/// user accepted (asked now if it is new); only then the microphone opens
/// and live.start goes out, with the provider named explicitly.
fn live_on(hwnd: Option<HWND>) {
    use crate::host::consent_bridge;
    let Some((s, info, url, path)) = with_app(|a| {
        (
            a.settings(),
            a.session.clone(),
            a.conn.as_ref().map(|c| c.0.clone()),
            a.paths.consent.clone(),
        )
    }) else {
        return;
    };
    let provider = consent_bridge::live_provider(&s.live_provider);
    let kept_local = voice::speech_models::voice_kept_local(&s) || info.as_ref().is_some_and(|i| i.voice_local);
    let session = info
        .as_ref()
        .map(|i| recipients_for(i, url.as_deref()).0)
        .unwrap_or_default();
    let who = consent_bridge::live_recipients(&session, &provider);
    let view = pages::disclosure::view(
        &who,
        consent_bridge::LIVE_SHARING,
        &s.capture_mode,
        &s.private_app,
        false,
        s.disclosure_recipients.as_deref(),
    );
    let may = pages::disclosure::may_accept(&s.capture_mode, &s.private_app);
    let mut steps = WinLiveOn {
        hwnd,
        see: s.see_freefall,
        speak: s.voice_on,
        kept_local,
        provider,
        who,
        view: Some(view),
        may,
        path,
    };
    app::turn_live_on(kept_local, &mut steps);
}

/// [`app::turn_live_on`]'s steps in the app: the modal disclosure runs
/// outside the app borrow; every other step borrows the app.
struct WinLiveOn {
    hwnd: Option<HWND>,
    see: bool,
    speak: bool,
    kept_local: bool,
    provider: String,
    who: Vec<String>,
    view: Option<pages::disclosure::DisclosureView>,
    may: bool,
    path: std::path::PathBuf,
}

impl app::LiveOnSteps for WinLiveOn {
    fn consent(&mut self) -> Result<(), String> {
        let (hwnd, see, may) = (self.hwnd, self.see, self.may);
        let view = self.view.take().ok_or("asked twice")?;
        let ask = Box::new(move || pages::ask_disclosure(hwnd, &view, see) == DisclosureAnswer::Understand && may);
        crate::host::consent_bridge::check_recipients(Some(self.path.clone()), &self.who, ask)
    }

    fn accept(&mut self) {
        let who = self.who.clone();
        with_app(|a| {
            let n = pages::disclosure::accept_into(&a.settings(), &who);
            let _ = a.store.update(n);
        });
    }

    fn start(&mut self) {
        let (provider, speak, kept_local) = (self.provider.clone(), self.speak, self.kept_local);
        with_app(|a| {
            if let Err(e) = a.voice.start_live(&provider, speak, kept_local) {
                a.notice(&e);
            }
            a.refresh();
        });
    }

    fn refuse(&mut self, why: &str) {
        with_app(|a| {
            a.notice(why);
            a.refresh();
        });
    }
}

fn open_history(hwnd: Option<HWND>) {
    let see = with_app(|a| a.settings().see_freefall).unwrap_or(false);
    let offset = utc_offset_min();
    let cb = HistoryCallbacks {
        tasks: Box::new(|| with_app(|a| app::history_tasks(&a.book, a.session.is_some()))),
        replay: Box::new(|c| {
            with_app(|a| {
                let s = a.settings();
                if s.mode != Mode::DryRun {
                    let mut n = s.clone();
                    n.mode = Mode::DryRun;
                    let _ = a.save(n, SettingsChange::Reconnect, PageEffect::None);
                }
                a.handle.send(c);
            });
        }),
        send: Box::new(|c| {
            with_app(|a| a.handle.send(c));
        }),
        copy: Box::new(|t: &str| crate::shell::clipboard::copy_text(t)),
        utc_offset_min: offset,
        now_ms: Box::new(unix_ms),
        see_freefall: see,
    };
    let _ = pages::open_history(hwnd, cb);
}

fn shot(name: &str) {
    let page = match name {
        "settings" => Some(Later::Do(Do::OpenSettings(Pane::General))),
        "history" => Some(Later::Do(Do::OpenHistory)),
        "onboarding" => Some(Later::Onboarding { restart: true }),
        _ => None,
    };
    if let Some(p) = page {
        run_later(p);
    }
    let out = std::env::current_dir().unwrap_or_default();
    let _ = system::shot(name, &out);
}

/// The pages' view of the app.
struct AppPages;

impl PagesHost for AppPages {
    fn settings(&self) -> AppSettings {
        with_app(|a| a.settings()).unwrap_or_default()
    }

    fn save(&self, new: AppSettings, change: SettingsChange, effect: PageEffect) -> Result<(), String> {
        with_app(|a| {
            if let Some(why) =
                voice::speech_models::refused_while_removing(a.speech_removal.is_some(), &a.settings(), &new)
            {
                return Err(why.to_string());
            }
            // A speech model that is not here yet is downloaded first; it
            // is saved (and the brain restarted) once it is ready.
            let flow = a.speech.lock().map(|f| f.clone()).unwrap_or_default();
            match voice::speech_models::needs_download(&a.settings(), &new, &flow) {
                Some(id) => {
                    let mut kept = new;
                    kept.speech_model = a.settings().speech_model;
                    a.install_speech(id)?;
                    a.save(kept, SettingsChange::Nothing, effect)
                }
                None => a.save(new, change, effect),
            }
        })
        .unwrap_or_else(|| Err("Freefall is busy; try again.".into()))?;
        // A picker the save asked for (Background without an app).
        run_pending();
        Ok(())
    }

    fn send(&self, c: HostCommand) {
        with_app(|a| a.handle.send(c));
    }

    fn status(&self) -> ConnStatus {
        with_app(|a| a.handle.status()).unwrap_or(ConnStatus::Off)
    }

    fn options(&self, list: OptionList) -> Vec<(String, String)> {
        let s = self.settings();
        match list {
            OptionList::Providers => store::providers()
                .iter()
                .map(|p| (p.name.to_string(), p.name.to_string()))
                .collect(),
            OptionList::Microphones => {
                voice::devices::picker_rows(s.companion.microphone_id.as_deref(), &voice::input_devices())
                    .into_iter()
                    .map(|(id, name)| (id.unwrap_or_default(), name))
                    .collect()
            }
            OptionList::Voices => {
                let mut v = vec![(String::new(), "Default voice".to_string())];
                if s.voice_engine == "openai" {
                    v.extend(
                        voice::speaker::CLOUD_VOICES
                            .iter()
                            .map(|n| (n.to_string(), n.to_string())),
                    );
                } else {
                    v.extend(voice::SystemTts::voices());
                }
                v
            }
            OptionList::Displays => displays(),
            OptionList::Languages => voice::speech_models::LANGUAGES
                .iter()
                .map(|(c, n)| (c.to_string(), n.to_string()))
                .collect(),
            OptionList::SpeechModels => {
                // What is downloaded here (read once, off the UI thread).
                let flow = with_app(|a| {
                    a.refresh_speech();
                    a.speech.lock().map(|f| f.clone()).unwrap_or_default()
                })
                .unwrap_or_default();
                std::iter::once((String::new(), "The model's own".to_string()))
                    .chain(voice::speech_models::MODELS.iter().map(|m| {
                        (
                            m.id.to_string(),
                            voice::speech_models::option_label(m, &flow.state(m.id)),
                        )
                    }))
                    .collect()
            }
            OptionList::LiveProviders => vec![
                (String::new(), "Pick one for the model".into()),
                ("openai-realtime".into(), "OpenAI Realtime".into()),
                ("gemini-live".into(), "Gemini Live".into()),
            ],
            OptionList::KeyAccounts => {
                let saved = with_app(|a| a.vault.accounts()).unwrap_or_default();
                app::brain_key_accounts(&s)
                    .into_iter()
                    .map(|acct| {
                        let label = if saved.contains(&acct) {
                            format!("{acct} (Saved in Credential Manager)")
                        } else {
                            acct.clone()
                        };
                        (acct, label)
                    })
                    .collect()
            }
        }
    }

    /// Checks the key with its provider on a worker thread (up to the
    /// HTTP timeouts, never on the UI thread), then saves it; the open
    /// Settings or onboarding window shows the outcome.
    fn save_key(&self, account: &str, key: &str) -> Result<String, String> {
        let key = store::vault::clean_key(key)?;
        let provider = store::providers()
            .iter()
            .find(|p| p.key_account == Some(account))
            .map(|p| p.name)
            .unwrap_or("OpenAI");
        let account = account.to_string();
        let (jobs, hwnd) = with_app(|a| (a.jobs.clone(), a.hwnd)).ok_or("Freefall is busy; try again.")?;
        spawn_job(
            &jobs,
            hwnd,
            move || {
                let verdict = store::check_key(provider, &key, None, store::default_http().as_ref());
                (verdict, key)
            },
            move |r| {
                let line = match r {
                    Ok((verdict, key)) => key_saved(&account, &key, verdict),
                    Err(e) => e,
                };
                pages::background_done(Some(&line));
            },
        );
        Ok(format!("Checking the key with {provider}\u{2026}"))
    }

    fn action(&self, a: Action) -> Result<Option<String>, String> {
        match a {
            Action::Retry => {
                with_app(|x| x.run(vec![Do::Retry]));
                Ok(None)
            }
            Action::RunOnboarding => {
                run_later(Later::Onboarding { restart: true });
                Ok(None)
            }
            Action::CopyReport => {
                with_app(|x| x.copy_report());
                Ok(Some("A report is on the clipboard.".into()))
            }
            Action::ClearMemory => with_app(|x| {
                x.memory.clear()?;
                x.handle.send(HostCommand::SetMemory(String::new()));
                Ok(Some("Memory cleared.".into()))
            })
            .unwrap_or_else(|| Err("Freefall is busy; try again.".into())),
            Action::PlayTestReply => {
                with_app(|x| x.voice.say("This is how Freefall's replies sound."));
                Ok(None)
            }
            Action::CheckUpdates => {
                with_app(|x| x.update_click());
                Ok(Some("Checking for updates…".into()))
            }
            Action::Permissions => {
                let _ = pages::permissions::open_mic_settings();
                Ok(None)
            }
            Action::CheckAgentApps => with_app(|x| {
                spawn_job(
                    &x.jobs,
                    x.hwnd,
                    || store::agent_cli::agent_cards(&store::agent_cli::account_status),
                    |cards| pages::background_status(&cards.unwrap_or_else(|e| e)),
                );
                Ok(Some("Checking the apps you are signed in to\u{2026}".into()))
            })
            .unwrap_or_else(|| Err("Freefall is busy; try again.".into())),
            Action::ChatGptSignIn => {
                with_app(|x| x.chatgpt_sign_in()).unwrap_or_else(|| Err("Freefall is busy; try again.".into()))
            }
            Action::RemoveSpeechModel => {
                with_app(|x| x.remove_speech()).unwrap_or_else(|| Err("Freefall is busy; try again.".into()))
            }
            Action::CancelSpeechDownload => with_app(|x| match &x.speech_cancel {
                Some(c) => {
                    c.cancel();
                    Ok(Some("Stopping the download\u{2026}".into()))
                }
                None => Err("No speech model is downloading.".into()),
            })
            .unwrap_or_else(|| Err("Freefall is busy; try again.".into())),
            _ => Ok(None),
        }
    }

    fn login_item(&self) -> Option<bool> {
        store::login_item_enabled().ok()
    }

    fn set_login_item(&self, on: bool) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        store::set_login_item(on, &exe)
    }

    /// The notes read last; the first call (and one after a change)
    /// reads them off the UI thread and the pane reloads when they come.
    fn app_notes(&self) -> Vec<(String, String)> {
        with_app(|a| {
            if let Some(generation) = a.notes.start_read() {
                spawn_job(
                    &a.jobs,
                    a.hwnd,
                    || notes(store::NotesOp::List),
                    move |r| {
                        let r = r.and_then(|r| r);
                        let problem = r.as_ref().err().cloned();
                        // A read a change overtook is dropped; the reload
                        // below reads again.
                        let kept = with_app(|a| a.notes.read_done(generation, r)).unwrap_or(false);
                        pages::background_done(problem.as_deref().filter(|_| kept));
                    },
                );
            }
            a.notes.shown()
        })
        .unwrap_or_default()
    }

    fn add_note(&self, app: &str, note: &str) -> Result<(), String> {
        let line = format!("Note added for {app}.");
        note_job(
            store::NotesOp::Add {
                app: app.to_string(),
                text: note.to_string(),
            },
            line,
        )
    }

    fn remove_note(&self, app: &str) -> Result<(), String> {
        note_job(
            store::NotesOp::Remove { app: app.to_string() },
            format!("Note for {app} removed."),
        )
    }

    fn recipients(&self) -> (Vec<String>, String) {
        with_app(|a| {
            a.session
                .as_ref()
                .map(|i| recipients_for(i, a.conn.as_ref().map(|c| c.0.as_str())))
                .unwrap_or_default()
        })
        .unwrap_or_default()
    }

    fn first_look(&self) -> Result<(), String> {
        with_app(|a| a.first_look()).unwrap_or_else(|| Err("Freefall is busy; try again.".into()))
    }

    fn practice(&self, text: &str) -> Result<(), String> {
        let text = text.to_string();
        with_app(|a| {
            // A dry run for this practice only: the saved mode stays the
            // user's (the practice used to save "dry-run" for good).
            let mode = app::practice_mode();
            let reopen = a.session.is_none() || a.forced_mode != Some(mode);
            a.forced_mode = Some(mode);
            let shown = app::session_settings(&a.settings(), a.forced_mode);
            sync_model(&mut a.model, &shown);
            if reopen {
                // Sent when the practice's session is open (`Created`).
                a.practice_text = Some(text);
                a.model.feedback.submitted(&ConnStatus::Connecting, None, now());
                a.push_feedback();
                a.connect();
            } else {
                a.send_practice(text);
            }
            Ok::<(), String>(())
        })
        .unwrap_or_else(|| Err("Freefall is busy; try again.".into()))
    }
}

/// The key check's verdict: save the key (and restart the brain when it
/// needs this key), and the line to show.
fn key_saved(account: &str, key: &str, verdict: store::KeyVerdict) -> String {
    let line = match verdict {
        store::KeyVerdict::Refused(why) => return why,
        store::KeyVerdict::Good => "Saved in Credential Manager.",
        store::KeyVerdict::Limited => "Saved in Credential Manager. The key works but is over its limit.",
        store::KeyVerdict::NoAnswer => "Saved in Credential Manager. It could not be checked now.",
        store::KeyVerdict::NotVerified => "Saved in Credential Manager (not checked).",
    };
    let saved = with_app(|a| {
        a.vault.set(account, key)?;
        // The brain gets keys at start: restart it when it needs this one.
        let s = a.settings();
        if app::brain_spec(&s).key_accounts.iter().any(|k| k == account) {
            a.start_brain();
        }
        Ok::<(), String>(())
    })
    .unwrap_or_else(|| Err("Freefall is busy; try again.".into()));
    match saved {
        Ok(()) => line.into(),
        Err(e) => format!("Not saved: {e}"),
    }
}

/// A notes change off the UI thread; the pane shows `line` (or the error)
/// and reads the notes again.
fn note_job(op: store::NotesOp, line: String) -> Result<(), String> {
    let (jobs, hwnd) = with_app(|a| {
        a.notes.start_change()?;
        Ok::<_, String>((a.jobs.clone(), a.hwnd))
    })
    .unwrap_or_else(|| Err("Freefall is busy; try again.".into()))?;
    spawn_job(
        &jobs,
        hwnd,
        move || notes(op),
        move |r| {
            with_app(|a| a.notes.change_done());
            let shown = match r.and_then(|r| r) {
                Ok(_) => line,
                Err(e) => e,
            };
            pages::background_done(Some(&shown));
        },
    );
    Ok(())
}

/// How long `freefall notes` may take before it is stopped.
const NOTES_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// `freefall notes --json ...` through the brain's python (off the UI
/// thread, stopped after [`NOTES_WAIT`]).
fn notes(op: store::NotesOp) -> Result<Vec<(String, String)>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let python = crate::host::brain_manager::find_python(&exe).ok_or("Notes need the bundled brain.")?;
    let args = store::notes_args(op);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut out = String::new();
    crate::host::brain_cli(&python, &args, &[], &crate::host::Cancel::after(NOTES_WAIT), &mut |l| {
        out.push_str(l);
        out.push('\n');
    })?;
    store::parse_notes(out.trim())
}

/// The displays for the Display picker: "1" is the main one.
fn displays() -> Vec<(String, String)> {
    use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR};
    use windows::core::BOOL;
    unsafe extern "system" fn count(_: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the address of the counter below, alive for the call.
        unsafe { *(data.0 as *mut u32) += 1 };
        BOOL(1)
    }
    let mut n = 0u32;
    // SAFETY: the callback only bumps the local counter.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(count), LPARAM(&mut n as *mut u32 as isize));
    }
    (1..=n.max(1))
        .map(|i| {
            let label = if i == 1 {
                "Display 1 (main)".to_string()
            } else {
                format!("Display {i}")
            };
            (i.to_string(), label)
        })
        .collect()
}

/// The window procedure: a panic in a handler is caught and noted
/// (app.log) and the message gets the default handling, instead of
/// aborting the whole app.
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    crate::system::crash_log::guard(
        "the main window",
        // SAFETY: the default handling of the message being handled.
        || unsafe { DefWindowProcW(hwnd, msg, w, l) },
        // SAFETY: as called by the system, on this thread.
        || unsafe { wndproc_body(hwnd, msg, w, l) },
    )
}

unsafe fn wndproc_body(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // Each handler either finishes or, when the state is busy (a modal
    // loop inside another handler), posts its wake-up again.
    let busy = |m: u32| wake(hwnd.0 as isize, m);
    match msg {
        WM_APP_HOST => {
            if with_app(|a| a.on_host_events()).is_none() {
                busy(msg);
            }
        }
        WM_APP_KEYS => {
            if with_app(|a| a.on_keys()).is_none() {
                busy(msg);
            }
        }
        WM_APP_VOICE => {
            if with_app(|a| a.on_voice()).is_none() {
                busy(msg);
            }
        }
        WM_APP_OVERLAY => {
            if with_app(|a| a.on_overlay()).is_none() {
                busy(msg);
            }
        }
        WM_APP_BRAIN => match with_app(|a| drain(&a.brain_q)) {
            Some(answers) => {
                for x in answers {
                    with_app(|a| a.on_brain(x));
                }
                run_pending();
            }
            None => busy(msg),
        },
        WM_APP_CONSENT => match with_app(|a| drain(&a.consent_q)) {
            Some(qs) => {
                for q in qs {
                    run_later(Later::Consent(q));
                }
            }
            None => busy(msg),
        },
        WM_APP_BOX => {
            if with_app(|a| a.on_box()).is_none() {
                busy(msg);
            }
            run_pending();
        }
        WM_APP_TRAY => {
            with_app(|a| a.on_tray(w, l));
            run_pending();
        }
        WM_APP_LATER => run_pending(),
        WM_APP_JOB => match with_app(|a| drain(&a.jobs)) {
            Some(done) => {
                for j in done {
                    j();
                }
                run_pending();
            }
            None => busy(msg),
        },
        WM_HOTKEY => {
            with_app(|a| a.on_hotkey(w));
            run_pending();
        }
        WM_TIMER if w.0 == TIMER_TICK => {
            with_app(|a| {
                a.voice.tick();
                // The quiet microphone, the wait for the brain, and request
                // lines that have stayed long enough.
                let changed = a.model.feedback.tick(now());
                if changed {
                    a.push_feedback();
                }
                // The line said the practice's request failed: it must not
                // run later on its own when a session opens.
                if a.model.feedback.stage() == Some(crate::shell::feedback::Stage::Failed) {
                    a.cancel_practice(app::PracticeEnd::RequestFailed);
                }
                if changed || a.model.feedback.active() || a.model.is_active() || a.model.confirm.is_some() {
                    a.refresh();
                }
            });
        }
        WM_TIMER if w.0 == TIMER_SLOW => {
            with_app(|a| a.on_slow_tick());
        }
        WM_COPYDATA => {
            // SAFETY: the lparam of the WM_COPYDATA being handled.
            if let Some(args) = unsafe { single_instance::read_copydata(l) }
                && single_instance::reopen_action(&args) == single_instance::Reopen::OpenCommandBox
            {
                with_app(|a| {
                    let anchor = a.tray.as_ref().and_then(|t| t.anchor_rect());
                    if let Some(b) = a.cbox.as_mut() {
                        b.open(&a.model, anchor);
                    }
                });
            }
            return LRESULT(1);
        }
        WM_SETTINGCHANGE => {
            with_app(|a| {
                let dark = theme::is_dark_taskbar();
                if dark != a.dark {
                    a.dark = dark;
                    if let Some(t) = a.tray.as_mut() {
                        t.set_dark(dark);
                    }
                }
                if let Some(b) = a.cbox.as_mut() {
                    b.set_palette(theme::current_palette());
                }
            });
        }
        WM_DISPLAYCHANGE => {
            with_app(|a| {
                if let Some(o) = a.overlay.as_mut() {
                    let _ = o.refresh_monitors();
                }
            });
        }
        WM_DESTROY => {
            // SAFETY: our own timers.
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_TICK);
                let _ = KillTimer(Some(hwnd), TIMER_SLOW);
                PostQuitMessage(0);
            }
        }
        // Not borrowed from the app state: a broadcast that comes while it
        // is busy is posted again, never dropped.
        m if m != 0 && m == TASKBAR_CREATED.load(std::sync::atomic::Ordering::Relaxed) => {
            if with_app(|a| a.on_taskbar_created()).is_none() {
                busy(msg);
            }
        }
        // SAFETY: the default handling for everything else.
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    LRESULT(0)
}
