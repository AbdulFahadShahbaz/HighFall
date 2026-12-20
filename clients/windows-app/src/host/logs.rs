//! brain.log (F03, Mac `BrainLogs`): each brain start moves the old log
//! aside (brain.log -> brain.1.log -> brain.2.log -> brain.3.log, the oldest
//! deleted), and a log that grows past its limit is rotated the same way,
//! so the error that stopped a brain is still there to read or send.
//! Secrets are blanked before a line is written.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// brain.log's limit before it rotates.
pub const MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Earlier logs kept next to the current one.
pub const KEEP: u8 = 3;
/// What a secret is replaced with.
pub const REDACTED: &str = "[redacted]";

/// `stem.N.ext` for N in 1..=keep, newest first.
pub fn previous(path: &Path, keep: u8) -> Vec<PathBuf> {
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = path.extension().map(|s| s.to_string_lossy().into_owned());
    (1..=keep)
        .map(|i| match &ext {
            Some(e) => dir.join(format!("{stem}.{i}.{e}")),
            None => dir.join(format!("{stem}.{i}")),
        })
        .collect()
}

/// Move `path` aside when it has anything in it; never fails the caller.
pub fn rotate(path: &Path, keep: u8) {
    let size = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    if size == 0 {
        return;
    }
    let older = previous(path, keep);
    let Some(last) = older.last() else {
        let _ = fs::remove_file(path);
        return;
    };
    let _ = fs::remove_file(last);
    for i in (1..older.len()).rev() {
        if older[i - 1].exists() {
            let _ = fs::rename(&older[i - 1], &older[i]);
        }
    }
    let _ = fs::rename(path, &older[0]);
}

/// `line` with every secret in `secrets` blanked.
pub fn redact_line(line: &str, secrets: &[String]) -> String {
    let mut out = line.to_string();
    for s in secrets.iter().filter(|s| !s.is_empty()) {
        if out.contains(s.as_str()) {
            out = out.replace(s.as_str(), REDACTED);
        }
    }
    out
}

/// An append-only log that rotates on open and past `max` bytes.
pub struct RotatingLog {
    path: PathBuf,
    file: File,
    size: u64,
    max: u64,
    keep: u8,
    secrets: Vec<String>,
}

impl RotatingLog {
    /// Rotate what is there (a new start) and open an empty log.
    pub fn open(path: PathBuf, max: u64, keep: u8) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        rotate(&path, keep);
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        let size = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(RotatingLog {
            path,
            file,
            size,
            max: max.max(1),
            keep,
            secrets: Vec::new(),
        })
    }

    /// Values blanked in every later line.
    pub fn set_secrets(&mut self, secrets: Vec<String>) {
        self.secrets = secrets;
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Append one line (secrets blanked). A write error is swallowed: a log
    /// must never stop the brain.
    pub fn write_line(&mut self, l: &str) {
        let line = redact_line(l.trim_end_matches(['\r', '\n']), &self.secrets);
        let bytes = line.len() as u64 + 1;
        if self.size > 0 && self.size + bytes > self.max {
            let _ = self.file.flush();
            rotate(&self.path, self.keep);
            match OpenOptions::new().create(true).append(true).open(&self.path) {
                Ok(f) => {
                    self.file = f;
                    self.size = 0;
                }
                Err(_) => return,
            }
        }
        if writeln!(self.file, "{line}").is_ok() {
            self.size += bytes;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A fresh folder under the temp dir (TMP), removed by the caller.
    pub(crate) fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("freefall-app-host-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn each_open_moves_the_old_log_aside_and_keeps_three() {
        let dir = scratch("rotate");
        let log = dir.join("brain.log");
        for i in 0..5 {
            let mut l = RotatingLog::open(log.clone(), MAX_BYTES, KEEP).unwrap();
            l.write_line(&format!("start {i}"));
        }
        let read = |p: &Path| fs::read_to_string(p).unwrap();
        assert_eq!(read(&log), "start 4\n");
        let older = previous(&log, KEEP);
        assert_eq!(older[0].file_name().unwrap(), "brain.1.log");
        assert_eq!(read(&older[0]), "start 3\n");
        assert_eq!(read(&older[1]), "start 2\n");
        assert_eq!(read(&older[2]), "start 1\n");
        assert!(!dir.join("brain.4.log").exists());
        // An empty log is not rotated over a useful one.
        RotatingLog::open(log.clone(), MAX_BYTES, KEEP).unwrap();
        RotatingLog::open(log.clone(), MAX_BYTES, KEEP).unwrap();
        assert_eq!(read(&older[0]), "start 4\n");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_full_log_rotates_and_secrets_are_blanked() {
        let dir = scratch("size");
        let log = dir.join("brain.log");
        let mut l = RotatingLog::open(log.clone(), 20, 2).unwrap();
        l.set_secrets(vec!["sk-secret-1234".into()]);
        l.write_line("key sk-secret-1234 ok\r\n");
        l.write_line("0123456789");
        l.write_line("abc");
        assert_eq!(fs::read_to_string(&log).unwrap(), "0123456789\nabc\n");
        let first = fs::read_to_string(dir.join("brain.1.log")).unwrap();
        assert_eq!(first, "key [redacted] ok\n");
        assert_eq!(l.path(), log.as_path());
        assert_eq!(redact_line("a b", &[String::new()]), "a b");
        assert_eq!(previous(Path::new("x/noext"), 1)[0], Path::new("x").join("noext.1"));
        let _ = fs::remove_dir_all(&dir);
    }
}
