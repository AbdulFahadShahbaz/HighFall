//! The app's own short log, Logs/app.log beside brain.log: when the app
//! started and quit, and any panic (where, on which thread, the message)
//! written before the process ends. A panic inside a window procedure
//! aborts the process with no trace otherwise, so a tray icon that simply
//! vanished leaves its reason here, with a backtrace. Never memory
//! contents, keys or tokens (F37).
//!
//! [`guard`] runs a window procedure's or a hook's body: a panic there is
//! caught (it would abort the process across the `extern "system"`
//! boundary), noted, and answered with the default handling, so one bug
//! in a message handler no longer takes the whole app down.

use std::io::Write;
use std::path::{Path, PathBuf};

pub const FILE: &str = "app.log";
/// Past this size the log moves to app.1.log and starts again.
pub const MAX_BYTES: u64 = 256 * 1024;
/// The longest panic message kept.
pub const MAX_MESSAGE: usize = 2_000;
/// The most backtrace kept per panic.
pub const MAX_BACKTRACE: usize = 8_000;

/// Panics caught by [`guard`] since the app last asked ([`take_caught`]).
static CAUGHT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Panics [`guard`] caught this run.
static CAUGHT_TOTAL: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Panics written in full so far: past [`MAX_LOGGED`] only a count is kept,
/// so a handler that panics on every tick cannot flood the disk.
static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// Panics written with their backtrace, per run.
pub const MAX_LOGGED: u32 = 10;

/// Whether this panic is written in full (the first [`MAX_LOGGED`]), and a
/// line saying when the rest are not.
fn log_this_one() -> (bool, Option<&'static str>) {
    let n = LOGGED.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
    match n.cmp(&MAX_LOGGED) {
        std::cmp::Ordering::Less => (true, None),
        std::cmp::Ordering::Equal => (true, Some("more panics this run are not written")),
        std::cmp::Ordering::Greater => (false, None),
    }
}

/// Where [`guard`] notes what it caught (set by [`install`]).
static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// One line: the time (Unix ms), then the words.
pub fn line(unix_ms: u64, words: &str) -> String {
    let w: String = words.chars().take(MAX_MESSAGE).collect();
    format!("{unix_ms} {}\n", w.replace(['\r', '\n'], " "))
}

/// A panic's line: thread, place and message.
pub fn panic_words(thread: Option<&str>, location: Option<String>, message: &str) -> String {
    format!(
        "panic on thread {} at {}: {message}",
        thread.unwrap_or("?"),
        location.as_deref().unwrap_or("?")
    )
}

/// The message of a panic payload (a &str or a String).
pub fn payload_text(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(no message)".into())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Appends `words` to `dir`/app.log (moving a full log aside first).
pub fn note(dir: &Path, words: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join(FILE);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_BYTES) {
        let _ = std::fs::rename(&path, dir.join("app.1.log"));
    }
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&path)?;
    f.write_all(line(now_ms(), words).as_bytes())
}

/// A backtrace as indented lines, cut to [`MAX_BACKTRACE`].
pub fn backtrace_block(bt: &str) -> String {
    let mut out = String::new();
    for l in bt.lines() {
        if out.len() + l.len() + 5 > MAX_BACKTRACE {
            out.push_str("    …\n");
            break;
        }
        out.push_str("    ");
        out.push_str(l.trim_end());
        out.push('\n');
    }
    out
}

/// Appends raw lines (a backtrace) to `dir`/app.log.
fn append_block(dir: &Path, block: &str) -> std::io::Result<()> {
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join(FILE))?;
    f.write_all(block.as_bytes())
}

/// Every panic from now on is noted in `dir`/app.log with a backtrace,
/// then handled as before (the earlier hook runs too).
pub fn install(dir: PathBuf) {
    let _ = DIR.set(dir.clone());
    let earlier = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let t = std::thread::current();
        let (write, last) = log_this_one();
        if write {
            let words = panic_words(
                t.name(),
                info.location().map(|l| format!("{}:{}", l.file(), l.line())),
                &payload_text(info.payload()),
            );
            let _ = note(&dir, &words);
            let bt = std::backtrace::Backtrace::force_capture().to_string();
            let _ = append_block(&dir, &backtrace_block(&bt));
            if let Some(l) = last {
                let _ = note(&dir, l);
            }
        }
        earlier(info);
    }));
}

/// Runs `body` (a window procedure's or a hook's); a panic is caught,
/// noted with `place`, counted for [`take_caught`], and `fallback`
/// answers instead. The panic hook has already written the panic itself.
pub fn guard<R>(place: &str, fallback: impl FnOnce() -> R, body: impl FnOnce() -> R) -> R {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        Ok(r) => r,
        Err(_) => {
            let n = CAUGHT_TOTAL.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            CAUGHT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n < MAX_LOGGED
                && let Some(dir) = DIR.get()
            {
                let _ = note(dir, &format!("recovered from a panic in {place}"));
            }
            fallback()
        }
    }
}

/// How many panics [`guard`] caught since the last call (the app says so).
pub fn take_caught() -> u32 {
    CAUGHT.swap(0, std::sync::atomic::Ordering::SeqCst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_are_one_line_and_short() {
        assert_eq!(line(5, "started"), "5 started\n");
        assert_eq!(line(5, "a\nb\r\nc"), "5 a b  c\n");
        assert_eq!(line(1, &"x".repeat(5_000)).len(), MAX_MESSAGE + 3);
        assert_eq!(
            panic_words(Some("main"), Some("src/x.rs:4".into()), "boom"),
            "panic on thread main at src/x.rs:4: boom"
        );
        assert_eq!(panic_words(None, None, "boom"), "panic on thread ? at ?: boom");
        let s: Box<dyn std::any::Any + Send> = Box::new("static");
        assert_eq!(payload_text(&*s), "static");
        let s: Box<dyn std::any::Any + Send> = Box::new(String::from("owned"));
        assert_eq!(payload_text(&*s), "owned");
        let s: Box<dyn std::any::Any + Send> = Box::new(7u8);
        assert_eq!(payload_text(&*s), "(no message)");
    }

    #[test]
    fn a_guarded_panic_is_answered_and_counted() {
        let _ = take_caught();
        assert_eq!(guard("test", || 0, || 7), 7);
        assert_eq!(
            guard("test", || 0, || -> i32 { panic!("boom (expected by this test)") }),
            0
        );
        assert_eq!(take_caught(), 1);
        assert_eq!(take_caught(), 0);
        let b = backtrace_block("a\nb  \n");
        assert_eq!(b, "    a\n    b\n");
        let long = "x\n".repeat(10_000);
        let b = backtrace_block(&long);
        assert!(b.len() <= MAX_BACKTRACE + 10 && b.ends_with("…\n"));
    }

    #[test]
    fn notes_append_and_a_full_log_moves_aside() {
        let dir = std::env::temp_dir().join(format!("freefall-crash-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        note(&dir, "started").unwrap();
        note(&dir, "quit").unwrap();
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert_eq!(text.lines().count(), 2);
        assert!(text.lines().nth(1).unwrap().ends_with(" quit"));
        std::fs::write(dir.join(FILE), vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        note(&dir, "again").unwrap();
        assert!(dir.join("app.1.log").exists());
        assert!(std::fs::read_to_string(dir.join(FILE)).unwrap().ends_with(" again\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
