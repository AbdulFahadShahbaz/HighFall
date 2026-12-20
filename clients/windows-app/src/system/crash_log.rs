//! The app's own short log, Logs/app.log beside brain.log: when the app
//! started and quit, and any panic (where, on which thread, the message)
//! written before the process ends. A panic inside a window procedure
//! aborts the process with no trace otherwise, so a tray icon that simply
//! vanished leaves its reason here. Never memory contents (F37).

use std::io::Write;
use std::path::{Path, PathBuf};

pub const FILE: &str = "app.log";
/// Past this size the log moves to app.1.log and starts again.
pub const MAX_BYTES: u64 = 256 * 1024;
/// The longest panic message kept.
pub const MAX_MESSAGE: usize = 2_000;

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

/// Every panic from now on is noted in `dir`/app.log, then handled as
/// before (the earlier hook runs too).
pub fn install(dir: PathBuf) {
    let earlier = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let t = std::thread::current();
        let words = panic_words(
            t.name(),
            info.location().map(|l| format!("{}:{}", l.file(), l.line())),
            &payload_text(info.payload()),
        );
        let _ = note(&dir, &words);
        earlier(info);
    }));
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
