//! The command box (F06): the flyout over the tray icon where the user
//! asks, picks a mode, watches the steps and reads the answer. A port of
//! `app/Sources/FreefallApp/PopoverView.swift` to native Win32 controls.
//!
//! Contents, top to bottom: the status header (with Settings), the brain
//! problem with Retry, the "sending" line, the model offer card, the mic
//! button and the ask field, the talk hint, a shortcut note, the Live
//! toggle, the mode picker (Dry-run, Guide, Background, Drive) with its
//! note, the answer card (Copy, Insert or Copy a report, Dismiss), the Now
//! card (title, elapsed time, Stop, steps with a countdown), Recent (3)
//! with See all, and the footer (History, Settings, Quit).
//!
//! It opens anchored to the tray icon inside the work area (or on the
//! cursor's monitor), closes on deactivation or Esc, and Enter sends.
//! Insert brings back the window that was in front before the box opened,
//! then asks the host to type the answer there.
//!
//! The view (texts and what shows), the layout and the placement are pure
//! and tested; the window is `#[cfg(windows)]`. User actions are queued
//! and announced to the owner window with [`WM_APP_BOX`]; the owner calls
//! `CommandBox::take_actions` (no callbacks run inside the box's window
//! procedure).

use super::app_model::{AppModel, StepStatus};
use super::modes;
use super::shortcuts;
use crate::contracts::Mode;

/// WM_APP + 3: the command box has queued actions for its owner.
pub const WM_APP_BOX: u32 = 0x8000 + 3;

/// The box's width and spacing, in DIPs (Mac: 360 wide, 14 padding).
pub const WIDTH: i32 = 360;
pub const PAD: i32 = 14;
pub const GAP: i32 = 8;
/// Kept free of the box in the work area's height (Mac `CommandBox.reserve`).
pub const RESERVE: i32 = 48;
/// Between the box and the taskbar or the icon.
pub const EDGE_GAP: i32 = 12;
/// A click on the tray icon this soon after the box closed by losing
/// focus (the click itself took the focus) closes it rather than reopening.
pub const REOPEN_GUARD_MS: u64 = 400;
/// How long Insert waits after giving the focus back (Mac: 0.35 s).
pub const INSERT_DELAY_MS: u32 = 350;
/// Lines of the answer shown before it scrolls (Mac lineLimit 6).
pub const ANSWER_LINES: i32 = 6;
pub const MAX_STEP_LINES: usize = 8;

/// The modes in picker order.
pub const MODES: [Mode; 4] = [Mode::DryRun, Mode::Guide, Mode::Background, Mode::Drive];

pub fn mode_title(m: Mode) -> &'static str {
    modes::title(m)
}

/// What the mode can do, in plain words.
pub fn mode_note(m: Mode) -> &'static str {
    modes::note(m)
}

/// Drive asks for the user's OK first (the Drive consent dialog).
pub const DRIVE_LOCKED_NOTE: &str = "Drive uses your real mouse and keyboard, so Freefall asks for your OK first.";

/// The header's words: what the request is doing (else the plain status),
/// with the mode in front while it never acts ("Dry-run · Thinking…"); a
/// failure is said as it is.
pub fn header(m: &AppModel) -> String {
    let fb = m.feedback.view();
    let failed = fb.as_ref().is_some_and(|f| f.stage == super::feedback::Stage::Failed);
    let line = fb.map(|f| feedback_line(&f)).unwrap_or_else(|| m.status_text());
    if failed { line } else { modes::tagged(m.mode, &line) }
}

/// The card under the header: the model offer (the model cannot do real
/// work) or the mode card (the mode is why nothing happened), with one or
/// two buttons.
#[derive(Clone, Debug, PartialEq)]
pub struct CardView {
    pub note: String,
    pub primary: String,
    pub secondary: Option<String>,
}

/// The card to show: the model offer first (a model that cannot work is
/// the bigger problem), else the mode card.
pub fn card_for(m: &AppModel) -> Option<CardView> {
    if let Some(o) = &m.offer {
        return Some(CardView {
            note: o.note.clone(),
            primary: o.title.clone(),
            secondary: o.provider.is_some().then(|| "Other models".to_string()),
        });
    }
    m.mode_card.as_ref().map(|c| CardView {
        note: c.note.clone(),
        primary: c.primary.0.clone(),
        secondary: c.secondary.as_ref().map(|s| s.0.clone()),
    })
}

/// Where the box goes: `[x, y]` of its top-left corner.
///
/// - `anchor`: the tray icon's rect `[left, top, right, bottom]`, when known.
/// - `size`: the box `[w, h]`.
/// - `work`: the work area `[left, top, right, bottom]` of the anchor's (or
///   else the cursor's) monitor.
/// - `cursor`: the pointer, used when there is no anchor and no work area.
///
/// With an anchor the box sits beside the taskbar edge the icon is on
/// (above a bottom taskbar, below a top one, beside a side one), centred
/// on the icon. Without one it opens centred near the top of the work area
/// (a shortcut or a second launch). Always fully inside the work area;
/// a box taller or wider than it keeps its top-left corner in.
pub fn popup_position(anchor: Option<[i32; 4]>, size: [i32; 2], work: [i32; 4], cursor: [i32; 2]) -> [i32; 2] {
    let [w, h] = size;
    let [wl, wt, wr, wb] = work;
    if wr <= wl || wb <= wt {
        return [cursor[0] - w / 2, cursor[1] - h / 2];
    }
    let (x, y) = match anchor {
        Some([al, at, ar, ab]) => {
            let cx = (al + ar) / 2 - w / 2;
            let cy = (at + ab) / 2 - h / 2;
            if at >= wb - 1 {
                // Taskbar at the bottom: above the icon.
                (cx, at.min(wb) - EDGE_GAP - h)
            } else if ab <= wt + 1 {
                (cx, ab.max(wt) + EDGE_GAP)
            } else if ar <= wl + 1 {
                (ar.max(wl) + EDGE_GAP, cy)
            } else if al >= wr - 1 {
                (al.min(wr) - EDGE_GAP - w, cy)
            } else if at - EDGE_GAP - h >= wt {
                // Inside the work area (the overflow flyout, an auto-hide
                // taskbar): above the icon if it fits, else below.
                (cx, at - EDGE_GAP - h)
            } else {
                (cx, ab + EDGE_GAP)
            }
        }
        None => ((wl + wr) / 2 - w / 2, wt + ((wb - wt) - h) / 5),
    };
    [clamp_in(x, w, wl, wr), clamp_in(y, h, wt, wb)]
}

fn clamp_in(v: i32, len: i32, lo: i32, hi: i32) -> i32 {
    v.min(hi - len).max(lo)
}

/// The tallest the box may be on a work area this tall.
pub fn max_height(work_height: i32, reserve: i32) -> i32 {
    (work_height - reserve).max(0)
}

/// Whether a click on the icon opens the box: not when the box just closed
/// because that very click took the focus.
pub fn opens_on_toggle(visible: bool, hidden_at_ms: Option<u64>, now_ms: u64) -> bool {
    if visible {
        return false;
    }
    hidden_at_ms.is_none_or(|t| now_ms.saturating_sub(t) > REOPEN_GUARD_MS)
}

/// "1:05".
pub fn elapsed(ms: u64) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

/// "12 m", "3 h", "2 d" since `ms` ago.
pub fn ago(ms: u64) -> String {
    let s = ms / 1000;
    if s < 3600 {
        format!("{} m", (s / 60).max(1))
    } else if s < 86_400 {
        format!("{} h", s / 3600)
    } else {
        format!("{} d", s / 86_400)
    }
}

/// "0.3 s", "12.0 s".
pub fn seconds(ms: f64) -> String {
    format!("{:.1} s", ms / 1000.0)
}

/// A step's mark: words and symbols, never colour alone (UI-27).
pub fn step_mark(s: StepStatus) -> &'static str {
    match s {
        StepStatus::Done => "✓",
        StepStatus::Active => "•",
        StepStatus::Waiting => "…",
        StepStatus::Failed => "✕",
    }
}

/// A text meter of five bars for a level 0..1 ("▮▮▯▯▯").
pub fn meter(level: f32) -> String {
    let lit = (level.clamp(0.0, 1.0) * 5.0).ceil() as usize;
    (0..5).map(|i| if i < lit { '▮' } else { '▯' }).collect()
}

/// The header's line for what the request is doing, with the meter while
/// it listens.
pub fn feedback_line(f: &super::feedback::FeedbackView) -> String {
    match f.level {
        Some(l) => format!("{}  {}", f.text, meter(l)),
        None => f.text.clone(),
    }
}

/// The answer card.
#[derive(Clone, Debug, PartialEq)]
pub struct AnswerView {
    /// "Answer" or "What happened".
    pub heading: String,
    pub text: String,
    /// Insert for an answer; Copy a report for a problem.
    pub can_insert: bool,
    pub note: Option<String>,
}

/// The Now card.
#[derive(Clone, Debug, PartialEq)]
pub struct NowView {
    pub title: String,
    pub elapsed: String,
    /// One line per step: mark, words, and the time or the countdown.
    pub steps: Vec<String>,
}

/// Everything the box shows, as text. Built from the model; the window
/// only copies it into controls.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandView {
    pub status: String,
    /// The brain problem and whether Retry shows (it failed, not connecting).
    pub problem: Option<(String, bool)>,
    pub sending: Option<String>,
    pub card: Option<CardView>,
    pub listening: bool,
    pub talk_hint: String,
    pub shortcut_note: Option<String>,
    pub live: bool,
    pub live_detail: String,
    pub mode_index: usize,
    pub drive_allowed: bool,
    pub mode_note: String,
    pub answer: Option<AnswerView>,
    pub now: Option<NowView>,
    pub recent: Vec<String>,
    pub recent_empty: Option<String>,
}

impl CommandView {
    pub fn build(m: &AppModel, recipients: &[String], now_ms: u64) -> Self {
        use crate::contracts::ConnStatus;
        let problem = match (&m.status, &m.problem) {
            // A model that cannot plan, on a session that is up: Retry
            // starts the brain again (after `codex login`, say).
            (ConnStatus::Ready, _) => m.model_problem.clone().map(|p| (p, true)),
            (_, None) => None,
            (s, Some(p)) => Some((p.clone(), matches!(s, ConnStatus::Unreachable(_)))),
        };
        let countdown = m.confirm_remaining_s(now_ms);
        let now = m.now.as_ref().map(|t| NowView {
            title: t.title.clone(),
            elapsed: elapsed(now_ms.saturating_sub(t.started_ms)),
            steps: t
                .steps
                .iter()
                .rev()
                .take(MAX_STEP_LINES)
                .rev()
                .map(|s| {
                    let tail = match (s.status, countdown) {
                        (StepStatus::Waiting, Some(c)) => format!("  in {c} s"),
                        _ if s.total_ms > 0.0 => format!("  {}", seconds(s.total_ms)),
                        _ => String::new(),
                    };
                    format!("{} {}{tail}", step_mark(s.status), s.text)
                })
                .collect(),
        });
        let recent: Vec<String> = m
            .recent
            .iter()
            .map(|r| {
                format!(
                    "{} {}  {}  {}",
                    if r.landed { "✓" } else { "✕" },
                    r.title,
                    seconds(r.duration_ms as f64),
                    ago(now_ms.saturating_sub(r.started_ms))
                )
            })
            .collect();
        let mode_index = MODES.iter().position(|x| *x == m.mode).unwrap_or(0);
        CommandView {
            // What the user's request is doing wins over the plain status.
            status: header(m),
            problem,
            sending: (m.status == ConnStatus::Ready).then(|| m.sending_text(recipients)),
            card: card_for(m),
            listening: m.listening,
            talk_hint: shortcuts::talk_hint(m.talk.as_ref()),
            shortcut_note: m.shortcut_note.clone(),
            live: m.live,
            live_detail: if m.live {
                m.live_line
                    .clone()
                    .or_else(|| m.live_detail.clone())
                    .unwrap_or_else(|| "Listening and watching".into())
            } else {
                "Talk while it watches and acts".into()
            },
            mode_index,
            drive_allowed: m.drive_allowed,
            mode_note: mode_note(m.mode).into(),
            answer: m.answer.as_ref().map(|a| AnswerView {
                heading: if m.answer_is_problem { "What happened" } else { "Answer" }.into(),
                text: a.clone(),
                can_insert: !m.answer_is_problem,
                note: m.answer_note.clone(),
            }),
            now,
            recent_empty: recent
                .is_empty()
                .then(|| "Nothing yet. Ask for something above.".to_string()),
            recent,
        }
    }
}

/// The places in the box, top to bottom.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Slot {
    Header,
    Problem,
    Sending,
    OfferNote,
    OfferButtons,
    Ask,
    TalkHint,
    ShortcutNote,
    Live,
    Mode,
    ModeNote,
    AnswerHead,
    AnswerText,
    AnswerButtons,
    NowHead,
    NowSteps,
    RecentHead,
    RecentList,
    Footer,
}

/// Heights in DIPs of the fixed rows.
pub const ROW: i32 = 24;
pub const ASK: i32 = 32;
pub const LINE: i32 = 17;

/// The rows that show for `v` with their `[x, y, w, h]` in DIPs, and the
/// total height. `measure(text, width)` is the height of wrapped text.
pub fn layout(v: &CommandView, measure: &dyn Fn(&str, i32) -> i32) -> (Vec<(Slot, [i32; 4])>, i32) {
    let inner = WIDTH - 2 * PAD;
    let mut col = super::ui_kit::Column::new(PAD, 12, inner, GAP);
    let mut out = Vec::new();
    let put = |out: &mut Vec<_>, col: &mut super::ui_kit::Column, s: Slot, h: i32| {
        out.push((s, col.row(h.max(1))));
    };
    put(&mut out, &mut col, Slot::Header, ROW);
    if let Some((p, _)) = &v.problem {
        put(&mut out, &mut col, Slot::Problem, measure(p, inner - 70).max(LINE));
    }
    if let Some(s) = &v.sending {
        put(
            &mut out,
            &mut col,
            Slot::Sending,
            measure(s, inner).clamp(LINE, 2 * LINE),
        );
    }
    if let Some(o) = &v.card {
        put(&mut out, &mut col, Slot::OfferNote, measure(&o.note, inner).max(LINE));
        put(&mut out, &mut col, Slot::OfferButtons, ROW + 2);
    }
    put(&mut out, &mut col, Slot::Ask, ASK);
    put(&mut out, &mut col, Slot::TalkHint, LINE);
    if let Some(n) = &v.shortcut_note {
        put(&mut out, &mut col, Slot::ShortcutNote, measure(n, inner).max(LINE));
    }
    put(&mut out, &mut col, Slot::Live, ROW);
    put(&mut out, &mut col, Slot::Mode, ROW + 2);
    put(
        &mut out,
        &mut col,
        Slot::ModeNote,
        measure(&v.mode_note, inner).max(LINE),
    );
    if let Some(a) = &v.answer {
        put(&mut out, &mut col, Slot::AnswerHead, ROW);
        put(
            &mut out,
            &mut col,
            Slot::AnswerText,
            measure(&a.text, inner).clamp(LINE, ANSWER_LINES * LINE) + 6,
        );
        put(&mut out, &mut col, Slot::AnswerButtons, ROW + 2);
    }
    if let Some(n) = &v.now {
        put(&mut out, &mut col, Slot::NowHead, ROW);
        put(&mut out, &mut col, Slot::NowSteps, (n.steps.len().max(1) as i32) * LINE);
    }
    put(&mut out, &mut col, Slot::RecentHead, ROW);
    put(
        &mut out,
        &mut col,
        Slot::RecentList,
        (v.recent.len().max(1) as i32) * LINE,
    );
    put(&mut out, &mut col, Slot::Footer, ROW);
    let total = col.y - GAP + 10;
    (out, total)
}

/// What the user did in the box.
#[derive(Clone, Debug, PartialEq)]
pub enum CommandAction {
    /// Enter in the ask field: send this text (HostCommand::SendText).
    Submit(String),
    Retry,
    /// The offer card's button (switch to its provider, or open Settings).
    AcceptOffer,
    OtherModels,
    /// The mic button: start or stop push to talk.
    MicToggled,
    SetMode(Mode),
    /// Drive was picked without the Settings switch: open Settings.
    DriveLocked,
    SetLive(bool),
    CopyAnswer(String),
    /// The previous window is in front again: send answer.insert now.
    InsertAnswer(String),
    CopyReport,
    Dismiss,
    Stop,
    History,
    Settings,
    Quit,
    /// The box closed (Esc, focus lost, toggle).
    Closed,
}

/// Control ids.
pub mod ids {
    pub const STATUS: u16 = 100;
    pub const GEAR: u16 = 101;
    pub const PROBLEM: u16 = 102;
    pub const RETRY: u16 = 103;
    pub const SENDING: u16 = 104;
    pub const OFFER_NOTE: u16 = 105;
    pub const OFFER_ACCEPT: u16 = 106;
    pub const OFFER_OTHER: u16 = 107;
    pub const MIC: u16 = 108;
    pub const ASK: u16 = 109;
    pub const SUBMIT: u16 = 110;
    pub const TALK_HINT: u16 = 111;
    pub const SHORTCUT_NOTE: u16 = 112;
    pub const LIVE: u16 = 113;
    pub const LIVE_DETAIL: u16 = 114;
    pub const MODE: u16 = 115;
    pub const MODE_NOTE: u16 = 116;
    pub const ANSWER_HEAD: u16 = 117;
    pub const ANSWER_TEXT: u16 = 118;
    pub const COPY: u16 = 119;
    pub const INSERT: u16 = 120;
    pub const REPORT: u16 = 121;
    pub const DISMISS: u16 = 122;
    pub const ANSWER_NOTE: u16 = 123;
    pub const NOW_HEAD: u16 = 124;
    pub const STOP: u16 = 125;
    pub const NOW_STEPS: u16 = 126;
    pub const RECENT_HEAD: u16 = 127;
    pub const SEE_ALL: u16 = 128;
    pub const RECENT: u16 = 129;
    pub const HISTORY: u16 = 130;
    pub const SETTINGS: u16 = 131;
    pub const QUIT: u16 = 132;
}

/// A button click to an action. `ask`, `answer`: the field's and the
/// card's text now; `live` the toggle's new state; `mode` the picked index.
pub fn action_for(id: u16, ask: &str, v: &CommandView, live: bool, mode: Option<usize>) -> Option<CommandAction> {
    use CommandAction as A;
    let answer = || v.answer.as_ref().map(|a| a.text.clone()).unwrap_or_default();
    Some(match id {
        ids::SUBMIT => {
            let t = ask.trim();
            if t.is_empty() {
                return None;
            }
            A::Submit(t.to_string())
        }
        ids::RETRY => A::Retry,
        ids::OFFER_ACCEPT => A::AcceptOffer,
        ids::OFFER_OTHER => A::OtherModels,
        ids::MIC => A::MicToggled,
        ids::LIVE => A::SetLive(live),
        ids::MODE => {
            let m = MODES[mode?.min(MODES.len() - 1)];
            if m == Mode::Drive && !v.drive_allowed {
                A::DriveLocked
            } else {
                A::SetMode(m)
            }
        }
        ids::COPY => A::CopyAnswer(answer()),
        ids::INSERT => A::InsertAnswer(answer()),
        ids::REPORT => A::CopyReport,
        ids::DISMISS => A::Dismiss,
        ids::STOP => A::Stop,
        ids::SEE_ALL | ids::HISTORY => A::History,
        ids::GEAR | ids::SETTINGS => A::Settings,
        ids::QUIT => A::Quit,
        _ => return None,
    })
}

#[cfg(windows)]
pub use win::CommandBox;

#[cfg(windows)]
mod win {
    use super::*;
    use crate::shell::theme::{self, Palette, colorref};
    use crate::shell::ui_kit::{self, scale, type_scale, wide};
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::ffi::c_void;
    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, CreateSolidBrush, DT_CALCRECT, DT_NOPREFIX, DT_WORDBREAK, DeleteObject, DrawTextW, EndPaint,
        FillRect, GetDC, GetMonitorInfoW, HBRUSH, HDC, HFONT, HGDIOBJ, InvalidateRect, MONITOR_DEFAULTTONEAREST,
        MONITORINFO, MonitorFromPoint, MonitorFromRect, PAINTSTRUCT, ReleaseDC, SelectObject, SetBkColor, SetTextColor,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE, VK_RETURN};
    use windows::Win32::UI::WindowsAndMessaging::{
        CB_SETCURSEL, CBN_SELCHANGE, CS_DROPSHADOW, CallWindowProcW, CreateWindowExW, DC_HASDEFID, DM_GETDEFID,
        DefWindowProcW, DestroyWindow, GWLP_USERDATA, GWLP_WNDPROC, GetClientRect, GetCursorPos, GetForegroundWindow,
        GetParent, GetWindowLongPtrW, IDC_ARROW, IsDialogMessageW, IsWindow, IsWindowVisible, KillTimer, LoadCursorW,
        MSG, PostMessageW, RegisterClassExW, SW_HIDE, SW_SHOW, SW_SHOWNA, SWP_NOACTIVATE, SWP_NOZORDER, SendMessageW,
        SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, WA_INACTIVE, WM_ACTIVATE, WM_CHAR,
        WM_CLOSE, WM_COMMAND, WM_CTLCOLORBTN, WM_CTLCOLOREDIT, WM_CTLCOLORSTATIC, WM_DPICHANGED, WM_ERASEBKGND,
        WM_KEYDOWN, WM_NCDESTROY, WM_PAINT, WM_TIMER, WNDCLASSEXW, WNDPROC, WS_CLIPCHILDREN, WS_EX_TOOLWINDOW,
        WS_EX_TOPMOST, WS_POPUP,
    };
    use windows::core::PCWSTR;

    const CLASS: &str = "Freefall.CommandBox";
    const TIMER_TICK: usize = 1;
    const TIMER_INSERT: usize = 2;
    /// IDCANCEL, from IsDialogMessage on Esc.
    const IDCANCEL: u16 = 2;

    /// Colours and their brushes: read by WM_ERASEBKGND and WM_CTLCOLOR*,
    /// which Windows can send while the box is being updated.
    #[derive(Clone, Copy)]
    struct Look {
        palette: Palette,
        surface: HBRUSH,
        sunken: HBRUSH,
    }

    impl Look {
        fn new(palette: Palette) -> Self {
            // SAFETY: plain GDI brushes, deleted in `free`.
            unsafe {
                Look {
                    palette,
                    surface: CreateSolidBrush(COLORREF(colorref(palette.surface))),
                    sunken: CreateSolidBrush(COLORREF(colorref(palette.sunken))),
                }
            }
        }

        fn free(self) {
            // SAFETY: brushes we created and no longer hand out.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.surface.0));
                let _ = DeleteObject(HGDIOBJ(self.sunken.0));
            }
        }
    }

    struct Fonts {
        body: HFONT,
        small: HFONT,
        bold: HFONT,
    }

    impl Fonts {
        fn new(dpi: u32) -> Self {
            Fonts {
                body: ui_kit::font(type_scale::BODY, false, dpi),
                small: ui_kit::font(type_scale::CALLOUT, false, dpi),
                bold: ui_kit::font(type_scale::HEADLINE, true, dpi),
            }
        }

        fn free(&self) {
            for f in [self.body, self.small, self.bold] {
                ui_kit::delete_font(f);
            }
        }

        fn for_control(&self, id: u16) -> HFONT {
            match id {
                ids::STATUS | ids::ANSWER_HEAD | ids::NOW_HEAD | ids::RECENT_HEAD => self.bold,
                ids::SENDING
                | ids::TALK_HINT
                | ids::SHORTCUT_NOTE
                | ids::LIVE_DETAIL
                | ids::MODE_NOTE
                | ids::ANSWER_NOTE
                | ids::NOW_STEPS
                | ids::RECENT
                | ids::PROBLEM
                | ids::OFFER_NOTE => self.small,
                _ => self.body,
            }
        }
    }

    /// What changes as the box is used. Borrowed only for short spans that
    /// send no message to the box itself.
    struct State {
        owner: HWND,
        view: CommandView,
        model: AppModel,
        recipients: Vec<String>,
        actions: Vec<CommandAction>,
        fonts: Fonts,
        dpi: u32,
        anchor: Option<[i32; 4]>,
        previous: Option<HWND>,
        pending_insert: Option<String>,
        hidden_at: Option<u64>,
    }

    /// Owned by the window through GWLP_USERDATA; freed on WM_NCDESTROY.
    /// Win32 calls back into the window procedure from inside many calls
    /// (ShowWindow, SetWindowPos, SetWindowTextW), so the state is behind
    /// cells and no mutable borrow is held across such a call.
    struct Shared {
        controls: RefCell<HashMap<u16, HWND>>,
        look: Cell<Look>,
        hiding: Cell<bool>,
        state: RefCell<State>,
    }

    fn now_ms() -> u64 {
        freefall_windows::injected::now_ms()
    }

    fn shared<'a>(hwnd: HWND) -> Option<&'a Shared> {
        // SAFETY: GWLP_USERDATA holds the Box<Shared> pointer set in create
        // and cleared on WM_NCDESTROY; only the UI thread uses it, through
        // shared references.
        unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Shared).as_ref() }
    }

    fn control(sh: &Shared, id: u16) -> HWND {
        sh.controls.borrow().get(&id).copied().unwrap_or_default()
    }

    /// The command box window. One per app, created once, then shown and
    /// hidden.
    pub struct CommandBox {
        hwnd: HWND,
    }

    fn rect4(r: &RECT) -> [i32; 4] {
        [r.left, r.top, r.right, r.bottom]
    }

    fn register_class() {
        let name = wide(CLASS);
        // SAFETY: a class with our window procedure; registering twice
        // fails harmlessly.
        unsafe {
            let inst = GetModuleHandleW(None).unwrap_or_default();
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_DROPSHADOW,
                lpfnWndProc: Some(wndproc),
                hInstance: inst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR(name.as_ptr()),
                ..Default::default()
            };
            RegisterClassExW(&wc);
        }
    }

    impl CommandBox {
        /// Creates the (hidden) box owned by `owner`, which receives
        /// [`WM_APP_BOX`]. `see_freefall`: "Let the model see Freefall".
        pub fn create(owner: HWND, see_freefall: bool) -> Result<Self, String> {
            register_class();
            let name = wide(CLASS);
            let title = wide("Freefall");
            // SAFETY: a popup of our class; capture exclusion is set before
            // it is ever shown.
            let hwnd = unsafe {
                let inst = GetModuleHandleW(None).ok().map(|m| m.into());
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                    PCWSTR(name.as_ptr()),
                    PCWSTR(title.as_ptr()),
                    WS_POPUP | WS_CLIPCHILDREN,
                    0,
                    0,
                    WIDTH,
                    400,
                    Some(owner),
                    None,
                    inst,
                    None,
                )
                .map_err(|e| e.to_string())?
            };
            // F25: Drive never clicks the box (hidden from capture, the
            // model cannot see it and might plan a click on that spot).
            freefall_windows::own_windows::register(hwnd.0 as isize, false);
            let _ = ui_kit::exclude_from_capture(hwnd, see_freefall);
            ui_kit::round_corners(hwnd);
            let dpi = ui_kit::dpi(hwnd);
            let palette = theme::current_palette();
            ui_kit::apply_dark(hwnd, palette.dark);
            let sh = Box::new(Shared {
                controls: RefCell::new(HashMap::new()),
                look: Cell::new(Look::new(palette)),
                hiding: Cell::new(false),
                state: RefCell::new(State {
                    owner,
                    view: CommandView::build(&AppModel::default(), &[], 0),
                    model: AppModel::default(),
                    recipients: Vec::new(),
                    actions: Vec::new(),
                    fonts: Fonts::new(dpi),
                    dpi,
                    anchor: None,
                    previous: None,
                    pending_insert: None,
                    hidden_at: None,
                }),
            });
            // SAFETY: hands the box to the window; WM_NCDESTROY takes it back.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(sh) as isize);
            }
            if let Some(sh) = shared(hwnd) {
                build_controls(hwnd, sh);
            }
            Ok(CommandBox { hwnd })
        }

        pub fn hwnd(&self) -> HWND {
            self.hwnd
        }

        pub fn is_visible(&self) -> bool {
            // SAFETY: a query on our window.
            unsafe { IsWindowVisible(self.hwnd).as_bool() }
        }

        /// Tray click: open anchored to `anchor` (the icon's rect), or close.
        pub fn toggle(&mut self, model: &AppModel, anchor: Option<RECT>) {
            let Some(sh) = shared(self.hwnd) else {
                return;
            };
            let hidden_at = sh.state.borrow().hidden_at;
            if !opens_on_toggle(self.is_visible(), hidden_at, now_ms()) {
                hide_box(self.hwnd, sh);
                return;
            }
            self.open(model, anchor);
        }

        /// Opens the box (tray click, shortcut, second launch).
        pub fn open(&mut self, model: &AppModel, anchor: Option<RECT>) {
            let Some(sh) = shared(self.hwnd) else {
                return;
            };
            // SAFETY: a query.
            let fg = unsafe { GetForegroundWindow() };
            {
                let mut st = sh.state.borrow_mut();
                st.anchor = anchor.as_ref().map(rect4);
                if fg != self.hwnd && !fg.is_invalid() && fg != st.owner {
                    st.previous = Some(fg);
                }
                st.hidden_at = None;
                st.model = model.clone();
            }
            apply_view(self.hwnd, sh);
            let ask = control(sh, ids::ASK);
            // SAFETY: calls on our own windows.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_SHOW);
                let _ = SetForegroundWindow(self.hwnd);
                let _ = SetFocus(Some(ask));
                SetTimer(Some(self.hwnd), TIMER_TICK, 250, None);
            }
        }

        pub fn hide(&mut self) {
            if let Some(sh) = shared(self.hwnd) {
                hide_box(self.hwnd, sh);
            }
        }

        /// The model changed: update texts, sizes and position.
        pub fn refresh(&mut self, model: &AppModel) {
            if let Some(sh) = shared(self.hwnd) {
                sh.state.borrow_mut().model = model.clone();
                apply_view(self.hwnd, sh);
            }
        }

        /// The recipients for the "sending" line (from the disclosure, P4).
        pub fn set_recipients(&mut self, recipients: Vec<String>) {
            if let Some(sh) = shared(self.hwnd) {
                sh.state.borrow_mut().recipients = recipients;
            }
        }

        /// The theme changed (WM_SETTINGCHANGE "ImmersiveColorSet").
        pub fn set_palette(&mut self, p: Palette) {
            let Some(sh) = shared(self.hwnd) else {
                return;
            };
            let old = sh.look.replace(Look::new(p));
            old.free();
            ui_kit::apply_dark(self.hwnd, p.dark);
            let controls: Vec<HWND> = sh.controls.borrow().values().copied().collect();
            for c in controls {
                ui_kit::set_control_theme(c, p.dark);
            }
            // SAFETY: repaint our window.
            unsafe {
                let _ = InvalidateRect(Some(self.hwnd), None, true);
            }
        }

        /// "Let the model see Freefall" changed.
        pub fn set_visible_to_capture(&mut self, see: bool) {
            let _ = ui_kit::exclude_from_capture(self.hwnd, see);
        }

        /// The actions queued since the last call (after [`WM_APP_BOX`]).
        pub fn take_actions(&mut self) -> Vec<CommandAction> {
            shared(self.hwnd)
                .map(|sh| std::mem::take(&mut sh.state.borrow_mut().actions))
                .unwrap_or_default()
        }

        /// For the app's message loop: Tab between controls, Enter sends,
        /// Esc closes. True when the message was handled.
        pub fn translate(&self, msg: &MSG) -> bool {
            // SAFETY: a message for our window or its children.
            self.is_visible() && unsafe { IsDialogMessageW(self.hwnd, msg).as_bool() }
        }
    }

    impl Drop for CommandBox {
        fn drop(&mut self) {
            // SAFETY: our window; WM_NCDESTROY frees the state.
            unsafe {
                if IsWindow(Some(self.hwnd)).as_bool() {
                    let _ = DestroyWindow(self.hwnd);
                }
            }
        }
    }

    fn push(sh: &Shared, a: CommandAction) {
        let owner = {
            let mut st = sh.state.borrow_mut();
            st.actions.push(a);
            st.owner
        };
        // SAFETY: posting to the owner window.
        unsafe {
            let _ = PostMessageW(Some(owner), WM_APP_BOX, WPARAM(0), LPARAM(0));
        }
    }

    fn hide_box(hwnd: HWND, sh: &Shared) {
        // SAFETY: a query on our window.
        if sh.hiding.get() || !unsafe { IsWindowVisible(hwnd).as_bool() } {
            return;
        }
        sh.hiding.set(true);
        // SAFETY: our window and timer; SW_HIDE re-enters (WM_ACTIVATE),
        // which `hiding` turns away.
        unsafe {
            let _ = KillTimer(Some(hwnd), TIMER_TICK);
            let _ = ShowWindow(hwnd, SW_HIDE);
        }
        sh.state.borrow_mut().hidden_at = Some(now_ms());
        push(sh, CommandAction::Closed);
        sh.hiding.set(false);
    }

    fn build_controls(hwnd: HWND, sh: &Shared) {
        use ui_kit::{button, checkbox, combo, edit, label, set_cue};
        let r = [0, 0, 10, 10];
        let mut m: HashMap<u16, HWND> = HashMap::new();
        m.insert(ids::STATUS, label(hwnd, ids::STATUS, "Freefall", r));
        m.insert(ids::GEAR, button(hwnd, ids::GEAR, "Settings", r));
        m.insert(ids::PROBLEM, label(hwnd, ids::PROBLEM, "", r));
        m.insert(ids::RETRY, button(hwnd, ids::RETRY, "Retry", r));
        m.insert(ids::SENDING, label(hwnd, ids::SENDING, "", r));
        m.insert(ids::OFFER_NOTE, label(hwnd, ids::OFFER_NOTE, "", r));
        m.insert(ids::OFFER_ACCEPT, button(hwnd, ids::OFFER_ACCEPT, "", r));
        m.insert(ids::OFFER_OTHER, button(hwnd, ids::OFFER_OTHER, "Other models", r));
        m.insert(ids::MIC, button(hwnd, ids::MIC, "Talk", r));
        let ask = edit(hwnd, ids::ASK, "", r, false);
        set_cue(ask, "Ask Freefall to do something");
        subclass_ask(ask);
        m.insert(ids::ASK, ask);
        m.insert(ids::SUBMIT, ui_kit::default_button(hwnd, ids::SUBMIT, "Send", r));
        m.insert(ids::TALK_HINT, label(hwnd, ids::TALK_HINT, "", r));
        m.insert(ids::SHORTCUT_NOTE, label(hwnd, ids::SHORTCUT_NOTE, "", r));
        m.insert(ids::LIVE, checkbox(hwnd, ids::LIVE, "Live", r, false));
        m.insert(ids::LIVE_DETAIL, label(hwnd, ids::LIVE_DETAIL, "", r));
        let titles: Vec<&str> = MODES.iter().map(|x| mode_title(*x)).collect();
        m.insert(ids::MODE, combo(hwnd, ids::MODE, &titles, 0, [0, 0, 10, 200]));
        m.insert(ids::MODE_NOTE, label(hwnd, ids::MODE_NOTE, "", r));
        m.insert(ids::ANSWER_HEAD, label(hwnd, ids::ANSWER_HEAD, "Answer", r));
        m.insert(ids::ANSWER_TEXT, edit(hwnd, ids::ANSWER_TEXT, "", r, true));
        m.insert(ids::COPY, button(hwnd, ids::COPY, "Copy", r));
        m.insert(ids::INSERT, button(hwnd, ids::INSERT, "Insert", r));
        m.insert(ids::REPORT, button(hwnd, ids::REPORT, "Copy a report", r));
        m.insert(ids::DISMISS, button(hwnd, ids::DISMISS, "Dismiss", r));
        m.insert(ids::ANSWER_NOTE, label(hwnd, ids::ANSWER_NOTE, "", r));
        m.insert(ids::NOW_HEAD, label(hwnd, ids::NOW_HEAD, "Now", r));
        m.insert(ids::STOP, button(hwnd, ids::STOP, "Stop", r));
        m.insert(ids::NOW_STEPS, label(hwnd, ids::NOW_STEPS, "", r));
        m.insert(ids::RECENT_HEAD, label(hwnd, ids::RECENT_HEAD, "Recent", r));
        m.insert(ids::SEE_ALL, button(hwnd, ids::SEE_ALL, "See all", r));
        m.insert(ids::RECENT, label(hwnd, ids::RECENT, "", r));
        m.insert(ids::HISTORY, button(hwnd, ids::HISTORY, "History", r));
        m.insert(ids::SETTINGS, button(hwnd, ids::SETTINGS, "Settings", r));
        m.insert(ids::QUIT, button(hwnd, ids::QUIT, "Quit", r));
        let dark = sh.look.get().palette.dark;
        let fonts: Vec<(HWND, HFONT)> = {
            let st = sh.state.borrow();
            m.iter().map(|(id, h)| (*h, st.fonts.for_control(*id))).collect()
        };
        *sh.controls.borrow_mut() = m;
        for (h, f) in fonts {
            ui_kit::set_font(h, f);
            ui_kit::set_control_theme(h, dark);
        }
    }

    /// Height in DIPs of `text` wrapped at `width` DIPs in `font`.
    fn measure(hwnd: HWND, font: HFONT, dpi: u32, text: &str, width: i32) -> i32 {
        if text.is_empty() {
            return 0;
        }
        // SAFETY: a screen DC of our window, the font selected and restored.
        unsafe {
            let dc: HDC = GetDC(Some(hwnd));
            let old = SelectObject(dc, HGDIOBJ(font.0));
            let mut w: Vec<u16> = text.encode_utf16().collect();
            let mut r = RECT {
                left: 0,
                top: 0,
                right: scale(width, dpi),
                bottom: 0,
            };
            DrawTextW(dc, &mut w, &mut r, DT_CALCRECT | DT_WORDBREAK | DT_NOPREFIX);
            SelectObject(dc, old);
            ReleaseDC(Some(hwnd), dc);
            (r.bottom - r.top) * 96 / dpi.max(1) as i32 + 1
        }
    }

    fn show(c: HWND, on: bool) {
        // SAFETY: a child control of ours.
        unsafe {
            let _ = ShowWindow(c, if on { SW_SHOWNA } else { SW_HIDE });
        }
    }

    fn work_area(anchor: Option<[i32; 4]>) -> ([i32; 4], [i32; 2]) {
        // SAFETY: monitor queries with sized out-structs.
        unsafe {
            let mut cur = POINT::default();
            let _ = GetCursorPos(&mut cur);
            let mon = match anchor {
                Some([l, t, r, b]) => MonitorFromRect(
                    &RECT {
                        left: l,
                        top: t,
                        right: r,
                        bottom: b,
                    },
                    MONITOR_DEFAULTTONEAREST,
                ),
                None => MonitorFromPoint(cur, MONITOR_DEFAULTTONEAREST),
            };
            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            let work = if GetMonitorInfoW(mon, &mut mi).as_bool() {
                rect4(&mi.rcWork)
            } else {
                [0, 0, 0, 0]
            };
            (work, [cur.x, cur.y])
        }
    }

    /// The controls each row holds, `[x, y, w, h]` in DIPs.
    fn placements(v: &CommandView, rows: &[(Slot, [i32; 4])]) -> Vec<(u16, [i32; 4])> {
        let mut out: Vec<(u16, [i32; 4])> = Vec::new();
        for (slot, r) in rows {
            let [x, y, w, h] = *r;
            let mut put = |id: u16, rr: [i32; 4]| out.push((id, rr));
            match slot {
                Slot::Header => {
                    put(ids::STATUS, [x, y + 3, w - 90, h - 3]);
                    put(ids::GEAR, [x + w - 80, y, 80, h]);
                }
                Slot::Problem => {
                    put(ids::PROBLEM, [x, y, w - 70, h]);
                    if v.problem.as_ref().is_some_and(|p| p.1) {
                        put(ids::RETRY, [x + w - 62, y, 62, ROW]);
                    }
                }
                Slot::Sending => put(ids::SENDING, *r),
                Slot::OfferNote => put(ids::OFFER_NOTE, *r),
                Slot::OfferButtons => {
                    put(ids::OFFER_ACCEPT, [x, y, 170, h]);
                    if v.card.as_ref().is_some_and(|o| o.secondary.is_some()) {
                        put(ids::OFFER_OTHER, [x + 178, y, 130, h]);
                    }
                }
                Slot::Ask => {
                    put(ids::MIC, [x, y, 56, h]);
                    put(ids::ASK, [x + 62, y, w - 62 - 62, h]);
                    put(ids::SUBMIT, [x + w - 56, y, 56, h]);
                }
                Slot::TalkHint => put(ids::TALK_HINT, *r),
                Slot::ShortcutNote => put(ids::SHORTCUT_NOTE, *r),
                Slot::Live => {
                    put(ids::LIVE, [x, y, 70, h]);
                    put(ids::LIVE_DETAIL, [x + 76, y + 4, w - 76, h - 4]);
                }
                Slot::Mode => put(ids::MODE, [x, y, w, 200]),
                Slot::ModeNote => put(ids::MODE_NOTE, *r),
                Slot::AnswerHead => {
                    put(ids::ANSWER_HEAD, [x, y + 3, w - 90, h - 3]);
                    put(ids::DISMISS, [x + w - 80, y, 80, h]);
                }
                Slot::AnswerText => put(ids::ANSWER_TEXT, *r),
                Slot::AnswerButtons => {
                    put(ids::COPY, [x, y, 70, h]);
                    if v.answer.as_ref().is_some_and(|a| a.can_insert) {
                        put(ids::INSERT, [x + 78, y, 70, h]);
                    } else {
                        put(ids::REPORT, [x + 78, y, 110, h]);
                    }
                    put(ids::ANSWER_NOTE, [x + 196, y + 4, w - 196, h - 4]);
                }
                Slot::NowHead => {
                    put(ids::NOW_HEAD, [x, y + 3, w - 70, h - 3]);
                    put(ids::STOP, [x + w - 62, y, 62, h]);
                }
                Slot::NowSteps => put(ids::NOW_STEPS, *r),
                Slot::RecentHead => {
                    put(ids::RECENT_HEAD, [x, y + 3, w - 90, h - 3]);
                    put(ids::SEE_ALL, [x + w - 80, y, 80, h]);
                }
                Slot::RecentList => put(ids::RECENT, *r),
                Slot::Footer => {
                    put(ids::HISTORY, [x, y, 70, h]);
                    put(ids::SETTINGS, [x + 78, y, 80, h]);
                    put(ids::QUIT, [x + w - 60, y, 60, h]);
                }
            }
        }
        out
    }

    /// Rebuilds the view from the model and copies it into the controls.
    fn apply_view(hwnd: HWND, sh: &Shared) {
        let (v, rows, total, dpi, anchor) = {
            let st = sh.state.borrow();
            let v = CommandView::build(&st.model, &st.recipients, now_ms());
            let (small, dpi) = (st.fonts.small, st.dpi);
            let (rows, total) = layout(&v, &|t, w| measure(hwnd, small, dpi, t, w));
            (v, rows, total, dpi, st.anchor)
        };
        let set = |id: u16, t: &str| ui_kit::set_text(control(sh, id), t);
        set(ids::STATUS, &format!("Freefall · {}", v.status));
        if let Some((p, _)) = &v.problem {
            set(ids::PROBLEM, p);
        }
        if let Some(s) = &v.sending {
            set(ids::SENDING, &format!("● {s}"));
        }
        if let Some(o) = &v.card {
            set(ids::OFFER_NOTE, &format!("⚠ {}", o.note));
            set(ids::OFFER_ACCEPT, &o.primary);
            set(ids::OFFER_OTHER, o.secondary.as_deref().unwrap_or(""));
        }
        set(ids::MIC, if v.listening { "Stop" } else { "Talk" });
        set(ids::TALK_HINT, &v.talk_hint);
        if let Some(n) = &v.shortcut_note {
            set(ids::SHORTCUT_NOTE, n);
        }
        ui_kit::set_checked(control(sh, ids::LIVE), v.live);
        set(ids::LIVE_DETAIL, &v.live_detail);
        // SAFETY: CB_SETCURSEL on our combo box.
        unsafe {
            SendMessageW(control(sh, ids::MODE), CB_SETCURSEL, Some(WPARAM(v.mode_index)), None);
        }
        let mode_note = if MODES[v.mode_index] == Mode::Drive && !v.drive_allowed {
            DRIVE_LOCKED_NOTE
        } else {
            v.mode_note.as_str()
        };
        set(ids::MODE_NOTE, mode_note);
        if let Some(a) = &v.answer {
            set(ids::ANSWER_HEAD, &a.heading);
            set(ids::ANSWER_TEXT, &a.text.replace('\n', "\r\n"));
            set(ids::ANSWER_NOTE, a.note.as_deref().unwrap_or(""));
        }
        if let Some(n) = &v.now {
            set(ids::NOW_HEAD, &format!("Now: {}   {}", n.title, n.elapsed));
            set(ids::NOW_STEPS, &n.steps.join("\n"));
        }
        set(
            ids::RECENT,
            &v.recent_empty.clone().unwrap_or_else(|| v.recent.join("\n")),
        );
        // Each row's controls; every control not placed is hidden.
        let placed = placements(&v, &rows);
        let all: Vec<(u16, HWND)> = sh.controls.borrow().iter().map(|(i, h)| (*i, *h)).collect();
        for (id, h) in all {
            match placed.iter().find(|(p, _)| *p == id) {
                Some((_, r)) => {
                    ui_kit::place(h, ui_kit::scale_rect(*r, dpi));
                    show(h, true);
                }
                None => show(h, false),
            }
        }
        // Size and position.
        let (work, cursor) = work_area(anchor);
        let max_h = max_height(work[3] - work[1], scale(RESERVE, dpi));
        let w = scale(WIDTH, dpi);
        let h = scale(total, dpi).min(if max_h > 0 { max_h } else { i32::MAX });
        let [x, y] = popup_position(anchor, [w, h], work, cursor);
        // SAFETY: our window.
        unsafe {
            let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = InvalidateRect(Some(hwnd), None, true);
        }
        sh.state.borrow_mut().view = v;
    }

    /// The ask field: Enter sends and Esc closes even when the app's loop
    /// does not call `translate`.
    fn subclass_ask(edit: HWND) {
        // SAFETY: classic subclassing; the old procedure is kept in the
        // control's GWLP_USERDATA and called for everything else.
        unsafe {
            let old = SetWindowLongPtrW(edit, GWLP_WNDPROC, ask_proc as *const () as isize);
            SetWindowLongPtrW(edit, GWLP_USERDATA, old);
        }
    }

    unsafe extern "system" fn ask_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        // SAFETY: called by the system for our subclassed edit control.
        unsafe {
            let parent = GetParent(hwnd).unwrap_or_default();
            match msg {
                WM_KEYDOWN if wp.0 == VK_RETURN.0 as usize => {
                    let _ = PostMessageW(Some(parent), WM_COMMAND, WPARAM(ids::SUBMIT as usize), LPARAM(0));
                    return LRESULT(0);
                }
                WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => {
                    let _ = PostMessageW(Some(parent), WM_CLOSE, WPARAM(0), LPARAM(0));
                    return LRESULT(0);
                }
                // No beep for the characters of those two keys.
                WM_CHAR if wp.0 == 0x0D || wp.0 == 0x1B => return LRESULT(0),
                _ => {}
            }
            let old: WNDPROC = std::mem::transmute::<isize, WNDPROC>(GetWindowLongPtrW(hwnd, GWLP_USERDATA));
            CallWindowProcW(old, hwnd, msg, wp, lp)
        }
    }

    fn color_for(id: u16, p: &Palette) -> u32 {
        match id {
            ids::STATUS | ids::ANSWER_HEAD | ids::NOW_HEAD | ids::RECENT_HEAD | ids::ANSWER_TEXT => p.ink,
            ids::PROBLEM | ids::OFFER_NOTE if !p.high_contrast => p.hold,
            ids::RECENT | ids::ANSWER_NOTE => p.ink3,
            _ => p.ink2,
        }
    }

    /// Ids whose WM_COMMAND is a user action (not an EN_* or CBN_* note).
    fn is_action(id: u16, code: u32) -> bool {
        const BN_CLICKED: u32 = 0;
        match id {
            ids::MODE => code == CBN_SELCHANGE,
            ids::ASK | ids::ANSWER_TEXT => false,
            _ => code == BN_CLICKED,
        }
    }

    fn on_command(hwnd: HWND, sh: &Shared, id: u16, code: u32) {
        if id == IDCANCEL {
            hide_box(hwnd, sh);
            return;
        }
        if !is_action(id, code) {
            return;
        }
        let ask = ui_kit::get_text(control(sh, ids::ASK));
        let live = ui_kit::is_checked(control(sh, ids::LIVE));
        let mode = ui_kit::combo_selection(control(sh, ids::MODE));
        let (action, mode_index) = {
            let Ok(st) = sh.state.try_borrow() else {
                return;
            };
            (action_for(id, &ask, &st.view, live, mode), st.view.mode_index)
        };
        let Some(action) = action else {
            return;
        };
        match &action {
            CommandAction::Submit(_) => ui_kit::set_text(control(sh, ids::ASK), ""),
            CommandAction::DriveLocked => {
                // Back to the mode in force; the owner opens Settings.
                // SAFETY: CB_SETCURSEL on our combo box.
                unsafe {
                    SendMessageW(control(sh, ids::MODE), CB_SETCURSEL, Some(WPARAM(mode_index)), None);
                }
            }
            CommandAction::InsertAnswer(text) => {
                // Give the focus back, then insert after a moment.
                let prev = {
                    let mut st = sh.state.borrow_mut();
                    st.pending_insert = Some(text.clone());
                    st.previous.take()
                };
                hide_box(hwnd, sh);
                // SAFETY: the user's previous window (checked alive) and our timer.
                unsafe {
                    if let Some(p) = prev
                        && IsWindow(Some(p)).as_bool()
                    {
                        let _ = SetForegroundWindow(p);
                    }
                    SetTimer(Some(hwnd), TIMER_INSERT, INSERT_DELAY_MS, None);
                }
                return;
            }
            CommandAction::Quit | CommandAction::Settings | CommandAction::History | CommandAction::OtherModels => {
                hide_box(hwnd, sh)
            }
            _ => {}
        }
        push(sh, action);
    }

    fn on_dpi(hwnd: HWND, sh: &Shared, dpi: u32) {
        let fonts: Vec<(HWND, HFONT)> = {
            let mut st = sh.state.borrow_mut();
            st.dpi = dpi;
            st.fonts.free();
            st.fonts = Fonts::new(dpi);
            sh.controls
                .borrow()
                .iter()
                .map(|(id, h)| (*h, st.fonts.for_control(*id)))
                .collect()
        };
        for (h, f) in fonts {
            ui_kit::set_font(h, f);
        }
        apply_view(hwnd, sh);
    }

    /// The window procedure: a panic in a handler is caught and noted
    /// (app.log) and the message gets the default handling, instead of
    /// aborting the whole app.
    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        crate::system::crash_log::guard(
            "the command box",
            // SAFETY: the default handling of the message being handled.
            || unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
            // SAFETY: as called by the system, on this thread.
            || unsafe { wndproc_body(hwnd, msg, wp, lp) },
        )
    }

    unsafe fn wndproc_body(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let Some(sh) = shared(hwnd) else {
            // SAFETY: default handling before the state is set.
            return unsafe { DefWindowProcW(hwnd, msg, wp, lp) };
        };
        // SAFETY: the system calls this for our window on the UI thread;
        // `sh` stays valid until WM_NCDESTROY, which frees it last.
        unsafe {
            match msg {
                WM_ERASEBKGND => {
                    let mut r = RECT::default();
                    let _ = GetClientRect(hwnd, &mut r);
                    FillRect(HDC(wp.0 as *mut c_void), &r, sh.look.get().surface);
                    LRESULT(1)
                }
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    BeginPaint(hwnd, &mut ps);
                    let _ = EndPaint(hwnd, &ps);
                    LRESULT(0)
                }
                WM_CTLCOLORSTATIC | WM_CTLCOLORBTN | WM_CTLCOLOREDIT => {
                    let dc = HDC(wp.0 as *mut c_void);
                    let child = HWND(lp.0 as *mut c_void);
                    let id = sh
                        .controls
                        .try_borrow()
                        .ok()
                        .and_then(|m| m.iter().find(|(_, h)| **h == child).map(|(i, _)| *i))
                        .unwrap_or(0);
                    let look = sh.look.get();
                    let (bg, brush) = if msg == WM_CTLCOLOREDIT || id == ids::ANSWER_TEXT {
                        (look.palette.sunken, look.sunken)
                    } else {
                        (look.palette.surface, look.surface)
                    };
                    SetTextColor(dc, COLORREF(colorref(color_for(id, &look.palette))));
                    SetBkColor(dc, COLORREF(colorref(bg)));
                    LRESULT(brush.0 as isize)
                }
                DM_GETDEFID => LRESULT(((DC_HASDEFID as isize) << 16) | ids::SUBMIT as isize),
                WM_COMMAND => {
                    on_command(hwnd, sh, (wp.0 & 0xFFFF) as u16, ((wp.0 >> 16) & 0xFFFF) as u32);
                    LRESULT(0)
                }
                WM_TIMER if wp.0 == TIMER_TICK => {
                    let ticking = sh
                        .state
                        .try_borrow()
                        .is_ok_and(|st| st.model.now.is_some() || st.model.confirm.is_some());
                    if ticking {
                        apply_view(hwnd, sh);
                    }
                    LRESULT(0)
                }
                WM_TIMER if wp.0 == TIMER_INSERT => {
                    let _ = KillTimer(Some(hwnd), TIMER_INSERT);
                    let text = sh.state.borrow_mut().pending_insert.take();
                    if let Some(t) = text {
                        push(sh, CommandAction::InsertAnswer(t));
                    }
                    LRESULT(0)
                }
                WM_ACTIVATE => {
                    if (wp.0 & 0xFFFF) as u32 == WA_INACTIVE {
                        hide_box(hwnd, sh);
                    }
                    LRESULT(0)
                }
                WM_CLOSE => {
                    hide_box(hwnd, sh);
                    LRESULT(0)
                }
                WM_DPICHANGED => {
                    on_dpi(hwnd, sh, ((wp.0 >> 16) & 0xFFFF) as u32);
                    LRESULT(0)
                }
                WM_NCDESTROY => {
                    freefall_windows::own_windows::unregister(hwnd.0 as isize);
                    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Shared;
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    if !p.is_null() {
                        let sh = Box::from_raw(p);
                        sh.state.borrow().fonts.free();
                        sh.look.get().free();
                    }
                    DefWindowProcW(hwnd, msg, wp, lp)
                }
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ConfirmPrompt, ConnStatus, HostEvent, SessionInfo, TaskUpdate};
    use crate::shell::app_model::RecentItem;

    const WORK: [i32; 4] = [0, 0, 1920, 1040]; // a bottom taskbar 40 px tall

    #[test]
    fn placed_above_a_bottom_taskbar() {
        let icon = [1700, 1048, 1724, 1072];
        let [x, y] = popup_position(Some(icon), [360, 500], WORK, [0, 0]);
        assert_eq!(y, 1040 - EDGE_GAP - 500);
        assert_eq!(x, 1712 - 180);
        // Near the right edge it stays inside.
        let [x, _] = popup_position(Some([1890, 1048, 1914, 1072]), [360, 500], WORK, [0, 0]);
        assert_eq!(x, 1920 - 360);
    }

    #[test]
    fn placed_below_a_top_taskbar_and_beside_side_ones() {
        let work = [0, 40, 1920, 1080];
        let [x, y] = popup_position(Some([100, 8, 124, 32]), [360, 500], work, [0, 0]);
        assert_eq!((x, y), (0, 40 + EDGE_GAP));
        // Left taskbar: to the right of the icon, centred vertically.
        let work = [60, 0, 1920, 1080];
        let [x, y] = popup_position(Some([18, 900, 42, 924]), [360, 500], work, [0, 0]);
        assert_eq!(x, 60 + EDGE_GAP);
        assert_eq!(y, 1080 - 500);
        // Right taskbar.
        let work = [0, 0, 1860, 1080];
        let [x, y] = popup_position(Some([1878, 300, 1902, 324]), [360, 500], work, [0, 0]);
        assert_eq!(x, 1860 - EDGE_GAP - 360);
        assert_eq!(y, 312 - 250);
    }

    #[test]
    fn placed_inside_the_work_area_without_an_anchor_or_when_too_big() {
        let [x, y] = popup_position(None, [360, 500], WORK, [5, 5]);
        assert_eq!(x, 960 - 180);
        assert_eq!(y, (1040 - 500) / 5);
        // Taller than the work area: the top stays in.
        let [_, y] = popup_position(Some([1700, 1048, 1724, 1072]), [360, 2000], WORK, [0, 0]);
        assert_eq!(y, 0);
        // An icon in the overflow flyout (inside the work area).
        let [_, y] = popup_position(Some([1600, 900, 1624, 924]), [360, 500], WORK, [0, 0]);
        assert_eq!(y, 900 - EDGE_GAP - 500);
        let [_, y] = popup_position(Some([1600, 100, 1624, 124]), [360, 500], WORK, [0, 0]);
        assert_eq!(y, 124 + EDGE_GAP);
        // A negative-coordinate monitor.
        let [x, y] = popup_position(None, [360, 500], [-1920, 0, 0, 1040], [0, 0]);
        assert_eq!((x, y), (-960 - 180, 108));
        // No work area at all: around the cursor.
        assert_eq!(popup_position(None, [100, 50], [0, 0, 0, 0], [500, 500]), [450, 475]);
        assert_eq!(max_height(1040, RESERVE), 992);
        assert_eq!(max_height(10, RESERVE), 0);
    }

    #[test]
    fn a_click_that_closed_the_box_does_not_reopen_it() {
        assert!(opens_on_toggle(false, None, 1000));
        assert!(!opens_on_toggle(true, None, 1000));
        assert!(!opens_on_toggle(false, Some(900), 1000));
        assert!(opens_on_toggle(false, Some(100), 1000));
    }

    #[test]
    fn small_formats() {
        assert_eq!(elapsed(65_400), "1:05");
        assert_eq!(elapsed(0), "0:00");
        assert_eq!(ago(10_000), "1 m");
        assert_eq!(ago(12 * 60_000), "12 m");
        assert_eq!(ago(3 * 3_600_000), "3 h");
        assert_eq!(ago(50 * 3_600_000), "2 d");
        assert_eq!(seconds(316.5), "0.3 s");
        assert_eq!(MODES.map(mode_title), ["Dry-run", "Guide", "Background", "Drive"]);
    }

    fn model_with_everything() -> AppModel {
        let mut m = AppModel::new();
        m.apply(&HostEvent::Created(SessionInfo::default()), 0);
        m.apply(
            &HostEvent::Task(TaskUpdate {
                task_id: "1".into(),
                state: "active".into(),
                title: "Search for Jev".into(),
                notes: vec![],
                origin: None,
            }),
            0,
        );
        m.apply(
            &HostEvent::Confirm(ConfirmPrompt {
                confirm_id: "c".into(),
                cmd_id: Some("0001".into()),
                summary: "Press Search".into(),
                countdown_s: 30,
            }),
            1000,
        );
        m.apply(&HostEvent::Say("Found it.".into()), 2000);
        m
    }

    #[test]
    fn the_view_shows_what_the_model_holds() {
        let m = model_with_everything();
        let v = CommandView::build(&m, &["OpenAI".into()], 2000);
        // The confirmation the request waits on is what the header says.
        assert_eq!(v.status, crate::shell::feedback::WAITING);
        assert_eq!(v.problem, None);
        assert_eq!(
            v.sending.as_deref(),
            Some("Shared with OpenAI when you ask: your screen, voice and app text")
        );
        assert_eq!(v.talk_hint, "Hold Ctrl+Space to talk from any app");
        let now = v.now.clone().unwrap();
        assert_eq!(now.title, "Search for Jev");
        assert_eq!(now.elapsed, "0:02");
        assert_eq!(now.steps, vec!["… Press Search  in 2 s".to_string()]);
        let a = v.answer.clone().unwrap();
        assert_eq!(
            (a.heading.as_str(), a.text.as_str(), a.can_insert),
            ("Answer", "Found it.", true)
        );
        assert_eq!(v.recent_empty.as_deref(), Some("Nothing yet. Ask for something above."));
        assert_eq!(v.mode_index, 2); // Background
        assert_eq!(v.live_detail, "Talk while it watches and acts");
    }

    #[test]
    fn the_header_follows_the_request_with_a_meter_while_listening() {
        use crate::shell::feedback;
        let mut m = AppModel::new();
        m.apply(&HostEvent::Created(SessionInfo::default()), 0);
        assert_eq!(CommandView::build(&m, &[], 0).status, "Ready");
        m.feedback.talk_down(&ConnStatus::Ready, None, 10);
        m.feedback.level(0.45, 20);
        assert_eq!(
            CommandView::build(&m, &[], 20).status,
            format!("{}  ▮▮▮▯▯", feedback::LISTENING)
        );
        m.feedback.talk_up(30);
        assert_eq!(CommandView::build(&m, &[], 30).status, feedback::TRANSCRIBING);
        assert_eq!(meter(0.0), "▯▯▯▯▯");
        assert_eq!(meter(1.0), "▮▮▮▮▮");
        assert_eq!(meter(0.01), "▮▯▯▯▯");
    }

    #[test]
    fn the_box_says_the_mode_and_what_to_do_about_it() {
        use crate::shell::{feedback, modes};
        let mut m = AppModel::new();
        m.apply(&HostEvent::Created(SessionInfo::default()), 0);
        m.mode = Mode::DryRun;
        assert_eq!(CommandView::build(&m, &[], 0).status, "Dry-run · Ready");
        m.feedback.submitted(&ConnStatus::Ready, None, 5);
        assert_eq!(header(&m), format!("Dry-run · {}", feedback::THINKING));
        m.feedback.fail("The brain is not running", 6);
        assert_eq!(header(&m), "The brain is not running", "a failure is said as it is");
        assert!(mode_note(Mode::Background).contains("Start menu"));
        // The mode card, with two buttons.
        m.mode_card = modes::after_task(Mode::DryRun);
        let c = CommandView::build(&m, &[], 7).card.unwrap();
        assert_eq!(c.primary, modes::SWITCH_TO_DRIVE);
        assert_eq!(c.secondary.as_deref(), Some(modes::USE_BACKGROUND));
        // A model that cannot plan, on a live session: the problem row with
        // Retry (the brain starts again).
        m.model_problem = Some("The ChatGPT plan is not ready".into());
        assert_eq!(
            CommandView::build(&m, &[], 8).problem,
            Some(("The ChatGPT plan is not ready".to_string(), true))
        );
    }

    #[test]
    fn a_problem_and_recent_tasks() {
        let mut m = AppModel::new();
        m.apply(
            &HostEvent::Status(ConnStatus::Unreachable("Nothing answers on port 8765".into())),
            0,
        );
        m.set_recent(vec![RecentItem {
            task_id: "4".into(),
            title: "Open mail".into(),
            landed: true,
            started_ms: 0,
            duration_ms: 4200,
        }]);
        m.answer = Some("It failed".into());
        m.answer_is_problem = true;
        let v = CommandView::build(&m, &[], 120_000);
        assert_eq!(v.status, "Not reachable");
        assert_eq!(v.problem, Some(("Nothing answers on port 8765".to_string(), true)));
        assert_eq!(v.sending, None);
        assert_eq!(v.recent, vec!["✓ Open mail  4.2 s  2 m".to_string()]);
        assert_eq!(v.recent_empty, None);
        let a = v.answer.unwrap();
        assert_eq!(a.heading, "What happened");
        assert!(!a.can_insert);
        // Connecting shows the note without Retry.
        m.apply(&HostEvent::Status(ConnStatus::Connecting), 1);
        m.problem = Some("Starting the brain".into());
        let v = CommandView::build(&m, &[], 1);
        assert_eq!(v.problem, Some(("Starting the brain".to_string(), false)));
    }

    #[test]
    fn the_layout_follows_the_view() {
        let lines = |t: &str, w: i32| -> i32 {
            let per = (w / 6).max(1) as usize;
            (t.chars().count().div_ceil(per).max(1) as i32) * LINE
        };
        let bare = CommandView::build(&AppModel::new(), &[], 0);
        let (rows, h_bare) = layout(&bare, &lines);
        let slots: Vec<Slot> = rows.iter().map(|(s, _)| *s).collect();
        assert_eq!(
            slots,
            vec![
                Slot::Header,
                Slot::Ask,
                Slot::TalkHint,
                Slot::Live,
                Slot::Mode,
                Slot::ModeNote,
                Slot::RecentHead,
                Slot::RecentList,
                Slot::Footer
            ]
        );
        // Rows do not overlap and stay inside the width.
        for pair in rows.windows(2) {
            let a = pair[0].1;
            let b = pair[1].1;
            assert!(a[1] + a[3] <= b[1], "{pair:?}");
        }
        assert!(rows.iter().all(|(_, r)| r[0] == PAD && r[0] + r[2] == WIDTH - PAD));
        let full = CommandView::build(&model_with_everything(), &["OpenAI".into()], 2000);
        let (rows, h_full) = layout(&full, &lines);
        assert!(h_full > h_bare);
        for s in [
            Slot::Sending,
            Slot::AnswerHead,
            Slot::AnswerText,
            Slot::NowHead,
            Slot::NowSteps,
        ] {
            assert!(rows.iter().any(|(x, _)| *x == s), "{s:?}");
        }
        // A long answer is capped at six lines.
        let mut long = full.clone();
        long.answer.as_mut().unwrap().text = "x".repeat(5000);
        let (rows, _) = layout(&long, &lines);
        let t = rows.iter().find(|(s, _)| *s == Slot::AnswerText).unwrap().1;
        assert_eq!(t[3], ANSWER_LINES * LINE + 6);
    }

    #[test]
    fn buttons_map_to_actions() {
        let m = model_with_everything();
        let v = CommandView::build(&m, &[], 2000);
        assert_eq!(
            action_for(ids::SUBMIT, "  open mail ", &v, false, None),
            Some(CommandAction::Submit("open mail".into()))
        );
        assert_eq!(action_for(ids::SUBMIT, "   ", &v, false, None), None);
        assert_eq!(
            action_for(ids::COPY, "", &v, false, None),
            Some(CommandAction::CopyAnswer("Found it.".into()))
        );
        assert_eq!(
            action_for(ids::INSERT, "", &v, false, None),
            Some(CommandAction::InsertAnswer("Found it.".into()))
        );
        assert_eq!(
            action_for(ids::LIVE, "", &v, true, None),
            Some(CommandAction::SetLive(true))
        );
        assert_eq!(
            action_for(ids::MODE, "", &v, false, Some(1)),
            Some(CommandAction::SetMode(Mode::Guide))
        );
        assert_eq!(
            action_for(ids::MODE, "", &v, false, Some(3)),
            Some(CommandAction::DriveLocked)
        );
        let mut allowed = v.clone();
        allowed.drive_allowed = true;
        assert_eq!(
            action_for(ids::MODE, "", &allowed, false, Some(3)),
            Some(CommandAction::SetMode(Mode::Drive))
        );
        assert_eq!(action_for(ids::MODE, "", &v, false, None), None);
        assert_eq!(action_for(ids::STOP, "", &v, false, None), Some(CommandAction::Stop));
        assert_eq!(
            action_for(ids::SEE_ALL, "", &v, false, None),
            Some(CommandAction::History)
        );
        assert_eq!(
            action_for(ids::GEAR, "", &v, false, None),
            Some(CommandAction::Settings)
        );
        assert_eq!(action_for(ids::QUIT, "", &v, false, None), Some(CommandAction::Quit));
        assert_eq!(action_for(9999, "", &v, false, None), None);
    }
}
