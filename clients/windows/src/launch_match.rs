//! `open "App or folder"` (F31): which Start menu app, known folder or link
//! a name means. Pure; the candidates come from `win::launch` (the
//! AppsFolder and the known folders).
//!
//! Rules, in order: an exact name (case-insensitive; `.exe` and `.lnk`
//! ignored) wins; else the only candidate whose name starts with the query;
//! else the only one with a word starting with it. Two or more at the same
//! rule: ambiguous, so nothing (the model asks or names it better).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenKind {
    App,
    Folder,
    Url,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// What the user sees (Start menu name, folder name).
    pub name: String,
    pub kind: OpenKind,
    /// How to open it: an AppUserModelID, a path or a URL.
    pub id: String,
}

fn norm(s: &str) -> String {
    let s = s.trim().to_lowercase();
    let s = s.strip_suffix(".exe").or_else(|| s.strip_suffix(".lnk")).unwrap_or(&s);
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The candidate `query` names, or None when none or several match.
pub fn best_match<'a>(query: &str, c: &'a [Candidate]) -> Option<&'a Candidate> {
    let q = norm(query);
    if q.is_empty() {
        return None;
    }
    let only = |hits: Vec<&'a Candidate>| -> Option<Option<&'a Candidate>> {
        match hits.len() {
            0 => None,
            1 => Some(Some(hits[0])),
            _ => {
                // Several entries for the same thing (two shortcuts to one app) are one.
                let first = hits[0];
                Some(hits.iter().all(|h| h.id == first.id).then_some(first))
            }
        }
    };
    let names: Vec<(String, &Candidate)> = c.iter().map(|x| (norm(&x.name), x)).collect();
    let exact = names.iter().filter(|(n, _)| *n == q).map(|(_, x)| *x).collect();
    if let Some(r) = only(exact) {
        return r;
    }
    let prefix = names
        .iter()
        .filter(|(n, _)| n.starts_with(&q))
        .map(|(_, x)| *x)
        .collect();
    if let Some(r) = only(prefix) {
        return r;
    }
    let word = names
        .iter()
        .filter(|(n, _)| n.split([' ', '-', '_', '.']).any(|w| w.starts_with(&q)))
        .map(|(_, x)| *x)
        .collect();
    only(word).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(name: &str, id: &str) -> Candidate {
        Candidate {
            name: name.into(),
            kind: OpenKind::App,
            id: id.into(),
        }
    }

    #[test]
    fn exact_then_prefix_then_word_and_ambiguity_is_nothing() {
        let c = vec![
            app("Notepad", "notepad"),
            app("Notepad++", "npp"),
            app("Microsoft Edge", "edge"),
            app("Calculator", "calc"),
            app("Visual Studio Code", "code"),
            app("Visual Studio 2022", "vs"),
            Candidate {
                name: "Downloads".into(),
                kind: OpenKind::Folder,
                id: "C:/Users/u/Downloads".into(),
            },
        ];
        assert_eq!(best_match("notepad", &c).unwrap().id, "notepad", "exact beats prefix");
        assert_eq!(best_match("Notepad.exe", &c).unwrap().id, "notepad");
        assert_eq!(best_match("calc", &c).unwrap().id, "calc", "unique prefix");
        assert_eq!(best_match("edge", &c).unwrap().id, "edge", "word start");
        assert_eq!(best_match("downloads", &c).unwrap().kind, OpenKind::Folder);
        assert_eq!(best_match("visual studio", &c), None, "two apps");
        assert_eq!(best_match("code", &c).unwrap().id, "code");
        assert_eq!(best_match("photoshop", &c), None);
        assert_eq!(best_match("  ", &c), None);
        // Two shortcuts to one app are one match.
        let dup = vec![app("Paint", "mspaint"), app("Paint ", "mspaint")];
        assert_eq!(best_match("paint", &dup).unwrap().id, "mspaint");
    }
}
