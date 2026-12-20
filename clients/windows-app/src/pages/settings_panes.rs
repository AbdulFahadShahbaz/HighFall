//! The Settings window's seven panes as data: every control, the
//! settings.json key it edits (the Mac app's names), and what a change
//! needs (Mac `SettingsView.swift` and the `didSet` handlers of
//! `AppState.swift`). The window (`settings_window`) draws this table; the
//! tests check every key lands on a real `AppSettings` field.
//!
//! Companion colours have no Mac key: they are kept under
//! [`STYLE_KEY`] (`overlayStyle`) in settings.json, which `AppSettings`
//! keeps in its `extra` map, ready for the overlay style of SKY-10.

use serde_json::{Map, Value};

use crate::contracts::{AppSettings, Chord, HostCommand, Mode, SettingsChange};

use super::drive_consent;

/// The panes, in the window's order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pane {
    General,
    Voice,
    Models,
    Safety,
    Shortcuts,
    Privacy,
    About,
}

impl Pane {
    pub const ALL: [Pane; 7] = [
        Pane::General,
        Pane::Voice,
        Pane::Models,
        Pane::Safety,
        Pane::Shortcuts,
        Pane::Privacy,
        Pane::About,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Pane::General => "General",
            Pane::Voice => "Voice",
            Pane::Models => "Models",
            Pane::Safety => "Safety",
            Pane::Shortcuts => "Shortcuts",
            Pane::Privacy => "Privacy",
            Pane::About => "About",
        }
    }

    pub fn index(self) -> usize {
        Pane::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }
}

/// Lists the app fills at run time (P0 asks the other packages).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OptionList {
    /// Model providers: (id, name).
    Providers,
    /// Microphones: (device id, name); "" is the system default.
    Microphones,
    /// Spoken-reply voices: (id, name); "" is the default voice.
    Voices,
    /// Displays: ("1", "Display 1 (main)").
    Displays,
    /// Spoken languages: (ISO 639-1, name); "" detects.
    Languages,
    /// Installed speech models: (id, name); "" uses the provider's.
    SpeechModels,
    /// Live models: (provider, name); "" picks one for the model.
    LiveProviders,
    /// Key accounts of the provider (`OPENAI_API_KEY`, ...).
    KeyAccounts,
}

/// Something a control does besides saving a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Action {
    Retry,
    SaveKey,
    RunOnboarding,
    LoginItem,
    PlayTestReply,
    RestoreShortcuts,
    PickApp,
    ClearMemory,
    AddNote,
    RemoveNote,
    Permissions,
    CopyReport,
    CheckUpdates,
    /// Delete the chosen speech model's files (push to talk goes back to
    /// the model's own speech to text).
    RemoveSpeechModel,
    /// Stop the speech model download in progress.
    CancelSpeechDownload,
    /// "Use my ChatGPT plan": the Codex CLI's sign-in (`codex login`),
    /// then the ChatGPT plan provider. While it runs, a click opens the
    /// sign-in page Codex printed.
    ChatGptSignIn,
    /// "Signed in on this PC": the codex, claude and agy CLIs' own status
    /// checks, with what each one can do for Freefall.
    CheckAgentApps,
}

/// How a control looks and what it holds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// A check box over a bool.
    Toggle,
    /// A drop-down of fixed (JSON value, label) pairs.
    Fixed(&'static [(&'static str, &'static str)]),
    /// A drop-down filled at run time.
    List(OptionList),
    /// A one-line text box (saved on leaving it).
    Text,
    /// A shortcut box: "Ctrl+Shift+Space".
    Shortcut,
    /// A button.
    Button(Action),
    /// A line of text, no input (`label` is the text; `help` the value).
    Info,
}

/// What the rest of the app updates after a change (P0 routes these).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Effect {
    None,
    /// The companion: show, follow, pointer speed, colours, drawings.
    Overlay,
    /// Spoken replies (Speaker settings).
    Speech,
    /// The microphone choice.
    Microphone,
    /// Re-register hotkeys and the talk chord.
    Shortcuts,
    /// Send memory.set again (or clear it).
    Memory,
    /// WDA_EXCLUDEFROMCAPTURE on every app window.
    OwnWindows,
}

/// One control of a pane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Binding {
    /// The control id (unique; 0x1000 and up).
    pub id: u16,
    pub pane: Pane,
    pub section: &'static str,
    pub label: &'static str,
    /// A line under the control.
    pub help: &'static str,
    /// The settings.json key, dotted into objects (`companion.talk`).
    pub key: Option<&'static str>,
    pub kind: Kind,
    /// What a change of this value needs (brainSettingsChanged).
    pub change: SettingsChange,
    pub effect: Effect,
}

pub const MODES: &[(&str, &str)] = &[
    ("\"dry-run\"", "Dry-run: plan only, never act"),
    ("\"guide\"", "Guide: point and draw, never act"),
    ("\"background\"", "Background: act in one app"),
    ("\"drive\"", "Drive: real mouse and keyboard"),
];
/// Speed: 0, 0.5 or 1 on the Mac's slider (Careful to Fast).
pub const SPEEDS: &[(&str, &str)] = &[("0", "Careful"), ("0.5", "Normal"), ("1", "Fast")];
pub const POINTER_SPEEDS: &[(&str, &str)] = &[("\"slow\"", "Slow"), ("\"normal\"", "Normal"), ("\"fast\"", "Fast")];
pub const TOLERANCES: &[(&str, &str)] = &[
    ("\"sensitive\"", "Sensitive: any motion takes over"),
    ("\"standard\"", "Standard"),
    ("\"assistive\"", "Assistive: ignores small tremors"),
];
pub const COUNTDOWNS: &[(&str, &str)] = &[
    ("1", "1 s"),
    ("2", "2 s"),
    ("3", "3 s"),
    ("4", "4 s"),
    ("5", "5 s"),
    ("6", "6 s"),
    ("7", "7 s"),
    ("8", "8 s"),
    ("9", "9 s"),
    ("10", "10 s"),
];
pub const ENGINES: &[(&str, &str)] = &[("\"system\"", "On this PC"), ("\"cloud\"", "OpenAI (cloud)")];
pub const RATES: &[(&str, &str)] = &[
    ("0", "Slowest"),
    ("0.25", "Slow"),
    ("0.5", "Normal"),
    ("0.75", "Fast"),
    ("1", "Fastest"),
];
pub const SCOPES: &[(&str, &str)] = &[("\"screen\"", "Whole screen"), ("\"app\"", "Private mode: one app")];
pub const SIZES: &[(&str, &str)] = &[("\"small\"", "Small"), ("\"normal\"", "Normal"), ("\"large\"", "Large")];

/// Where the companion colours live in settings.json.
pub const STYLE_KEY: &str = "overlayStyle";

/// The colour names the draw grammar knows (`freefall_lines::draw::COLORS`,
/// kept here because that crate is optional), as sRGB.
pub const COLORS: &[(&str, u32)] = &[
    ("red", 0xFF3B30),
    ("orange", 0xFF9500),
    ("yellow", 0xFFCC00),
    ("green", 0x34C759),
    ("mint", 0x00C7BE),
    ("teal", 0x30B0C7),
    ("cyan", 0x32ADE6),
    ("blue", 0x007AFF),
    ("indigo", 0x5856D6),
    ("purple", 0xAF52DE),
    ("pink", 0xFF2D55),
    ("brown", 0xA2845E),
    ("gray", 0x8E8E93),
    ("white", 0xFFFFFF),
    ("black", 0x000000),
];
/// The companion's own look when no colour is picked.
pub const DEFAULT_TEXT: &str = "white";
pub const DEFAULT_BACKGROUND: &str = "indigo";
/// WCAG AA for normal text.
pub const MIN_CONTRAST: f64 = 4.5;

pub const TEXT_COLORS: &[(&str, &str)] = &[
    ("\"white\"", "White"),
    ("\"black\"", "Black"),
    ("\"yellow\"", "Yellow"),
    ("\"mint\"", "Mint"),
    ("\"cyan\"", "Cyan"),
    ("\"orange\"", "Orange"),
    ("\"pink\"", "Pink"),
    ("\"gray\"", "Gray"),
    ("\"red\"", "Red"),
    ("\"green\"", "Green"),
    ("\"teal\"", "Teal"),
    ("\"blue\"", "Blue"),
    ("\"indigo\"", "Indigo"),
    ("\"purple\"", "Purple"),
    ("\"brown\"", "Brown"),
];
pub const BACKGROUND_COLORS: &[(&str, &str)] = &[
    ("\"indigo\"", "Indigo"),
    ("\"black\"", "Black"),
    ("\"blue\"", "Blue"),
    ("\"purple\"", "Purple"),
    ("\"brown\"", "Brown"),
    ("\"gray\"", "Gray"),
    ("\"white\"", "White"),
    ("\"yellow\"", "Yellow"),
    ("\"mint\"", "Mint"),
    ("\"cyan\"", "Cyan"),
    ("\"red\"", "Red"),
    ("\"orange\"", "Orange"),
    ("\"green\"", "Green"),
    ("\"teal\"", "Teal"),
    ("\"pink\"", "Pink"),
];

use Effect as E;
use Kind as K;
use SettingsChange::{Nothing, Reconnect, Restart};

#[allow(clippy::too_many_arguments)]
const fn b(
    id: u16,
    pane: Pane,
    section: &'static str,
    label: &'static str,
    help: &'static str,
    key: Option<&'static str>,
    kind: Kind,
    change: SettingsChange,
    effect: Effect,
) -> Binding {
    Binding {
        id,
        pane,
        section,
        label,
        help,
        key,
        kind,
        change,
        effect,
    }
}

/// Every control of every pane, in drawing order.
pub static BINDINGS: &[Binding] = &[
    // General
    b(
        0x1001,
        Pane::General,
        "Behaviour",
        "Input mode",
        "Background works in the app you pick in Privacy. Drive needs Allow Drive mode in Safety.",
        Some("mode"),
        K::Fixed(MODES),
        Reconnect,
        E::None,
    ),
    b(
        0x1002,
        Pane::General,
        "Behaviour",
        "Speed",
        "Careful waits for the screen to settle after every step.",
        Some("speed"),
        K::Fixed(SPEEDS),
        Nothing,
        E::None,
    ),
    b(
        0x1003,
        Pane::General,
        "Behaviour",
        "Show the buddy",
        "",
        Some("showBuddy"),
        K::Toggle,
        Nothing,
        E::Overlay,
    ),
    b(
        0x1004,
        Pane::General,
        "Behaviour",
        "Follow my cursor when idle",
        "",
        Some("followCursor"),
        K::Toggle,
        Nothing,
        E::Overlay,
    ),
    b(
        0x1005,
        Pane::General,
        "Drawing on screen",
        "Let Freefall draw on my screen",
        "Boxes, arrows, numbered steps, notes and written answers. Esc clears them; click one to dismiss it.",
        Some("drawingOn"),
        K::Toggle,
        Nothing,
        E::Overlay,
    ),
    b(
        0x1006,
        Pane::General,
        "Drawing on screen",
        "Let the model see its drawings",
        "On: the drawings are in the screenshots, so the model can check where it drew. Private mode never includes them.",
        Some("drawingsVisible"),
        K::Toggle,
        Reconnect,
        E::Overlay,
    ),
    b(
        0x1007,
        Pane::General,
        "Drawing on screen",
        "Pointer speed",
        "How fast the companion glides to where Freefall works.",
        Some("cursorSpeed"),
        K::Fixed(POINTER_SPEEDS),
        Nothing,
        E::Overlay,
    ),
    b(
        0x1008,
        Pane::General,
        "Companion colours",
        "Text",
        "The companion's label and bubble text.",
        Some("overlayStyle.text"),
        K::Fixed(TEXT_COLORS),
        Nothing,
        E::Overlay,
    ),
    b(
        0x1009,
        Pane::General,
        "Companion colours",
        "Background",
        "Colours that are hard to read together are refused.",
        Some("overlayStyle.background"),
        K::Fixed(BACKGROUND_COLORS),
        Nothing,
        E::Overlay,
    ),
    b(
        0x100A,
        Pane::General,
        "Companion colours",
        "Size",
        "",
        Some("overlayStyle.size"),
        K::Fixed(SIZES),
        Nothing,
        E::Overlay,
    ),
    b(
        0x100B,
        Pane::General,
        "Startup",
        "Open Freefall at sign-in",
        "",
        None,
        K::Button(Action::LoginItem),
        Nothing,
        E::None,
    ),
    b(
        0x100C,
        Pane::General,
        "Startup",
        "Check for updates once a day",
        "Asks GitHub for a newer signed release and only tells you; nothing downloads without your OK.",
        Some("updateDailyCheck"),
        K::Toggle,
        Nothing,
        E::None,
    ),
    b(
        0x100D,
        Pane::General,
        "Setup",
        "Run onboarding again",
        "",
        None,
        K::Button(Action::RunOnboarding),
        Nothing,
        E::None,
    ),
    // Voice
    b(
        0x1101,
        Pane::Voice,
        "Voice",
        "Microphone",
        "The microphone opens while you hold the talk keys, and stays open while Live is on. An unplugged microphone falls back to the system default.",
        Some("companion.microphoneId"),
        K::List(OptionList::Microphones),
        Nothing,
        E::Microphone,
    ),
    b(
        0x1102,
        Pane::Voice,
        "Voice",
        "Format",
        "24 kHz mono, 40 ms chunks",
        None,
        K::Info,
        Nothing,
        E::None,
    ),
    b(
        0x1103,
        Pane::Voice,
        "Speech to text",
        "Voice stays on this PC",
        "Your speech is turned into text on this PC, never sent to a cloud service. Live mode stays off while this is on.",
        Some("voiceLocal"),
        K::Toggle,
        Restart,
        E::None,
    ),
    b(
        0x1104,
        Pane::Voice,
        "Speech to text",
        "Language",
        "The language you speak. It goes to speech to text and tells the model how to read your request.",
        Some("voiceLanguage"),
        K::List(OptionList::Languages),
        Restart,
        E::None,
    ),
    b(
        0x1105,
        Pane::Voice,
        "Speech to text",
        "Understand speech with",
        "",
        Some("speechModel"),
        K::List(OptionList::SpeechModels),
        Restart,
        E::None,
    ),
    b(
        0x110C,
        Pane::Voice,
        "Speech to text",
        "Stop the download",
        "A speech model is downloaded before Freefall uses it; the progress shows below.",
        None,
        K::Button(Action::CancelSpeechDownload),
        Nothing,
        E::None,
    ),
    b(
        0x110D,
        Pane::Voice,
        "Speech to text",
        "Remove the speech model",
        "Deletes the chosen model's files; push to talk goes back to the model's own speech to text.",
        None,
        K::Button(Action::RemoveSpeechModel),
        Nothing,
        E::None,
    ),
    b(
        0x1106,
        Pane::Voice,
        "Spoken replies",
        "Speak replies",
        "Off by default. Answers are always written on screen; this reads them out loud too.",
        Some("voiceOn"),
        K::Toggle,
        Nothing,
        E::Speech,
    ),
    b(
        0x1107,
        Pane::Voice,
        "Spoken replies",
        "Voice engine",
        "",
        Some("voiceEngine"),
        K::Fixed(ENGINES),
        Nothing,
        E::Speech,
    ),
    b(
        0x1108,
        Pane::Voice,
        "Spoken replies",
        "Voice",
        "",
        Some("voiceName"),
        K::List(OptionList::Voices),
        Nothing,
        E::Speech,
    ),
    b(
        0x1109,
        Pane::Voice,
        "Spoken replies",
        "Rate",
        "",
        Some("voiceRate"),
        K::Fixed(RATES),
        Nothing,
        E::Speech,
    ),
    b(
        0x110A,
        Pane::Voice,
        "Spoken replies",
        "Play a test reply",
        "",
        None,
        K::Button(Action::PlayTestReply),
        Nothing,
        E::None,
    ),
    b(
        0x110B,
        Pane::Voice,
        "Live",
        "Live model",
        "",
        Some("liveProvider"),
        K::List(OptionList::LiveProviders),
        Nothing,
        E::None,
    ),
    // Models
    b(
        0x1201,
        Pane::Models,
        "Brain",
        "Brain URL",
        "",
        Some("brainURL"),
        K::Text,
        Restart,
        E::None,
    ),
    b(
        0x1202,
        Pane::Models,
        "Brain",
        "Retry",
        "",
        None,
        K::Button(Action::Retry),
        Nothing,
        E::None,
    ),
    b(
        0x1203,
        Pane::Models,
        "Brain",
        "Start the brain automatically",
        "When nothing answers at a local brain URL, Freefall starts one with your model and keys.",
        Some("autoStartBrain"),
        K::Toggle,
        Nothing,
        E::None,
    ),
    b(
        0x1204,
        Pane::Models,
        "Brain",
        "Provider",
        "",
        Some("provider"),
        K::List(OptionList::Providers),
        Restart,
        E::None,
    ),
    b(
        0x1205,
        Pane::Models,
        "Brain",
        "Model",
        "Empty: the provider's default model.",
        Some("model"),
        K::Text,
        Restart,
        E::None,
    ),
    b(
        0x1206,
        Pane::Models,
        "API keys",
        "Key",
        "",
        None,
        K::List(OptionList::KeyAccounts),
        Nothing,
        E::None,
    ),
    b(
        0x1207,
        Pane::Models,
        "API keys",
        "Save key",
        "Keys stay in Windows Credential Manager. Freefall hands the selected model's key only to the brain it starts on this PC, as that process's environment: never over the network, never to files or logs. Saving a key restarts that brain.",
        None,
        K::Button(Action::SaveKey),
        Nothing,
        E::None,
    ),
    b(
        0x1208,
        Pane::Models,
        "ChatGPT plan",
        "Use my ChatGPT plan",
        "Plans with your ChatGPT plan through the Codex CLI you signed in with. No API key; Freefall only runs the CLI and never reads your Codex sign-in.",
        None,
        K::Button(Action::ChatGptSignIn),
        Nothing,
        E::None,
    ),
    // Safety
    b(
        0x1301,
        Pane::Safety,
        "Safety",
        "Ask before sending, deleting, paying or entering a password",
        "Off: Freefall asks only before quitting an app or closing a window or tab.",
        Some("confirmRisky"),
        K::Toggle,
        Reconnect,
        E::None,
    ),
    b(
        0x1302,
        Pane::Safety,
        "Safety",
        "Countdown",
        "How long a confirmation waits. If you don't choose Now, Freefall does not do it.",
        Some("countdown"),
        K::Fixed(COUNTDOWNS),
        Nothing,
        E::None,
    ),
    b(
        0x1303,
        Pane::Safety,
        "Safety",
        "Allow Drive mode",
        "Drive uses your real mouse and keyboard. Press Esc twice to stop.",
        Some("driveConsent"),
        K::Toggle,
        Nothing,
        E::None,
    ),
    b(
        0x1304,
        Pane::Safety,
        "Safety",
        "Stop",
        "Esc twice, always on",
        None,
        K::Info,
        Nothing,
        E::None,
    ),
    b(
        0x1305,
        Pane::Safety,
        "Safety",
        "Pointer tolerance",
        "How much pointer motion counts as you taking over.",
        Some("pointerTolerance"),
        K::Fixed(TOLERANCES),
        Reconnect,
        E::None,
    ),
    // Shortcuts
    b(
        0x1401,
        Pane::Shortcuts,
        "Keys",
        "Push to talk (hold)",
        "",
        Some("companion.talk"),
        K::Shortcut,
        Nothing,
        E::Shortcuts,
    ),
    b(
        0x1402,
        Pane::Shortcuts,
        "Keys",
        "Open the command box",
        "",
        Some("companion.open"),
        K::Shortcut,
        Nothing,
        E::Shortcuts,
    ),
    b(
        0x1403,
        Pane::Shortcuts,
        "Keys",
        "Stop everything",
        "Esc Esc",
        None,
        K::Info,
        Nothing,
        E::None,
    ),
    b(
        0x1404,
        Pane::Shortcuts,
        "Keys",
        "Also stop with",
        "Empty: only Esc twice.",
        Some("companion.stop"),
        K::Shortcut,
        Nothing,
        E::Shortcuts,
    ),
    b(
        0x1405,
        Pane::Shortcuts,
        "Keys",
        "Confirm / cancel",
        "Enter / Esc",
        None,
        K::Info,
        Nothing,
        E::None,
    ),
    b(
        0x1406,
        Pane::Shortcuts,
        "Keys",
        "Restore the default shortcuts",
        "Esc twice always stops everything and cannot be changed. Shortcuts Windows already uses are refused.",
        None,
        K::Button(Action::RestoreShortcuts),
        Nothing,
        E::None,
    ),
    // Privacy
    b(
        0x1501,
        Pane::Privacy,
        "What leaves your PC",
        "Share",
        "Private mode sends only the windows of one app you pick.",
        Some("captureMode"),
        K::Fixed(SCOPES),
        Reconnect,
        E::None,
    ),
    b(
        0x1502,
        Pane::Privacy,
        "What leaves your PC",
        "App to share",
        "",
        Some("privateApp"),
        K::Button(Action::PickApp),
        Reconnect,
        E::None,
    ),
    b(
        0x1503,
        Pane::Privacy,
        "What leaves your PC",
        "Display",
        "The screen shared in whole-screen mode.",
        Some("display"),
        K::List(OptionList::Displays),
        Reconnect,
        E::None,
    ),
    b(
        0x1504,
        Pane::Privacy,
        "What the model sees",
        "Let the model see Freefall",
        "Off: the companion, pills and command box are hidden from screen capture.",
        Some("seeFreefall"),
        K::Toggle,
        Reconnect,
        E::OwnWindows,
    ),
    b(
        0x1505,
        Pane::Privacy,
        "Memory",
        "Remember my recent tasks and preferences",
        "Kept only on this PC in .freefall\\memory.json (readable by you alone). A short summary goes to the model you picked with each request.",
        Some("companion.memoryEnabled"),
        K::Toggle,
        Nothing,
        E::Memory,
    ),
    b(
        0x1506,
        Pane::Privacy,
        "Memory",
        "Clear memory",
        "",
        None,
        K::Button(Action::ClearMemory),
        Nothing,
        E::Memory,
    ),
    b(
        0x1507,
        Pane::Privacy,
        "Notes for one app",
        "Add a note",
        "Instructions the model follows in one app only. They are sent only while that app is the one Freefall works in, and never turn confirmations off.",
        None,
        K::Button(Action::AddNote),
        Nothing,
        E::None,
    ),
    b(
        0x1508,
        Pane::Privacy,
        "Notes for one app",
        "Remove the selected note",
        "",
        None,
        K::Button(Action::RemoveNote),
        Nothing,
        E::None,
    ),
    b(
        0x1509,
        Pane::Privacy,
        "Permissions",
        "Microphone, capture border, admin apps",
        "",
        None,
        K::Button(Action::Permissions),
        Nothing,
        E::None,
    ),
    // About
    b(
        0x1601,
        Pane::About,
        "Freefall",
        "Version",
        "",
        None,
        K::Info,
        Nothing,
        E::None,
    ),
    b(
        0x1602,
        Pane::About,
        "Freefall",
        "Copy a report",
        "Logs, settings and status with every key and token removed, for a bug report.",
        None,
        K::Button(Action::CopyReport),
        Nothing,
        E::None,
    ),
    b(
        0x1603,
        Pane::About,
        "Freefall",
        "Check for updates",
        "",
        None,
        K::Button(Action::CheckUpdates),
        Nothing,
        E::None,
    ),
];

/// The controls of one pane, in order.
pub fn pane_bindings(p: Pane) -> impl Iterator<Item = &'static Binding> {
    BINDINGS.iter().filter(move |b| b.pane == p)
}

pub fn binding(id: u16) -> Option<&'static Binding> {
    BINDINGS.iter().find(|b| b.id == id)
}

pub fn binding_for_key(key: &str) -> Option<&'static Binding> {
    BINDINGS.iter().find(|b| b.key == Some(key))
}

/// A fixed choice's value.
pub fn choice_value(json: &str) -> Value {
    serde_json::from_str(json).unwrap_or(Value::Null)
}

/// The JSON value of a run-time option (displays are numbers).
pub fn option_value(list: OptionList, value: &str) -> Value {
    match list {
        OptionList::Displays => value.parse::<u32>().map(Value::from).unwrap_or(Value::Null),
        OptionList::Microphones if value.is_empty() => Value::Null,
        _ => Value::String(value.to_string()),
    }
}

/// Two choice values are the same option (0.5 == 0.5, 1 == 1.0).
pub fn same_value(a: &Value, b: &Value) -> bool {
    match (a.as_f64(), b.as_f64()) {
        (Some(x), Some(y)) => (x - y).abs() < 1e-9,
        _ => a == b,
    }
}

/// The index of `current` among fixed choices (the nearest number for a
/// slider-like value, so 0.4 shows as Normal).
pub fn fixed_index(choices: &[(&str, &str)], current: &Value) -> Option<usize> {
    if let Some(i) = choices.iter().position(|(j, _)| same_value(&choice_value(j), current)) {
        return Some(i);
    }
    let x = current.as_f64()?;
    choices
        .iter()
        .enumerate()
        .filter_map(|(i, (j, _))| choice_value(j).as_f64().map(|v| (i, (v - x).abs())))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The value at `key` (dotted) in `s` as settings.json has it; Null when
/// absent. The companion style falls back to its defaults.
pub fn read(s: &AppSettings, key: &str) -> Value {
    let v = serde_json::to_value(s).unwrap_or(Value::Null);
    let mut cur = &v;
    for part in key.split('.') {
        match cur.get(part) {
            Some(n) => cur = n,
            None => return style_default(key).unwrap_or(Value::Null),
        }
    }
    cur.clone()
}

fn style_default(key: &str) -> Option<Value> {
    Some(Value::from(match key.strip_prefix(STYLE_KEY)?.strip_prefix('.')? {
        "text" => DEFAULT_TEXT,
        "background" => DEFAULT_BACKGROUND,
        "size" => "normal",
        _ => return None,
    }))
}

/// `s` with `value` at `key` (dotted). Fails when the value does not fit
/// the field (a string for a bool, ...).
pub fn write(s: &AppSettings, key: &str, value: Value) -> Result<AppSettings, String> {
    let mut v = serde_json::to_value(s).map_err(|e| e.to_string())?;
    let parts: Vec<&str> = key.split('.').collect();
    let mut cur = &mut v;
    for part in &parts[..parts.len() - 1] {
        let obj = cur.as_object_mut().ok_or_else(|| format!("{key}: not an object"))?;
        let next = obj.entry(part.to_string()).or_insert_with(|| Value::Object(Map::new()));
        if !next.is_object() {
            *next = Value::Object(Map::new());
        }
        cur = next;
    }
    cur.as_object_mut()
        .ok_or_else(|| format!("{key}: not an object"))?
        .insert(parts[parts.len() - 1].to_string(), value);
    serde_json::from_value(v).map_err(|e| format!("{key}: {e}"))
}

/// What one control change does.
#[derive(Clone, Debug)]
pub struct Applied {
    /// The settings to save.
    pub settings: AppSettings,
    /// What the change needs (Nothing when the value did not change).
    pub change: SettingsChange,
    pub effect: Effect,
    /// Sent to the host at once (client.state drive_consent:false).
    pub commands: Vec<HostCommand>,
    /// Background mode needs an app: open the picker.
    pub pick_app: bool,
}

/// Why a change was not made.
#[derive(Clone, Debug, PartialEq)]
pub enum Refused {
    /// Drive needs the one-time consent first: ask, then call
    /// [`drive_consent::allow_drive`] (or [`drive_consent::select_drive`]).
    NeedsDriveConsent { select_mode: bool },
    /// Said to the user; nothing changed.
    Problem(String),
}

/// Applies `value` to the control `b` on `old`, with the Mac's rules:
/// - choosing a provider or typing a model keeps it at the next launch
///   (`providerPickedForMe` off);
/// - the countdown stays within 1 to 10 s;
/// - Drive (the toggle or the mode) needs the consent dialog first;
///   turning it off withdraws it at once (`client.state`) and a Drive mode
///   falls back to Background;
/// - Background on Windows always shares one app (Private mode);
/// - companion colours must stay readable together;
/// - a shortcut must be a usable, unused combination.
pub fn apply(old: &AppSettings, b: &Binding, value: Value) -> Result<Applied, Refused> {
    let key = b
        .key
        .ok_or_else(|| Refused::Problem(format!("{} holds no value", b.label)))?;
    let mut commands = Vec::new();
    let mut pick_app = false;
    let mut new = match key {
        "driveConsent" => {
            let on = value.as_bool().unwrap_or(false);
            if on && !old.drive_consent {
                return Err(Refused::NeedsDriveConsent { select_mode: false });
            }
            let (s, cmds, _) = drive_consent::set_drive_allowed(old, on, &mut || false);
            commands = cmds;
            s
        }
        "mode" => {
            let mode: Mode = serde_json::from_value(value).map_err(|e| Refused::Problem(e.to_string()))?;
            if mode == Mode::Drive && !old.drive_consent {
                return Err(Refused::NeedsDriveConsent { select_mode: true });
            }
            let mut s = old.clone();
            s.mode = mode;
            if mode == Mode::Background {
                s.capture_mode = "app".into();
                pick_app = s.private_app.trim().is_empty();
            }
            s
        }
        "countdown" => {
            let n = value.as_u64().unwrap_or(3).clamp(1, 10);
            write(old, key, Value::from(n)).map_err(Refused::Problem)?
        }
        "companion.talk" | "companion.open" | "companion.stop" => {
            let chord: Option<Chord> =
                serde_json::from_value(value.clone()).map_err(|e| Refused::Problem(e.to_string()))?;
            if let Some(c) = chord
                && let Some(problem) = shortcut_problem(&c, key, old)
            {
                return Err(Refused::Problem(problem));
            }
            if chord.is_none() && key == "companion.talk" {
                return Err(Refused::Problem("Push to talk needs a shortcut.".into()));
            }
            write(old, key, value).map_err(Refused::Problem)?
        }
        _ => write(old, key, value).map_err(Refused::Problem)?,
    };
    if matches!(key, "provider" | "model") && read(old, key) != read(&new, key) {
        new.provider_picked_for_me = false;
    }
    if key.starts_with(STYLE_KEY) {
        let (text, bg) = (style_color(&new, "text"), style_color(&new, "background"));
        let ratio = contrast(rgb(&text), rgb(&bg));
        if ratio < MIN_CONTRAST {
            return Err(Refused::Problem(format!(
                "{text} on {bg} is hard to read (contrast {ratio:.1}:1, at least {MIN_CONTRAST}:1 needed). Pick another colour."
            )));
        }
    }
    let mut change =
        if read(old, key) == read(&new, key) && old.mode == new.mode && old.capture_mode == new.capture_mode {
            SettingsChange::Nothing
        } else {
            b.change
        };
    // The app to share only matters in Private mode.
    if key == "privateApp" && new.capture_mode != "app" {
        change = SettingsChange::Nothing;
    }
    if key == "display" && new.capture_mode == "app" {
        change = SettingsChange::Nothing;
    }
    // Revoking Drive while in Drive switched the mode: a new session.
    if key == "driveConsent" && old.mode != new.mode {
        change = SettingsChange::Reconnect;
    }
    Ok(Applied {
        settings: new,
        change,
        effect: b.effect,
        commands,
        pick_app,
    })
}

/// A companion colour name from settings (a known name, else the default).
pub fn style_color(s: &AppSettings, which: &str) -> String {
    let v = read(s, &format!("{STYLE_KEY}.{which}"));
    let name = v.as_str().unwrap_or("");
    if COLORS.iter().any(|(n, _)| *n == name) {
        name.to_string()
    } else if which == "text" {
        DEFAULT_TEXT.into()
    } else {
        DEFAULT_BACKGROUND.into()
    }
}

/// The sRGB value of a colour name (gray for an unknown one).
pub fn rgb(name: &str) -> u32 {
    COLORS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, c)| *c)
        .unwrap_or(0x8E8E93)
}

/// The WCAG contrast ratio of two sRGB colours (1 to 21).
pub fn contrast(a: u32, b: u32) -> f64 {
    fn lum(c: u32) -> f64 {
        let ch = |v: u32| {
            let s = v as f64 / 255.0;
            if s <= 0.03928 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch((c >> 16) & 0xFF) + 0.7152 * ch((c >> 8) & 0xFF) + 0.0722 * ch(c & 0xFF)
    }
    let (x, y) = (lum(a), lum(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

// --- Shortcuts ---------------------------------------------------------

const VK_SPACE: u32 = 0x20;
const VK_F1: u32 = 0x70;
const VK_F13: u32 = 0x7C;

fn key_name(vk: u32) -> Option<String> {
    Some(match vk {
        VK_SPACE => "Space".into(),
        0x09 => "Tab".into(),
        0x0D => "Enter".into(),
        0x08 => "Backspace".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0x24 => "Home".into(),
        0x23 => "End".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x25 => "Left".into(),
        0x26 => "Up".into(),
        0x27 => "Right".into(),
        0x28 => "Down".into(),
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk)?.to_string(),
        VK_F1..=0x87 => format!("F{}", vk - VK_F1 + 1),
        0xC0 => "`".into(),
        0xBA => ";".into(),
        0xBC => ",".into(),
        0xBE => ".".into(),
        0xBF => "/".into(),
        _ => return None,
    })
}

/// "Ctrl+Shift+Space" (Windows order: Ctrl, Alt, Shift, Win).
pub fn chord_text(c: &Chord) -> String {
    let mut parts: Vec<String> = Vec::new();
    for (on, name) in [(c.ctrl, "Ctrl"), (c.alt, "Alt"), (c.shift, "Shift"), (c.win, "Win")] {
        if on {
            parts.push(name.into());
        }
    }
    parts.push(key_name(c.vk).unwrap_or_else(|| format!("Key {:#04x}", c.vk)));
    parts.join("+")
}

/// Parses what [`chord_text`] writes (any case, spaces allowed). None for
/// an unknown key or no key.
pub fn parse_chord(text: &str) -> Option<Chord> {
    let mut c = Chord {
        ctrl: false,
        alt: false,
        shift: false,
        win: false,
        vk: 0,
    };
    for raw in text.split('+') {
        let part = raw.trim();
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => c.ctrl = true,
            "alt" => c.alt = true,
            "shift" => c.shift = true,
            "win" | "windows" => c.win = true,
            "" => return None,
            _ => {
                if c.vk != 0 {
                    return None;
                }
                c.vk = (0x08..=0xDF).find(|vk| key_name(*vk).is_some_and(|n| n.eq_ignore_ascii_case(part)))?;
            }
        }
    }
    (c.vk != 0).then_some(c)
}

/// Combinations Windows keeps for itself.
pub const RESERVED: &[(&str, &str)] = &[
    ("Alt+Tab", "switches apps"),
    ("Alt+F4", "closes the window"),
    ("Alt+Space", "opens the window menu"),
    ("Ctrl+Alt+Delete", "is the secure attention keys"),
    ("Win+L", "locks the PC"),
    ("Win+D", "shows the desktop"),
    ("Win+Space", "switches the input language"),
    ("Win+Tab", "opens Task View"),
    ("Win+Shift+S", "takes a screenshot"),
    ("Ctrl+Shift+Delete", "is used by browsers"),
    ("Ctrl+Alt+Tab", "switches apps"),
];

/// Why `c` cannot be used for the shortcut at `key`, or None.
pub fn shortcut_problem(c: &Chord, key: &str, s: &AppSettings) -> Option<String> {
    let text = chord_text(c);
    if key_name(c.vk).is_none() {
        return Some(format!(
            "{text} cannot be used: pick a letter, number, Space or function key."
        ));
    }
    let function_key = (VK_F13..=0x87).contains(&c.vk);
    if !(c.ctrl || c.alt || c.win) && !function_key {
        return Some(format!("{text} needs Ctrl, Alt or Win, so typing never sets it off."));
    }
    if let Some((_, what)) = RESERVED.iter().find(|(r, _)| parse_chord(r) == Some(*c)) {
        return Some(format!("{text} is already used by Windows: it {what}."));
    }
    let others = [
        ("companion.talk", s.companion.talk, "push to talk"),
        ("companion.open", s.companion.open, "opening the command box"),
        ("companion.stop", s.companion.stop, "stopping"),
    ];
    others
        .iter()
        .find(|(k, other, _)| *k != key && *other == Some(*c))
        .map(|(_, _, what)| format!("{text} is already the shortcut for {what}."))
}

/// The defaults (Ctrl+Space to talk, Ctrl+Shift+Space to open, no extra
/// stop key); Ctrl+Alt+Space to talk where an input method uses Ctrl+Space.
pub fn default_shortcuts(has_ime: bool) -> (Chord, Chord) {
    let talk = Chord {
        ctrl: true,
        alt: has_ime,
        shift: false,
        win: false,
        vk: VK_SPACE,
    };
    let open = Chord {
        ctrl: true,
        alt: false,
        shift: true,
        win: false,
        vk: VK_SPACE,
    };
    (talk, open)
}

// --- Layout ------------------------------------------------------------

/// What a placed piece of a pane is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece {
    /// A section heading (bold).
    Section(&'static str),
    /// The label left of a control (binding id).
    Label(u16),
    /// The control itself; its window id is the binding id.
    Control(u16),
    /// A second control of the same row; its window id is `extra_id(id, n)`.
    Extra(u16, u16),
    /// The help line under a control (binding id).
    Help(u16),
}

/// A piece with its rectangle in DIPs, relative to the pane's origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    pub piece: Piece,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// The window id of a row's `n`th extra control.
pub const fn extra_id(id: u16, n: u16) -> u16 {
    id + n * 0x1000
}

/// The binding an extra control's id belongs to.
pub fn extra_owner(id: u16) -> Option<(u16, u16)> {
    (1..=3u16).find_map(|n| {
        let base = id.checked_sub(n * 0x1000)?;
        binding(base).map(|_| (base, n))
    })
}

pub const LABEL_W: i32 = 170;
const GAP: i32 = 6;
const ROW_H: i32 = 24;
const LINE_H: i32 = 15;
/// Average Segoe UI 9 pt character width in DIPs, for wrapping help text.
const CHAR_W: f64 = 5.6;

fn help_height(text: &str, width: i32) -> i32 {
    if text.is_empty() {
        return 0;
    }
    let per_line = ((width as f64) / CHAR_W).floor().max(10.0) as usize;
    let mut lines = 0;
    for para in text.split('\n') {
        lines += para.chars().count().div_ceil(per_line).max(1);
    }
    lines as i32 * LINE_H
}

/// Places every control of `pane` in a column `width` DIPs wide; returns
/// the pieces and the height they need.
pub fn layout(pane: Pane, width: i32) -> (Vec<Placed>, i32) {
    let mut out = Vec::new();
    let mut y = 0;
    let mut section = "";
    let field_x = LABEL_W + GAP;
    let field_w = width - field_x;
    let put = |out: &mut Vec<Placed>, piece, x, y, w, h| out.push(Placed { piece, x, y, w, h });
    for b in pane_bindings(pane) {
        if b.section != section {
            if !section.is_empty() {
                y += 10;
            }
            section = b.section;
            put(&mut out, Piece::Section(section), 0, y, width, 20);
            y += 24;
        }
        let mut help_x = 0;
        match b.kind {
            Kind::Toggle => {
                put(&mut out, Piece::Control(b.id), 0, y, width, 22);
                help_x = 18;
                y += 22;
            }
            Kind::Fixed(_) | Kind::List(_) | Kind::Text | Kind::Shortcut | Kind::Info => {
                put(&mut out, Piece::Label(b.id), 0, y + 3, LABEL_W, 18);
                let w = if b.kind == Kind::Info {
                    field_w
                } else {
                    field_w.min(300)
                };
                put(&mut out, Piece::Control(b.id), field_x, y, w, ROW_H);
                y += ROW_H;
            }
            Kind::Button(Action::LoginItem) => {
                put(&mut out, Piece::Control(b.id), 0, y, width, 22);
                y += 22;
            }
            Kind::Button(Action::PickApp) | Kind::Button(Action::Retry) => {
                // label | current value | button
                put(&mut out, Piece::Label(b.id), 0, y + 3, LABEL_W, 18);
                put(&mut out, Piece::Extra(b.id, 1), field_x, y + 3, field_w - 110, 18);
                put(&mut out, Piece::Control(b.id), width - 100, y - 2, 100, 28);
                y += ROW_H;
            }
            Kind::Button(Action::SaveKey) => {
                put(&mut out, Piece::Extra(b.id, 1), field_x, y, field_w - 110, ROW_H);
                put(&mut out, Piece::Control(b.id), width - 100, y - 2, 100, 28);
                y += ROW_H + 4;
            }
            Kind::Button(Action::AddNote) => {
                put(&mut out, Piece::Extra(b.id, 1), 0, y, LABEL_W, ROW_H);
                put(&mut out, Piece::Extra(b.id, 2), field_x, y, field_w - 110, ROW_H);
                put(&mut out, Piece::Control(b.id), width - 100, y - 2, 100, 28);
                y += ROW_H + 4;
            }
            Kind::Button(Action::RemoveNote) => {
                put(&mut out, Piece::Extra(b.id, 1), 0, y, width, 64);
                y += 70;
                put(&mut out, Piece::Control(b.id), 0, y, 200, 28);
                y += 28;
            }
            Kind::Button(_) => {
                put(&mut out, Piece::Control(b.id), 0, y, 220, 28);
                y += 28;
            }
        }
        let help = if b.kind == Kind::Info { "" } else { b.help };
        let hh = help_height(help, width - help_x);
        if hh > 0 {
            put(&mut out, Piece::Help(b.id), help_x, y + 2, width - help_x, hh);
            y += hh + 2;
        }
        y += 8;
    }
    (out, y)
}

/// The tallest pane: the window's height.
pub fn tallest(width: i32) -> i32 {
    Pane::ALL.iter().map(|p| layout(*p, width).1).max().unwrap_or(0)
}

/// A status line for the connection (Models > Brain).
pub fn status_text(s: &crate::contracts::ConnStatus) -> String {
    use crate::contracts::ConnStatus::*;
    match s {
        Off => "Not connected".into(),
        Connecting => "Connecting".into(),
        Ready => "Connected".into(),
        Unreachable(why) if why.is_empty() => "Not reachable".into(),
        Unreachable(why) => format!("Not reachable: {why}"),
    }
}

/// The longest note for one app (the brain refuses longer).
pub const NOTE_MAX: usize = 200;

/// A note as it is sent: one line, trimmed, at most [`NOTE_MAX`] chars.
pub fn clean_note(text: &str) -> Result<String, String> {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.is_empty() {
        return Err("Write the note first.".into());
    }
    if one.chars().count() > NOTE_MAX {
        return Err(format!("A note is one line of at most {NOTE_MAX} characters."));
    }
    Ok(one)
}

/// Whether a reload of the pane leaves a control as it is: on a reload
/// that background work asked for, a text or shortcut field the user is
/// typing in (it saves when it loses the focus) and a drop-down whose list
/// is open. A reload after the user's own change resets every control
/// (a refused shortcut goes back to the saved one).
pub fn reload_keeps(kind: Kind, background: bool, focused: bool, dropped: bool) -> bool {
    background
        && match kind {
            Kind::Text | Kind::Shortcut => focused,
            Kind::Fixed(_) | Kind::List(_) => dropped,
            _ => false,
        }
}

/// The values behind a drop-down, kept by control id: a reload replaces
/// the list it filled before, so a pick maps to the list on screen.
pub fn remember_values<T>(kept: &mut Vec<(u16, Vec<T>)>, id: u16, values: Vec<T>) {
    match kept.iter_mut().find(|(k, _)| *k == id) {
        Some(slot) => slot.1 = values,
        None => kept.push((id, values)),
    }
}

/// The value at `index` of the drop-down `id`.
pub fn value_at<T: Clone>(kept: &[(u16, Vec<T>)], id: u16, index: usize) -> Option<T> {
    kept.iter().find(|(k, _)| *k == id)?.1.get(index).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(b: &Binding) -> Option<Value> {
        Some(match b.kind {
            Kind::Toggle => Value::Bool(!read(&AppSettings::default(), b.key?).as_bool().unwrap_or(false)),
            Kind::Fixed(choices) => choice_value(choices.last()?.0),
            Kind::List(list) => option_value(list, if list == OptionList::Displays { "2" } else { "sample" }),
            Kind::Text => Value::from("ws://127.0.0.1:9999/v1/session"),
            Kind::Shortcut => serde_json::to_value(parse_chord("Ctrl+Alt+K").unwrap()).unwrap(),
            Kind::Button(Action::PickApp) => Value::from("notepad.exe"),
            _ => return None,
        })
    }

    #[test]
    fn ids_are_unique_and_every_pane_has_controls() {
        for (i, a) in BINDINGS.iter().enumerate() {
            assert!(a.id >= 0x1000);
            assert!(BINDINGS[i + 1..].iter().all(|b| b.id != a.id), "{:#x}", a.id);
        }
        for p in Pane::ALL {
            assert!(pane_bindings(p).count() > 0, "{p:?}");
            assert_eq!(Pane::ALL[p.index()], p);
        }
        assert_eq!(
            Pane::ALL.map(|p| p.title()),
            ["General", "Voice", "Models", "Safety", "Shortcuts", "Privacy", "About"]
        );
    }

    #[test]
    fn every_key_lands_on_a_real_field() {
        let d = AppSettings::default();
        for b in BINDINGS {
            let Some(key) = b.key else { continue };
            let Some(v) = sample(b) else { continue };
            let s = write(&d, key, v.clone()).unwrap_or_else(|e| panic!("{key}: {e}"));
            assert!(same_value(&read(&s, key), &v), "{key}");
            let top = key.split('.').next().unwrap();
            if top == STYLE_KEY {
                assert!(s.extra.contains_key(STYLE_KEY));
            } else {
                // A misspelt key would land in `extra` instead of its field.
                assert!(s.extra.is_empty(), "{key} is not an AppSettings field");
                assert_ne!(s, d, "{key} changed nothing");
            }
        }
        for b in BINDINGS {
            if let Kind::Fixed(choices) = b.kind {
                for (json, _) in choices {
                    assert!(!choice_value(json).is_null(), "{json}");
                    write(&d, b.key.unwrap(), choice_value(json)).unwrap();
                }
            }
        }
    }

    #[test]
    fn each_control_needs_the_right_change() {
        let want = |key: &str| binding_for_key(key).unwrap().change;
        for key in [
            "provider",
            "model",
            "brainURL",
            "voiceLocal",
            "voiceLanguage",
            "speechModel",
        ] {
            assert_eq!(want(key), Restart, "{key}");
        }
        for key in [
            "mode",
            "confirmRisky",
            "drawingsVisible",
            "captureMode",
            "privateApp",
            "display",
            "seeFreefall",
            "pointerTolerance",
        ] {
            assert_eq!(want(key), Reconnect, "{key}");
        }
        for key in [
            "countdown",
            "showBuddy",
            "followCursor",
            "speed",
            "drawingOn",
            "cursorSpeed",
            "voiceOn",
            "voiceRate",
            "companion.talk",
            "companion.memoryEnabled",
            "autoStartBrain",
            "updateDailyCheck",
            "overlayStyle.text",
        ] {
            assert_eq!(want(key), Nothing, "{key}");
        }
        assert_eq!(binding_for_key("companion.talk").unwrap().effect, Effect::Shortcuts);
        assert_eq!(binding_for_key("seeFreefall").unwrap().effect, Effect::OwnWindows);
        assert_eq!(
            binding_for_key("companion.memoryEnabled").unwrap().effect,
            Effect::Memory
        );
        assert_eq!(binding_for_key("voiceName").unwrap().effect, Effect::Speech);
    }

    #[test]
    fn applying_follows_the_mac_rules() {
        let d = AppSettings::default();
        // Unchanged value: nothing to do.
        let a = apply(&d, binding_for_key("confirmRisky").unwrap(), Value::Bool(true)).unwrap();
        assert_eq!(a.change, Nothing);
        let a = apply(&d, binding_for_key("confirmRisky").unwrap(), Value::Bool(false)).unwrap();
        assert_eq!((a.change, a.settings.confirm_risky), (Reconnect, false));
        // A chosen provider is kept.
        let mut picked = d.clone();
        picked.provider_picked_for_me = true;
        let a = apply(&picked, binding_for_key("provider").unwrap(), Value::from("anthropic")).unwrap();
        assert!(!a.settings.provider_picked_for_me);
        assert_eq!(a.change, Restart);
        // Countdown clamps.
        let a = apply(&d, binding_for_key("countdown").unwrap(), Value::from(30)).unwrap();
        assert_eq!(a.settings.countdown, 10);
        // Speed slider values.
        let a = apply(&d, binding_for_key("speed").unwrap(), choice_value("1")).unwrap();
        assert_eq!(a.settings.speed, 1.0);
        assert_eq!(fixed_index(SPEEDS, &Value::from(0.4)), Some(1));
        // Private app: only a reconnect in Private mode.
        let a = apply(&d, binding_for_key("privateApp").unwrap(), Value::from("notepad.exe")).unwrap();
        assert_eq!(a.change, Nothing);
        let mut private = d.clone();
        private.capture_mode = "app".into();
        let a = apply(
            &private,
            binding_for_key("privateApp").unwrap(),
            Value::from("notepad.exe"),
        )
        .unwrap();
        assert_eq!(a.change, Reconnect);
    }

    #[test]
    fn drive_needs_consent_and_background_needs_an_app() {
        let d = AppSettings::default();
        assert!(matches!(
            apply(&d, binding_for_key("driveConsent").unwrap(), Value::Bool(true)),
            Err(Refused::NeedsDriveConsent { select_mode: false })
        ));
        assert!(matches!(
            apply(&d, binding_for_key("mode").unwrap(), Value::from("drive")),
            Err(Refused::NeedsDriveConsent { select_mode: true })
        ));
        let mut driving = d.clone();
        driving.drive_consent = true;
        driving.mode = Mode::Drive;
        let a = apply(&driving, binding_for_key("driveConsent").unwrap(), Value::Bool(false)).unwrap();
        assert!(!a.settings.drive_consent);
        assert_eq!(a.settings.mode, Mode::Background);
        assert_eq!(a.change, Reconnect);
        assert!(matches!(a.commands.as_slice(), [HostCommand::SetDriveConsent(false)]));
        let a = apply(&d, binding_for_key("mode").unwrap(), Value::from("background")).unwrap();
        assert_eq!(a.settings.capture_mode, "app");
        assert!(a.pick_app);
        assert_eq!(a.change, Reconnect);
        let mut consented = d.clone();
        consented.drive_consent = true;
        let a = apply(&consented, binding_for_key("mode").unwrap(), Value::from("drive")).unwrap();
        assert_eq!(a.settings.mode, Mode::Drive);
    }

    #[test]
    fn companion_colours_stay_readable() {
        let d = AppSettings::default();
        assert!(contrast(rgb(DEFAULT_TEXT), rgb(DEFAULT_BACKGROUND)) >= MIN_CONTRAST);
        assert!((contrast(0xFFFFFF, 0x000000) - 21.0).abs() < 1e-6);
        assert!((contrast(0x777777, 0x777777) - 1.0).abs() < 1e-9);
        let a = apply(
            &d,
            binding_for_key("overlayStyle.background").unwrap(),
            Value::from("black"),
        )
        .unwrap();
        assert_eq!(style_color(&a.settings, "background"), "black");
        assert_eq!(a.settings.extra[STYLE_KEY]["background"], "black");
        let s = a.settings;
        assert!(matches!(
            apply(&s, binding_for_key("overlayStyle.text").unwrap(), Value::from("black")),
            Err(Refused::Problem(p)) if p.contains("hard to read")
        ));
        let a = apply(&s, binding_for_key("overlayStyle.text").unwrap(), Value::from("yellow")).unwrap();
        assert_eq!(style_color(&a.settings, "text"), "yellow");
        // The style survives a save and a load.
        let back: AppSettings = serde_json::from_str(&serde_json::to_string(&a.settings).unwrap()).unwrap();
        assert_eq!(style_color(&back, "text"), "yellow");
        assert_eq!(read(&d, "overlayStyle.size"), Value::from("normal"));
        for (name, _) in COLORS {
            assert!(TEXT_COLORS.iter().any(|(j, _)| choice_value(j) == *name));
            assert!(BACKGROUND_COLORS.iter().any(|(j, _)| choice_value(j) == *name));
        }
    }

    #[test]
    fn shortcuts_parse_print_and_refuse() {
        for text in [
            "Ctrl+Space",
            "Ctrl+Shift+Space",
            "Ctrl+Alt+K",
            "Win+F5",
            "F13",
            "Alt+Shift+9",
        ] {
            let c = parse_chord(text).unwrap();
            assert_eq!(chord_text(&c), text);
        }
        assert_eq!(parse_chord("ctrl + shift + space"), parse_chord("Ctrl+Shift+Space"));
        assert!(parse_chord("Ctrl+").is_none());
        assert!(parse_chord("Ctrl+K+J").is_none());
        assert!(parse_chord("Ctrl+Nope").is_none());
        let d = AppSettings::default();
        let (talk, open) = default_shortcuts(false);
        assert_eq!(Some(talk), d.companion.talk);
        assert_eq!(Some(open), d.companion.open);
        assert!(default_shortcuts(true).0.alt);
        let p = |t: &str, key: &str| shortcut_problem(&parse_chord(t).unwrap(), key, &d);
        assert!(p("K", "companion.stop").unwrap().contains("needs Ctrl"));
        assert!(p("F13", "companion.stop").is_none());
        assert!(p("Win+L", "companion.stop").unwrap().contains("locks"));
        assert!(p("Alt+Tab", "companion.open").unwrap().contains("Windows"));
        assert!(p("Ctrl+Space", "companion.open").unwrap().contains("push to talk"));
        assert!(p("Ctrl+Space", "companion.talk").is_none());
        let talk = binding_for_key("companion.talk").unwrap();
        assert!(matches!(apply(&d, talk, Value::Null), Err(Refused::Problem(_))));
        let stop = binding_for_key("companion.stop").unwrap();
        let a = apply(&d, stop, serde_json::to_value(parse_chord("Ctrl+Alt+Q")).unwrap()).unwrap();
        assert_eq!(a.settings.companion.stop, parse_chord("Ctrl+Alt+Q"));
        assert_eq!(a.effect, Effect::Shortcuts);
    }
    #[test]
    fn every_control_is_placed_once_without_overlap() {
        let width = 520;
        for p in Pane::ALL {
            let (pieces, h) = layout(p, width);
            for b in pane_bindings(p) {
                let n = pieces.iter().filter(|x| x.piece == Piece::Control(b.id)).count();
                assert_eq!(n, 1, "{:#x}", b.id);
            }
            for (i, a) in pieces.iter().enumerate() {
                assert!(a.x >= 0 && a.x + a.w <= width, "{a:?}");
                assert!(a.y + a.h <= h, "{a:?}");
                for b in &pieces[i + 1..] {
                    let apart = a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
                    assert!(apart, "{a:?} overlaps {b:?}");
                }
            }
        }
        assert!(tallest(width) < 900, "{}", tallest(width));
        for b in BINDINGS {
            for n in 1..=2 {
                assert_eq!(extra_owner(extra_id(b.id, n)), Some((b.id, n)));
                assert!(binding(extra_id(b.id, n)).is_none());
            }
        }
        assert_eq!(extra_owner(0x1001), None);
    }

    #[test]
    fn notes_and_status_lines() {
        assert_eq!(clean_note("  sign as\n Sam  ").unwrap(), "sign as Sam");
        assert!(clean_note("   ").is_err());
        assert!(clean_note(&"x".repeat(201)).is_err());
        assert!(clean_note(&"x".repeat(200)).is_ok());
        use crate::contracts::ConnStatus;
        assert_eq!(status_text(&ConnStatus::Ready), "Connected");
        assert_eq!(
            status_text(&ConnStatus::Unreachable("no brain".into())),
            "Not reachable: no brain"
        );
    }

    #[test]
    fn a_reloaded_list_replaces_the_values_behind_it() {
        // The Voice list after the engine changed from system to openai.
        let mut kept: Vec<(u16, Vec<&str>)> = Vec::new();
        remember_values(&mut kept, 0x1108, vec!["", "David", "Zira"]);
        remember_values(&mut kept, 0x1107, vec!["system", "openai"]);
        remember_values(&mut kept, 0x1108, vec!["", "alloy", "echo", "fable"]);
        assert_eq!(value_at(&kept, 0x1108, 1), Some("alloy"));
        assert_eq!(value_at(&kept, 0x1108, 3), Some("fable"));
        assert_eq!(value_at(&kept, 0x1107, 1), Some("openai"));
        assert_eq!(kept.len(), 2);
        assert_eq!(value_at(&kept, 0x1109, 0), None);
    }

    #[test]
    fn a_background_reload_keeps_what_the_user_is_editing() {
        let list = Kind::List(OptionList::Voices);
        assert!(reload_keeps(Kind::Text, true, true, false), "typing in Model");
        assert!(reload_keeps(Kind::Shortcut, true, true, false));
        assert!(!reload_keeps(Kind::Text, true, false, false));
        assert!(
            !reload_keeps(Kind::Shortcut, false, true, false),
            "a refused shortcut resets"
        );
        assert!(reload_keeps(list, true, true, true), "an open list");
        assert!(!reload_keeps(list, true, true, false));
        assert!(!reload_keeps(list, false, false, true));
        assert!(!reload_keeps(Kind::Toggle, true, true, true));
    }
}
