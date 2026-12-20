//! `open "App or folder"` (F31): which Start menu app, known folder or link
//! a name means. Pure; the candidates come from `win::launch` (the
//! AppsFolder and the known folders).
//!
//! Rules, in order: an exact name (case-insensitive; `.exe` and `.lnk`
//! ignored) wins; else the only candidate whose name starts with the query;
//! else the only one with a word starting with it. Two or more at the same
//! rule: ambiguous, so nothing (the model asks or names it better).
//!
//! [`plan_open`] comes first: links (http, https, mailto), absolute folder
//! paths and folder names, as the Mac app's `OpenTarget`.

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

/// What `open "name"` means, before anything is looked up on the system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenPlan {
    /// A web link (`draft: false`) or a mail draft (`mailto:`, `draft: true`).
    Link { url: String, draft: bool },
    /// An absolute folder path (already expanded and normalised); it is
    /// opened only when it is an existing folder.
    Path(String),
    /// A well-known folder named in words ("downloads").
    Known(KnownFolder),
    /// A name to look up among the Start menu apps.
    App(String),
}

/// The folders `open` knows by name (the Mac's list, in Windows terms).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnownFolder {
    Home,
    Desktop,
    Documents,
    Downloads,
    Pictures,
    Music,
    Videos,
    Public,
}

/// Spoken folder names; "movies" is the Mac's word for Videos.
pub const FOLDER_NAMES: &[(&str, KnownFolder)] = &[
    ("home", KnownFolder::Home),
    ("home folder", KnownFolder::Home),
    ("user folder", KnownFolder::Home),
    ("desktop", KnownFolder::Desktop),
    ("documents", KnownFolder::Documents),
    ("my documents", KnownFolder::Documents),
    ("downloads", KnownFolder::Downloads),
    ("pictures", KnownFolder::Pictures),
    ("music", KnownFolder::Music),
    ("videos", KnownFolder::Videos),
    ("movies", KnownFolder::Videos),
    ("public", KnownFolder::Public),
];

/// Errors of `open` that the brain knows.
pub const OPEN_NOT_FOUND: &str = "open_not_found";
pub const OPEN_INVALID_URL: &str = "open_invalid_url";
pub const OPEN_SCHEME_REFUSED: &str = "open_scheme_refused";

/// Longest link `open` accepts (as the Mac app).
pub const MAX_LINK: usize = 200;

/// Decide what `name` is. `home` is the user's profile folder, for `~`.
/// Order as on the Mac: a link (a refused scheme never falls through to an
/// app lookup), a path, a known folder name, then an app name. A name with
/// a slash that is not an absolute path is nothing.
pub fn plan_open(name: &str, home: &str) -> Result<OpenPlan, &'static str> {
    let n = name.trim();
    if n.is_empty() || n.contains('\0') {
        return Err(OPEN_NOT_FOUND);
    }
    if let Some(link) = link(n)? {
        return Ok(link);
    }
    if let Some(p) = absolute_path(n, home) {
        return p.map(OpenPlan::Path).ok_or(OPEN_NOT_FOUND);
    }
    let low = norm(n);
    if let Some((_, k)) = FOLDER_NAMES.iter().find(|(w, _)| *w == low) {
        return Ok(OpenPlan::Known(*k));
    }
    if n.contains(['/', '\\']) {
        return Err(OPEN_NOT_FOUND);
    }
    Ok(OpenPlan::App(n.to_string()))
}

/// `Some(plan)` for a link, `None` when `n` has no scheme (a drive letter
/// such as `C:` is not a scheme), an error for a refused or broken link.
pub fn link(n: &str) -> Result<Option<OpenPlan>, &'static str> {
    let Some(colon) = n.find(':') else {
        return Ok(None);
    };
    let scheme = &n[..colon];
    let is_scheme = scheme.len() >= 2
        && scheme.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'));
    if !is_scheme {
        return Ok(None);
    }
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "mailto") {
        return Err(OPEN_SCHEME_REFUSED);
    }
    if n.len() > MAX_LINK || !n.chars().all(url_char) {
        return Err(OPEN_INVALID_URL);
    }
    let decoded = percent_decode(n).ok_or(OPEN_INVALID_URL)?;
    if decoded.iter().any(|b| *b < 0x20 || *b == 0x7f) {
        return Err(OPEN_INVALID_URL);
    }
    let rest = &n[colon + 1..];
    if scheme == "mailto" {
        mailto_ok(rest).then_some(()).ok_or(OPEN_INVALID_URL)?;
        return Ok(Some(OpenPlan::Link {
            url: n.to_string(),
            draft: true,
        }));
    }
    let after = rest.strip_prefix("//").ok_or(OPEN_INVALID_URL)?;
    let end = after.find(['/', '?', '#']).unwrap_or(after.len());
    let authority = &after[..end];
    if authority.contains('@') {
        return Err(OPEN_INVALID_URL); // no user or password in a link
    }
    let (host, port) = match authority.rfind(':') {
        Some(i) if !authority.ends_with(']') => (&authority[..i], Some(&authority[i + 1..])),
        _ => (authority, None),
    };
    if host.is_empty() || host.contains('%') {
        return Err(OPEN_INVALID_URL);
    }
    if let Some(p) = port {
        let ok = !p.is_empty() && p.len() <= 5 && p.chars().all(|c| c.is_ascii_digit());
        if !ok || !(1..=65535).contains(&p.parse::<u32>().unwrap_or(0)) {
            return Err(OPEN_INVALID_URL);
        }
    }
    Ok(Some(OpenPlan::Link {
        url: n.to_string(),
        draft: false,
    }))
}

/// Characters a URL may hold as written (RFC 3986, no spaces, no `\`).
fn url_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || "-._~:/?#[]@!$&'()*+,;=%".contains(c)
}

fn percent_decode(s: &str) -> Option<Vec<u8>> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    Some(out)
}

/// `mailto:who@host?subject=..&body=..`: one plain address, only subject
/// and body, each with a value; no fragment, no `//host`.
fn mailto_ok(rest: &str) -> bool {
    if rest.contains('#') || rest.starts_with("//") {
        return false;
    }
    let (addr, query) = match rest.split_once('?') {
        Some((a, q)) => (a, Some(q)),
        None => (rest, None),
    };
    let Some((user, domain)) = addr.split_once('@') else {
        return false;
    };
    let user_ok = !user.is_empty() && !user.contains(['@', '/', ':', ',', ';', '?', '&', '%']);
    let domain_ok = !domain.is_empty()
        && domain
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '.' | '-'));
    let query_ok = query.is_none_or(|q| {
        q.split('&').all(|item| match item.split_once('=') {
            Some((k, _)) => matches!(k.to_ascii_lowercase().as_str(), "subject" | "body"),
            None => false,
        })
    });
    user_ok && domain_ok && query_ok
}

/// `C:\x`, `C:/x`, `~`, `~\x`: Some(Some(normalised path)); a network path
/// (`\\server\share`) or one that climbs above its root is Some(None)
/// (never opened); anything else None (not a path).
pub fn absolute_path(n: &str, home: &str) -> Option<Option<String>> {
    let raw = if n == "~" || n.starts_with("~/") || n.starts_with("~\\") {
        format!("{}{}", home.trim_end_matches(['/', '\\']), &n[1..])
    } else if n.starts_with("\\\\") || n.starts_with("//") {
        return Some(None);
    } else {
        let b = n.as_bytes();
        let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/');
        if !drive && !(b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':') {
            return None;
        }
        n.to_string()
    };
    let raw = raw.replace('/', "\\");
    let mut parts = raw.split('\\').filter(|p| !p.is_empty());
    let root = parts.next()?;
    let b = root.as_bytes();
    if !(b.len() == 2 && b[0].is_ascii_alphabetic() && b[1] == b':') {
        return Some(None);
    }
    let mut kept: Vec<&str> = Vec::new();
    for p in parts {
        match p {
            "." => {}
            ".." => {
                kept.pop()?;
            }
            p => kept.push(p),
        }
    }
    let root = root.to_ascii_uppercase();
    Some(Some(if kept.is_empty() {
        format!("{root}\\")
    } else {
        format!("{root}\\{}", kept.join("\\"))
    }))
}

/// The executable an AppsFolder id names, lowercased, when it is a path
/// (`{GUID}\notepad.exe`, `C:\x\app.exe`); None for a Store app's
/// AppUserModelID (`Pkg_xyz!App`). Used to see whether the app came to the
/// front after a launch.
pub fn exe_of_app_id(id: &str) -> Option<String> {
    let last = id.rsplit(['\\', '/']).next()?.to_lowercase();
    (last.ends_with(".exe") && last.len() > 4).then_some(last)
}

/// A Store app's AppUserModelID (`Family!App`): launched through the
/// activation manager, which says which process it started.
pub fn is_package_app_id(id: &str) -> bool {
    id.contains('!') && !id.contains(['\\', '/'])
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

    #[test]
    fn links_are_http_https_or_mailto_and_well_formed() {
        let ok = |s: &str| plan_open(s, "C:\\Users\\u");
        assert_eq!(
            ok("https://example.com/a?b=1#c"),
            Ok(OpenPlan::Link {
                url: "https://example.com/a?b=1#c".into(),
                draft: false
            })
        );
        assert!(matches!(
            ok("HTTP://localhost:8080"),
            Ok(OpenPlan::Link { draft: false, .. })
        ));
        assert!(matches!(
            ok("mailto:ann@example.com?subject=Hi&body=See%20you"),
            Ok(OpenPlan::Link { draft: true, .. })
        ));
        assert_eq!(ok("file:///C:/Windows"), Err(OPEN_SCHEME_REFUSED));
        assert_eq!(ok("javascript:alert(1)"), Err(OPEN_SCHEME_REFUSED));
        assert_eq!(ok("ms-settings:privacy"), Err(OPEN_SCHEME_REFUSED));
        assert_eq!(ok("https://user:pw@example.com"), Err(OPEN_INVALID_URL));
        assert_eq!(ok("https://"), Err(OPEN_INVALID_URL));
        assert_eq!(ok("https:example.com"), Err(OPEN_INVALID_URL));
        assert_eq!(ok("https://exa mple.com"), Err(OPEN_INVALID_URL));
        assert_eq!(ok("https://example.com:0"), Err(OPEN_INVALID_URL));
        assert_eq!(ok("https://example.com:70000"), Err(OPEN_INVALID_URL));
        assert_eq!(ok("https://example.com/%0a"), Err(OPEN_INVALID_URL));
        assert_eq!(ok("https://example.com\\x"), Err(OPEN_INVALID_URL));
        assert_eq!(ok(&format!("https://e.com/{}", "a".repeat(200))), Err(OPEN_INVALID_URL));
        assert_eq!(ok("mailto:ann@example.com?cc=x@y.z"), Err(OPEN_INVALID_URL));
        assert_eq!(ok("mailto:a,b@example.com"), Err(OPEN_INVALID_URL));
        assert_eq!(ok("mailto:ann@example.com#x"), Err(OPEN_INVALID_URL));
    }

    #[test]
    fn paths_folders_and_app_names() {
        let home = "C:\\Users\\u";
        assert_eq!(plan_open("C:\\Temp", home), Ok(OpenPlan::Path("C:\\Temp".into())));
        assert_eq!(
            plan_open("d:/ffw/./x/../y", home),
            Ok(OpenPlan::Path("D:\\ffw\\y".into()))
        );
        assert_eq!(plan_open("C:", home), Ok(OpenPlan::Path("C:\\".into())));
        assert_eq!(plan_open("~", home), Ok(OpenPlan::Path("C:\\Users\\u".into())));
        assert_eq!(
            plan_open("~/Downloads", home),
            Ok(OpenPlan::Path("C:\\Users\\u\\Downloads".into()))
        );
        assert_eq!(plan_open("C:\\..\\..", home), Err(OPEN_NOT_FOUND), "above the root");
        assert_eq!(plan_open("\\\\server\\share", home), Err(OPEN_NOT_FOUND), "network");
        assert_eq!(
            plan_open("Downloads", home),
            Ok(OpenPlan::Known(KnownFolder::Downloads))
        );
        assert_eq!(plan_open(" Home Folder ", home), Ok(OpenPlan::Known(KnownFolder::Home)));
        assert_eq!(plan_open("movies", home), Ok(OpenPlan::Known(KnownFolder::Videos)));
        assert_eq!(plan_open("Notepad", home), Ok(OpenPlan::App("Notepad".into())));
        assert_eq!(plan_open("some/thing", home), Err(OPEN_NOT_FOUND));
        assert_eq!(plan_open("bin\\x.exe", home), Err(OPEN_NOT_FOUND));
        assert_eq!(plan_open("   ", home), Err(OPEN_NOT_FOUND));
        assert_eq!(plan_open("Word", home), Ok(OpenPlan::App("Word".into())));
    }

    #[test]
    fn app_ids_tell_package_apps_from_programs() {
        assert!(is_package_app_id("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"));
        assert!(!is_package_app_id(
            "{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\notepad.exe"
        ));
        assert_eq!(
            exe_of_app_id("{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\\Notepad.EXE").as_deref(),
            Some("notepad.exe")
        );
        assert_eq!(exe_of_app_id("Microsoft.WindowsCalculator_8wekyb3d8bbwe!App"), None);
        assert_eq!(exe_of_app_id("Microsoft.Windows.Explorer"), None);
        assert_eq!(exe_of_app_id(".exe"), None);
    }
}
