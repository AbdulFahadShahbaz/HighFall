//! The agreed interface between the app's packages (WINDOWS_APP_PLAN.md,
//! section 2). Pure and OS-neutral: every package compiles and tests
//! against these types alone, and talks to the others through the traits
//! at the bottom.
//!
//! Points are physical virtual-screen pixels (the app is per-monitor DPI
//! aware v2), so they are the same numbers WindowFromPoint and SendInput use.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use freefall_client_core::protocol::Mode;
pub use freefall_client_core::protocol::brain::{
    ClockReport, InkDraw, LiveActivity, LiveState, LiveTranscript, SafetyEvent,
};
/// The core's own kind, so a host forwards it without a mapping.
pub use freefall_client_core::session::TaskActionKind;

/// What the session shares.
#[derive(Clone, Debug, PartialEq)]
pub enum CaptureChoice {
    /// One display (1-based, as `DisplayInfo::id`).
    WholeScreen { display: u32 },
    /// Private mode: only the windows of the app whose executable is `exe`.
    App { exe: String },
}

/// Optional capabilities the app advertises in session.create
/// (`protocol::cap`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Features {
    pub draw: bool,
    pub draw_visible: bool,
    pub live: bool,
    pub voice_out: bool,
    pub routines: bool,
    /// The `style` line (overlay colours and pointer speed, Skydive SKY-10):
    /// only while the overlay is up to apply it.
    pub style: bool,
}

/// Everything the host (P1) needs to open one session.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionSpec {
    pub brain_url: String,
    pub owner_token: Option<String>,
    pub mode: Mode,
    pub drive_consent: bool,
    pub capture: CaptureChoice,
    /// session.create.confirmations: risky steps are asked (ConfirmPolicy::Ask).
    pub confirmations: bool,
    /// The longest a confirmation waits, in seconds.
    pub confirm_cap_s: u32,
    /// "Let the model see Freefall": our windows stay in captured frames.
    pub include_own_windows: bool,
    pub app_notes: bool,
    pub features: Features,
    /// memory.set after session.created (None: memory off).
    pub memory: Option<String>,
    /// session.create.speed: `default` or `fastest` (Skydive SKY-17).
    pub speed: Option<String>,
    /// session.create.overlay_style: the look the user chose (text,
    /// background, size, pointer_speed), so the planner knows it.
    pub overlay_style: Option<Value>,
    /// How much pointer motion counts as the user taking over (Settings >
    /// Safety > Pointer tolerance); Background keeps Standard.
    pub pointer_tolerance: freefall_client_core::safety::PointerTolerance,
}

/// Where a confirmation answer came from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ConfirmSource {
    Click,
    Key,
    Accessibility,
    Timeout,
    Stop,
}

/// UI to host (the session worker). Sent on a channel; the host never
/// blocks the UI thread.
#[derive(Clone, Debug, PartialEq)]
pub enum HostCommand {
    Connect(SessionSpec),
    Disconnect,
    SendText {
        text: String,
        replay: bool,
        spoken: bool,
        pointer: Option<(f64, f64)>,
    },
    Stop,
    ConfirmReply {
        confirm_id: String,
        approved: bool,
        source: ConfirmSource,
    },
    TaskAction {
        kind: TaskActionKind,
        task_id: String,
    },
    /// A push to talk began (the user pressed the talk chord or the mic
    /// button): a new request, so a stop is cleared (Mac `startListening`
    /// calls `resumeInput`). Sent before the microphone opens.
    AudioBegin,
    /// 24 kHz mono s16le PCM, one chunk of push-to-talk (core send_audio).
    AudioChunk(Vec<u8>),
    AudioEnd {
        pointer: Option<(f64, f64)>,
    },
    LiveStart {
        provider: Option<String>,
        speak: bool,
    },
    LiveStop,
    SetMemory(String),
    InsertAnswer(String),
    DrawEvent {
        kind: String,
        ids: Vec<String>,
        by_user: bool,
    },
    SetDriveConsent(bool),
    Shutdown,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConnStatus {
    Off,
    Connecting,
    Ready,
    Unreachable(String),
}

/// From session.created: what the brain runs with.
#[derive(Clone, Debug, Default)]
pub struct SessionInfo {
    pub provider: Option<String>,
    pub decider: Option<String>,
    pub stt: Option<String>,
    pub voice_local: bool,
    pub routines: bool,
}

#[derive(Clone, Debug)]
pub struct ConfirmPrompt {
    pub confirm_id: String,
    pub cmd_id: Option<String>,
    pub summary: String,
    pub countdown_s: u32,
}

#[derive(Clone, Debug)]
pub struct TaskUpdate {
    pub task_id: String,
    pub state: String,
    pub title: String,
    pub notes: Vec<String>,
    pub origin: Option<String>,
}

/// Physical virtual-screen pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlobalPoint {
    pub x: f64,
    pub y: f64,
}

/// A drawing the overlay shows or removes. Rects are `[x, y, w, h]` in
/// global pixels.
#[derive(Clone, Debug)]
pub enum DrawOp {
    Add {
        id: Option<String>,
        verb: String,
        args: Value,
        rect: [f64; 4],
        keep: bool,
        anchor: Option<Anchor>,
    },
    Erase {
        ids: Vec<String>,
        rect: Option<[f64; 4]>,
    },
    Clear,
    Point {
        at: GlobalPoint,
        label: Option<String>,
        hold_ms: u32,
    },
    Ink {
        shape: String,
        rect: [f64; 4],
        color: String,
        ttl_ms: u32,
        /// The `text` param of ink.draw (a label beside the shape).
        text: Option<String>,
    },
}

/// What a drawing follows: a window, and in it an element (UIA runtime id).
#[derive(Clone, Debug)]
pub struct Anchor {
    pub hwnd: isize,
    pub element_runtime_id: Option<Vec<i32>>,
}

/// Host to UI, through [`UiSink`].
#[derive(Clone, Debug)]
pub enum HostEvent {
    Status(ConnStatus),
    Created(SessionInfo),
    Label {
        label: String,
        detail: Option<String>,
    },
    Say(String),
    Task(TaskUpdate),
    Clock(ClockReport),
    Confirm(ConfirmPrompt),
    ConfirmClosed {
        confirm_id: String,
        approved: bool,
        waited_ms: u64,
    },
    SafetyStarted {
        cmd_id: String,
        target: Option<GlobalPoint>,
    },
    SafetyFinished {
        cmd_id: String,
        outcome: Option<String>,
        reason: Option<String>,
        withdrawn: bool,
    },
    Draw(DrawOp),
    Live(LiveState),
    Transcript(LiveTranscript),
    Activity(LiveActivity),
    /// agent.voice PCM to play.
    VoicePcm(Vec<u8>),
    Error {
        code: String,
        message: String,
        speech_fallback: bool,
    },
    Stopped {
        by_user: bool,
    },
    TookOver,
    Notice(String),
    /// A `style` line: the overlay's new look (only the fields it named).
    Style(OverlayStyle),
}

/// The overlay's look from a `style` line (Skydive SKY-10/11): colour
/// names from the draw grammar, size small|normal|large, pointer
/// slow|normal|fast.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OverlayStyle {
    pub text: Option<String>,
    pub background: Option<String>,
    pub size: Option<String>,
    pub pointer: Option<String>,
}

/// A keyboard shortcut: modifiers and a virtual key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Chord {
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub win: bool,
    pub vk: u32,
}

impl Chord {
    /// The modifier bits `freefall_windows::hooks` uses (MOD_CTRL, ...).
    pub fn mod_bits(&self) -> u8 {
        use freefall_windows::hooks::{MOD_ALT, MOD_CTRL, MOD_SHIFT, MOD_WIN};
        let mut m = 0;
        if self.ctrl {
            m |= MOD_CTRL;
        }
        if self.alt {
            m |= MOD_ALT;
        }
        if self.shift {
            m |= MOD_SHIFT;
        }
        if self.win {
            m |= MOD_WIN;
        }
        m
    }
}

/// The companion's shortcuts, microphone and memory switch (the Mac's
/// `companion` key holds the same object).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Companion {
    pub talk: Option<Chord>,
    pub stop: Option<Chord>,
    pub open: Option<Chord>,
    pub microphone_id: Option<String>,
    pub memory_enabled: bool,
}

/// settings.json, with the Mac app's key names. Values default as on the
/// Mac (`impl Default` lives in `store::settings`, P2). Unknown keys are kept
/// (`extra`), so a newer app's settings survive an older one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AppSettings {
    pub mode: Mode,
    #[serde(rename = "brainURL")]
    pub brain_url: String,
    pub provider: String,
    pub model: String,
    pub provider_picked_for_me: bool,
    pub drive_consent: bool,
    pub confirm_risky: bool,
    /// Seconds, 1 to 10.
    pub countdown: u32,
    pub show_buddy: bool,
    pub follow_cursor: bool,
    pub speed: f64,
    pub see_freefall: bool,
    pub drawing_on: bool,
    pub drawings_visible: bool,
    /// `slow`, `normal` or `fast`.
    pub cursor_speed: String,
    pub onboarded: bool,
    pub onboarding_step: Option<String>,
    /// `screen` or `app`.
    pub capture_mode: String,
    pub private_app: String,
    /// The display shared in `screen` mode, 1-based.
    pub display: u32,
    pub auto_start_brain: bool,
    pub update_daily_check: bool,
    /// Unix seconds of the last update check.
    pub update_last_check: Option<u64>,
    pub voice_local: bool,
    pub voice_language: String,
    /// `sensitive`, `standard` or `assistive`.
    pub pointer_tolerance: String,
    pub voice_on: bool,
    /// `system` or `cloud`.
    pub voice_engine: String,
    pub voice_name: String,
    pub voice_rate: f64,
    pub speech_model: String,
    pub live_provider: String,
    /// The companies the user accepted sharing with (the disclosure).
    pub disclosure_recipients: Option<Vec<String>>,
    /// Before `disclosureRecipients` existed; migrated by P2.
    pub disclosure_accepted: Option<bool>,
    #[serde(rename = "providerBeforeChatGPT")]
    pub provider_before_chatgpt: Option<String>,
    #[serde(rename = "modelBeforeChatGPT")]
    pub model_before_chatgpt: Option<String>,
    pub companion: Companion,
    /// Keys this version does not know, kept as they were.
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// What a settings change needs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SettingsChange {
    Nothing,
    Reconnect,
    Restart,
}

// --- Shared traits -------------------------------------------------------

/// Where the host posts its events. Windows: a queue plus
/// PostMessageW(tray, WM_APP_HOST); tests: an mpsc channel.
pub trait UiSink: Send {
    fn post(&self, e: HostEvent);
}

/// Milliseconds on a monotonic clock (fakes in tests).
pub trait Clock: Send {
    fn now_ms(&self) -> u64;
}

/// The vault (Credential Manager on Windows, P2): provider keys by account.
pub trait SecretStore: Send + Sync {
    fn get(&self, account: &str) -> Option<String>;
    fn set(&self, account: &str, v: &str) -> Result<(), String>;
    fn delete(&self, account: &str) -> Result<(), String>;
    fn accounts(&self) -> Vec<String>;
}

// --- Package boundaries --------------------------------------------------
//
// One trait per package seam, so a package is tested against fakes of the
// others and P0 wires the real ones in phase B (context.rs).

/// The session worker (P1), as the UI sees it.
pub trait HostApi: Send {
    fn send(&self, c: HostCommand);
    fn status(&self) -> ConnStatus;
    /// Text the user sent waits for a session (the worker's queue): an
    /// install or rollback now would lose it (Mac `pendingText`).
    fn pending_text(&self) -> bool {
        false
    }
}

/// The settings store (P2).
pub trait StoreApi: Send {
    fn settings(&self) -> AppSettings;
    /// Save `new`; says what the change needs.
    fn update(&mut self, new: AppSettings) -> Result<SettingsChange, String>;
}

/// The overlay (P5): host events it draws, and whether it is up.
pub trait OverlaySink {
    fn on_host_event(&mut self, e: &HostEvent);
    fn set_visible_to_capture(&mut self, companion: bool, drawings: bool);
}

/// Voice (P6): push to talk and speech out.
pub trait VoiceControl {
    /// Start recording (the talk chord went down); chunks go to the host.
    fn begin_talk(&mut self) -> Result<(), String>;
    /// Stop recording; `pointer` is where the user pointed.
    fn end_talk(&mut self, pointer: Option<(f64, f64)>);
    /// Speak `text` (voiceOn), or play PCM from the brain.
    fn say(&mut self, text: &str);
    fn play_pcm(&mut self, pcm: Vec<u8>);
    /// Stop speaking and playing now.
    fn hush(&mut self);
}

/// A [`UiSink`] over an mpsc channel, for tests and headless runs.
pub struct ChannelSink(pub std::sync::Mutex<std::sync::mpsc::Sender<HostEvent>>);

impl UiSink for ChannelSink {
    fn post(&self, e: HostEvent) {
        if let Ok(tx) = self.0.lock() {
            let _ = tx.send(e);
        }
    }
}

/// The process's monotonic clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        freefall_windows::injected::now_ms()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_keep_the_mac_key_names_and_unknown_keys() {
        let text = r#"{"mode":"drive","brainURL":"ws://127.0.0.1:9000/v1/session","providerPickedForMe":true,
            "countdown":5,"providerBeforeChatGPT":"OpenAI","companion":{"talk":{"ctrl":true,"vk":32},"memoryEnabled":false},
            "futureKey":{"a":1}}"#;
        let s: AppSettings = serde_json::from_str(text).unwrap();
        assert_eq!(s.mode, Mode::Drive);
        assert_eq!(s.brain_url, "ws://127.0.0.1:9000/v1/session");
        assert!(s.provider_picked_for_me);
        assert_eq!(s.countdown, 5);
        assert_eq!(s.provider_before_chatgpt.as_deref(), Some("OpenAI"));
        let talk = s.companion.talk.unwrap();
        assert!(talk.ctrl && !talk.alt && talk.vk == 32);
        assert!(!s.companion.memory_enabled);
        assert_eq!(s.extra["futureKey"]["a"], 1);
        let back = serde_json::to_value(&s).unwrap();
        for key in [
            "brainURL",
            "providerPickedForMe",
            "driveConsent",
            "confirmRisky",
            "showBuddy",
            "drawingsVisible",
            "cursorSpeed",
            "autoStartBrain",
            "updateDailyCheck",
            "voiceRate",
            "speechModel",
            "liveProvider",
            "modelBeforeChatGPT",
            "futureKey",
        ] {
            assert!(back.get(key).is_some(), "{key}");
        }
        assert_eq!(back["companion"]["memoryEnabled"], false);
        assert_eq!(back["mode"], "drive");
    }

    #[test]
    fn chords_give_the_hook_modifier_bits() {
        use freefall_windows::hooks::{MOD_ALT, MOD_CTRL};
        let c = Chord {
            ctrl: true,
            alt: true,
            shift: false,
            win: false,
            vk: 0x20,
        };
        assert_eq!(c.mod_bits(), MOD_CTRL | MOD_ALT);
    }

    #[test]
    fn a_channel_sink_delivers() {
        let (tx, rx) = std::sync::mpsc::channel();
        let sink = ChannelSink(std::sync::Mutex::new(tx));
        sink.post(HostEvent::Say("hi".into()));
        assert!(matches!(rx.recv().unwrap(), HostEvent::Say(s) if s == "hi"));
        let t = SystemClock.now_ms();
        assert!(SystemClock.now_ms() >= t);
    }
}
