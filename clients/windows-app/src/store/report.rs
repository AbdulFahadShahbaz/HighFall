//! "Copy a report" (F22, UI-22) and the status file `doctor` reads. Port of
//! FreefallCore/DiagnosticReport.swift, AppState+Report.swift and
//! InputReadiness.write.
//!
//! The report never holds a key, the text of a request, or anything seen
//! on screen:
//! - facts are settings and states the app already shows (versions, mode,
//!   provider and model, whether a key is saved);
//! - the last task is its state, mode, step count and duration, never its
//!   title (the title is the request);
//! - from the brain logs (the last 64 KB of each) only an allowlist of line
//!   shapes is kept, each redacted, quoted text blanked and the home folder
//!   shortened. Every other line is counted, not copied.

use std::path::Path;

use serde::Serialize;

use super::history::{TaskRecord, iso8601};
use super::paths::Paths;
use super::redact::redact;
use crate::contracts::AppSettings;

/// What the user is told before copying.
pub const CONTENTS: &str = "Copies the app and Windows versions, mode, model name, whether a key is saved, the \
     last task's state, and error lines from the brain logs, for a GitHub issue. No keys, no request text and \
     nothing seen on screen.";

/// Lines kept from each log, newest last.
pub const LOG_LINES: usize = 200;
const LINE_LIMIT: usize = 300;
/// Bytes read from the end of each log.
pub const LOG_TAIL_BYTES: u64 = 64 * 1024;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LastTask {
    pub state: String,
    pub mode: String,
    pub steps: usize,
    pub seconds: f64,
}

impl LastTask {
    pub fn of(t: &TaskRecord, now_ms: u64) -> LastTask {
        LastTask {
            state: t.state.clone(),
            mode: t.mode.clone(),
            steps: t.steps.len(),
            seconds: t.duration_s(now_ms),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub app_version: String,
    pub windows: String,
    pub mode: String,
    pub capture_mode: String,
    pub provider: String,
    pub model: String,
    /// "saved", "missing" or "not-needed".
    pub model_key: String,
    /// "connected at ws://...", "unreachable (why)" ...
    pub brain: String,
    /// "allowed", "denied", "not-asked" ...
    pub microphone: String,
    /// The foreground window runs elevated (input to it is blocked).
    pub elevated_foreground: Option<bool>,
    pub last_task: Option<LastTask>,
    /// The problem the app showed last (its own words), if any.
    pub last_problem: Option<String>,
}

/// The facts the settings give; the caller adds the live state.
pub fn facts_from(s: &AppSettings, model_key: &str, brain: &str) -> Facts {
    Facts {
        app_version: env!("CARGO_PKG_VERSION").into(),
        windows: os_version(),
        mode: s.mode.as_str().into(),
        capture_mode: s.capture_mode.clone(),
        provider: s.provider.clone(),
        model: s.model.clone(),
        model_key: model_key.into(),
        brain: brain.into(),
        microphone: "unknown".into(),
        ..Facts::default()
    }
}

/// The report as plain text. `logs`: (file name, contents), current first.
/// `secrets`: the saved keys, removed wherever they appear.
pub fn report_text(f: &Facts, logs: &[(String, String)], secrets: &[String], home: &str) -> String {
    let clean = |s: &str| scrub(s, secrets, home);
    let mut out = vec![
        "Freefall report (no keys, no request text, no screen content)".to_string(),
        String::new(),
        format!("App: {}", f.app_version),
        format!("Windows: {}", f.windows),
        format!("Mode: {}, capture: {}", f.mode, f.capture_mode),
        format!(
            "Model: {} / {}, key: {}",
            clean(&f.provider),
            clean(&f.model),
            f.model_key
        ),
        format!("Brain: {}", clean(&f.brain)),
        format!("Microphone: {}", f.microphone),
    ];
    if let Some(e) = f.elevated_foreground {
        out.push(format!("Front window elevated: {}", if e { "yes" } else { "no" }));
    }
    if let Some(t) = &f.last_task {
        out.push(format!(
            "Last task: {}, {} mode, {} steps, {:.1} s",
            t.state, t.mode, t.steps, t.seconds
        ));
    }
    if let Some(p) = &f.last_problem {
        out.push(format!("Last problem: {}", clean(p)));
    }
    for (name, text) in logs {
        let (kept, left) = safe_lines(text, secrets, home, LOG_LINES);
        out.push(String::new());
        out.push(format!("--- {name}: {} lines kept, {left} left out ---", kept.len()));
        out.extend(kept);
    }
    out.join("\n") + "\n"
}

/// The allowlisted lines of one log (the last `limit`), and how many other
/// lines were left out.
pub fn safe_lines(text: &str, secrets: &[String], home: &str, limit: usize) -> (Vec<String>, usize) {
    let mut kept: Vec<String> = vec![];
    let mut left = 0;
    let mut in_traceback = false;
    for raw in text.split('\n').filter(|l| !l.is_empty()) {
        let line = raw.trim_matches('\r');
        if line.starts_with("Traceback (most recent call last)") {
            in_traceback = true;
            kept.push(line.to_string());
            continue;
        }
        if in_traceback {
            if line.starts_with(' ') || line.starts_with('\t') {
                kept.push(scrub(line, secrets, home)); // frames and source lines
                continue;
            }
            in_traceback = false;
            kept.push(scrub(line, secrets, home)); // the exception itself
            continue;
        }
        match allowed(line) {
            Some(safe) => kept.push(scrub(&safe, secrets, home)),
            None => left += 1,
        }
    }
    if kept.len() > limit {
        left += kept.len() - limit;
        kept.drain(..kept.len() - limit);
    }
    (kept, left)
}

/// The line to keep (maybe shortened), or None to leave it out.
pub fn allowed(line: &str) -> Option<String> {
    // "task 3 done: <summary>": the summary is the model's words about the
    // screen; keep the status only. Other statuses keep their message up to
    // its first ": ".
    if let Some(rest) = line.strip_prefix("task ") {
        let mut it = rest.splitn(2, ' ');
        let id = it.next().unwrap_or("");
        let tail = it.next().unwrap_or("");
        let (status, message) = match tail.split_once(": ") {
            Some((s, m)) => (s, Some(m)),
            None => (tail.strip_suffix(':').unwrap_or(tail), None),
        };
        let word = !status.is_empty() && status.chars().all(|c| c.is_alphanumeric() || c == '_');
        if !id.is_empty() && !id.chars().any(char::is_whitespace) && word {
            let head = format!("task {id} {status}");
            let Some(m) = message.filter(|_| status != "done") else {
                return Some(head);
            };
            let first = m.split(": ").next().unwrap_or(m).trim();
            return Some(if first.is_empty() {
                head
            } else {
                format!("{head}: {first}")
            });
        }
    }
    const PREFIXES: [&str; 10] = [
        "brain listening",
        "freefall ",
        "provider ",
        "push to talk:",
        "refused ",
        "Could not ",
        "WARNING",
        "ERROR",
        "error:",
        "warning:",
    ];
    if PREFIXES.iter().any(|p| line.starts_with(p)) {
        return Some(line.to_string());
    }
    // `SomeError`, `pkg.mod.FooException`, `UserWarning` ... at the start.
    let ident: String = line
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '.')
        .collect();
    let first_ok = line.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
    let ends = ["Error", "Exception", "Warning", "Exit", "Interrupt"];
    let word = |c: char| c.is_alphanumeric() || c == '_';
    // Some prefix of the name ends in one of the words at a word boundary.
    let hit = (1..=ident.len()).filter(|&k| ident.is_char_boundary(k)).any(|k| {
        let boundary = line[k..].chars().next().is_none_or(|c| !word(c));
        boundary && ends.iter().any(|e| ident[..k].ends_with(e))
    });
    (first_ok && hit).then(|| line.to_string())
}

/// Keys out, quoted text blanked, the home folder shortened, at most 300
/// characters. Traceback `File "..."` lines keep their path.
pub fn scrub(line: &str, secrets: &[String], home: &str) -> String {
    let mut t = redact(line, secrets);
    if !home.is_empty() && home != "/" && home != "\\" {
        t = replace_ci(&t, home, "~");
    }
    if !t.trim_start().starts_with("File \"") {
        t = blank_quotes(&t);
    }
    if t.chars().count() > LINE_LIMIT {
        t = t.chars().take(LINE_LIMIT - 1).collect::<String>() + "…";
    }
    t
}

/// Replace `from` in `s` ignoring ASCII case (Windows paths).
fn replace_ci(s: &str, from: &str, to: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let f = from.to_ascii_lowercase();
    if f.is_empty() || f.len() != from.len() {
        return s.replace(from, to);
    }
    let mut out = String::new();
    let mut i = 0;
    while let Some(k) = lower[i..].find(&f) {
        out.push_str(&s[i..i + k]);
        out.push_str(to);
        i += k + f.len();
    }
    out.push_str(&s[i..]);
    out
}

/// Quoted text blanked, escaped quotes included, and an unclosed quote
/// blanks to the end of the line, so a cut-off typed line never leaks.
pub fn blank_quotes(line: &str) -> String {
    let c: Vec<char> = line.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < c.len() {
        let ch = c[i];
        let single_ok = ch == '\'' && (i == 0 || c[i - 1].is_whitespace() || "([=:".contains(c[i - 1]));
        if ch == '"' || single_ok {
            // Skip to the closing quote (backslash escapes one char).
            let mut j = i + 1;
            while j < c.len() && c[j] != ch {
                j += if c[j] == '\\' { 2 } else { 1 };
            }
            out.push(ch);
            out.push('…');
            out.push(ch);
            i = j.min(c.len()) + 1;
            continue;
        }
        if ch == '“' {
            let j = c[i + 1..].iter().position(|&x| x == '”').map_or(c.len(), |p| i + 1 + p);
            out.push_str("“…”");
            i = j + 1;
            continue;
        }
        out.push(ch);
        i += 1;
    }
    out
}

/// The last `max` bytes of a file as text (a split character is dropped).
pub fn tail(p: &Path, max: u64) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(p).ok()?;
    let len = f.metadata().ok()?.len();
    f.seek(SeekFrom::Start(len.saturating_sub(max))).ok()?;
    let mut b = vec![];
    f.read_to_end(&mut b).ok()?;
    let start = if len > max {
        b.iter().position(|&x| (x & 0xC0) != 0x80).unwrap_or(0)
    } else {
        0
    };
    Some(String::from_utf8_lossy(&b[start..]).into_owned())
}

/// The last 64 KB of each brain log, current first; missing files skipped.
pub fn brain_logs(p: &Paths) -> Vec<(String, String)> {
    p.brain_logs()
        .iter()
        .filter_map(|f| {
            let name = f.file_name()?.to_string_lossy().into_owned();
            Some((name, tail(f, LOG_TAIL_BYTES)?))
        })
        .collect()
}

/// The home folder written as `~` in the report.
pub fn home_dir() -> String {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default()
}

/// The report from the paths and settings. `status`: the brain state in the
/// app's words; `secrets`: every saved key (the brain's older logs may come
/// from another provider), plus proxy passwords.
pub fn diagnostic_report(p: &Paths, s: &AppSettings, status: &str, secrets: &[String]) -> String {
    diagnostic_report_with(p, &facts_from(s, "unknown", status), secrets)
}

/// [`diagnostic_report`] with all the facts the app knows.
pub fn diagnostic_report_with(p: &Paths, f: &Facts, secrets: &[String]) -> String {
    let env: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    let mut all = secrets.to_vec();
    all.extend(super::redact::proxy_passwords(&env));
    report_text(f, &brain_logs(p), &all, &home_dir())
}

/// The Windows version ("10.0.26100.1234 (24H2)"), from the registry when
/// the build reads it; else what the build target says.
pub fn os_version() -> String {
    super::login_item::os_version().unwrap_or_else(|| format!("{} (version unknown)", std::env::consts::OS))
}

// --- status.json for `doctor` ---------------------------------------------

/// What the app records about its own readiness (the Mac's readiness.json,
/// version 1). No keys, no request text.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Readiness {
    pub version: u32,
    pub checked_at: String,
    /// Windows needs no screen-capture grant: true once frames were seen.
    pub screen_recording: bool,
    /// UI Automation and input work (false: elevated front window, UIPI).
    pub accessibility: bool,
    /// "allowed", "denied", "restricted" or "not-asked".
    pub microphone: String,
    pub app_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub talk_shortcut_problem: Option<String>,
    pub platform: String,
}

impl Readiness {
    pub fn new(now_ms: u64, app_path: &Path, microphone: &str) -> Readiness {
        Readiness {
            version: 1,
            checked_at: iso8601(now_ms),
            screen_recording: true,
            accessibility: true,
            microphone: microphone.into(),
            app_path: app_path.display().to_string(),
            talk_shortcut_problem: None,
            platform: "windows".into(),
        }
    }
}

impl Readiness {
    /// The same readiness, whenever it was checked (status.json is written
    /// again only when something changed).
    pub fn same_as(&self, other: &Readiness) -> bool {
        Readiness {
            checked_at: String::new(),
            ..self.clone()
        } == Readiness {
            checked_at: String::new(),
            ..other.clone()
        }
    }
}

/// Write status.json atomically.
pub fn write_status(p: &Path, r: &Readiness) -> Result<(), String> {
    let text = serde_json::to_vec_pretty(r).map_err(|e| e.to_string())?;
    super::paths::write_atomic(p, &text)
}

#[cfg(test)]
mod tests {
    use super::super::paths::test_dir::TestDir;
    use super::*;

    #[test]
    fn the_allowlist() {
        assert_eq!(
            allowed("task 3 done: I opened the mail").as_deref(),
            Some("task 3 done")
        );
        assert_eq!(
            allowed("task 3 stopped: Task stopped: the user typed secret").as_deref(),
            Some("task 3 stopped: Task stopped")
        );
        assert_eq!(allowed("task 4 failed").as_deref(), Some("task 4 failed"));
        assert_eq!(
            allowed("task 5 failed: provider openai:gpt-6-luna said no").as_deref(),
            Some("task 5 failed: provider openai:gpt-6-luna said no")
        );
        assert_eq!(
            allowed("brain listening on 127.0.0.1:8765").as_deref(),
            Some("brain listening on 127.0.0.1:8765")
        );
        assert!(allowed("ERROR something").is_some());
        assert!(allowed("ValueError: bad").is_some());
        assert!(allowed("httpx.ConnectError: refused").is_some());
        assert!(allowed("KeyboardInterrupt").is_some());
        assert!(allowed("MyError.detail happened").is_some());
        assert!(allowed("ErrorProne stuff").is_none());
        assert!(allowed("the user asked to email Bob").is_none());
        assert!(allowed("planner said: click 10 20").is_none());
    }

    #[test]
    fn scrubbing_lines() {
        let home = "C:\\Users\\sam";
        assert_eq!(
            scrub("error: \"type my password\" failed", &[], home),
            "error: \"…\" failed"
        );
        assert_eq!(scrub("error: 'abc' and x='y'", &[], home), "error: '…' and x='…'");
        assert_eq!(
            scrub("error: don't stop", &[], home),
            "error: don't stop",
            "an apostrophe is not a quote"
        );
        assert_eq!(scrub("error: \"unclosed typed text", &[], home), "error: \"…\"");
        assert_eq!(scrub("error: \"a \\\"b\\\" c\" end", &[], home), "error: \"…\" end");
        assert_eq!(scrub("warning: “curly” x", &[], home), "warning: “…” x");
        assert_eq!(
            scrub("  File \"C:\\users\\SAM\\x.py\", line 3", &[], home),
            "  File \"~\\x.py\", line 3",
            "frames keep their path, home shortened"
        );
        assert_eq!(scrub("error: key sk-abcdefghijkl", &[], home), "error: key [redacted]");
        assert_eq!(
            scrub("error: zz-plain-secret-value", &["zz-plain-secret-value".into()], home),
            "error: [redacted]"
        );
        let long = scrub(&format!("ERROR {}", "x".repeat(400)), &[], home);
        assert_eq!(long.chars().count(), 300);
        assert!(long.ends_with('…'));
    }

    #[test]
    fn safe_lines_keep_tracebacks_and_count_the_rest() {
        let log = "brain listening on x\r\nuser text one\nTraceback (most recent call last):\n  File \"a.py\", line 1\n    \
                   foo('secret words')\nRuntimeError: boom \"quoted\"\nmore user text\ntask 1 done: summary\n";
        let (kept, left) = safe_lines(log, &[], "", 200);
        assert_eq!(
            kept,
            vec![
                "brain listening on x",
                "Traceback (most recent call last):",
                "  File \"a.py\", line 1",
                "    foo('…')",
                "RuntimeError: boom \"…\"",
                "task 1 done"
            ]
        );
        assert_eq!(left, 2);
        let many: String = (0..10).map(|i| format!("ERROR {i}\n")).collect();
        let (kept, left) = safe_lines(&many, &[], "", 3);
        assert_eq!(kept, vec!["ERROR 7", "ERROR 8", "ERROR 9"]);
        assert_eq!(left, 7);
    }

    #[test]
    fn the_report_never_holds_keys_or_titles() {
        let f = Facts {
            app_version: "1.2".into(),
            windows: "10.0.26100".into(),
            mode: "background".into(),
            capture_mode: "screen".into(),
            provider: "OpenAI".into(),
            model: "gpt-6-luna".into(),
            model_key: "saved".into(),
            brain: "connected at ws://127.0.0.1:8765/v1/session".into(),
            microphone: "allowed".into(),
            elevated_foreground: Some(false),
            last_task: Some(LastTask::of(
                &TaskRecord {
                    title: "email my boss the budget".into(),
                    state: "done".into(),
                    mode: "background".into(),
                    started_ms: 1000,
                    ended_ms: Some(4500),
                    ..Default::default()
                },
                0,
            )),
            last_problem: Some("The key sk-proj-abcdefgh123 was refused".into()),
        };
        let logs = vec![
            (
                "brain.log".to_string(),
                "provider error: Bearer abcdefghijk\nplain user line\n".to_string(),
            ),
            ("brain.1.log".to_string(), "ERROR the-saved-key-value-1".to_string()),
        ];
        let r = report_text(&f, &logs, &["the-saved-key-value-1".into()], "");
        assert!(r.starts_with("Freefall report"));
        assert!(r.contains("Last task: done, background mode, 0 steps, 3.5 s"));
        assert!(
            !r.contains("budget") && !r.contains("abcdefghijk") && !r.contains("sk-proj") && !r.contains("saved-key")
        );
        assert!(r.contains("--- brain.log: 1 lines kept, 1 left out ---"));
        assert!(r.contains("--- brain.1.log: 1 lines kept, 0 left out ---"));
        assert!(r.contains("Front window elevated: no"));
        assert!(r.ends_with('\n'));
    }

    #[test]
    fn logs_are_read_from_the_tail() {
        let d = TestDir::new("report");
        let p = Paths::under(d.path());
        std::fs::create_dir_all(&p.logs).unwrap();
        let big = format!("{}\nERROR last\n", "é".repeat(40_000));
        std::fs::write(p.logs.join("brain.log"), &big).unwrap();
        std::fs::write(p.logs.join("brain.2.log"), "ERROR older\n").unwrap();
        let logs = brain_logs(&p);
        assert_eq!(
            logs.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
            vec!["brain.log", "brain.2.log"]
        );
        assert!(logs[0].1.len() as u64 <= LOG_TAIL_BYTES);
        assert!(!logs[0].1.contains('\u{FFFD}'), "a split character is dropped");
        let s = AppSettings::default();
        let r = diagnostic_report(&p, &s, "off", &[]);
        assert!(r.contains("ERROR last") && r.contains("ERROR older"));
        assert!(r.contains("Mode: background, capture: screen"));
    }

    #[test]
    fn the_status_file() {
        let d = TestDir::new("status");
        let f = d.path().join("status.json");
        let mut r = Readiness::new(
            0,
            Path::new("C:/Program Files/Freefall/bin/freefall-app.exe"),
            "allowed",
        );
        r.talk_shortcut_problem = Some("Ctrl+Space is used by the IME".into());
        write_status(&f, &r).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
        // What app_status.read_status checks.
        assert_eq!(v["version"], 1);
        assert_eq!(v["checked_at"], "1970-01-01T00:00:00Z");
        assert!(v["screen_recording"].is_boolean() && v["accessibility"].is_boolean());
        assert_eq!(v["microphone"], "allowed");
        assert_eq!(v["talk_shortcut_problem"], "Ctrl+Space is used by the IME");
    }
}
