//! Per-app notes (F17, UI-16): instructions the model follows in one app
//! only. The brain keeps them (src/freefall/app_notes.py); Settings > Privacy
//! lists, adds and removes them by running its `notes --json` command
//! through the brain's own Python (P1 `brain_cli`). Port of
//! FreefallCore/AppNotes.swift.

use std::collections::BTreeMap;

use serde::Deserialize;

/// The brain's limits (app_notes.py).
pub const MAX_APPS: usize = 10;
pub const MAX_NOTES_PER_APP: usize = 5;
pub const MAX_CHARS: usize = 200;
pub const MAX_APP_NAME: usize = 256;

/// What to do.
#[derive(Clone, Debug, PartialEq)]
pub enum NotesOp {
    List,
    Add { app: String, text: String },
    Remove { app: String },
    Clear,
}

/// The `freefall.cli` arguments (after `python -m freefall.cli`). `--`
/// ends the options, so an app name or note that starts with "-" is still
/// read as the app or the note.
pub fn notes_args(op: NotesOp) -> Vec<String> {
    let mut v: Vec<String> = vec!["notes".into(), "--json".into()];
    match op {
        NotesOp::List => v.push("list".into()),
        NotesOp::Add { app, text } => v.extend(["add".into(), "--".into(), app, text]),
        NotesOp::Remove { app } => v.extend(["remove".into(), "--".into(), app]),
        NotesOp::Clear => v.push("clear".into()),
    }
    v
}

/// The full Python arguments: `-m freefall.cli` plus [`notes_args`].
pub fn python_args(op: NotesOp) -> Vec<String> {
    let mut v = vec!["-m".to_string(), "freefall.cli".to_string()];
    v.extend(notes_args(op));
    v
}

/// A note as typed: one line, trimmed, 1 to 200 characters.
pub fn check_note(app: &str, text: &str) -> Result<(String, String), String> {
    let a = app.trim();
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if a.is_empty() {
        return Err("Pick an app first.".into());
    }
    if a.chars().count() > MAX_APP_NAME {
        return Err("That app name is too long.".into());
    }
    if t.is_empty() {
        return Err("Write the note first.".into());
    }
    if t.chars().count() > MAX_CHARS {
        return Err(format!("A note can be at most {MAX_CHARS} characters."));
    }
    Ok((a.to_string(), t))
}

/// What `notes --json` prints.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct NotesAnswer {
    pub ok: bool,
    #[serde(default)]
    pub error: Option<String>,
    /// The app name the notes are stored under.
    #[serde(default)]
    pub app: Option<String>,
    #[serde(default)]
    pub apps: BTreeMap<String, Vec<String>>,
    /// Notes are sent at all (`app_notes` in the brain's config).
    #[serde(default = "yes")]
    pub enabled: bool,
}

fn yes() -> bool {
    true
}

impl NotesAnswer {
    /// App names in the order Settings shows them (case-insensitive).
    pub fn app_names(&self) -> Vec<&str> {
        let mut v: Vec<&str> = self.apps.keys().map(String::as_str).collect();
        v.sort_by_key(|a| a.to_lowercase());
        v
    }
}

/// The last JSON line of the tool's output (a warning printed before it
/// is skipped).
pub fn parse_answer(out: &str) -> Result<NotesAnswer, String> {
    let line = out
        .lines()
        .map(str::trim)
        .rfind(|l| l.starts_with('{'))
        .ok_or("the brain's notes command printed no answer")?;
    serde_json::from_str(line).map_err(|e| format!("the brain's notes answer could not be read: {e}"))
}

/// Every (app, note) pair, apps in Settings order. Err: the output could
/// not be read, or the brain refused (its own words).
pub fn parse_notes(json: &str) -> Result<Vec<(String, String)>, String> {
    let a = parse_answer(json)?;
    if !a.ok {
        return Err(a.error.unwrap_or_else(|| "the notes could not be changed".into()));
    }
    Ok(a.app_names()
        .into_iter()
        .flat_map(|app| a.apps[app].iter().map(move |n| (app.to_string(), n.clone())))
        .collect())
}

/// The apps Settings offers: names as the client reports the front app
/// (the brain matches by that name), each once, ours left out, sorted.
pub fn choices(running: &[String], own: &str) -> Vec<String> {
    let mut seen = std::collections::BTreeSet::new();
    let mut out: Vec<String> = running
        .iter()
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(own) && seen.insert(n.to_lowercase()))
        .collect();
    out.sort_by_key(|a| a.to_lowercase());
    out
}

/// The app's copy of the notes, read off the UI thread, and the order of
/// its reads and changes: one change at a time, and a read that a change
/// overtook is dropped (it may predate the change) and made again.
#[derive(Debug, Default)]
pub struct NotesCache {
    notes: Option<Vec<(String, String)>>,
    /// The generation a running read started in.
    reading: Option<u64>,
    /// Bumped when a change finishes.
    generation: u64,
    changing: bool,
}

/// Why an add or remove waits.
pub const NOTE_CHANGE_BUSY: &str = "A note is being saved; try again in a moment.";

impl NotesCache {
    /// The notes read last (none yet: empty).
    pub fn shown(&self) -> Vec<(String, String)> {
        self.notes.clone().unwrap_or_default()
    }

    /// A read to start now (its generation), when none is current or running.
    pub fn start_read(&mut self) -> Option<u64> {
        if self.notes.is_some() || self.reading.is_some() {
            return None;
        }
        self.reading = Some(self.generation);
        Some(self.generation)
    }

    /// A read started in `generation` ended; false when a change finished
    /// meanwhile (the result is dropped and the next look reads again).
    pub fn read_done(&mut self, generation: u64, notes: Result<Vec<(String, String)>, String>) -> bool {
        self.reading = None;
        if generation != self.generation {
            return false;
        }
        self.notes = Some(notes.unwrap_or_default());
        true
    }

    /// An add or remove may start (one at a time).
    pub fn start_change(&mut self) -> Result<(), String> {
        if self.changing {
            return Err(NOTE_CHANGE_BUSY.into());
        }
        self.changing = true;
        Ok(())
    }

    /// The add or remove ended: what was read is stale.
    pub fn change_done(&mut self) {
        self.changing = false;
        self.generation += 1;
        self.notes = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note(app: &str) -> Vec<(String, String)> {
        vec![(app.to_string(), "sign as Sam".to_string())]
    }

    #[test]
    fn a_read_overtaken_by_a_change_is_dropped_and_made_again() {
        let mut c = NotesCache::default();
        let first = c.start_read().unwrap();
        assert_eq!(c.start_read(), None, "one read at a time");
        c.start_change().unwrap();
        assert_eq!(c.start_change(), Err(NOTE_CHANGE_BUSY.into()), "one change at a time");
        // The add ends before the read that may have missed it.
        c.change_done();
        assert_eq!(c.start_read(), None, "the old read still runs");
        assert!(!c.read_done(first, Ok(vec![])), "stale: dropped");
        assert_eq!(c.shown(), vec![]);
        let again = c.start_read().expect("read again");
        assert!(c.read_done(again, Ok(note("Mail"))));
        assert_eq!(c.shown(), note("Mail"));
        assert_eq!(c.start_read(), None, "kept until the next change");
        c.start_change().unwrap();
        c.change_done();
        assert!(c.start_read().is_some());
    }

    #[test]
    fn arguments() {
        assert_eq!(notes_args(NotesOp::List), vec!["notes", "--json", "list"]);
        assert_eq!(
            notes_args(NotesOp::Add {
                app: "-Mail".into(),
                text: "Sign with Sam".into()
            }),
            vec!["notes", "--json", "add", "--", "-Mail", "Sign with Sam"]
        );
        assert_eq!(
            notes_args(NotesOp::Remove { app: "Mail".into() }),
            vec!["notes", "--json", "remove", "--", "Mail"]
        );
        assert_eq!(notes_args(NotesOp::Clear), vec!["notes", "--json", "clear"]);
        assert_eq!(python_args(NotesOp::List)[..3], ["-m", "freefall.cli", "notes"]);
    }

    #[test]
    fn note_limits() {
        assert_eq!(
            check_note(" Mail ", "  sign\nwith  Sam "),
            Ok(("Mail".into(), "sign with Sam".into()))
        );
        assert!(check_note("", "x").is_err());
        assert!(check_note("Mail", " ").is_err());
        assert!(check_note("Mail", &"é".repeat(200)).is_ok());
        assert!(check_note("Mail", &"é".repeat(201)).is_err());
    }

    #[test]
    fn parsing_the_answer() {
        let out = "warning: something\n{\"ok\": true, \"error\": null, \"app\": \"Mail\", \
                   \"apps\": {\"zed\": [\"z1\"], \"Mail\": [\"m1\", \"m2\"]}, \"enabled\": false}\n";
        let a = parse_answer(out).unwrap();
        assert!(a.ok && !a.enabled);
        assert_eq!(a.app.as_deref(), Some("Mail"));
        assert_eq!(a.app_names(), vec!["Mail", "zed"]);
        assert_eq!(
            parse_notes(out).unwrap(),
            vec![
                ("Mail".to_string(), "m1".to_string()),
                ("Mail".to_string(), "m2".to_string()),
                ("zed".to_string(), "z1".to_string())
            ]
        );
        let refused = r#"{"ok": false, "error": "no notes for Paint", "app": null, "apps": {}, "enabled": true}"#;
        assert_eq!(parse_notes(refused), Err("no notes for Paint".into()));
        assert!(parse_answer("Traceback ...").is_err());
        assert!(parse_answer("{not json").is_err());
        // ASCII escapes from json.dumps(ensure_ascii=True).
        let esc = r#"{"ok":true,"apps":{"Caf\u00e9":["th\u00e9"]},"enabled":true}"#;
        assert_eq!(parse_notes(esc).unwrap(), vec![("Café".to_string(), "thé".to_string())]);
    }

    #[test]
    fn app_choices() {
        let r: Vec<String> = ["Notepad", " notepad ", "", "Freefall", "Excel"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            choices(&r, "freefall"),
            vec!["Excel".to_string(), "Notepad".to_string()]
        );
    }
}
