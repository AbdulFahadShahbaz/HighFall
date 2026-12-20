//! History (F16, UI-15): every task with its steps and their six clocks,
//! kept in `%APPDATA%\Freefall\history.json` with the Mac's retention.
//! Port of TaskBook / HistoryStore in FreefallApp/AppState.swift.
//!
//! The brain numbers tasks and commands from 1 in every session, so each
//! record carries the run `<session>/<task id>`, and events of one session
//! never land on a record of another. [`TaskBook::begin_session`] starts a
//! session (on every session.created).
//!
//! Times are Unix milliseconds (wall clock: the records outlive the process).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use crate::contracts::{ClockReport, TaskUpdate};

/// Finished records kept (plus this session's unfinished ones).
pub const KEEP: usize = 200;

/// One executed command and its six clocks (ms), plus the time it waited
/// for the user's confirmation inside Act.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct StepRecord {
    pub cmd_id: String,
    /// The command line, when the host reported it ("click 712 116").
    pub line: String,
    /// Observe: capturing the screen.
    pub see: u32,
    /// Network: frame to the brain.
    pub send: u32,
    /// Inference: the model planning.
    pub think: u32,
    /// Dispatch: posting the input.
    pub act: u32,
    /// The app reacting.
    pub app: u32,
    /// Feedback: checking the result.
    pub check: u32,
    /// A clock.report arrived for this step.
    pub clocked: bool,
    pub waited_ms: u64,
}

impl StepRecord {
    pub fn total_ms(&self) -> u64 {
        [self.see, self.send, self.think, self.act, self.app, self.check]
            .iter()
            .map(|&v| v as u64)
            .sum()
    }

    /// The six clocks with their labels, as History shows them.
    pub fn clocks(&self) -> [(&'static str, u32); 6] {
        [
            ("See", self.see),
            ("Send", self.send),
            ("Think", self.think),
            ("Act", self.act),
            ("App", self.app),
            ("Check", self.check),
        ]
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TaskRecord {
    /// Assigned when the app first sees the task.
    pub id: String,
    /// `<session>/<task id>`.
    pub run: Option<String>,
    pub title: String,
    /// active | queued | done | stopped (as the brain says).
    pub state: String,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    /// The mode it ran in (`dry-run`, `background` ...).
    pub mode: String,
    pub notes: Vec<String>,
    pub steps: Vec<StepRecord>,
    /// user or model.
    pub origin: Option<String>,
}

impl TaskRecord {
    pub fn finished(&self) -> bool {
        self.state == "done" || self.state == "stopped"
    }

    /// Seconds it ran (until `now_ms` when still running).
    pub fn duration_s(&self, now_ms: u64) -> f64 {
        self.ended_ms.unwrap_or(now_ms).saturating_sub(self.started_ms) as f64 / 1000.0
    }

    pub fn landed(&self) -> bool {
        self.state == "done"
    }
}

/// The task history.
#[derive(Debug, Default)]
pub struct TaskBook {
    pub tasks: Vec<TaskRecord>,
    path: Option<PathBuf>,
    session: String,
    mode: String,
    /// Local time offset from UTC, for grouping by day.
    utc_offset_min: i32,
}

static SESSIONS: AtomicU64 = AtomicU64::new(0);

fn unique(prefix: &str, now_ms: u64) -> String {
    let n = SESSIONS.fetch_add(1, Ordering::SeqCst);
    format!("{prefix}{now_ms:x}-{:x}-{n:x}", std::process::id())
}

impl TaskBook {
    /// The history at `p` (empty when missing or unreadable). Nothing is
    /// written until [`TaskBook::save`].
    pub fn load(p: &Path) -> TaskBook {
        let tasks = std::fs::read(p)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<TaskRecord>>(&b).ok())
            .unwrap_or_default();
        TaskBook {
            tasks,
            path: Some(p.to_path_buf()),
            ..TaskBook::default()
        }
    }

    /// A book that is never saved (`--self-test`).
    pub fn in_memory() -> TaskBook {
        TaskBook::default()
    }

    pub fn set_utc_offset_min(&mut self, m: i32) {
        self.utc_offset_min = m;
    }

    /// A new brain session started (session.created) in `mode`: task and
    /// command ids start again from here.
    pub fn begin_session(&mut self, mode: &str, now_ms: u64) {
        self.session = unique("s", now_ms);
        self.mode = mode.to_string();
    }

    /// The mode changes take effect at the next session; this one records it.
    pub fn set_mode(&mut self, mode: &str) {
        self.mode = mode.to_string();
    }

    fn run_key(&self, task: &str) -> String {
        format!("{}/{task}", self.session)
    }

    fn in_session(&self, t: &TaskRecord) -> bool {
        let prefix = self.run_key("");
        t.run.as_deref().is_some_and(|r| r.starts_with(&prefix))
    }

    /// Apply a task update: a task first seen in this session gets a new
    /// record, even when an older run had the same task id.
    pub fn on_task(&mut self, u: &TaskUpdate, now_ms: u64) {
        let key = self.run_key(&u.task_id);
        let ends = u.state == "done" || u.state == "stopped";
        if let Some(t) = self.tasks.iter_mut().find(|t| t.run.as_deref() == Some(key.as_str())) {
            t.state = u.state.clone();
            if !u.title.is_empty() {
                t.title = u.title.clone();
            }
            if !u.notes.is_empty() {
                t.notes = u.notes.clone();
            }
            if u.origin.is_some() {
                t.origin = u.origin.clone();
            }
            if ends && t.ended_ms.is_none() {
                t.ended_ms = Some(now_ms);
            }
        } else {
            self.tasks.insert(
                0,
                TaskRecord {
                    id: unique("t", now_ms),
                    run: Some(key),
                    title: u.title.clone(),
                    state: u.state.clone(),
                    started_ms: now_ms,
                    ended_ms: ends.then_some(now_ms),
                    mode: self.mode.clone(),
                    notes: u.notes.clone(),
                    steps: vec![],
                    origin: u.origin.clone(),
                },
            );
        }
        self.retain();
    }

    /// Keep the newest 200 finished records and this session's unfinished
    /// runs. An unfinished record of an earlier session never finishes, so
    /// it counts toward the 200.
    pub fn retain(&mut self) {
        let prefix = self.run_key("");
        let mut kept = 0;
        self.tasks.retain(|t| {
            let live = (t.state == "active" || t.state == "queued")
                && t.run.as_deref().is_some_and(|r| r.starts_with(&prefix));
            if live {
                return true;
            }
            kept += 1;
            kept <= KEEP
        });
    }

    /// The brain's id of `r` while it can still be acted on: a task of this
    /// session that is active or queued (ids start again in every session).
    pub fn live_task_id(&self, r: &TaskRecord) -> Option<String> {
        if r.state != "active" && r.state != "queued" {
            return None;
        }
        let prefix = self.run_key("");
        r.run.as_deref()?.strip_prefix(&prefix).map(str::to_string)
    }

    /// The active task of this session.
    pub fn active_index(&self) -> Option<usize> {
        self.tasks
            .iter()
            .position(|t| t.state == "active" && self.in_session(t))
    }

    /// The step `cmd_id` of this session, made on the active task when new.
    fn step_mut(&mut self, cmd_id: &str) -> Option<&mut StepRecord> {
        let found = self.tasks.iter().enumerate().find_map(|(i, t)| {
            if !self.in_session(t) {
                return None;
            }
            t.steps.iter().position(|s| s.cmd_id == cmd_id).map(|j| (i, j))
        });
        let (i, j) = match found {
            Some(ij) => ij,
            None => {
                let i = self.active_index()?;
                self.tasks[i].steps.push(StepRecord {
                    cmd_id: cmd_id.into(),
                    ..StepRecord::default()
                });
                (i, self.tasks[i].steps.len() - 1)
            }
        };
        Some(&mut self.tasks[i].steps[j])
    }

    /// A command ran (its line, when the host knows it).
    pub fn on_step(&mut self, cmd_id: &str, line: &str) {
        if let Some(s) = self.step_mut(cmd_id) {
            s.line = line.to_string();
        }
    }

    /// The six clocks of a command (clock.report).
    pub fn on_clock(&mut self, c: &ClockReport) {
        let ms = |v: Option<f64>| v.filter(|v| v.is_finite() && *v > 0.0).map_or(0, |v| v.round() as u32);
        if let Some(s) = self.step_mut(&c.cmd_id) {
            s.see = ms(c.obs);
            s.send = ms(c.net);
            s.think = ms(c.inf);
            s.act = ms(c.disp);
            s.app = ms(c.app);
            s.check = ms(c.fb);
            s.clocked = true;
        }
    }

    /// How long a confirmation of this command waited for the user.
    pub fn on_confirm_waited(&mut self, cmd_id: &str, ms: u64) {
        if let Some(s) = self.step_mut(cmd_id) {
            s.waited_ms = ms;
        }
    }

    /// The newest `n` records (the command box's Recent).
    pub fn recent(&self, n: usize) -> Vec<&TaskRecord> {
        self.tasks.iter().take(n).collect()
    }

    pub fn get(&self, id: &str) -> Option<&TaskRecord> {
        self.tasks.iter().find(|t| t.id == id)
    }

    /// Records grouped by local day ("2026-12-20"), newest day first, each
    /// day newest first.
    pub fn by_day(&self) -> Vec<(String, Vec<&TaskRecord>)> {
        let mut out: Vec<(String, Vec<&TaskRecord>)> = vec![];
        let mut sorted: Vec<&TaskRecord> = self.tasks.iter().collect();
        sorted.sort_by_key(|t| std::cmp::Reverse(t.started_ms));
        for t in sorted {
            let day = day_of(t.started_ms, self.utc_offset_min);
            match out.last_mut() {
                Some((d, v)) if *d == day => v.push(t),
                _ => out.push((day, vec![t])),
            }
        }
        out
    }

    /// "Copy log": one line per step, its command and total time.
    pub fn copy_log(&self, id: &str) -> String {
        let Some(t) = self.get(id) else {
            return String::new();
        };
        t.steps
            .iter()
            .map(|s| {
                let line = if s.line.is_empty() { &s.cmd_id } else { &s.line };
                let mut l = format!("{line}\t{:.2} s", s.total_ms() as f64 / 1000.0);
                if s.waited_ms > 0 {
                    l.push_str(&format!("\twaited {:.1} s", s.waited_ms as f64 / 1000.0));
                }
                l
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Save (atomically) with the retention applied. A book from
    /// [`TaskBook::in_memory`] saves nothing.
    pub fn save(&self) -> Result<(), String> {
        let Some(p) = &self.path else {
            return Ok(());
        };
        let bytes = serde_json::to_vec(&self.tasks).map_err(|e| e.to_string())?;
        super::paths::write_atomic(p, &bytes)
    }
}

// --- Calendar helpers (no time crate) -------------------------------------

/// Unix milliseconds now.
pub fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// (year, month, day) of a day count since 1970-01-01 (Howard Hinnant's
/// civil_from_days).
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Day count since 1970-01-01 of a civil date.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// "YYYY-MM-DD" of `ms` shifted by `offset_min`.
pub fn day_of(ms: u64, offset_min: i32) -> String {
    let secs = ms as i64 / 1000 + offset_min as i64 * 60;
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

/// ISO 8601 UTC with seconds ("2026-12-20T09:30:00Z"), what Swift's
/// `.iso8601` writes.
pub fn iso8601(ms: u64) -> String {
    let secs = ms as i64 / 1000;
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let s = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        s / 3600,
        s % 3600 / 60,
        s % 60
    )
}

/// Parse what [`iso8601`] writes (and fractions or a `+hh:mm` offset);
/// Unix milliseconds.
pub fn parse_iso8601(s: &str) -> Option<u64> {
    let s = s.trim();
    let num = |a: usize, b: usize| s.get(a..b)?.parse::<i64>().ok();
    if s.len() < 19 || s.as_bytes().get(10) != Some(&b'T') {
        return None;
    }
    let (y, mo, d, h, mi, se) = (
        num(0, 4)?,
        num(5, 7)?,
        num(8, 10)?,
        num(11, 13)?,
        num(14, 16)?,
        num(17, 19)?,
    );
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || se > 60 {
        return None;
    }
    let mut rest = &s[19..];
    let mut frac_ms = 0i64;
    if let Some(r) = rest.strip_prefix('.') {
        let digits: String = r.chars().take_while(|c| c.is_ascii_digit()).collect();
        rest = &r[digits.len()..];
        let padded = format!("{digits:0<3}");
        frac_ms = padded[..3].parse().ok()?;
    }
    let offset_s = match rest {
        "Z" | "z" | "" => 0,
        o if (o.starts_with('+') || o.starts_with('-')) && o.len() == 6 => {
            let sign = if o.starts_with('-') { -1 } else { 1 };
            let oh: i64 = o.get(1..3)?.parse().ok()?;
            let om: i64 = o.get(4..6)?.parse().ok()?;
            sign * (oh * 3600 + om * 60)
        }
        _ => return None,
    };
    let days = days_from_civil(y, mo as u32, d as u32);
    let secs = days * 86_400 + h * 3600 + mi * 60 + se - offset_s;
    u64::try_from(secs * 1000 + frac_ms).ok()
}

#[cfg(test)]
mod tests {
    use super::super::paths::test_dir::TestDir;
    use super::*;

    fn upd(id: &str, state: &str, title: &str) -> TaskUpdate {
        TaskUpdate {
            task_id: id.into(),
            state: state.into(),
            title: title.into(),
            notes: vec![],
            origin: Some("user".into()),
        }
    }

    fn clock(cmd: &str) -> ClockReport {
        serde_json::from_value(serde_json::json!({
            "cmd_id": cmd, "obs": 10.4, "net": 20.0, "inf": 300.0, "disp": 5.0, "app": 40.0, "fb": 7.6
        }))
        .unwrap()
    }

    #[test]
    fn updates_land_on_their_own_run() {
        let mut b = TaskBook::in_memory();
        b.begin_session("dry-run", 1000);
        b.on_task(&upd("1", "active", "Open mail"), 1000);
        b.on_task(&upd("1", "done", ""), 5000);
        assert_eq!(b.tasks.len(), 1);
        let t = &b.tasks[0];
        assert_eq!(
            (t.title.as_str(), t.state.as_str(), t.ended_ms),
            ("Open mail", "done", Some(5000))
        );
        assert_eq!(t.mode, "dry-run");
        assert_eq!(t.duration_s(9999), 4.0);
        // The same task id in a new session is a new record, newest first.
        b.begin_session("background", 6000);
        b.on_task(&upd("1", "active", "Write a note"), 6000);
        assert_eq!(b.tasks.len(), 2);
        assert_eq!(b.tasks[0].title, "Write a note");
        assert_eq!(b.tasks[0].mode, "background");
        assert_ne!(b.tasks[0].id, b.tasks[1].id);
        assert_eq!(b.tasks[1].state, "done", "the old record is untouched");
    }

    #[test]
    fn six_clocks_and_waits_go_to_this_sessions_step() {
        let mut b = TaskBook::in_memory();
        b.begin_session("drive", 0);
        b.on_task(&upd("1", "active", "A"), 0);
        b.on_step("1", "click 10 20");
        b.on_clock(&clock("1"));
        b.on_confirm_waited("1", 2500);
        b.on_clock(&clock("2")); // a new command of the active task
        let steps = &b.tasks[0].steps;
        assert_eq!(steps.len(), 2);
        let s = &steps[0];
        assert_eq!((s.see, s.send, s.think, s.act, s.app, s.check), (10, 20, 300, 5, 40, 8));
        assert!(s.clocked);
        assert_eq!(s.waited_ms, 2500);
        assert_eq!(s.total_ms(), 383);
        assert_eq!(s.clocks()[2], ("Think", 300));
        let log = b.copy_log(&b.tasks[0].id);
        assert_eq!(log.lines().next().unwrap(), "click 10 20\t0.38 s\twaited 2.5 s");
        assert!(log.lines().nth(1).unwrap().starts_with("2\t"));
        // A new session never writes into the old record (ids restart).
        b.begin_session("drive", 10);
        b.on_clock(&clock("1"));
        assert_eq!(b.tasks[0].steps.len(), 2, "no active task in this session: dropped");
        b.on_task(&upd("1", "active", "B"), 20);
        b.on_clock(&clock("1"));
        assert_eq!(b.tasks[0].steps.len(), 1);
        assert_eq!(b.tasks[1].steps.len(), 2);
        assert_eq!(b.copy_log("nope"), "");
    }

    #[test]
    fn retention_keeps_200_finished_and_this_sessions_live_runs() {
        let mut b = TaskBook::in_memory();
        b.begin_session("dry-run", 0);
        b.on_task(&upd("stale", "active", "never finishes"), 0);
        b.begin_session("dry-run", 1);
        b.on_task(&upd("live", "active", "running"), 1);
        b.on_task(&upd("q", "queued", "waiting"), 1);
        for i in 0..250 {
            b.on_task(&upd(&format!("d{i}"), "done", "x"), 2 + i);
        }
        assert_eq!(b.tasks.len(), 202);
        assert!(b.tasks.iter().any(|t| t.title == "running"));
        assert!(b.tasks.iter().any(|t| t.title == "waiting"));
        assert!(!b.tasks.iter().any(|t| t.title == "never finishes"));
        assert_eq!(b.recent(3).len(), 3);
        assert_eq!(b.recent(3)[0].run.as_deref().unwrap().rsplit('/').next(), Some("d249"));
    }

    #[test]
    fn by_day_groups_newest_first_in_local_time() {
        let day = 86_400_000u64;
        let base = days_from_civil(2026, 12, 19) as u64 * day;
        let mut b = TaskBook::in_memory();
        b.begin_session("dry-run", 0);
        b.on_task(&upd("1", "done", "a"), base + 1000);
        b.on_task(&upd("2", "done", "b"), base + day - 1000); // 23:59:59 UTC
        b.on_task(&upd("3", "done", "c"), base + day + 1000);
        let g = b.by_day();
        assert_eq!(
            g.iter().map(|(d, v)| (d.as_str(), v.len())).collect::<Vec<_>>(),
            vec![("2026-12-20", 1), ("2026-12-19", 2)]
        );
        assert_eq!(g[1].1[0].title, "b");
        b.set_utc_offset_min(60); // UTC+1: b is on the 20th
        assert_eq!(b.by_day()[0].1.len(), 2);
    }

    #[test]
    fn save_and_load() {
        let d = TestDir::new("history");
        let p = d.path().join("history.json");
        let mut b = TaskBook::load(&p);
        assert!(b.tasks.is_empty());
        b.begin_session("guide", 0);
        b.on_task(&upd("1", "active", "Show me"), 7);
        b.on_clock(&clock("1"));
        b.save().unwrap();
        let back = TaskBook::load(&p);
        assert_eq!(back.tasks, b.tasks);
        std::fs::write(&p, b"oops").unwrap();
        assert!(TaskBook::load(&p).tasks.is_empty(), "unreadable history starts empty");
        TaskBook::in_memory().save().unwrap();
    }

    #[test]
    fn calendar_helpers() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
        for z in [-1000i64, 0, 59, 60, 11_016, 20_807, 60_000] {
            let (y, m, d) = civil_from_days(z);
            assert_eq!(days_from_civil(y, m, d), z);
        }
        let ms = days_from_civil(2026, 12, 20) as u64 * 86_400_000 + 9 * 3_600_000 + 30 * 60_000 + 5_000;
        assert_eq!(iso8601(ms), "2026-12-20T09:30:05Z");
        assert_eq!(parse_iso8601("2026-12-20T09:30:05Z"), Some(ms));
        assert_eq!(parse_iso8601("2026-12-20T10:30:05.250+01:00"), Some(ms + 250));
        assert_eq!(parse_iso8601("2026-13-20T09:30:05Z"), None);
        assert_eq!(parse_iso8601("yesterday"), None);
        assert_eq!(day_of(ms, -600), "2026-12-19");
        assert!(unix_ms() > ms / 2);
    }
}
