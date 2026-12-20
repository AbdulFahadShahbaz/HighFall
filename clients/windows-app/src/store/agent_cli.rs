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

/// What a click on "Use my ChatGPT plan" does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInClick {
    /// Nothing under way: check Codex and run `codex login`.
    Start,
    /// Codex printed OpenAI's page and no click opened it yet: open it.
    OpenPage(String),
    /// A sign-in is under way (no page yet, or the page already opened):
    /// stop it.
    Cancel,
}

/// The click, from whether a sign-in is `running`, the page Codex printed
/// (`url`) and whether a click already `opened` it: clicks alternate
/// between opening the page once and stopping, so a sign-in can always be
/// stopped, before the page appears and after.
pub fn sign_in_click(running: bool, url: Option<&str>, opened: bool) -> SignInClick {
    match (running, url) {
        (false, _) => SignInClick::Start,
        (true, Some(u)) if !opened => SignInClick::OpenPage(u.to_string()),
        (true, _) => SignInClick::Cancel,
    }
}

/// The line after a click (what the next one does).
pub const SIGN_IN_STARTED: &str = "Checking for the Codex CLI\u{2026} Click Use my ChatGPT plan again to cancel.";
pub const SIGN_IN_URL_READY: &str =
    "Codex printed OpenAI's sign-in page: click Use my ChatGPT plan again to open it (once more cancels).";
pub const SIGN_IN_PAGE_OPENED: &str =
    "Finish signing in on OpenAI's page; Freefall waits. Click Use my ChatGPT plan again to cancel.";
pub const SIGN_IN_CANCELLING: &str = "Cancelling the sign-in\u{2026}";

// --- Finding a trusted CLI -------------------------------------------------

/// The environment, by upper-case name (Windows names are case-insensitive).
pub type Env = BTreeMap<String, String>;

/// The process environment, keys upper-cased.
pub fn process_env() -> Env {
    std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?.to_uppercase(), v.into_string().ok()?)))
        .collect()
}

fn env_str<'a>(env: &'a Env, name: &str) -> Option<&'a str> {
    env.get(name).map(|v| v.trim()).filter(|v| !v.is_empty())
}

/// The path rules are plain string rules so they can be tested for Windows
/// on any OS: `win` picks the separators and drive-letter paths.
const WIN: bool = cfg!(windows);

fn join(base: &str, parts: &[&str], win: bool) -> String {
    let sep = if win { '\\' } else { '/' };
    let mut out = base.trim_end_matches(['\\', '/']).to_string();
    for p in parts {
        out.push(sep);
        out.push_str(p);
    }
    out
}

fn normal(p: &str) -> String {
    p.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

fn same_path(a: &str, b: &str) -> bool {
    normal(a) == normal(b)
}

fn text(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// The usual install folders, searched before PATH so an earlier PATH
/// folder cannot shadow a normal install: npm's global folder, the user's
/// own bin folders, WinGet links, Node in Program Files.
pub fn candidate_dirs(env: &Env) -> Vec<PathBuf> {
    candidate_dirs_on(env, WIN).into_iter().map(PathBuf::from).collect()
}

fn candidate_dirs_on(env: &Env, win: bool) -> Vec<String> {
    let mut out = vec![];
    if let Some(a) = env_str(env, "APPDATA") {
        out.push(join(a, &["npm"], win));
    }
    if let Some(home) = env_str(env, "USERPROFILE").or_else(|| env_str(env, "HOME")) {
        for d in [
            [".local", "bin"],
            [".npm-global", "bin"],
            [".bun", "bin"],
            [".volta", "bin"],
            [".cargo", "bin"],
        ] {
            out.push(join(home, &d, win));
        }
    }
    if let Some(l) = env_str(env, "LOCALAPPDATA") {
        out.push(join(l, &["Microsoft", "WinGet", "Links"], win));
        out.push(join(l, &["Programs", "codex"], win));
    }
    if let Some(pf) = env_str(env, "PROGRAMFILES") {
        out.push(join(pf, &["nodejs"], win));
    }
    out
}

/// PATH folders that may be searched: absolute only, never the current
/// folder (so PATH=. never runs .\\codex.cmd).
pub fn path_dirs(path: Option<&str>, cwd: Option<&Path>) -> Vec<PathBuf> {
    let cwd = cwd.map(text);
    path_dirs_on(path, cwd.as_deref(), WIN)
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

fn path_dirs_on(path: Option<&str>, cwd: Option<&str>, win: bool) -> Vec<String> {
    let sep = if win { ';' } else { ':' };
    path.unwrap_or("")
        .split(sep)
        .map(|d| d.trim().trim_matches('"'))
        .filter(|d| !d.is_empty() && is_absolute_local_on(d, win) && cwd.is_none_or(|c| !same_path(c, d)))
        .map(str::to_string)
        .collect()
}

/// An absolute path on a local drive (`C:\\...` or `/...`), not a network
/// share (`\\\\server\\...`) or a device path (`\\\\?\\`, `\\\\.\\`).
pub fn is_absolute_local(p: &Path) -> bool {
    is_absolute_local_on(&text(p), WIN)
}

fn is_absolute_local_on(s: &str, win: bool) -> bool {
    if s.starts_with("\\\\") || s.starts_with("//") {
        return false;
    }
    let b = s.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/');
    drive || (!win && s.starts_with('/'))
}

/// Folders a CLI may run from: under the user's profile, Program Files or
/// the Windows folder, and never under a temp folder or Downloads, which
/// any program (or a browser) writes to. `..` is never accepted.
pub fn trusted_location(p: &Path, env: &Env) -> bool {
    trusted_location_on(&text(p), env, WIN)
}

fn trusted_location_on(p: &str, env: &Env, win: bool) -> bool {
    if !is_absolute_local_on(p, win) || p.split(['\\', '/']).any(|c| c == "..") {
        return false;
    }
    let s = normal(p);
    let under = |root: &str| {
        let r = normal(root);
        !r.is_empty() && (s == r || s.starts_with(&format!("{r}/")))
    };
    let mut bad: Vec<String> = ["TEMP", "TMP"]
        .iter()
        .filter_map(|n| env_str(env, n))
        .map(str::to_string)
        .collect();
    if let Some(home) = env_str(env, "USERPROFILE") {
        bad.push(join(home, &["Downloads"], win));
        bad.push(join(home, &["AppData", "Local", "Temp"], win));
    }
    if bad.iter().any(|b| under(b)) {
        return false;
    }
    let good = [
        "USERPROFILE",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "PROGRAMW6432",
        "SYSTEMROOT",
    ];
    good.iter().filter_map(|n| env_str(env, n)).any(under) || !win
}

/// File names tried in each folder: a native executable, then npm's shim.
pub fn file_names(name: &str) -> Vec<String> {
    file_names_on(name, WIN)
}

fn file_names_on(name: &str, win: bool) -> Vec<String> {
    if win {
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
    let cwd = cwd.map(text);
    find_with_on(name, explicit, env, cwd.as_deref(), exists, WIN)
}

fn find_with_on(
    name: &str,
    explicit: Option<&str>,
    env: &Env,
    cwd: Option<&str>,
    exists: &dyn Fn(&Path) -> bool,
    win: bool,
) -> Option<PathBuf> {
    if let Some(e) = explicit.map(str::trim).filter(|e| !e.is_empty()) {
        let p = PathBuf::from(e);
        return (trusted_location_on(e, env, win) && exists(&p)).then_some(p);
    }
    let mut seen: Vec<String> = vec![];
    let dirs =
        candidate_dirs_on(env, win)
            .into_iter()
            .chain(path_dirs_on(env.get("PATH").map(String::as_str), cwd, win));
    for dir in dirs {
        if seen.iter().any(|s| same_path(s, &dir)) {
            continue;
        }
        seen.push(dir.clone());
        if !trusted_location_on(&dir, env, win) {
            continue;
        }
        for f in file_names_on(name, win) {
            let c = PathBuf::from(join(&dir, &[&f], win));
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

/// The command that runs `cli`'s status check with the trimmed
/// environment ([`child_env`]), no window and stdin closed.
pub fn status_command(cli: &Path, which: AgentCli, env: &Env) -> std::process::Command {
    cli_command(cli, which.status_args(), env)
}

/// `cli args` with the trimmed environment, no window, stdin closed.
pub fn cli_command(cli: &Path, args: &[&str], env: &Env) -> std::process::Command {
    use std::process::Stdio;
    let mut cmd = std::process::Command::new(cli);
    cmd.args(args)
        .env_clear()
        .envs(child_env(env, cli))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    crate::host::subproc::no_window(&mut cmd);
    cmd
}

/// Runs a status `cmd` for `which` (stopped after `wait`) and reduces its
/// output to a category; the text itself is never kept.
pub fn run_status(which: AgentCli, cmd: std::process::Command, wait: Duration) -> AgentAccount {
    let cancel = crate::host::Cancel::after(wait);
    let mut out = String::new();
    match crate::host::subproc::run_lines(cmd, &cancel, &mut |l| {
        out.push_str(l);
        out.push('\n');
    }) {
        Ok(code) => which.classify(code, &out),
        Err(_) if cancel.is_cancelled() => AgentAccount::TimedOut,
        Err(_) => AgentAccount::Unknown,
    }
}

/// Whether `which` is on this PC and signed in (its own status command,
/// [`STATUS_TIMEOUT`]). Off the UI thread: it runs a program.
pub fn account_status(which: AgentCli) -> AgentAccount {
    let Some(cli) = find_agent_cli(which.binary()) else {
        return AgentAccount::Missing;
    };
    run_status(which, status_command(&cli, which, &process_env()), STATUS_TIMEOUT)
}

/// One "Signed in on this PC" card as a line: the account, its state and
/// what Freefall can do with it (Mac AgentAccounts).
pub fn card_text(which: AgentCli, a: AgentAccount) -> String {
    let state = match a {
        AgentAccount::Missing => return format!("{}: not on this PC.", which.account_name()),
        AgentAccount::SignedIn => "signed in",
        AgentAccount::ApiKeyOnly => "signed in with an API key",
        AgentAccount::SignedOut => "not signed in",
        AgentAccount::TimedOut => "did not answer in time",
        AgentAccount::Unknown | AgentAccount::Checking => "could not tell",
    };
    let next = match (which.route(), a) {
        (AgentRoute::Provider(_), AgentAccount::SignedIn) => "Click Use my ChatGPT plan.".to_string(),
        (AgentRoute::Provider(_), _) => "Use my ChatGPT plan signs in with codex login.".to_string(),
        (AgentRoute::Manual(_), _) => which.card_line().to_string(),
    };
    format!("{} ({}): {state}. {next}", which.account_name(), which.binary())
}

/// Every card, after the status checks (off the UI thread).
pub fn agent_cards(status: &dyn Fn(AgentCli) -> AgentAccount) -> String {
    AgentCli::ALL
        .iter()
        .map(|c| card_text(*c, status(*c)))
        .collect::<Vec<_>>()
        .join(" ")
}

/// The Codex sign-in as "Use my ChatGPT plan" sees it.
pub fn sign_in_of(a: AgentAccount) -> SignIn {
    match a {
        AgentAccount::SignedIn => SignIn::ChatGpt,
        AgentAccount::ApiKeyOnly => SignIn::ApiKey,
        AgentAccount::SignedOut => SignIn::SignedOut,
        AgentAccount::Missing => SignIn::Missing,
        AgentAccount::Checking => SignIn::Unchecked,
        AgentAccount::Unknown | AgentAccount::TimedOut => SignIn::Unknown,
    }
}

/// "Use my ChatGPT plan": already signed in, done; no Codex CLI, say so;
/// else `codex login` (Codex opens OpenAI's page itself; `on_url` gets the
/// sign-in link when it is OpenAI's own, to offer on a click), stopped
/// after [`SIGN_IN_TIMEOUT`] or on `cancel`, then the status again. Ok
/// when Codex is signed in with ChatGPT; Err says why not. Off the UI
/// thread: it runs programs for minutes.
pub fn chatgpt_sign_in(cancel: &crate::host::Cancel, on_url: &mut dyn FnMut(String)) -> Result<(), String> {
    let Some(cli) = find_agent_cli(AgentCli::Codex.binary()) else {
        return Err(SignIn::Missing.summary().into());
    };
    let env = process_env();
    let before = sign_in_of(run_status(
        AgentCli::Codex,
        status_command(&cli, AgentCli::Codex, &env),
        STATUS_TIMEOUT,
    ));
    if before.usable() {
        return Ok(());
    }
    let started = std::time::Instant::now();
    let deadline = crate::host::Cancel::after(SIGN_IN_TIMEOUT);
    let both = crate::host::Cancel::new();
    let (c1, c2, b) = (cancel.clone(), deadline.clone(), both.clone());
    std::thread::spawn(move || {
        while !b.is_cancelled()
            && !c1.is_cancelled()
            && !c2.is_cancelled()
            && started.elapsed() < SIGN_IN_TIMEOUT + STATUS_TIMEOUT
        {
            std::thread::sleep(Duration::from_millis(100));
        }
        b.cancel();
    });
    let mut offered = false;
    // Codex opens the sign-in page itself: a browser it starts is its
    // child, and must outlive it (and a cancel) with the user's windows.
    let cmd = cli_command(&cli, &SIGN_IN_ARGS, &env);
    let code = crate::host::subproc::run_lines_keeping_windows(cmd, &both, &mut |l| {
        if !offered && let Some(u) = extract_login_url(l) {
            offered = true;
            on_url(u);
        }
    })
    .ok();
    both.cancel(); // ends the watcher
    let after = sign_in_of(run_status(
        AgentCli::Codex,
        status_command(&cli, AgentCli::Codex, &env),
        STATUS_TIMEOUT,
    ));
    match sign_in_failure(code, deadline.is_cancelled(), cancel.is_cancelled(), after) {
        None => Ok(()),
        Some(why) => Err(why),
    }
}

/// The environment a CLI gets: what it needs to run and reach the network,
/// never the brain's keys; PATH is the CLI's folder plus trusted folders.
pub fn child_env(env: &Env, cli: &Path) -> Vec<(String, String)> {
    child_env_on(env, &text(cli), WIN)
}

fn child_env_on(env: &Env, cli: &str, win: bool) -> Vec<(String, String)> {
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
    let parent = cli.rfind(['\\', '/']).map(|i| cli[..i].to_string());
    let sys = env_str(env, "SYSTEMROOT").map(|r| vec![join(r, &["System32"], win), r.to_string()]);
    let dirs = parent
        .into_iter()
        .chain(candidate_dirs_on(env, win))
        .chain(sys.unwrap_or_default());
    let mut path: Vec<String> = vec![];
    for d in dirs {
        if trusted_location_on(&d, env, win) && !path.iter().any(|p| same_path(p, &d)) {
            path.push(d);
        }
    }
    let sep = if win { ";" } else { ":" };
    out.push(("PATH".into(), path.join(sep)));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_can_be_stopped_before_and_after_the_page_appears() {
        assert_eq!(sign_in_click(false, None, false), SignInClick::Start);
        assert_eq!(
            sign_in_click(false, Some("https://auth.openai.com/x"), true),
            SignInClick::Start
        );
        // Waiting for Codex: a click stops it.
        assert_eq!(sign_in_click(true, None, false), SignInClick::Cancel);
        // The page came: the next click opens it, the one after stops.
        let u = "https://auth.openai.com/oauth/authorize?x=1";
        assert_eq!(sign_in_click(true, Some(u), false), SignInClick::OpenPage(u.into()));
        assert_eq!(sign_in_click(true, Some(u), true), SignInClick::Cancel);
        for line in [SIGN_IN_STARTED, SIGN_IN_PAGE_OPENED] {
            assert!(line.ends_with("again to cancel."), "{line}");
        }
        assert!(SIGN_IN_URL_READY.contains("open it") && SIGN_IN_URL_READY.contains("cancels"));
    }

    /// A stand-in CLI that prints `line` and exits with `code`.
    fn fake_status(name: &str, line: &str, code: i32) -> std::process::Command {
        use std::process::Stdio;
        let dir = crate::host::logs::tests::scratch(name);
        #[cfg(windows)]
        let mut cmd = {
            let p = dir.join("codex.cmd");
            std::fs::write(&p, format!("@echo off\r\necho {line}\r\nexit /b {code}\r\n")).unwrap();
            std::process::Command::new(p)
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let p = dir.join("codex.sh");
            std::fs::write(&p, format!("echo '{line}'\nexit {code}\n")).unwrap();
            let mut c = std::process::Command::new("sh");
            c.arg(p);
            c
        };
        cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd
    }

    #[test]
    fn the_cards_say_what_each_plan_can_do() {
        let cards = agent_cards(&|c| match c {
            AgentCli::Codex => AgentAccount::SignedIn,
            AgentCli::Claude => AgentAccount::SignedIn,
            AgentCli::Antigravity => AgentAccount::Missing,
        });
        assert!(cards.contains("ChatGPT (codex): signed in. Click Use my ChatGPT plan."));
        assert!(cards.contains("Claude (claude): signed in. Anthropic lets only its own apps"));
        assert!(cards.contains("Antigravity: not on this PC."));
        assert_eq!(sign_in_of(AgentAccount::TimedOut), SignIn::Unknown);
    }

    #[test]
    fn a_status_check_reads_only_the_category() {
        let wait = Duration::from_secs(20);
        let signed_in = fake_status("codex-in", "Logged in using ChatGPT", 0);
        assert_eq!(run_status(AgentCli::Codex, signed_in, wait), AgentAccount::SignedIn);
        let out = fake_status("codex-out", "Not logged in", 1);
        assert_eq!(run_status(AgentCli::Codex, out, wait), AgentAccount::SignedOut);
        let missing = std::process::Command::new("D:/no/such/codex.exe");
        assert_eq!(run_status(AgentCli::Codex, missing, wait), AgentAccount::Unknown);
    }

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

    fn find_on(
        name: &str,
        explicit: Option<&str>,
        env: &Env,
        cwd: Option<&str>,
        exists: &dyn Fn(&Path) -> bool,
    ) -> Option<PathBuf> {
        find_with_on(name, explicit, env, cwd, exists, true)
    }

    fn trusted(p: &str, e: &Env) -> bool {
        trusted_location_on(p, e, true)
    }

    #[test]
    fn trusted_path_rules() {
        let e = env();
        assert!(trusted("C:\\Users\\sam\\AppData\\Roaming\\npm", &e));
        assert!(trusted("C:\\Program Files\\nodejs", &e));
        assert!(trusted("c:/windows/system32", &e));
        assert!(!trusted("C:\\Users\\sam\\AppData\\Local\\Temp\\x", &e));
        assert!(!trusted("C:\\Users\\sam\\Downloads", &e));
        assert!(!trusted("C:\\tools", &e), "outside the trusted roots");
        assert!(!trusted("C:\\Users\\sam\\..\\bob", &e));
        assert!(!trusted("\\\\srv\\share", &e));
        assert!(!trusted("npm", &e));
        assert!(!trusted("C:\\Users\\samuel", &e), "a prefix is not a parent");
        let dirs = path_dirs_on(e.get("PATH").map(String::as_str), Some("C:\\tools"), true);
        assert_eq!(dirs, vec!["C:\\Users\\sam\\Downloads", "C:\\Program Files\\Git\\cmd"]);
    }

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
            find_on("codex", None, &e, None, &exists),
            Some(PathBuf::from("C:\\Users\\sam\\AppData\\Roaming\\npm\\codex.cmd"))
        );
        assert_eq!(
            find_on("claude", None, &e, None, &exists),
            Some(PathBuf::from("C:\\Program Files\\Git\\cmd\\claude.exe"))
        );
        assert_eq!(find_on("agy", None, &e, None, &exists), None);
        // An explicit path must be trusted, and nothing else is tried.
        assert_eq!(
            find_on(
                "codex",
                Some("C:\\Users\\sam\\.cargo\\bin\\codex.exe"),
                &e,
                None,
                &exists
            ),
            Some(PathBuf::from("C:\\Users\\sam\\.cargo\\bin\\codex.exe"))
        );
        assert_eq!(
            find_on("codex", Some("C:\\Users\\sam\\Downloads\\codex.exe"), &e, None, &exists),
            None
        );
        assert_eq!(find_on("codex", Some("codex.exe"), &e, None, &exists), None);
    }

    #[test]
    fn the_cli_environment_has_no_keys() {
        let e = env();
        let c = child_env_on(&e, "C:\\Users\\sam\\AppData\\Roaming\\npm\\codex.cmd", true);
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
        assert!(!is_absolute_local_on("/usr/bin", true) && is_absolute_local_on("/usr/bin", false));
        assert_eq!(file_names_on("codex", true), vec!["codex.exe", "codex.cmd"]);
        assert_eq!(file_names_on("codex", false), vec!["codex"]);
        assert_eq!(file_names("codex").len(), if cfg!(windows) { 2 } else { 1 });
    }
}
