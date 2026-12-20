//! History: tasks by day, each action with its six clocks (See, Send,
//! Think, Act, App, Check) and "waited for you" stripes, Replay in Dry-run
//! and Copy log (Mac `HistoryView.swift`, 780 x 520).
//!
//! The window draws [`HistoryTask`]s: P0 maps the store's `TaskRecord`s to
//! them (P2 owns the history file and its retention).

use crate::contracts::{HostCommand, TaskActionKind};

/// One action of a task.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistoryStep {
    /// The command line (`click 412 220`).
    pub line: String,
    /// What it did, in words.
    pub text: String,
    pub ok: bool,
    /// See, Send, Think, Act, App, Check in ms (clock.report).
    pub clocks: [u32; 6],
    /// Time spent waiting for the user's confirmation (inside Act).
    pub waited_ms: u64,
}

impl HistoryStep {
    pub fn total_ms(&self) -> u64 {
        self.clocks.iter().map(|c| *c as u64).sum()
    }
}

/// One task as History shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistoryTask {
    pub id: String,
    pub title: String,
    /// active | queued | done | stopped
    pub state: String,
    /// The mode it ran in (`dry-run`, `drive`, ...).
    pub mode: String,
    /// Unix ms.
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    pub notes: Vec<String>,
    pub steps: Vec<HistoryStep>,
    /// The brain's id of this task while it can be acted on (this
    /// session's active or queued tasks); None for every other.
    pub live_id: Option<String>,
}

impl HistoryTask {
    pub fn duration_ms(&self, now_ms: u64) -> u64 {
        self.ended_ms.unwrap_or(now_ms).saturating_sub(self.started_ms)
    }

    pub fn landed(&self) -> bool {
        self.state == "done"
    }

    pub fn waited_ms(&self) -> u64 {
        self.steps.iter().map(|s| s.waited_ms).sum()
    }
}

pub const CLOCK_NAMES: [&str; 6] = ["See", "Send", "Think", "Act", "App", "Check"];
/// The bar colours (0xRRGGBB), as the Mac's: gray, light gray, green, light
/// green, blue, light blue.
pub const CLOCK_COLORS: [u32; 6] = [0x8A8F98, 0xC5C8CE, 0x2E9E6B, 0x86CDA8, 0x3B8BEB, 0x9EC5F2];
/// The "waited for you" stripes.
pub const WAITED_COLOR: u32 = 0xE0A030;
pub const WAITED_LABEL: &str = "Waited for you";

/// "4.2 s", "12 s", "3 min", "2 h".
pub fn format_duration(ms: u64) -> String {
    let s = ms as f64 / 1000.0;
    if s < 10.0 {
        format!("{s:.1} s")
    } else if s < 60.0 {
        format!("{s:.0} s")
    } else if s < 3600.0 {
        format!("{:.0} min", s / 60.0)
    } else {
        format!("{:.0} h", s / 3600.0)
    }
}

/// Tasks whose title contains `query` (any case); all for an empty query.
pub fn filter<'a>(tasks: &'a [HistoryTask], query: &str) -> Vec<&'a HistoryTask> {
    let term = query.trim().to_lowercase();
    tasks
        .iter()
        .filter(|t| term.is_empty() || t.title.to_lowercase().contains(&term))
        .collect()
}

const DAY_MS: i64 = 86_400_000;

/// The local day number of a unix-ms time, `offset_min` east of UTC.
fn local_day(ms: u64, offset_min: i32) -> i64 {
    (ms as i64 + offset_min as i64 * 60_000).div_euclid(DAY_MS)
}

/// (year, month 1-12, day) of a day number since 1970-01-01.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// "Today", "Yesterday" or "19 Dec".
pub fn day_name(ms: u64, now_ms: u64, offset_min: i32) -> String {
    let (d, today) = (local_day(ms, offset_min), local_day(now_ms, offset_min));
    match today - d {
        0 => "Today".into(),
        1 => "Yesterday".into(),
        _ => {
            let (_, m, day) = civil(d);
            format!("{day} {}", MONTHS[(m - 1) as usize])
        }
    }
}

/// "14:05", local time.
pub fn time_of_day(ms: u64, offset_min: i32) -> String {
    let local = (ms as i64 + offset_min as i64 * 60_000).rem_euclid(DAY_MS) / 60_000;
    format!("{:02}:{:02}", local / 60, local % 60)
}

/// The list's sections: Today, Yesterday, Earlier (empty ones left out),
/// tasks in the order given.
pub fn groups<'a>(
    tasks: &[&'a HistoryTask],
    now_ms: u64,
    offset_min: i32,
) -> Vec<(&'static str, Vec<&'a HistoryTask>)> {
    let today = local_day(now_ms, offset_min);
    let mut out: [(&'static str, Vec<&'a HistoryTask>); 3] =
        [("Today", vec![]), ("Yesterday", vec![]), ("Earlier", vec![])];
    for t in tasks {
        let i = match today - local_day(t.started_ms, offset_min) {
            0 => 0,
            1 => 1,
            _ => 2,
        };
        out[i].1.push(t);
    }
    out.into_iter().filter(|(_, v)| !v.is_empty()).collect()
}

/// The task on the right: the selected one if it is listed, else the first
/// finished one, else the first.
pub fn detail_task<'a>(visible: &[&'a HistoryTask], selection: Option<&str>) -> Option<&'a HistoryTask> {
    visible
        .iter()
        .find(|t| Some(t.id.as_str()) == selection)
        .or_else(|| visible.iter().find(|t| t.state != "active"))
        .or_else(|| visible.first())
        .copied()
}

/// "Today 14:05 · Drive · 6 actions · 12.4 s, 3.0 s of it waiting for you".
pub fn meta(t: &HistoryTask, now_ms: u64, offset_min: i32) -> String {
    let mode = t
        .mode
        .split('-')
        .map(|w| {
            let mut c = w.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect::<String>())
                .unwrap_or_default()
        })
        .collect::<Vec<_>>()
        .join("-");
    let actions = if t.steps.len() == 1 {
        "1 action".to_string()
    } else {
        format!("{} actions", t.steps.len())
    };
    let mut s = format!(
        "{} {} · {mode} · {actions} · {:.1} s",
        day_name(t.started_ms, now_ms, offset_min),
        time_of_day(t.started_ms, offset_min),
        t.duration_ms(now_ms) as f64 / 1000.0
    );
    let waited = t.waited_ms();
    if waited > 0 {
        s.push_str(&format!(", {:.1} s of it waiting for you", waited as f64 / 1000.0));
    }
    s
}

/// One piece of an action's bar, in pixels from its left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    pub clock: usize,
    pub x: f64,
    pub w: f64,
    /// Drawn as "waited for you" stripes.
    pub waited: bool,
}

/// The six clocks of `s` as bar pieces on `width` px, every bar on the
/// same scale (`scale_ms`, the task's longest action). Act shows its waited
/// part as stripes at its end; a clock that ran shows at least 1.5 px.
pub fn bar_segments(s: &HistoryStep, scale_ms: u64, width: f64) -> Vec<Segment> {
    let scale = scale_ms.max(1) as f64;
    let mut out = Vec::new();
    let mut x = 0.0;
    for (i, v) in s.clocks.iter().enumerate() {
        let w = *v as f64 / scale * width;
        if w <= 0.0 {
            continue;
        }
        if i == 3 && s.waited_ms > 0 {
            let ww = (s.waited_ms as f64 / scale * width).min(w);
            let solid = (w - ww).max(1.0);
            out.push(Segment {
                clock: i,
                x,
                w: solid,
                waited: false,
            });
            out.push(Segment {
                clock: i,
                x: x + solid,
                w: ww,
                waited: true,
            });
            x += solid + ww + 1.0;
        } else {
            let w = w.max(1.5);
            out.push(Segment {
                clock: i,
                x,
                w,
                waited: false,
            });
            x += w + 1.0;
        }
    }
    out
}

/// The longest action of a task: the bars' common scale.
pub fn scale_ms(t: &HistoryTask) -> u64 {
    t.steps.iter().map(HistoryStep::total_ms).max().unwrap_or(1).max(1)
}

/// "See 120 ms  Send 40 ms ..." for an action's tooltip and screen readers.
pub fn clocks_text(s: &HistoryStep) -> String {
    CLOCK_NAMES
        .iter()
        .zip(s.clocks)
        .map(|(n, v)| format!("{n} {v} ms"))
        .collect::<Vec<_>>()
        .join("  ")
}

/// Copy log: one line per action, "line<TAB>1.23 s".
pub fn copy_log(t: &HistoryTask) -> String {
    t.steps
        .iter()
        .map(|s| format!("{}\t{:.2} s", s.line, s.total_ms() as f64 / 1000.0))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Replay in Dry-run: the title again, as a replay (never remembered:
/// it may be model text). The caller switches the mode to Dry-run first.
pub fn replay_command(t: &HistoryTask) -> HostCommand {
    HostCommand::SendText {
        text: t.title.clone(),
        replay: true,
        spoken: false,
        pointer: None,
    }
}

/// History's task buttons, in order: Run now (task.activate: stops what
/// runs and starts this one), Mark done (task.finish) and Dismiss
/// (task.dismiss: closed as stopped).
pub const TASK_ACTIONS: [(TaskActionKind, &str); 3] = [
    (TaskActionKind::Activate, "Run now"),
    (TaskActionKind::Finish, "Mark done"),
    (TaskActionKind::Dismiss, "Dismiss"),
];

/// Which of [`TASK_ACTIONS`] apply to `t`: a queued task can run now or be
/// dismissed, the active one marked done or dismissed; none for a task of
/// an earlier session or one that ended.
pub fn task_actions(t: &HistoryTask) -> Vec<TaskActionKind> {
    if t.live_id.is_none() {
        return Vec::new();
    }
    match t.state.as_str() {
        "queued" => vec![TaskActionKind::Activate, TaskActionKind::Dismiss],
        "active" => vec![TaskActionKind::Finish, TaskActionKind::Dismiss],
        _ => Vec::new(),
    }
}

/// The command for `kind` on `t` (None when it does not apply).
pub fn task_command(t: &HistoryTask, kind: TaskActionKind) -> Option<HostCommand> {
    if !task_actions(t).contains(&kind) {
        return None;
    }
    Some(HostCommand::TaskAction {
        kind,
        task_id: t.live_id.clone()?,
    })
}

/// The status line after a task button.
pub fn task_action_line(kind: TaskActionKind) -> &'static str {
    match kind {
        TaskActionKind::Activate => "Asked Freefall to run this task now.",
        TaskActionKind::Finish => "Marked as done.",
        TaskActionKind::Dismiss => "Dismissed.",
    }
}

/// A list row: a day heading or a task (index into the filtered list).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListRow {
    Heading(&'static str),
    Task(usize),
}

/// The left list: headings and tasks, and each task's line text.
pub fn list_rows(visible: &[&HistoryTask], now_ms: u64, offset_min: i32) -> Vec<(ListRow, String)> {
    let mut rows = Vec::new();
    for (name, tasks) in groups(visible, now_ms, offset_min) {
        rows.push((ListRow::Heading(name), name.to_uppercase()));
        for t in tasks {
            let i = visible.iter().position(|v| std::ptr::eq(*v, t)).unwrap_or(0);
            let mark = match t.state.as_str() {
                "active" => "\u{25B6}",
                "done" => "\u{2713}",
                _ => "\u{2717}",
            };
            rows.push((
                ListRow::Task(i),
                format!(
                    "{mark} {}   {} · {}",
                    t.title,
                    time_of_day(t.started_ms, offset_min),
                    format_duration(t.duration_ms(now_ms))
                ),
            ));
        }
    }
    rows
}

/// Puts text on the clipboard.
pub type CopyText = Box<dyn Fn(&str) -> Result<(), String>>;

/// What History needs from the app.
pub struct HistoryCallbacks {
    /// The tasks now (read again on Refresh and after a replay); None
    /// when the app cannot answer now, so the list shown stays.
    pub tasks: Box<dyn Fn() -> Option<Vec<HistoryTask>>>,
    /// Replay in Dry-run: switch to Dry-run and send [`replay_command`].
    pub replay: Box<dyn Fn(HostCommand)>,
    /// To the session as it is (the task buttons' [`task_command`]).
    pub send: Box<dyn Fn(HostCommand)>,
    /// Copy text to the clipboard (P3 `copy_text`).
    pub copy: CopyText,
    /// Minutes east of UTC, for Today and Yesterday.
    pub utc_offset_min: i32,
    pub now_ms: Box<dyn Fn() -> u64>,
    pub see_freefall: bool,
}

/// Reloads the History window if it is open (P0 calls it on task.updated
/// and clock.report).
#[cfg(windows)]
pub fn refresh_history() {
    win::refresh()
}

/// Opens (or brings forward) the History window.
#[cfg(windows)]
pub fn open_history(parent: Option<windows::Win32::Foundation::HWND>, cb: HistoryCallbacks) -> Result<(), String> {
    win::open(parent, cb)
}

#[cfg(windows)]
mod win {
    use std::cell::Cell;

    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::HDC;

    use super::super::win::{self as w, Page};
    use super::*;

    const ID_SEARCH: u16 = 20;
    const ID_LIST: u16 = 21;
    const ID_REPLAY: u16 = 22;
    const ID_COPY: u16 = 23;
    const ID_STATUS: u16 = 24;
    const ID_REFRESH: u16 = 25;
    /// The task buttons, one per [`TASK_ACTIONS`] entry.
    const ID_TASK: u16 = 30;
    const EN_CHANGE: u16 = 0x0300;
    const LBN_SELCHANGE: u16 = 1;
    const LEFT: i32 = 250;
    const ROW_H: i32 = 46;

    thread_local! {
        static OPEN: Cell<isize> = const { Cell::new(0) };
    }

    struct History {
        cb: HistoryCallbacks,
        tasks: Vec<HistoryTask>,
        query: String,
        rows: Vec<ListRow>,
        selection: Option<String>,
        scroll: i32,
    }

    impl History {
        fn visible(&self) -> Vec<&HistoryTask> {
            filter(&self.tasks, &self.query)
        }

        fn reload(&mut self, hwnd: HWND) {
            if let Some(tasks) = (self.cb.tasks)() {
                self.tasks = tasks;
            }
            let now = (self.cb.now_ms)();
            let rows = list_rows(&self.visible(), now, self.cb.utc_offset_min);
            let list = w::item(hwnd, ID_LIST);
            w::list_clear(list);
            for (_, text) in &rows {
                w::list_add(list, text);
            }
            self.rows = rows.into_iter().map(|(r, _)| r).collect();
            let sel = self.current().map(|t| t.id.clone());
            if let Some(id) = &sel {
                let vis = self.visible();
                if let Some(i) = self
                    .rows
                    .iter()
                    .position(|r| matches!(r, ListRow::Task(j) if vis[*j].id == *id))
                {
                    w::list_select(list, i);
                }
            }
            self.selection = sel;
            self.buttons(hwnd);
            w::invalidate(hwnd);
        }

        /// Enables what applies to the task shown.
        fn buttons(&self, hwnd: HWND) {
            let t = self.current();
            w::enable(w::item(hwnd, ID_REPLAY), t.is_some());
            w::enable(w::item(hwnd, ID_COPY), t.is_some());
            let can = t.map(task_actions).unwrap_or_default();
            for (i, (kind, _)) in TASK_ACTIONS.iter().enumerate() {
                w::enable(w::item(hwnd, ID_TASK + i as u16), can.contains(kind));
            }
        }

        fn current(&self) -> Option<&HistoryTask> {
            detail_task(&self.visible(), self.selection.as_deref())
        }
    }

    impl Page for History {
        fn command(&mut self, hwnd: HWND, id: u16, code: u16) {
            match (id, code) {
                (2, _) => w::close(hwnd), // Esc (IDCANCEL)
                (ID_REFRESH, _) => self.reload(hwnd),
                (ID_SEARCH, EN_CHANGE) => {
                    self.query = w::get_text(w::item(hwnd, ID_SEARCH));
                    self.selection = None;
                    self.reload(hwnd);
                }
                (ID_LIST, LBN_SELCHANGE) => {
                    if let Some(ListRow::Task(i)) =
                        w::list_selected(w::item(hwnd, ID_LIST)).and_then(|i| self.rows.get(i))
                    {
                        self.selection = self.visible().get(*i).map(|t| t.id.clone());
                        self.scroll = 0;
                        self.buttons(hwnd);
                        w::invalidate(hwnd);
                    }
                }
                (ID_REPLAY, _) => {
                    if let Some(t) = self.current() {
                        (self.cb.replay)(replay_command(t));
                        w::set_text(w::item(hwnd, ID_STATUS), "Replaying in Dry-run.");
                    }
                }
                (id, _) if (ID_TASK..ID_TASK + TASK_ACTIONS.len() as u16).contains(&id) => {
                    let kind = TASK_ACTIONS[(id - ID_TASK) as usize].0;
                    if let Some(c) = self.current().and_then(|t| task_command(t, kind)) {
                        (self.cb.send)(c);
                        w::set_text(w::item(hwnd, ID_STATUS), task_action_line(kind));
                    }
                }
                (ID_COPY, _) => {
                    if let Some(t) = self.current() {
                        let msg = match (self.cb.copy)(&copy_log(t)) {
                            Ok(()) => "Log copied.".to_string(),
                            Err(e) => format!("Could not copy: {e}"),
                        };
                        w::set_text(w::item(hwnd, ID_STATUS), &msg);
                    }
                }
                _ => {}
            }
        }

        fn wheel(&mut self, hwnd: HWND, delta: i32) {
            self.scroll = (self.scroll - delta / 120 * ROW_H).max(0);
            w::invalidate(hwnd);
        }

        fn paint(&mut self, hwnd: HWND, hdc: HDC) {
            let client = w::client_rect(hwnd);
            let mut p = w::Painter::new(hdc, w::dpi_scale(hwnd));
            let right = client.right - p.px(16);
            let left = p.px(LEFT + 16);
            p.fill(
                RECT {
                    left: p.px(LEFT),
                    top: 0,
                    right: client.right,
                    bottom: client.bottom,
                },
                0xFFFFFF,
            );
            let now = (self.cb.now_ms)();
            let Some(t) = self.current().cloned() else {
                let text = if self.query.trim().is_empty() {
                    "No tasks yet"
                } else {
                    "No tasks match your search"
                };
                p.text(text, left, p.px(20), right, p.px(44), 0x5F6368, false);
                return;
            };
            let mut y = p.px(16) - self.scroll;
            p.text(&t.title, left, y, right, y + p.px(26), 0x202124, true);
            y += p.px(28);
            p.text(
                &meta(&t, now, self.cb.utc_offset_min),
                left,
                y,
                right,
                y + p.px(18),
                0x5F6368,
                false,
            );
            y += p.px(26);
            if !t.notes.is_empty() {
                let h = p.px(44);
                p.fill(
                    RECT {
                        left,
                        top: y,
                        right,
                        bottom: y + h,
                    },
                    0xF1F3F4,
                );
                p.text(
                    &t.notes.join(" "),
                    left + p.px(8),
                    y + p.px(4),
                    right - p.px(8),
                    y + h - p.px(4),
                    0x3C4043,
                    false,
                );
                y += h + p.px(10);
            }
            // Legend.
            let mut x = left;
            for (i, name) in CLOCK_NAMES.iter().enumerate() {
                p.fill(
                    RECT {
                        left: x,
                        top: y + p.px(4),
                        right: x + p.px(8),
                        bottom: y + p.px(12),
                    },
                    CLOCK_COLORS[i],
                );
                p.text(name, x + p.px(11), y, x + p.px(60), y + p.px(16), 0x5F6368, false);
                x += p.px(54);
            }
            p.hatch(
                RECT {
                    left: x,
                    top: y + p.px(4),
                    right: x + p.px(8),
                    bottom: y + p.px(12),
                },
                WAITED_COLOR,
            );
            p.text(
                WAITED_LABEL,
                x + p.px(11),
                y,
                x + p.px(120),
                y + p.px(16),
                0x5F6368,
                false,
            );
            y += p.px(26);
            // Actions.
            let scale = scale_ms(&t);
            let bar_w = 230.0;
            for (n, s) in t.steps.iter().enumerate() {
                if y > client.bottom - p.px(50) {
                    break;
                }
                if y + p.px(ROW_H) > 0 {
                    p.text(
                        &(n + 1).to_string(),
                        left,
                        y,
                        left + p.px(16),
                        y + p.px(16),
                        0x80868B,
                        false,
                    );
                    p.text(
                        &s.line,
                        left + p.px(20),
                        y,
                        left + p.px(190),
                        y + p.px(16),
                        0x202124,
                        false,
                    );
                    p.text(
                        &s.text,
                        left + p.px(20),
                        y + p.px(17),
                        left + p.px(190),
                        y + p.px(33),
                        0x80868B,
                        false,
                    );
                    let (mark, color) = if s.ok {
                        ("\u{2713}", 0x2E9E6B)
                    } else {
                        ("\u{2717}", 0xD93025)
                    };
                    p.text(mark, left + p.px(194), y, left + p.px(208), y + p.px(16), color, true);
                    let bx = left + p.px(212);
                    for seg in bar_segments(s, scale, bar_w) {
                        let r = RECT {
                            left: bx + p.pxf(seg.x),
                            top: y + p.px(3),
                            right: bx + p.pxf(seg.x + seg.w).max(bx + p.pxf(seg.x) + 1),
                            bottom: y + p.px(13),
                        };
                        if seg.waited {
                            p.hatch(r, WAITED_COLOR)
                        } else {
                            p.fill(r, CLOCK_COLORS[seg.clock])
                        }
                    }
                    if s.waited_ms > 0 {
                        let text = format!("waited {:.1} s for you", s.waited_ms as f64 / 1000.0);
                        p.text(
                            &text,
                            bx,
                            y + p.px(16),
                            bx + p.px(230),
                            y + p.px(30),
                            WAITED_COLOR,
                            false,
                        );
                    }
                    let total = format!("{:.2} s", s.total_ms() as f64 / 1000.0);
                    p.text_right(&total, right - p.px(64), y, right, y + p.px(16), 0x202124, true);
                }
                y += p.px(ROW_H);
            }
        }

        fn destroyed(&mut self) {
            OPEN.with(|o| o.set(0));
        }
    }

    /// Reloads an open History window (after a task update).
    pub fn refresh() {
        if let Some(h) = OPEN.with(|o| w::live(o.get())) {
            w::with_page::<History>(h, |p| p.reload(h));
        }
    }

    pub fn open(parent: Option<HWND>, cb: HistoryCallbacks) -> Result<(), String> {
        if let Some(h) = OPEN.with(|o| w::live(o.get())) {
            w::bring_forward(h);
            return Ok(());
        }
        let see = cb.see_freefall;
        let page = Box::new(History {
            cb,
            tasks: Vec::new(),
            query: String::new(),
            rows: Vec::new(),
            selection: None,
            scroll: 0,
        });
        let hwnd = w::open_window(parent, "History", 780, 520, see, page, &mut |hwnd, f| {
            f.edit(hwnd, "", 12, 12, LEFT - 24, 24, ID_SEARCH, false);
            w::set_cue(w::item(hwnd, ID_SEARCH), "Search tasks");
            f.listbox(hwnd, 12, 44, LEFT - 24, 440, ID_LIST);
            f.button(hwnd, "Replay in Dry-run", LEFT + 16, 440, 150, 30, ID_REPLAY, false);
            f.button(hwnd, "Copy log", LEFT + 176, 440, 100, 30, ID_COPY, false);
            f.button(hwnd, "Refresh", LEFT + 286, 440, 90, 30, ID_REFRESH, false);
            f.label(hwnd, "", LEFT + 386, 446, 140, 34, ID_STATUS, false);
            for (i, (_, label)) in TASK_ACTIONS.iter().enumerate() {
                let x = LEFT + 16 + i as i32 * 110;
                f.button(hwnd, label, x, 476, 100, 28, ID_TASK + i as u16, false);
            }
        })?;
        OPEN.with(|o| o.set(hwnd.0 as isize));
        w::with_page::<History>(hwnd, |h| h.reload(hwnd));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400_000;
    // 2026-12-20 12:00 UTC
    const NOW: u64 = 1_797_768_000_000;

    fn task(id: &str, title: &str, state: &str, started: u64) -> HistoryTask {
        HistoryTask {
            id: id.into(),
            title: title.into(),
            state: state.into(),
            mode: "dry-run".into(),
            started_ms: started,
            ended_ms: Some(started + 12_400),
            ..Default::default()
        }
    }

    #[test]
    fn days_and_times_follow_the_local_clock() {
        assert_eq!(civil(0), (1970, 1, 1));
        assert_eq!(civil(local_day(NOW, 0)), (2026, 12, 20));
        assert_eq!(day_name(NOW - 3_600_000, NOW, 0), "Today");
        assert_eq!(day_name(NOW - DAY, NOW, 0), "Yesterday");
        assert_eq!(day_name(NOW - 3 * DAY, NOW, 0), "17 Dec");
        assert_eq!(time_of_day(NOW, 0), "12:00");
        assert_eq!(time_of_day(NOW, 330), "17:30");
        // 23:30 UTC yesterday is today at UTC+1.
        let late = NOW - 12 * 3_600_000 - 30 * 60_000;
        assert_eq!(day_name(late, NOW, 0), "Yesterday");
        assert_eq!(day_name(late, NOW, 60), "Today");
    }

    #[test]
    fn tasks_group_by_day_and_filter_by_title() {
        let tasks = vec![
            task("a", "Open Notepad", "done", NOW - 1000),
            task("b", "Send the report", "stopped", NOW - DAY),
            task("c", "Find a flight", "done", NOW - 9 * DAY),
            task("d", "open the mail", "active", NOW - 10),
        ];
        let all = filter(&tasks, "");
        let g = groups(&all, NOW, 0);
        assert_eq!(
            g.iter().map(|(n, v)| (*n, v.len())).collect::<Vec<_>>(),
            vec![("Today", 2), ("Yesterday", 1), ("Earlier", 1)]
        );
        let open = filter(&tasks, "  OPEN ");
        assert_eq!(open.len(), 2);
        assert_eq!(groups(&open, NOW, 0).len(), 1);
        assert!(filter(&tasks, "zzz").is_empty());
        // The detail: the selection, else the first finished, else the first.
        assert_eq!(detail_task(&all, Some("c")).unwrap().id, "c");
        assert_eq!(detail_task(&all, Some("gone")).unwrap().id, "a");
        let active = filter(&tasks[3..], "");
        assert_eq!(detail_task(&active, None).unwrap().id, "d");
        assert!(detail_task(&[], None).is_none());
        let rows = list_rows(&all, NOW, 0);
        assert_eq!(rows[0].0, ListRow::Heading("Today"));
        assert_eq!(rows[1].0, ListRow::Task(0));
        assert!(rows[1].1.contains("Open Notepad") && rows[1].1.contains("12 s"));
        assert_eq!(rows.len(), 4 + 3);
    }

    #[test]
    fn six_clocks_share_one_scale_and_waiting_is_striped() {
        let step = HistoryStep {
            line: "click 10 20".into(),
            text: "Clicked Send".into(),
            ok: true,
            clocks: [100, 50, 400, 300, 0, 150],
            waited_ms: 200,
        };
        assert_eq!(step.total_ms(), 1000);
        let segs = bar_segments(&step, 1000, 230.0);
        // App ran 0 ms: no piece.
        assert!(segs.iter().all(|s| s.clock != 4));
        let act: Vec<_> = segs.iter().filter(|s| s.clock == 3).collect();
        assert_eq!(act.len(), 2);
        assert!(!act[0].waited && act[1].waited);
        assert!((act[0].w + act[1].w - 69.0).abs() < 1e-9);
        assert!((act[1].w - 46.0).abs() < 1e-9);
        // In order, never overlapping, within the width plus the 1 px gaps.
        for p in segs.windows(2) {
            assert!(p[1].x >= p[0].x + p[0].w - 1e-9);
        }
        let end = segs.last().map(|s| s.x + s.w).unwrap();
        assert!(end <= 230.0 + 6.0);
        // A tiny clock still shows.
        let tiny = HistoryStep {
            clocks: [1, 0, 0, 0, 0, 0],
            ..Default::default()
        };
        assert_eq!(bar_segments(&tiny, 100_000, 230.0)[0].w, 1.5);
        // Waiting longer than Act (clock skew) never overflows Act.
        let odd = HistoryStep {
            clocks: [0, 0, 0, 100, 0, 0],
            waited_ms: 900,
            ..Default::default()
        };
        let s = bar_segments(&odd, 100, 100.0);
        assert!(s[1].w <= 100.0);
        assert!(clocks_text(&step).starts_with("See 100 ms  Send 50 ms"));
    }

    #[test]
    fn meta_copy_log_and_replay() {
        let mut t = task("a", "Pay the bill", "done", NOW - 60_000);
        t.mode = "drive".into();
        t.steps = vec![
            HistoryStep {
                line: "click 1 2".into(),
                clocks: [100, 0, 1000, 200, 0, 0],
                waited_ms: 3000,
                ok: true,
                ..Default::default()
            },
            HistoryStep {
                line: "type hi".into(),
                clocks: [0, 0, 0, 0, 0, 250],
                ..Default::default()
            },
        ];
        assert_eq!(
            meta(&t, NOW, 0),
            "Today 11:59 · Drive · 2 actions · 12.4 s, 3.0 s of it waiting for you"
        );
        t.mode = "dry-run".into();
        assert!(meta(&t, NOW, 0).contains("Dry-Run"));
        assert_eq!(copy_log(&t), "click 1 2\t1.30 s\ntype hi\t0.25 s");
        assert_eq!(scale_ms(&t), 1300);
        match replay_command(&t) {
            HostCommand::SendText {
                text,
                replay,
                spoken,
                pointer,
            } => {
                assert_eq!(text, "Pay the bill");
                assert!(replay && !spoken && pointer.is_none());
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(format_duration(4_200), "4.2 s");
        assert_eq!(format_duration(42_000), "42 s");
        assert_eq!(format_duration(180_000), "3 min");
        assert_eq!(format_duration(7_200_000), "2 h");
        let running = HistoryTask {
            ended_ms: None,
            started_ms: NOW - 5_000,
            ..t.clone()
        };
        assert_eq!(running.duration_ms(NOW), 5_000);
        assert!(!running.landed() || running.state == "done");
    }

    #[test]
    fn task_buttons_act_only_on_this_sessions_open_tasks() {
        let mut t = task("t1", "Write the report", "active", NOW);
        assert!(task_actions(&t).is_empty(), "no brain id: an earlier session");
        assert_eq!(task_command(&t, TaskActionKind::Finish), None);
        t.live_id = Some("7".into());
        assert_eq!(task_actions(&t), vec![TaskActionKind::Finish, TaskActionKind::Dismiss]);
        assert_eq!(
            task_command(&t, TaskActionKind::Finish),
            Some(HostCommand::TaskAction {
                kind: TaskActionKind::Finish,
                task_id: "7".into()
            }),
            "the brain's id, not the book's"
        );
        assert_eq!(task_command(&t, TaskActionKind::Activate), None, "already running");
        t.state = "queued".into();
        assert_eq!(
            task_actions(&t),
            vec![TaskActionKind::Activate, TaskActionKind::Dismiss]
        );
        t.state = "done".into();
        assert!(task_actions(&t).is_empty());
        assert_eq!(TASK_ACTIONS.len(), 3);
    }
}
