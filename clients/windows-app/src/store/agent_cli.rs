//! Agent CLIs (F18, UI-17): "Use my ChatGPT plan" through the Codex CLI,
//! and the "Signed in on this PC" cards for codex, claude and agy. Ports of
//! FreefallCore/ChatGPTPlan.swift and AgentAccounts.swift.
//!
//! Freefall never installs a CLI and never reads its credential files: it
//! finds the CLI in the usual install folders and absolute PATH folders,
//! runs only its status or `login` command with a trimmed environment (no
//! keys), and reduces the output to a category. The sign-in link `codex
//! login` prints is offered only when it is OpenAI's own page over HTTPS,
//! and opened only on the user's click. Running the command (job object,
//! timeout) is P1's `brain_cli`/subproc; std's Command runs a `.cmd` shim
//! safely (it quotes for cmd.exe and refuses arguments it cannot quote).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The CLIs onboarding looks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AgentCli {
    Codex,
    Claude,
    Antigravity,
}

impl AgentCli {
    pub const ALL: [AgentCli; 3] = [AgentCli::Codex, AgentCli::Claude, AgentCli::Antigravity];

    /// The executable's name without extension.
    pub fn binary(self) -> &'static str {
        match self {
            AgentCli::Codex => "codex",
            AgentCli::Claude => "claude",
            AgentCli::Antigravity => "agy",
        }
    }

    /// The CLI's own sign-in check: never a login, never a prompt.
    pub fn status_args(self) -> &'static [&'static str] {
        match self {
            AgentCli::Codex => &["login", "status"],
            AgentCli::Claude => &["auth", "status"],
            AgentCli::Antigravity => &["login", "--status"],
        }
    }

    pub fn account_name(self) -> &'static str {
        match self {
            AgentCli::Codex => "ChatGPT",
            AgentCli::Claude => "Claude",
            AgentCli::Antigravity => "Antigravity",
        }
    }

    /// An explicit path for this CLI (absolute; nothing else is tried).
    pub fn explicit_variable(self) -> Option<&'static str> {
        (self == AgentCli::Codex).then_some("FREEFALL_CODEX_BIN")
    }

    /// What the card's button does.
    pub fn route(self) -> AgentRoute {
        match self {
            AgentCli::Codex => AgentRoute::Provider(super::models::CHATGPT_PLAN),
            // Anthropic lets only its own apps use a Claude plan.
            AgentCli::Claude => AgentRoute::Manual("Anthropic"),
            AgentCli::Antigravity => AgentRoute::Manual("Gemini"),
        }
    }

    pub fn card_line(self) -> &'static str {
        match self {
            AgentCli::Codex => "Your ChatGPT plan through the Codex CLI. No API key.",
            AgentCli::Claude => "Anthropic lets only its own apps use a Claude plan. Add an Anthropic API key instead.",
            AgentCli::Antigravity => "Freefall cannot use Antigravity yet. A Gemini API key works today.",
        }
    }

    pub fn button_title(self) -> &'static str {
        match self {
            AgentCli::Codex => "Use ChatGPT",
            AgentCli::Claude => "Add Anthropic key",
            AgentCli::Antigravity => "Add Gemini key",
        }
    }

    /// Status output -> a category. The text itself is never kept.
    pub fn classify(self, exit_code: i32, output: &str) -> AgentAccount {
        match self {
            AgentCli::Codex => match classify_codex(exit_code, output) {
                SignIn::ChatGpt => AgentAccount::SignedIn,
                SignIn::ApiKey => AgentAccount::ApiKeyOnly,
                SignIn::SignedOut => AgentAccount::SignedOut,
                _ => AgentAccount::Unknown,
            },
            AgentCli::Claude => {
                if exit_code != 0 {
                    return AgentAccount::SignedOut;
                }
                // `claude auth status` prints JSON with a boolean loggedIn. Only that is read.
                let (Some(a), Some(b)) = (output.find('{'), output.rfind('}')) else {
                    return AgentAccount::Unknown;
                };
                if b < a {
                    return AgentAccount::Unknown;
                }
                match serde_json::from_str::<serde_json::Value>(&output[a..=b])
                    .ok()
                    .and_then(|v| v.get("loggedIn").and_then(|l| l.as_bool()))
                {
                    Some(true) => AgentAccount::SignedIn,
                    Some(false) => AgentAccount::SignedOut,
                    None => AgentAccount::Unknown,
                }
            }
            AgentCli::Antigravity => {
                if exit_code == 0 {
                    AgentAccount::SignedIn
                } else {
                    AgentAccount::SignedOut
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AgentRoute {
    /// Switch to this provider now (no key needed).
    Provider(&'static str),
    /// Open the key field of this provider.
    Manual(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AgentAccount {
    Checking,
    Missing,
    SignedIn,
    ApiKeyOnly,
    SignedOut,
    Unknown,
    TimedOut,
}

/// The Codex CLI's sign-in, for "Use my ChatGPT plan".
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SignIn {
    Unchecked,
    Missing,
    ChatGpt,
    ApiKey,
    SignedOut,
    Unknown,
}

impl SignIn {
    pub fn summary(self) -> &'static str {
        match self {
            SignIn::Unchecked => "Checking for the Codex CLI",
            SignIn::Missing => "Codex CLI not found. Install it, then run codex login in a terminal.",
            SignIn::ChatGpt => "Codex CLI found, signed in with ChatGPT.",
            SignIn::ApiKey => {
                "Codex is signed in with an API key, not a ChatGPT plan. Sign in with ChatGPT to use the plan."
            }
            SignIn::SignedOut => "Codex CLI found but not signed in. Sign in with ChatGPT to use the plan.",
            SignIn::Unknown => "Codex CLI found; could not tell if it is signed in.",
        }
    }

    pub fn usable(self) -> bool {
        self == SignIn::ChatGpt
    }

    pub fn can_sign_in(self) -> bool {
        matches!(self, SignIn::SignedOut | SignIn::ApiKey | SignIn::Unknown)
    }
}

/// `codex login status` -> a category.
pub fn classify_codex(exit_code: i32, output: &str) -> SignIn {
    let t = output.to_lowercase();
    if exit_code != 0 || t.contains("not logged in") {
        return SignIn::SignedOut;
    }
    if t.contains("chatgpt") {
        return SignIn::ChatGpt;
    }
    if t.contains("api key") {
        return SignIn::ApiKey;
    }
    SignIn::Unknown
}

pub const CHATGPT_EXPLAINER: &str = "Plans with your ChatGPT plan through the Codex CLI you signed in with. No API \
     key; Freefall only runs the CLI and never reads your Codex sign-in.";

/// `codex login` runs for the user; Codex opens its own page.
pub const SIGN_IN_ARGS: [&str; 1] = ["login"];
/// How long the browser step may take.
pub const SIGN_IN_TIMEOUT: Duration = Duration::from_secs(180);
/// How long a status check may take.
pub const STATUS_TIMEOUT: Duration = Duration::from_secs(10);

/// The sign-in link `codex login` printed, only when it is OpenAI's own
/// sign-in page over HTTPS (no user info, no port). Anything else is never
/// offered to open.
pub fn extract_login_url(out: &str) -> Option<String> {
    let seps = |c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>');
    for word in out.split(seps) {
        if !word.starts_with("https://") {
            continue;
        }
        let w = word.trim_end_matches(['.', ',', ';', ')']);
        let Some(u) = super::keycheck::parse_url(w) else {
            continue;
        };
        if u.scheme == "https" && u.host.eq_ignore_ascii_case("auth.openai.com") && !u.has_userinfo && u.port.is_none()
        {
            return Some(w.to_string());
        }
    }
    None
}

/// What to say when `codex login` ended without a ChatGPT sign-in; None when it worked.
pub fn sign_in_failure(exit_code: Option<i32>, timed_out: bool, cancelled: bool, after: SignIn) -> Option<String> {
    if after.usable() {
        return None;
    }
    Some(if cancelled {
        "Sign-in cancelled.".into()
    } else if timed_out {
        "Sign-in took longer than 3 minutes, so it stopped. Try again.".into()
    } else if after == SignIn::ApiKey {
        "Codex is still signed in with an API key. Pick \"Sign in with ChatGPT\" on the page.".into()
    } else if let Some(c) = exit_code.filter(|c| *c != 0) {
        format!("Codex could not finish signing in (exit {c}). Try again.")
    } else {
        "Codex did not report a ChatGPT sign-in. Try again.".into()
    })
}

// --- Finding a trusted CLI -------------------------------------------------

/// The environment, by upper-case name (Windows names are case-insensitive).
pub type Env = BTreeMap<String, String>;

/// The process environment, keys upper-cased.
pub fn process_env() -> Env {
    std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?.to_uppercase(), v.into_string().ok()?)))
        .collect()
}

fn env_path(env: &Env, name: &str) -> Option<PathBuf> {
    env.get(name).filter(|v| !v.trim().is_empty()).map(PathBuf::from)
}

/// The usual install folders, searched before PATH so an earlier PATH
/// folder cannot shadow a normal install: npm's global folder, the user's
/// own bin folders, WinGet links, Node in Program Files.
pub fn candidate_dirs(env: &Env) -> Vec<PathBuf> {
    let mut out = vec![];
    if let Some(a) = env_path(env, "APPDATA") {
        out.push(a.join("npm"));
    }
    if let Some(home) = env_path(env, "USERPROFILE").or_else(|| env_path(env, "HOME")) {
        for d in [".local/bin", ".npm-global/bin", ".bun/bin", ".volta/bin", ".cargo/bin"] {
            out.push(d.split('/').fold(home.clone(), |p, part| p.join(part)));
        }
    }
    if let Some(l) = env_path(env, "LOCALAPPDATA") {
        out.push(l.join("Microsoft").join("WinGet").join("Links"));
        out.push(l.join("Programs").join("codex"));
    }
    if let Some(pf) = env_path(env, "PROGRAMFILES") {
        out.push(pf.join("nodejs"));
    }
    out
}

/// PATH folders that may be searched: absolute only, never the current
/// folder (so PATH=. never runs .\codex.cmd).
pub fn path_dirs(path: Option<&str>, cwd: Option<&Path>) -> Vec<PathBuf> {
    let sep = if cfg!(windows) { ';' } else { ':' };
    path.unwrap_or("")
        .split(sep)
        .map(|d| d.trim().trim_matches('"'))
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .filter(|d| is_absolute_local(d) && cwd.is_none_or(|c| !same_path(c, d)))
        .collect()
}

fn same_path(a: &Path, b: &Path) -> bool {
    let n = |p: &Path| {
        p.to_string_lossy()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_lowercase()
    };
    n(a) == n(b)
}

/// An absolute path on a local drive (`C:\...` or `/...`), not a network
/// share (`\\server\...`) or a device path (`\\?\`, `\\.\`).
pub fn is_absolute_local(p: &Path) -> bool {
    let s = p.to_string_lossy();
    if s.starts_with("\\\\") || s.starts_with("//") {
        return false;
    }
    let b = s.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/');
    drive || (!cfg!(windows) && s.starts_with('/'))
}

/// Folders a CLI may run from: under the user's profile, Program Files or
/// the Windows folder, and never under a temp folder or Downloads, which
/// any program (or a browser) writes to. `..` is never accepted.
pub fn trusted_location(p: &Path, env: &Env) -> bool {
    if !is_absolute_local(p) || p.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return false;
    }
    let under = |root: &Path| {
        let r = root
            .to_string_lossy()
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_lowercase();
        let s = p.to_string_lossy().replace('\\', "/").to_lowercase();
        !r.is_empty() && (s == r || s.starts_with(&format!("{r}/")))
    };
    let mut bad: Vec<PathBuf> = ["TEMP", "TMP"].iter().filter_map(|n| env_path(env, n)).collect();
    if let Some(home) = env_path(env, "USERPROFILE") {
        bad.push(home.join("Downloads"));
        bad.push(home.join("AppData").join("Local").join("Temp"));
    }
    if bad.iter().any(|b| under(b)) {
        return false;
    }
    let good: Vec<PathBuf> = [
        "USERPROFILE",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "PROGRAMW6432",
        "SYSTEMROOT",
    ]
    .iter()
    .filter_map(|n| env_path(env, n))
    .collect();
    good.iter().any(|g| under(g)) || (!cfg!(windows) && is_absolute_local(p))
}

/// File names tried in each folder: a native executable, then npm's shim.
pub fn file_names(name: &str) -> Vec<String> {
    if cfg!(windows) {
        vec![format!("{name}.exe"), format!("{name}.cmd")]
    } else {
        vec![name.to_string()]
    }
}

/// The first trusted `name` in the candidate folders, then PATH. An
/// explicit path (`FREEFALL_CODEX_BIN` for codex) must be absolute and
/// trusted, and nothing else is tried. `exists` checks a file (injected
/// for tests).
pub fn find_with(
    name: &str,
    explicit: Option<&str>,
    env: &Env,
    cwd: Option<&Path>,
    exists: &dyn Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if let Some(e) = explicit.map(str::trim).filter(|e| !e.is_empty()) {
        let p = PathBuf::from(e);
        return (trusted_location(&p, env) && exists(&p)).then_some(p);
    }
    let mut seen: Vec<PathBuf> = vec![];
    let dirs = candidate_dirs(env)
        .into_iter()
        .chain(path_dirs(env.get("PATH").map(String::as_str), cwd));
    for dir in dirs {
        if seen.iter().any(|s| same_path(s, &dir)) {
            continue;
        }
        seen.push(dir.clone());
        if !trusted_location(&dir, env) {
            continue;
        }
        for f in file_names(name) {
            let c = dir.join(f);
            if exists(&c) {
                return Some(c);
            }
        }
    }
    None
}

/// The trusted `codex`, `claude` or `agy` on this PC.
pub fn find_agent_cli(name: &str) -> Option<PathBuf> {
    let env = process_env();
    let explicit = AgentCli::ALL
        .iter()
        .find(|c| c.binary() == name)
        .and_then(|c| c.explicit_variable())
        .and_then(|v| env.get(v).cloned());
    let cwd = std::env::current_dir().ok();
    find_with(name, explicit.as_deref(), &env, cwd.as_deref(), &|p| p.is_file())
}

/// The environment a CLI gets: what it needs to run and reach the network,
/// never the brain's keys; PATH is the CLI's folder plus trusted folders.
pub fn child_env(env: &Env, cli: &Path) -> Vec<(String, String)> {
    const KEEP: [&str; 27] = [
        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "USERPROFILE",
        "HOMEDRIVE",
        "HOMEPATH",
        "HOME",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMDATA",
        "PROGRAMFILES",
        "TEMP",
        "TMP",
        "USERNAME",
        "USERDOMAIN",
        "OS",
        "PROCESSOR_ARCHITECTURE",
        "NUMBER_OF_PROCESSORS",
        "LANG",
        "CODEX_HOME",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "HTTPS_PROXY",
        "HTTP_PROXY",
        "NO_PROXY",
    ];
    let mut out: Vec<(String, String)> = env
        .iter()
        .filter(|(k, _)| KEEP.contains(&k.as_str()) || k.starts_with("LC_") || k.as_str() == "ALL_PROXY")
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut path: Vec<PathBuf> = vec![];
    let sys = env_path(env, "SYSTEMROOT").map(|r| vec![r.join("System32"), r.clone()]);
    let dirs = cli
        .parent()
        .map(Path::to_path_buf)
        .into_iter()
        .chain(candidate_dirs(env))
        .chain(sys.unwrap_or_default());
    for d in dirs {
        if trusted_location(&d, env) && !path.iter().any(|p| same_path(p, &d)) {
            path.push(d);
        }
    }
    let sep = if cfg!(windows) { ";" } else { ":" };
    let joined = path.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>().join(sep);
    out.push(("PATH".into(), joined));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Env {
        [
            ("USERPROFILE", "C:\\Users\\sam"),
            ("APPDATA", "C:\\Users\\sam\\AppData\\Roaming"),
            ("LOCALAPPDATA", "C:\\Users\\sam\\AppData\\Local"),
            ("TEMP", "C:\\Users\\sam\\AppData\\Local\\Temp"),
            ("PROGRAMFILES", "C:\\Program Files"),
            ("SYSTEMROOT", "C:\\Windows"),
            ("OPENAI_API_KEY", "sk-secret"),
            (
                "PATH",
                ".;C:\\Users\\sam\\Downloads;C:\\tools;\"C:\\Program Files\\Git\\cmd\";\\\\srv\\share",
            ),
        ]
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
    }

    #[test]
    fn login_url_extraction() {
        let out = "Starting local login server on http://localhost:1455.\nIf your browser did not open, \
                   navigate to this URL to authenticate:\n\nhttps://auth.openai.com/oauth/authorize?response_type=code&client_id=x.\n";
        assert_eq!(
            extract_login_url(out).as_deref(),
            Some("https://auth.openai.com/oauth/authorize?response_type=code&client_id=x")
        );
        assert_eq!(
            extract_login_url("go to <https://AUTH.openai.com/x>").as_deref(),
            Some("https://AUTH.openai.com/x")
        );
        for bad in [
            "https://auth.openai.com@evil.example/x",
            "https://evil.example/auth.openai.com",
            "https://auth.openai.com.evil.example/",
            "https://auth.openai.com:8443/x",
            "http://auth.openai.com/x",
            "https://user:pw@auth.openai.com/x",
            "no link here",
        ] {
            assert_eq!(extract_login_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn status_categories() {
        assert_eq!(classify_codex(0, "Logged in using ChatGPT"), SignIn::ChatGpt);
        assert_eq!(classify_codex(0, "Logged in using an API key - sk-***"), SignIn::ApiKey);
        assert_eq!(classify_codex(1, "Logged in using ChatGPT"), SignIn::SignedOut);
        assert_eq!(classify_codex(0, "Not logged in"), SignIn::SignedOut);
        assert_eq!(classify_codex(0, "?"), SignIn::Unknown);
        assert!(SignIn::ChatGpt.usable() && !SignIn::ApiKey.usable());
        assert!(SignIn::Unknown.can_sign_in() && !SignIn::Missing.can_sign_in());
        assert_eq!(
            AgentCli::Codex.classify(0, "Logged in using ChatGPT"),
            AgentAccount::SignedIn
        );
        assert_eq!(AgentCli::Codex.classify(0, "api key"), AgentAccount::ApiKeyOnly);
        assert_eq!(
            AgentCli::Claude.classify(0, "note\n{\"loggedIn\": true, \"email\": \"x\"}"),
            AgentAccount::SignedIn
        );
        assert_eq!(
            AgentCli::Claude.classify(0, "{\"loggedIn\": false}"),
            AgentAccount::SignedOut
        );
        assert_eq!(AgentCli::Claude.classify(0, "plain"), AgentAccount::Unknown);
        assert_eq!(
            AgentCli::Claude.classify(1, "{\"loggedIn\": true}"),
            AgentAccount::SignedOut
        );
        assert_eq!(AgentCli::Antigravity.classify(0, ""), AgentAccount::SignedIn);
        assert_eq!(AgentCli::Antigravity.status_args(), &["login", "--status"]);
        assert_eq!(AgentCli::Claude.route(), AgentRoute::Manual("Anthropic"));
        assert_eq!(sign_in_failure(Some(0), false, false, SignIn::ChatGpt), None);
        assert_eq!(
            sign_in_failure(None, false, true, SignIn::SignedOut).unwrap(),
            "Sign-in cancelled."
        );
        assert!(
            sign_in_failure(None, true, false, SignIn::SignedOut)
                .unwrap()
                .contains("3 minutes")
        );
        assert!(
            sign_in_failure(Some(2), false, false, SignIn::SignedOut)
                .unwrap()
                .contains("exit 2")
        );
    }

    #[cfg(windows)]
    #[test]
    fn trusted_path_rules() {
        let e = env();
        assert!(trusted_location(Path::new("C:\\Users\\sam\\AppData\\Roaming\\npm"), &e));
        assert!(trusted_location(Path::new("C:\\Program Files\\nodejs"), &e));
        assert!(trusted_location(Path::new("c:/windows/system32"), &e));
        assert!(!trusted_location(
            Path::new("C:\\Users\\sam\\AppData\\Local\\Temp\\x"),
            &e
        ));
        assert!(!trusted_location(Path::new("C:\\Users\\sam\\Downloads"), &e));
        assert!(
            !trusted_location(Path::new("C:\\tools"), &e),
            "outside the trusted roots"
        );
        assert!(!trusted_location(Path::new("C:\\Users\\sam\\..\\bob"), &e));
        assert!(!trusted_location(Path::new("\\\\srv\\share"), &e));
        assert!(!trusted_location(Path::new("npm"), &e));
        assert!(
            !trusted_location(Path::new("C:\\Users\\samuel"), &e),
            "a prefix is not a parent"
        );
        let dirs = path_dirs(e.get("PATH").map(String::as_str), Some(Path::new("C:\\tools")));
        assert_eq!(
            dirs,
            vec![
                PathBuf::from("C:\\Users\\sam\\Downloads"),
                PathBuf::from("C:\\Program Files\\Git\\cmd")
            ]
        );
    }

    #[cfg(windows)]
    #[test]
    fn finding_a_cli() {
        let e = env();
        let files = [
            "C:\\Users\\sam\\Downloads\\codex.exe",
            "C:\\Program Files\\Git\\cmd\\claude.exe",
            "C:\\Users\\sam\\AppData\\Roaming\\npm\\codex.cmd",
            "C:\\Users\\sam\\.cargo\\bin\\codex.exe",
        ];
        let exists = |p: &Path| files.iter().any(|f| Path::new(f) == p);
        // npm's folder comes first; Downloads (on PATH) is never used.
        assert_eq!(
            find_with("codex", None, &e, None, &exists),
            Some(PathBuf::from("C:\\Users\\sam\\AppData\\Roaming\\npm\\codex.cmd"))
        );
        assert_eq!(
            find_with("claude", None, &e, None, &exists),
            Some(PathBuf::from("C:\\Program Files\\Git\\cmd\\claude.exe"))
        );
        assert_eq!(find_with("agy", None, &e, None, &exists), None);
        // An explicit path must be trusted, and nothing else is tried.
        assert_eq!(
            find_with(
                "codex",
                Some("C:\\Users\\sam\\.cargo\\bin\\codex.exe"),
                &e,
                None,
                &exists
            ),
            Some(PathBuf::from("C:\\Users\\sam\\.cargo\\bin\\codex.exe"))
        );
        assert_eq!(
            find_with("codex", Some("C:\\Users\\sam\\Downloads\\codex.exe"), &e, None, &exists),
            None
        );
        assert_eq!(find_with("codex", Some("codex.exe"), &e, None, &exists), None);
    }

    #[cfg(windows)]
    #[test]
    fn the_cli_environment_has_no_keys() {
        let e = env();
        let c = child_env(&e, Path::new("C:\\Users\\sam\\AppData\\Roaming\\npm\\codex.cmd"));
        assert!(!c.iter().any(|(k, _)| k.contains("API_KEY")));
        assert!(c.iter().any(|(k, v)| k == "USERPROFILE" && v == "C:\\Users\\sam"));
        let path = &c.iter().find(|(k, _)| k == "PATH").unwrap().1;
        assert!(path.starts_with("C:\\Users\\sam\\AppData\\Roaming\\npm;"));
        assert!(path.contains("C:\\Windows\\System32"));
        assert!(!path.contains("Downloads") && !path.contains("tools"));
    }

    #[test]
    fn local_absolute_paths() {
        assert!(!is_absolute_local(Path::new("relative")));
        assert!(!is_absolute_local(Path::new("\\\\?\\C:\\x")));
        assert!(is_absolute_local(Path::new("D:/x")));
        assert_eq!(file_names("codex").len(), if cfg!(windows) { 2 } else { 1 });
    }
}
