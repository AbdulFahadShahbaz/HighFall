//! Client <-> brain wire contract, v1, shared by the Rust clients and the
//! Rust brain. The source of truth is `protocol/freefall-protocol.v1.json`;
//! `clients/core/tests/spec.rs` checks the client side of this file against
//! it and `clients/protocol/tests/spec.rs` the brain side ([`brain`]).
//!
//! The client payload types below are what the Windows and Linux clients
//! send (a subset of each schema). [`brain`] holds what the brain receives:
//! every field of every client-to-brain payload.

pub mod brain;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SESSION_PATH: &str = "/v1/session";
pub const DEFAULT_BRAIN_URL: &str = "ws://127.0.0.1:8765/v1/session";

pub mod ev {
    // client -> brain
    pub const SESSION_CREATE: &str = "session.create";
    pub const INPUT_TEXT_APPEND: &str = "input.text.append";
    pub const INPUT_AUDIO_END: &str = "input.audio.end";
    pub const COMMAND_RESULTS: &str = "computer.command.results";
    pub const INPUT_NACK: &str = "computer.input.nack";
    pub const TASK_ACTIVATE: &str = "task.activate";
    pub const TASK_DISMISS: &str = "task.dismiss";
    pub const TASK_FINISH: &str = "task.finish";
    pub const CONFIRM_REPLY: &str = "confirm.reply";
    pub const CLIENT_STATE: &str = "client.state";
    pub const FRAME_META: &str = "media.frame.meta";
    pub const LIVE_START: &str = "live.start";
    pub const LIVE_STOP: &str = "live.stop";
    pub const AX_RESULT: &str = "ax.result";
    pub const AX_ELEMENTS: &str = "ax.elements";
    /// macOS app companion events; this skeleton does not send them yet.
    pub const MEMORY_SET: &str = "memory.set";
    pub const ROUTINES_SET: &str = "routines.set";
    pub const ANSWER_INSERT: &str = "answer.insert";
    /// TODO(draw): drawing feedback (docs/draw.md); sent only by clients with
    /// the `draw` capability, which this client does not have yet.
    pub const DRAW_EVENT: &str = "draw.event";
    // brain -> client
    pub const SESSION_CREATED: &str = "session.created";
    pub const LABEL_UPDATED: &str = "computer.label.updated";
    pub const COMMANDS: &str = "computer.commands";
    pub const SAFETY_STARTED: &str = "computer.safety.started";
    pub const SAFETY_FINISHED: &str = "computer.safety.finished";
    pub const CONFIRM_REQUEST: &str = "confirm.request";
    pub const INK_DRAW: &str = "ink.draw";
    pub const SAY: &str = "say";
    pub const TASK_UPDATED: &str = "task.updated";
    pub const CLOCK_REPORT: &str = "clock.report";
    pub const ERROR: &str = "error";
    pub const LIVE_STATE: &str = "live.state";
    pub const LIVE_TRANSCRIPT: &str = "live.transcript";
    pub const LIVE_ACTIVITY: &str = "live.activity";
    pub const AX_QUERY: &str = "ax.query";
}

pub const CLIENT_TO_BRAIN: [&str; 19] = [
    ev::SESSION_CREATE,
    ev::INPUT_TEXT_APPEND,
    ev::INPUT_AUDIO_END,
    ev::COMMAND_RESULTS,
    ev::INPUT_NACK,
    ev::TASK_ACTIVATE,
    ev::TASK_DISMISS,
    ev::TASK_FINISH,
    ev::CONFIRM_REPLY,
    ev::CLIENT_STATE,
    ev::FRAME_META,
    ev::LIVE_START,
    ev::LIVE_STOP,
    ev::AX_RESULT,
    ev::AX_ELEMENTS,
    ev::MEMORY_SET,
    ev::ROUTINES_SET,
    ev::ANSWER_INSERT,
    ev::DRAW_EVENT,
];
pub const BRAIN_TO_CLIENT: [&str; 15] = [
    ev::SESSION_CREATED,
    ev::LABEL_UPDATED,
    ev::COMMANDS,
    ev::SAFETY_STARTED,
    ev::SAFETY_FINISHED,
    ev::CONFIRM_REQUEST,
    ev::INK_DRAW,
    ev::SAY,
    ev::TASK_UPDATED,
    ev::CLOCK_REPORT,
    ev::ERROR,
    ev::LIVE_STATE,
    ev::LIVE_TRANSCRIPT,
    ev::LIVE_ACTIVITY,
    ev::AX_QUERY,
];

/// The base capabilities every Rust client implements. A client adds the
/// ones it can serve right now (`draw`, `draw.visible`, `live`, `voice.out`,
/// `routines`) through `ClientConfig::extra_capabilities`.
pub const CAPABILITIES: [&str; 2] = ["ax.query", "ax.elements"];

/// Optional capabilities a client may add while it can honour them.
pub mod cap {
    pub const DRAW: &str = "draw";
    pub const DRAW_VISIBLE: &str = "draw.visible";
    pub const LIVE: &str = "live";
    pub const VOICE_OUT: &str = "voice.out";
    pub const ROUTINES: &str = "routines";
    /// The `style` line: the overlay's colours, size and pointer speed.
    pub const STYLE: &str = "style";
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// Plan every event, post nothing. The default.
    #[default]
    DryRun,
    /// Act on the bound target app only, without the user's pointer.
    Background,
    /// Post real input; needs explicit drive consent.
    Drive,
    /// Explain, point and draw; never act. The client refuses every
    /// input-posting command itself, whatever the brain sends.
    Guide,
}

impl Mode {
    pub fn as_str(self) -> &'static str {
        match self {
            Mode::DryRun => "dry-run",
            Mode::Background => "background",
            Mode::Drive => "drive",
            Mode::Guide => "guide",
        }
    }
    pub fn parse(s: &str) -> Option<Mode> {
        match s {
            "dry-run" => Some(Mode::DryRun),
            "background" => Some(Mode::Background),
            "drive" => Some(Mode::Drive),
            "guide" => Some(Mode::Guide),
            _ => None,
        }
    }
    /// Modes where nothing is ever posted to an app.
    pub fn posts_nothing(self) -> bool {
        matches!(self, Mode::DryRun | Mode::Guide)
    }
}

/// `platform` in session.create: which keyboard the planner writes for
/// (ctrl shortcuts on Windows and Linux, cmd on macOS).
pub const PLATFORMS: [&str; 3] = ["macos", "windows", "linux"];

/// The platform a client binary declares, from its name: "freefall-windows/…"
/// is windows, "freefall-linux/…" linux. Other names (tests) declare none and
/// the brain assumes macOS.
pub fn platform_of(client_name: &str) -> Option<&'static str> {
    let base = client_name.split('/').next().unwrap_or_default();
    match base {
        "freefall-windows" => Some("windows"),
        "freefall-linux" => Some("linux"),
        _ => None,
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Envelope {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default)]
    pub ts: f64,
    pub data: Value,
}

// ------------------------------------------------------------------ client -> brain

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct DisplayInfo {
    pub id: u32,
    pub width_pt: f64,
    pub height_pt: f64,
    pub scale: f64,
    pub origin: [f64; 2],
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct SessionCreate {
    pub client: String,
    pub displays: Vec<DisplayInfo>,
    pub modes: Vec<Mode>,
    pub mode: Mode,
    pub input_backend: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_app: Option<String>,
    pub capabilities: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drive_consent: Option<bool>,
    /// macos, windows or linux; absent: the brain assumes its own OS.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// The owner proof of a client whose launcher started the brain: a
    /// fresh nonce and HMAC-SHA256(token, "freefall owner app\n" + nonce).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_proof: Option<String>,
    /// screen or app: what the frames show (the Mac app sends it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture: Option<brain::Capture>,
    /// false: the user turned off confirmations of risky lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmations: Option<bool>,
    /// The brain may add its per-app notes to the prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_notes: Option<bool>,
    /// default or fastest: the speed tier (fastest picks the brain's
    /// quickest safe setup; the safety checks stay the same).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<String>,
    /// The look the user chose for the overlay (text, background, size,
    /// pointer_speed), so the planner knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overlay_style: Option<Value>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct FrameMeta {
    pub seq: u32,
    pub width: u32,
    pub height: u32,
    pub display: u32,
    pub scale: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub changed_rect: Option<Vec<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<[f64; 4]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub windows: Option<u32>,
    /// When the pixels were captured (session clock, never after the frame's
    /// ts). The brain counts a frame captured after a command's `at` as
    /// showing it, even when the frame arrives before the acknowledgement.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub captured: Option<f64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CommandResult {
    pub cmd_id: String,
    pub ok: bool,
    pub at: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed: Option<Value>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CommandResults {
    pub results: Vec<CommandResult>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum NackScope {
    UserInput,
    Escape,
    Permission,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct InputNack {
    pub scope: NackScope,
    pub cmd_ids: Vec<String>,
    pub released: Vec<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ConfirmReply {
    pub confirm_id: String,
    pub approved: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ClientState {
    pub held: Vec<String>,
    /// The target's name when it is frontmost, else null: never another app's name.
    pub frontmost_app: Option<String>,
    pub pointer: Point,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drive_consent: Option<bool>,
    /// The focused element of the target (what Space or Return would press).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ax_focus: Option<brain::AxFocus>,
    /// While the client holds frames back: the reason, and since when.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames_held: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frames_held_since: Option<f64>,
}

/// `input.text.append` as the clients send it. `replay` and `spoken` never
/// go together (nor with `routine_only`).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct InputTextAppend {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spoken: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine_only: Option<bool>,
    /// Where the pointer was when the user spoke or typed (global points).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<Point>,
}

/// `input.audio.end`: the push to talk is over.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct AudioEnd {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<Point>,
}

/// `live.start`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct LiveStart {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    /// Spoken replies are opt-in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speak: Option<bool>,
}

/// `memory.set`: what the user wants every task to remember.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct MemorySet {
    pub text: String,
}

/// `answer.insert`: type the answer into the app the user was in.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AnswerInsert {
    pub text: String,
}

/// `task.activate`, `task.dismiss` and `task.finish`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TaskRef {
    pub task_id: brain::TaskId,
}

impl TaskRef {
    /// The brain's integer ids go back as integers; anything else as a string.
    pub fn new(task_id: &str) -> TaskRef {
        TaskRef {
            task_id: match task_id.parse::<i64>() {
                Ok(n) if n.to_string() == task_id => brain::TaskId::Int(n),
                _ => brain::TaskId::Str(task_id.to_string()),
            },
        }
    }
}

pub use brain::{DrawBy, DrawEvent, DrawKind};

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
pub struct AxElement {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub n: Option<u32>,
    pub role: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub placeholder: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
    /// `Some(false)` for a disabled element; omitted when enabled.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// Title and text of the dialog, sheet or alert the element sits in
    /// (`Delete "Report 12"? This cannot be undone.`), for the brain's
    /// safety gate; omitted outside a dialog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialog: Option<String>,
    /// The element's help text (tooltip), when it says more than its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// The nearest named group or list around the element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ancestor: Option<String>,
    /// menu, popover, sheet or dialog: the open layer the element sits in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layer: Option<String>,
    pub x: i64,
    pub y: i64,
    pub w: i64,
    pub h: i64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AxElements {
    pub table: String,
    pub frame_seq: u32,
    pub frame: [u32; 2],
    #[serde(skip_serializing_if = "Option::is_none")]
    pub elements: Option<Vec<AxElement>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub truncated: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unchanged: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AxResult {
    pub query_id: String,
    pub app: Option<String>,
    pub elements: Vec<AxElement>,
    /// The app's windows, `[x, y, w, h]` in frame pixels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<Vec<[i64; 4]>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<[u32; 2]>,
}

// ------------------------------------------------------------------ brain -> client

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct SessionCreated {
    pub session: String,
    pub brain: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub decider: Option<String>,
    /// The brain's speech-to-text spec. Absent from older brains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stt: Option<String>,
    /// Speech-to-text runs on this computer. Absent from older brains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_local: Option<bool>,
    /// The brain's answer to the owner proof: HMAC-SHA256(token,
    /// "freefall owner brain\n" + nonce). Absent when no proof was asked or
    /// the brain holds no token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_proof: Option<String>,
    /// The brain accepts routines.set from this client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routines: Option<bool>,
    /// The speed tier the session runs at. Absent from older brains.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speed: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct LabelUpdated {
    pub label: String,
    #[serde(default)]
    pub detail: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub x: f64,
    pub y: f64,
    #[serde(default)]
    pub display: Option<u32>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ElementRef {
    pub table: String,
    pub n: u32,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct WireCommand {
    pub cmd_id: String,
    pub line: String,
    #[serde(default)]
    pub seq: Option<u32>,
    #[serde(default)]
    pub frame_seq: Option<u32>,
    #[serde(default)]
    pub mode: Option<Mode>,
    #[serde(default)]
    pub target: Option<Target>,
    #[serde(default)]
    pub element: Option<ElementRef>,
    /// Act through accessibility only; refuse with `ax_focus_failed` when
    /// the element will not take focus that way.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ax_only: Option<bool>,
    /// The region of a `copy` line, cut by the brain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<CopyImage>,
}

/// `WireCommand.image`: a base64 PNG for the clipboard.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct CopyImage {
    pub png: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Commands {
    pub cmds: Vec<WireCommand>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frame_seq: Option<u32>,
    /// The model turn the batch belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ConfirmRequest {
    pub confirm_id: String,
    #[serde(default)]
    pub cmd_id: Option<String>,
    pub summary: String,
    pub countdown_s: f64,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Say {
    pub text: String,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ErrorEvent {
    pub code: String,
    pub message: String,
    /// Push to talk only: the brain could not transcribe the recording, so a
    /// client may transcribe its own copy on device (the Mac app does).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speech_fallback: Option<bool>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct AxQuery {
    pub query_id: String,
    #[serde(default)]
    pub app: Option<String>,
}

/// The brain's integer task id or a string, kept as text.
fn int_or_string<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    match Value::deserialize(d)? {
        Value::String(s) => Ok(s),
        Value::Number(n) => Ok(n.to_string()),
        other => Err(serde::de::Error::custom(format!("task_id: {other}"))),
    }
}

/// `notes`: a list of strings, or one string (one note).
fn string_or_list<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    match Value::deserialize(d)? {
        Value::Null => Ok(Vec::new()),
        Value::String(s) if s.is_empty() => Ok(Vec::new()),
        Value::String(s) => Ok(vec![s]),
        Value::Array(a) => a
            .into_iter()
            .map(|v| match v {
                Value::String(s) => Ok(s),
                other => Err(serde::de::Error::custom(format!("notes: {other}"))),
            })
            .collect(),
        other => Err(serde::de::Error::custom(format!("notes: {other}"))),
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TaskUpdated {
    /// The brain's integer id, as text (`"1"`), or a client's string id.
    #[serde(deserialize_with = "int_or_string")]
    pub task_id: String,
    pub state: String,
    pub title: String,
    #[serde(default, deserialize_with = "string_or_list", skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// user or model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// A routine candidate (RoutinePlan) the user may review and save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine: Option<Value>,
}

/// A decoded brain event. Every brain event of the spec has a variant;
/// `Other` is left for an event of the spec whose payload a newer brain
/// changed (feedback only, never acted on).
#[derive(Debug, Clone, PartialEq)]
pub enum BrainEvent {
    SessionCreated(SessionCreated),
    Label(LabelUpdated),
    Commands(Commands),
    ConfirmRequest(ConfirmRequest),
    Say(Say),
    Error(ErrorEvent),
    AxQuery(AxQuery),
    TaskUpdated(TaskUpdated),
    SafetyStarted(brain::SafetyEvent),
    SafetyFinished(brain::SafetyEvent),
    InkDraw(brain::InkDraw),
    ClockReport(brain::ClockReport),
    LiveState(brain::LiveState),
    LiveTranscript(brain::LiveTranscript),
    LiveActivity(brain::LiveActivity),
    /// Agent voice: PCM16 24 kHz mono from a kind-3 media frame. Built by
    /// the session from a binary frame, never parsed from text.
    VoiceOut(Vec<u8>),
    Other(String),
}

impl BrainEvent {
    pub fn parse(text: &str) -> Result<BrainEvent, String> {
        let env: Envelope = serde_json::from_str(text).map_err(|e| format!("bad envelope: {e}"))?;
        fn data<T: serde::de::DeserializeOwned>(env: &Envelope) -> Result<T, String> {
            serde_json::from_value(env.data.clone()).map_err(|e| format!("bad {} data: {e}", env.kind))
        }
        // Feedback events: a payload a newer brain extended stays Other
        // instead of ending the session.
        fn feedback<T: serde::de::DeserializeOwned>(env: &Envelope, f: fn(T) -> BrainEvent) -> BrainEvent {
            data(env).map(f).unwrap_or_else(|_| BrainEvent::Other(env.kind.clone()))
        }
        Ok(match env.kind.as_str() {
            ev::SESSION_CREATED => BrainEvent::SessionCreated(data(&env)?),
            ev::LABEL_UPDATED => BrainEvent::Label(data(&env)?),
            ev::COMMANDS => {
                let mut batch: Commands = data(&env)?;
                // As on Swift, the batch supplies only missing frame references.
                // The session still handles legacy seq and validates the mapping.
                if let Some(seq) = batch.frame_seq {
                    for cmd in &mut batch.cmds {
                        cmd.frame_seq.get_or_insert(seq);
                    }
                }
                BrainEvent::Commands(batch)
            }
            ev::CONFIRM_REQUEST => BrainEvent::ConfirmRequest(data(&env)?),
            ev::SAY => BrainEvent::Say(data(&env)?),
            ev::ERROR => BrainEvent::Error(data(&env)?),
            ev::AX_QUERY => BrainEvent::AxQuery(data(&env)?),
            ev::TASK_UPDATED => BrainEvent::TaskUpdated(data(&env)?),
            ev::SAFETY_STARTED => feedback(&env, BrainEvent::SafetyStarted),
            ev::SAFETY_FINISHED => feedback(&env, BrainEvent::SafetyFinished),
            ev::INK_DRAW => feedback(&env, BrainEvent::InkDraw),
            ev::CLOCK_REPORT => feedback(&env, BrainEvent::ClockReport),
            ev::LIVE_STATE => feedback(&env, BrainEvent::LiveState),
            ev::LIVE_TRANSCRIPT => feedback(&env, BrainEvent::LiveTranscript),
            ev::LIVE_ACTIVITY => feedback(&env, BrainEvent::LiveActivity),
            other if BRAIN_TO_CLIENT.contains(&other) => BrainEvent::Other(other.to_string()),
            other => return Err(format!("unknown event {other}")),
        })
    }
}

/// One client envelope as JSON text.
pub fn encode(kind: &str, session: Option<&str>, ts: f64, id: u64, data: &impl Serialize) -> String {
    let env = Envelope {
        kind: kind.to_string(),
        id: Some(format!("evt_{id:016x}")),
        session: session.map(str::to_string),
        ts,
        data: serde_json::to_value(data).expect("payload serializes"),
    };
    serde_json::to_string(&env).expect("envelope serializes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes_use_wire_names() {
        assert_eq!(serde_json::to_string(&Mode::DryRun).unwrap(), "\"dry-run\"");
        assert_eq!(Mode::parse("drive"), Some(Mode::Drive));
        assert_eq!(Mode::default(), Mode::DryRun);
        assert_eq!(serde_json::to_string(&Mode::Guide).unwrap(), "\"guide\"");
        assert_eq!(Mode::parse("guide"), Some(Mode::Guide));
        assert!(Mode::Guide.posts_nothing() && Mode::DryRun.posts_nothing() && !Mode::Background.posts_nothing());
    }

    #[test]
    fn platform_comes_from_the_client_binary() {
        assert_eq!(platform_of("freefall-windows/0.1"), Some("windows"));
        assert_eq!(platform_of("freefall-linux/0.1"), Some("linux"));
        assert_eq!(platform_of("freefall-test/0.1"), None);
        assert_eq!(platform_of("freefall-windows-evil/0.1"), None);
        assert!(PLATFORMS.contains(&"windows"));
    }

    #[test]
    fn parses_commands_and_rejects_unknown_events() {
        let text = r#"{"type":"computer.commands","id":"e","session":"s","ts":1,
            "data":{"cmds":[{"cmd_id":"c1","line":"click 10 20","seq":3,"frame_seq":3,"mode":"dry-run",
            "target":{"x":10,"y":20,"display":1}}]}}"#;
        match BrainEvent::parse(text).unwrap() {
            BrainEvent::Commands(c) => {
                assert_eq!(c.cmds[0].mode, Some(Mode::DryRun));
                assert_eq!(c.cmds[0].target.unwrap().display, Some(1));
            }
            other => panic!("{other:?}"),
        }
        assert!(BrainEvent::parse(r#"{"type":"nope","data":{}}"#).is_err());
        match BrainEvent::parse(r#"{"type":"clock.report","data":{"cmd_id":"c","inf":12}}"#).unwrap() {
            BrainEvent::ClockReport(c) => assert_eq!((c.cmd_id.as_str(), c.inf), ("c", Some(12.0))),
            other => panic!("{other:?}"),
        }
        // A feedback payload a newer brain extended does not end the session.
        assert_eq!(
            BrainEvent::parse(r#"{"type":"clock.report","data":{"cmd_id":"c","new":1}}"#).unwrap(),
            BrainEvent::Other("clock.report".into())
        );
    }

    #[test]
    fn task_ids_and_notes_take_either_form() {
        let t = |data: &str| match BrainEvent::parse(&format!(r#"{{"type":"task.updated","data":{data}}}"#)).unwrap() {
            BrainEvent::TaskUpdated(t) => t,
            other => panic!("{other:?}"),
        };
        let a = t(r#"{"task_id":7,"state":"active","title":"x","notes":"one","origin":"user"}"#);
        assert_eq!(
            (a.task_id.as_str(), a.notes.clone(), a.origin.as_deref()),
            ("7", vec!["one".to_string()], Some("user"))
        );
        let b = t(r#"{"task_id":"t-1","state":"done","title":"x","notes":["a","b"]}"#);
        assert_eq!((b.task_id.as_str(), b.notes.len()), ("t-1", 2));
        assert!(t(r#"{"task_id":1,"state":"done","title":"x"}"#).notes.is_empty());
        assert_eq!(serde_json::to_value(TaskRef::new("7")).unwrap()["task_id"], 7);
        assert_eq!(serde_json::to_value(TaskRef::new("07")).unwrap()["task_id"], "07");
        assert_eq!(serde_json::to_value(TaskRef::new("t-1")).unwrap()["task_id"], "t-1");
    }
}
