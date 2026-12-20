//! Task memory (F17, UI-16): a small local memory of the user's recent
//! tasks and stated preferences, sent to the brain as memory.set after
//! session.created and before any queued request. Port of
//! FreefallCore/Memory.swift (same file format, so the Mac and Windows
//! apps and the CLI read the same `~/.freefall/memory.json`).
//!
//! Stored only in `%USERPROFILE%\.freefall\memory.json`, readable by this
//! user only (`win_acl`). Only tasks the user started are remembered, and
//! anything that looks like a key or a password is dropped.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::history::{iso8601, parse_iso8601};
use crate::contracts::TaskUpdate;

pub const MAX_TASKS: usize = 12;
pub const MAX_PREFERENCES: usize = 12;
pub const MAX_ENTRY_CHARS: usize = 200;
/// The context the planner gets: well under the wire limit.
pub const MAX_CONTEXT_CHARS: usize = 1_500;
/// memory.set's limit (protocol WireLimits.memoryChars).
pub const WIRE_LIMIT_CHARS: usize = 2_000;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub text: String,
    /// ISO 8601, as Swift's `.iso8601` writes it.
    pub at: String,
}

impl Entry {
    pub fn at_ms(&self) -> Option<u64> {
        parse_iso8601(&self.at)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Contents {
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub tasks: Vec<Entry>,
    #[serde(default)]
    pub preferences: Vec<Entry>,
}

fn one() -> u32 {
    1
}

impl Default for Contents {
    fn default() -> Self {
        Contents {
            version: 1,
            tasks: vec![],
            preferences: vec![],
        }
    }
}

impl Contents {
    pub fn is_empty(&self) -> bool {
        self.tasks.is_empty() && self.preferences.is_empty()
    }
}

pub struct MemoryStore {
    path: Option<PathBuf>,
    pub contents: Contents,
}

impl MemoryStore {
    /// The memory at `p` (empty when missing or unreadable).
    pub fn load(p: &Path) -> MemoryStore {
        let contents = std::fs::read(p)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        MemoryStore {
            path: Some(p.to_path_buf()),
            contents,
        }
    }

    /// A memory that is never written (`--self-test`).
    pub fn in_memory() -> MemoryStore {
        MemoryStore {
            path: None,
            contents: Contents::default(),
        }
    }

    /// The planner context ("" when empty), at most 1500 characters.
    pub fn text(&self) -> String {
        context(&self.contents)
    }

    /// Record a task the user asked for, plus the preference it states.
    /// Saved at once; an error to save leaves the memory in this process.
    pub fn record(&mut self, task: &str, now_ms: u64) -> Result<(), String> {
        let Some(t) = clean(task) else {
            return Ok(());
        };
        let at = iso8601(now_ms);
        push_front(&mut self.contents.tasks, &t, &at, MAX_TASKS);
        if let Some(p) = stated_preference(task).and_then(|p| clean(&p)) {
            push_front(&mut self.contents.preferences, &p, &at, MAX_PREFERENCES);
        }
        self.save()
    }

    /// Remember a history record when the user started it.
    pub fn remember(&mut self, r: &super::history::TaskRecord) -> Result<(), String> {
        if r.origin.as_deref() != Some("user") {
            return Ok(());
        }
        self.record(&r.title, r.started_ms)
    }

    /// Forget everything (the file goes too).
    pub fn clear(&mut self) -> Result<(), String> {
        self.contents = Contents::default();
        if let Some(p) = &self.path
            && p.exists()
        {
            std::fs::remove_file(p).map_err(|e| format!("could not remove {}: {e}", p.display()))?;
        }
        Ok(())
    }

    /// Write the file, readable by this user only.
    pub fn save(&self) -> Result<(), String> {
        let Some(p) = &self.path else {
            return Ok(());
        };
        let text = serde_json::to_vec_pretty(&self.contents).map_err(|e| e.to_string())?;
        super::paths::write_atomic(p, &text)?;
        super::win_acl::restrict_to_owner(p)
    }
}

fn push_front(list: &mut Vec<Entry>, text: &str, at: &str, max: usize) {
    list.retain(|e| !e.text.to_lowercase().eq(&text.to_lowercase()));
    list.insert(
        0,
        Entry {
            text: text.into(),
            at: at.into(),
        },
    );
    list.truncate(max);
}

/// Cut `s` to `n` characters (Unicode scalars).
pub fn prefix_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// The planner context of `c`.
pub fn context(c: &Contents) -> String {
    if c.is_empty() {
        return String::new();
    }
    let mut lines = vec![];
    if !c.preferences.is_empty() {
        let p: Vec<&str> = c.preferences.iter().map(|e| e.text.as_str()).collect();
        lines.push(format!("Stated preferences: {}", p.join(" | ")));
    }
    if !c.tasks.is_empty() {
        let t: Vec<&str> = c.tasks.iter().map(|e| e.text.as_str()).collect();
        lines.push(format!("Recent tasks (newest first): {}", t.join(" | ")));
    }
    prefix_chars(&lines.join("\n"), MAX_CONTEXT_CHARS)
}

/// What memory.set carries: the context when memory is on, else "" (which
/// clears the brain's copy), never over the wire limit.
pub fn memory_set_text(store: &MemoryStore, memory_on: bool) -> String {
    if memory_on {
        prefix_chars(&store.text(), WIRE_LIMIT_CHARS)
    } else {
        String::new()
    }
}

/// "Remember that I use Arc", "I prefer dark mode", "always reply in French".
pub fn stated_preference(text: &str) -> Option<String> {
    let t = text.trim();
    let lower = t.to_lowercase();
    for p in ["remember that ", "remember: ", "remember "] {
        if lower.starts_with(p) && t.is_char_boundary(p.len()) {
            return Some(t[p.len()..].to_string());
        }
    }
    let prefixes = [
        "i prefer ",
        "i always ",
        "i never ",
        "i like ",
        "i use ",
        "call me ",
        "always ",
        "never ",
        "my name is ",
    ];
    prefixes.iter().any(|p| lower.starts_with(p)).then(|| t.to_string())
}

/// One line, capped, with anything that looks like a key or a password dropped.
pub fn clean(text: &str) -> Option<String> {
    let lower = text.to_lowercase();
    if ["password", "passcode", "api key", "secret", "token"]
        .iter()
        .any(|w| lower.contains(w))
    {
        return None;
    }
    let words: Vec<&str> = text.split_whitespace().filter(|w| !looks_secret(w)).collect();
    let t = words.join(" ");
    if t.is_empty() {
        return None;
    }
    Some(prefix_chars(&t, MAX_ENTRY_CHARS))
}

/// A long run of key characters with letters and digits mixed.
pub fn looks_secret(w: &str) -> bool {
    let core = w.trim_matches(|c: char| c.is_ascii_punctuation() || (!c.is_alphanumeric() && !c.is_whitespace()));
    if core.chars().count() < 20 {
        return false;
    }
    let allowed = |c: char| c.is_alphanumeric() || "-_./+=".contains(c);
    core.chars().all(allowed) && core.chars().any(|c| c.is_numeric()) && core.chars().any(|c| c.is_alphabetic())
}

/// Which task updates go into memory: only tasks the user started, when
/// they become active, with memory on and outside the first-run dry run.
/// A task the model added never becomes a stored task or preference.
pub fn remembers(u: &TaskUpdate, memory_on: bool, first_run: bool) -> bool {
    memory_on && !first_run && u.origin.as_deref() == Some("user") && u.state == "active"
}

#[cfg(test)]
mod tests {
    use super::super::paths::test_dir::TestDir;
    use super::*;

    #[test]
    fn records_tasks_and_preferences() {
        let mut m = MemoryStore::in_memory();
        m.record("Open the budget sheet", 1000).unwrap();
        m.record("I prefer dark mode", 2000).unwrap();
        m.record("remember that I use Arc", 3000).unwrap();
        m.record("open the BUDGET sheet", 4000).unwrap(); // case-insensitive dedup
        assert_eq!(m.contents.tasks.len(), 3);
        assert_eq!(m.contents.tasks[0].text, "open the BUDGET sheet");
        assert_eq!(m.contents.tasks[0].at, "1970-01-01T00:00:04Z");
        assert_eq!(m.contents.tasks[0].at_ms(), Some(4000));
        let prefs: Vec<&str> = m.contents.preferences.iter().map(|e| e.text.as_str()).collect();
        assert_eq!(prefs, vec!["I use Arc", "I prefer dark mode"]);
        assert_eq!(
            m.text(),
            "Stated preferences: I use Arc | I prefer dark mode\nRecent tasks (newest first): open the BUDGET sheet | \
             remember that I use Arc | I prefer dark mode"
        );
        m.clear().unwrap();
        assert_eq!(m.text(), "");
    }

    #[test]
    fn caps_and_truncation() {
        let mut m = MemoryStore::in_memory();
        for i in 0..20 {
            m.record(&format!("always task number {i} {}", "x".repeat(300)), i)
                .unwrap();
        }
        assert_eq!(m.contents.tasks.len(), MAX_TASKS);
        assert_eq!(m.contents.preferences.len(), MAX_PREFERENCES);
        assert!(
            m.contents
                .tasks
                .iter()
                .all(|e| e.text.chars().count() == MAX_ENTRY_CHARS)
        );
        assert_eq!(m.text().chars().count(), MAX_CONTEXT_CHARS);
        assert!(memory_set_text(&m, true).chars().count() <= WIRE_LIMIT_CHARS);
        assert_eq!(memory_set_text(&m, false), "");
        // Multi-byte text is cut on characters.
        assert_eq!(prefix_chars("ééé", 2), "éé");
    }

    #[test]
    fn secrets_never_enter_memory() {
        assert_eq!(clean("my password is hunter2"), None);
        assert_eq!(clean("use this API key now"), None);
        assert_eq!(
            clean("log in with sk1234567890abcdefghij please").as_deref(),
            Some("log in with please")
        );
        assert_eq!(clean("   "), None);
        assert!(looks_secret("(abcdef1234567890ABCDEF)"));
        assert!(!looks_secret("abcdefghijklmnopqrstuvwxyz"), "no digits: a word");
        assert!(!looks_secret("short1"));
        assert_eq!(stated_preference("Never open Edge").as_deref(), Some("Never open Edge"));
        assert_eq!(stated_preference("Remember: tea"), Some("tea".into()));
        assert_eq!(stated_preference("open mail"), None);
    }

    #[test]
    fn only_user_started_active_tasks_are_remembered() {
        let mut u = TaskUpdate {
            task_id: "1".into(),
            state: "active".into(),
            title: "t".into(),
            notes: vec![],
            origin: Some("user".into()),
        };
        assert!(remembers(&u, true, false));
        assert!(!remembers(&u, false, false));
        assert!(!remembers(&u, true, true));
        u.state = "done".into();
        assert!(!remembers(&u, true, false));
        u.state = "active".into();
        u.origin = Some("model".into());
        assert!(!remembers(&u, true, false));
        u.origin = None;
        assert!(!remembers(&u, true, false));
        let mut m = MemoryStore::in_memory();
        let mut r = super::super::history::TaskRecord {
            title: "From the model".into(),
            origin: Some("model".into()),
            ..Default::default()
        };
        m.remember(&r).unwrap();
        assert!(m.contents.is_empty());
        r.origin = Some("user".into());
        m.remember(&r).unwrap();
        assert_eq!(m.contents.tasks.len(), 1);
    }

    #[test]
    fn the_file_round_trips_in_the_mac_format() {
        let d = TestDir::new("memory");
        let p = d.path().join(".freefall").join("memory.json");
        let mut m = MemoryStore::load(&p);
        m.record("I like tea", 86_400_000).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        assert_eq!(v["version"], 1);
        assert_eq!(v["tasks"][0]["at"], "1970-01-02T00:00:00Z");
        assert_eq!(v["preferences"][0]["text"], "I like tea");
        assert_eq!(MemoryStore::load(&p).contents, m.contents);
        // A file the Mac wrote (fractional seconds absent, keys sorted).
        std::fs::write(
            &p,
            br#"{"preferences":[],"tasks":[{"at":"2026-01-01T00:00:00Z","text":"x"}],"version":1}"#,
        )
        .unwrap();
        assert_eq!(MemoryStore::load(&p).text(), "Recent tasks (newest first): x");
        m.clear().unwrap();
        assert!(!p.exists());
    }
}
