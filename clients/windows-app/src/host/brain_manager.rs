//! The bundled brain for as long as the app runs (F03, Mac `BrainProcess`):
//! started with the app's model choice and voice settings, only the vault's
//! keys in its environment, no console window, inside a kill-on-close job,
//! its output in brain.log (rotated, secrets blanked). It restarts when the
//! provider, model, voice or a key changes; it moves to the next free port
//! (up to 10) when another program holds the asked one; it stops with the
//! app.

use std::io::Write;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use freefall_client_core::owner::{self, Listener, Place};
use freefall_client_core::transport::loopback_addr;
use freefall_windows::brain::{bundled_python, listening};

use super::env::{child_env, secrets_of};
use super::logs::{KEEP, MAX_BYTES, RotatingLog};
use super::subproc::{PYTHON_ARGS, no_window, pump_lines};
use crate::contracts::{SecretStore, SettingsChange};

/// How long a brain may take to listen (its first start can be slow while
/// Windows scans the files).
pub const START_WAIT: Duration = Duration::from_secs(60);
/// The log's file name under the log folder.
pub const LOG_NAME: &str = "brain.log";
/// The most brain output lines kept for an error.
const TAIL: usize = 40;

/// What the brain is started with.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BrainSpec {
    /// Where the session connects: `ws://127.0.0.1:PORT/v1/session`.
    pub url: String,
    /// `--app-provider SPEC` (`vendor:model`).
    pub app_provider: Option<String>,
    /// `--stt SPEC`.
    pub stt: Option<String>,
    /// `--stt-language CODE`.
    pub stt_language: Option<String>,
    /// The vault accounts handed to the brain (the provider's key, the Live
    /// model's, OPENAI_API_KEY).
    pub key_accounts: Vec<String>,
}

/// What changing from `old` to `new` does to a running brain: a new model,
/// voice, address or key restarts it; nothing else touches it (the mode
/// and the capture only reopen the session, which P2 classifies).
pub fn change_kind(old: &BrainSpec, new: &BrainSpec, old_fp: u64, new_fp: u64) -> SettingsChange {
    let mut a = old.key_accounts.clone();
    let mut b = new.key_accounts.clone();
    a.sort();
    b.sort();
    if old.url != new.url
        || old.app_provider != new.app_provider
        || old.stt != new.stt
        || old.stt_language != new.stt_language
        || a != b
        || old_fp != new_fp
    {
        SettingsChange::Restart
    } else {
        SettingsChange::Nothing
    }
}

/// FNV-1a over the accounts and values: changes when a key does, and says
/// nothing about the key itself. Kept in memory only.
pub fn fingerprint(keys: &[(String, String)]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for (k, v) in keys {
        for b in k.bytes().chain([0]).chain(v.bytes()).chain([0xff]) {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

/// The arguments after the python: isolated, unbuffered (so brain.log
/// follows as it happens), `serve` on `addr` with the app's choices, and
/// only the hosted services the user named.
pub fn serve_args(addr: SocketAddr, spec: &BrainSpec) -> Vec<String> {
    let mut a: Vec<String> = PYTHON_ARGS.iter().map(|s| s.to_string()).collect();
    a.extend(["serve".into(), "--host".into(), addr.ip().to_string()]);
    a.extend(["--port".into(), addr.port().to_string()]);
    for (flag, v) in [
        ("--app-provider", &spec.app_provider),
        ("--stt", &spec.stt),
        ("--stt-language", &spec.stt_language),
    ] {
        if let Some(v) = v.as_ref().filter(|v| !v.is_empty()) {
            a.extend([flag.to_string(), v.clone()]);
        }
    }
    a.push("--only-named-hosted".into());
    a
}

/// What the app says when a Freefall brain it did not start holds the
/// port (Mac `foreignListenerNote`): no session is opened to it.
pub fn foreign_listener_note(addr: SocketAddr) -> String {
    format!(
        "A Freefall brain this app did not start is using port {}, so Freefall did not connect to it. \
         Quit that brain, or to use a brain you started yourself, turn off Start the brain automatically \
         in Settings.",
        addr.port()
    )
}

/// Said when there is no bundled brain next to the app (a development
/// build): the session goes to the URL as it is, unverified.
pub const NO_BUNDLED_BRAIN: &str = "No bundled brain next to Freefall: it connects to the brain address as it is.";

/// Everything one brain start needs.
#[derive(Debug, Clone)]
pub struct Launch {
    pub python: PathBuf,
    pub addr: SocketAddr,
    pub args: Vec<String>,
    /// The whole environment ([`child_env`]).
    pub env: Vec<(String, String)>,
    /// Blanked in the log.
    pub secrets: Vec<String>,
    pub log: PathBuf,
    pub wait: Duration,
}

/// A started brain.
pub trait BrainChild: Send {
    fn alive(&mut self) -> bool;
    /// The brain's `note:` lines so far.
    fn notes(&self) -> Vec<String>;
    fn stop(&mut self);
}

/// Starts brains: the real processes, or a fake in tests.
pub trait BrainLauncher: Send {
    /// The bundled python for the app at `exe`.
    fn python(&self, exe: &Path) -> Option<PathBuf>;
    /// Where to start for the asked address (the next free port).
    fn place(&self, asked: SocketAddr) -> Result<Place, String>;
    fn start(&mut self, launch: Launch) -> Result<Box<dyn BrainChild>, String>;
}

/// Why no brain came up. `launched`: the app's own brain was started and
/// died or never listened, the only failure that counts against an update
/// (not a foreign listener on the port, a bad URL, and the like).
#[derive(Clone, Debug, PartialEq)]
pub struct StartFailure {
    pub reason: String,
    pub launched: bool,
}

impl StartFailure {
    fn before_launch(reason: String) -> Self {
        StartFailure {
            reason,
            launched: false,
        }
    }
}

struct Running {
    spec: BrainSpec,
    fp: u64,
    url: String,
    token: String,
    child: Box<dyn BrainChild>,
}

/// The app's brain. Dropping it stops the brain.
pub struct BrainManager {
    exe: PathBuf,
    vault: Arc<dyn SecretStore>,
    log_dir: PathBuf,
    launcher: Box<dyn BrainLauncher>,
    running: Option<Running>,
    wait: Duration,
}

impl BrainManager {
    /// The real brain: the python next to `exe`, logs under `log_dir`.
    pub fn new(exe: PathBuf, vault: Arc<dyn SecretStore>, log_dir: PathBuf) -> Self {
        BrainManager::with_launcher(exe, vault, log_dir, Box::new(ProcLauncher))
    }

    pub fn with_launcher(
        exe: PathBuf,
        vault: Arc<dyn SecretStore>,
        log_dir: PathBuf,
        launcher: Box<dyn BrainLauncher>,
    ) -> Self {
        BrainManager {
            exe,
            vault,
            log_dir,
            launcher,
            running: None,
            wait: START_WAIT,
        }
    }

    /// How long a start waits for the brain to listen.
    pub fn set_wait(&mut self, wait: Duration) {
        self.wait = wait;
    }

    pub fn running(&self) -> bool {
        self.running.is_some()
    }

    /// The vault's keys for `accounts` (missing ones skipped).
    fn keys(&self, accounts: &[String]) -> Vec<(String, String)> {
        accounts
            .iter()
            .filter_map(|a| self.vault.get(a).filter(|v| !v.is_empty()).map(|v| (a.clone(), v)))
            .collect()
    }

    /// What applying `spec` would do now.
    pub fn classify(&self, spec: &BrainSpec) -> SettingsChange {
        let fp = fingerprint(&self.keys(&spec.key_accounts));
        match &self.running {
            Some(r) => change_kind(&r.spec, spec, r.fp, fp),
            None => SettingsChange::Nothing,
        }
    }

    /// A brain for `spec`, started (or restarted) when needed. Returns the
    /// URL to connect to, the owner token the session proves (None: a brain
    /// this app did not start) and notes for the user.
    pub fn ensure(&mut self, spec: &BrainSpec) -> Result<(String, Option<String>, Vec<String>), String> {
        self.ensure_checked(spec).map_err(|f| f.reason)
    }

    /// [`ensure`](Self::ensure), saying whether a failure was a launch of
    /// the app's own brain.
    pub fn ensure_checked(&mut self, spec: &BrainSpec) -> Result<(String, Option<String>, Vec<String>), StartFailure> {
        let keys = self.keys(&spec.key_accounts);
        let fp = fingerprint(&keys);
        if let Some(r) = self.running.as_mut() {
            if r.child.alive() && change_kind(&r.spec, spec, r.fp, fp) == SettingsChange::Nothing {
                return Ok((r.url.clone(), Some(r.token.clone()), Vec::new()));
            }
            self.stop();
        }
        let asked = loopback_addr(&spec.url).map_err(StartFailure::before_launch)?;
        let Some(python) = self.launcher.python(&self.exe) else {
            return Ok((spec.url.clone(), None, vec![NO_BUNDLED_BRAIN.into()]));
        };
        let (addr, moved) = match self.launcher.place(asked).map_err(StartFailure::before_launch)? {
            Place::Use(a) => return Err(StartFailure::before_launch(foreign_listener_note(a))),
            Place::Start { addr, moved } => (addr, moved),
        };
        let token = owner::random_hex().map_err(StartFailure::before_launch)?;
        let launch = Launch {
            python,
            addr,
            args: serve_args(addr, spec),
            env: child_env(std::env::vars(), &keys, &token),
            secrets: secrets_of(&keys, &token),
            log: self.log_dir.join(LOG_NAME),
            wait: self.wait,
        };
        let child = self
            .launcher
            .start(launch)
            .map_err(|reason| StartFailure { reason, launched: true })?;
        let mut notes: Vec<String> = moved.into_iter().collect();
        notes.extend(child.notes());
        let url = owner::url(addr);
        self.running = Some(Running {
            spec: spec.clone(),
            fp,
            url: url.clone(),
            token: token.clone(),
            child,
        });
        Ok((url, Some(token), notes))
    }

    /// Apply `spec`: restart the brain when it needs it. Returns what was
    /// needed (Nothing when no brain runs: the next `ensure` starts one).
    pub fn apply(&mut self, spec: &BrainSpec) -> Result<SettingsChange, String> {
        let change = self.classify(spec);
        if change == SettingsChange::Restart {
            self.ensure(spec)?;
        }
        Ok(change)
    }

    /// Stop the brain (Quit, a restart). Safe to repeat.
    pub fn stop(&mut self) {
        if let Some(mut r) = self.running.take() {
            r.child.stop();
        }
    }
}

impl Drop for BrainManager {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Names a python to run the brain with when there is no bundled one (a
/// development checkout): `FREEFALL_PYTHON=...\python.exe`.
pub const PYTHON_ENV: &str = "FREEFALL_PYTHON";

/// The python for the brain: the bundled one next to the app, else
/// [`PYTHON_ENV`], else the development checkout's `.venv` (only when this
/// binary was built from a checkout that still has one).
pub fn pick_python(bundled: Option<PathBuf>, env: Option<PathBuf>, dev: Option<PathBuf>) -> Option<PathBuf> {
    bundled
        .or_else(|| env.filter(|p| p.is_file()))
        .or_else(|| dev.filter(|p| p.is_file()))
}

/// The development checkout's python: `<repo>/.venv/Scripts/python.exe`
/// (or `bin/python` elsewhere), when `<repo>/src/freefall` is there too.
pub fn dev_python() -> Option<PathBuf> {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent()?.parent()?;
    if !repo.join("src").join("freefall").is_dir() {
        return None;
    }
    let venv = repo.join(".venv");
    Some(if cfg!(windows) {
        venv.join("Scripts").join("python.exe")
    } else {
        venv.join("bin").join("python")
    })
}

/// [`pick_python`] for the app at `exe`.
pub fn find_python(exe: &Path) -> Option<PathBuf> {
    pick_python(
        bundled_python(exe),
        std::env::var_os(PYTHON_ENV)
            .map(PathBuf::from)
            .filter(|p| !p.as_os_str().is_empty()),
        dev_python(),
    )
}

/// Starts the real brain process.
pub struct ProcLauncher;

impl BrainLauncher for ProcLauncher {
    fn python(&self, exe: &Path) -> Option<PathBuf> {
        find_python(exe)
    }

    fn place(&self, asked: SocketAddr) -> Result<Place, String> {
        owner::place(asked, &|a| owner::listener(a, Duration::from_secs(1)))
    }

    fn start(&mut self, launch: Launch) -> Result<Box<dyn BrainChild>, String> {
        ProcChild::start(launch).map(|c| Box::new(c) as Box<dyn BrainChild>)
    }
}

/// What the readers share: the log, the notes and the last lines.
struct Output {
    log: Option<RotatingLog>,
    notes: Vec<String>,
    tail: Vec<String>,
}

/// The brain process, its stdin (closing it makes the brain exit), its job
/// and its output readers.
pub struct ProcChild {
    child: Child,
    stdin: Option<ChildStdin>,
    #[cfg(windows)]
    _job: Option<super::win_job::Job>,
    output: Arc<Mutex<Output>>,
    readers: Vec<JoinHandle<()>>,
}

impl ProcChild {
    pub fn start(launch: Launch) -> Result<ProcChild, String> {
        let mut log = RotatingLog::open(launch.log.clone(), MAX_BYTES, KEEP).ok();
        if let Some(l) = log.as_mut() {
            l.set_secrets(launch.secrets.clone());
            l.write_line(&format!("starting the brain on {}", launch.addr));
        }
        let mut cmd = Command::new(&launch.python);
        cmd.args(&launch.args)
            .env_clear()
            .envs(launch.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        no_window(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("cannot start the bundled brain ({}): {e}", launch.python.display()))?;
        #[cfg(windows)]
        let job = super::win_job::Job::for_child(&child).ok();
        let output = Arc::new(Mutex::new(Output {
            log,
            notes: Vec::new(),
            tail: Vec::new(),
        }));
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let mut readers = Vec::new();
        if let Some(out) = child.stdout.take() {
            readers.push(pump_lines(out, tx.clone()));
        }
        if let Some(err) = child.stderr.take() {
            readers.push(pump_lines(err, tx.clone()));
        }
        drop(tx);
        let sink = output.clone();
        readers.push(std::thread::spawn(move || {
            for line in rx {
                let mut o = sink.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(l) = o.log.as_mut() {
                    l.write_line(&line);
                }
                if line.starts_with("note:") {
                    o.notes.push(line.clone());
                }
                o.tail.push(line);
                if o.tail.len() > TAIL {
                    o.tail.remove(0);
                }
            }
        }));
        let stdin = child.stdin.take();
        let mut brain = ProcChild {
            child,
            stdin,
            #[cfg(windows)]
            _job: job,
            output,
            readers,
        };
        let started = Instant::now();
        loop {
            if let Ok(Some(status)) = brain.child.try_wait() {
                brain.stop();
                return Err(format!(
                    "the brain exited ({status}) before it listened on {}.{}",
                    launch.addr,
                    brain.printed(&launch.secrets)
                ));
            }
            if listening(launch.addr) {
                return Ok(brain);
            }
            if started.elapsed() >= launch.wait {
                brain.stop();
                return Err(format!(
                    "the brain did not listen on {} within {} s, so it was stopped.{}",
                    launch.addr,
                    launch.wait.as_secs(),
                    brain.printed(&launch.secrets)
                ));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// The last lines the brain printed, secrets blanked, for an error.
    fn printed(&self, secrets: &[String]) -> String {
        let o = self.output.lock().unwrap_or_else(|e| e.into_inner());
        if o.tail.is_empty() {
            return " It printed nothing.".into();
        }
        let mut s = String::from(" Its output:");
        for l in &o.tail {
            s.push_str("\nbrain: ");
            s.push_str(&super::logs::redact_line(l, secrets));
        }
        s
    }
}

impl BrainChild for ProcChild {
    fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn notes(&self) -> Vec<String> {
        self.output.lock().map(|o| o.notes.clone()).unwrap_or_default()
    }

    fn stop(&mut self) {
        // Closing stdin asks the brain to exit (FREEFALL_EXIT_WITH_APP);
        // then it is killed for good.
        if let Some(mut s) = self.stdin.take() {
            let _ = s.flush();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        // The readers end with the pipes; a grandchild still holding them
        // must not hold up Quit, so wait a moment at most.
        let until = Instant::now() + Duration::from_secs(2);
        while self.readers.iter().any(|r| !r.is_finished()) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        for r in self.readers.drain(..) {
            if r.is_finished() {
                let _ = r.join();
            }
        }
    }
}

impl Drop for ProcChild {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Probe `asked` the way the real launcher does (for callers that only
/// need to know whether something answers there).
pub fn probe(asked: SocketAddr) -> Listener {
    owner::listener(asked, Duration::from_secs(1))
}

#[cfg(test)]
mod tests {

    #[test]
    fn the_brain_python_is_bundled_then_named_then_the_checkouts() {
        let dir = std::env::temp_dir().join(format!("freefall-pick-python-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let named = dir.join("named.exe");
        let dev = dir.join("dev.exe");
        std::fs::write(&named, b"").unwrap();
        std::fs::write(&dev, b"").unwrap();
        let bundled = Some(PathBuf::from("bundled.exe"));
        assert_eq!(pick_python(bundled.clone(), Some(named.clone()), None), bundled);
        assert_eq!(
            pick_python(None, Some(named.clone()), Some(dev.clone())),
            Some(named.clone())
        );
        assert_eq!(
            pick_python(None, Some(dir.join("gone.exe")), Some(dev.clone())),
            Some(dev.clone())
        );
        assert_eq!(pick_python(None, None, Some(dir.join("gone.exe"))), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    use super::*;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};

    #[derive(Default)]
    struct MemVault(Mutex<HashMap<String, String>>);
    impl SecretStore for MemVault {
        fn get(&self, a: &str) -> Option<String> {
            self.0.lock().unwrap().get(a).cloned()
        }
        fn set(&self, a: &str, v: &str) -> Result<(), String> {
            self.0.lock().unwrap().insert(a.into(), v.into());
            Ok(())
        }
        fn delete(&self, a: &str) -> Result<(), String> {
            self.0.lock().unwrap().remove(a);
            Ok(())
        }
        fn accounts(&self) -> Vec<String> {
            self.0.lock().unwrap().keys().cloned().collect()
        }
    }

    struct FakeChild {
        alive: Arc<AtomicBool>,
        stops: Arc<Mutex<u32>>,
    }
    impl BrainChild for FakeChild {
        fn alive(&mut self) -> bool {
            self.alive.load(Ordering::SeqCst)
        }
        fn notes(&self) -> Vec<String> {
            vec!["note: fake".into()]
        }
        fn stop(&mut self) {
            if self.alive.swap(false, Ordering::SeqCst) {
                *self.stops.lock().unwrap() += 1;
            }
        }
    }

    #[derive(Clone, Default)]
    struct Seen {
        launches: Arc<Mutex<Vec<Launch>>>,
        stops: Arc<Mutex<u32>>,
        last_alive: Arc<Mutex<Option<Arc<AtomicBool>>>>,
        /// The next starts fail (the brain never listened).
        fail: Arc<AtomicBool>,
    }

    struct FakeLauncher {
        seen: Seen,
        python: bool,
        place: Place,
    }
    impl BrainLauncher for FakeLauncher {
        fn python(&self, _exe: &Path) -> Option<PathBuf> {
            self.python.then(|| PathBuf::from("python.exe"))
        }
        fn place(&self, _asked: SocketAddr) -> Result<Place, String> {
            Ok(self.place.clone())
        }
        fn start(&mut self, launch: Launch) -> Result<Box<dyn BrainChild>, String> {
            self.seen.launches.lock().unwrap().push(launch);
            if self.seen.fail.load(Ordering::SeqCst) {
                return Err("the brain exited before it listened".into());
            }
            let alive = Arc::new(AtomicBool::new(true));
            *self.seen.last_alive.lock().unwrap() = Some(alive.clone());
            Ok(Box::new(FakeChild {
                alive,
                stops: self.seen.stops.clone(),
            }))
        }
    }

    fn addr(port: u16) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], port))
    }

    fn spec() -> BrainSpec {
        BrainSpec {
            url: "ws://127.0.0.1:8765/v1/session".into(),
            app_provider: Some("openai:gpt-6-luna".into()),
            stt: None,
            stt_language: Some("en".into()),
            key_accounts: vec!["OPENAI_API_KEY".into()],
        }
    }

    fn manager(place: Place, python: bool) -> (BrainManager, Seen, Arc<MemVault>) {
        let seen = Seen::default();
        let vault = Arc::new(MemVault::default());
        vault.set("OPENAI_API_KEY", "sk-test-1234567890").unwrap();
        vault.set("GEMINI_API_KEY", "g-not-handed-over").unwrap();
        let m = BrainManager::with_launcher(
            PathBuf::from("bin/freefall-app.exe"),
            vault.clone(),
            PathBuf::from("logs"),
            Box::new(FakeLauncher {
                seen: seen.clone(),
                python,
                place,
            }),
        );
        (m, seen, vault)
    }

    #[test]
    fn the_change_kind_table() {
        let a = spec();
        assert_eq!(change_kind(&a, &a, 1, 1), SettingsChange::Nothing);
        assert_eq!(change_kind(&a, &a, 1, 2), SettingsChange::Restart, "a key changed");
        let mut keys_reordered = spec();
        keys_reordered.key_accounts = vec!["OPENAI_API_KEY".into()];
        assert_eq!(change_kind(&a, &keys_reordered, 1, 1), SettingsChange::Nothing);
        for change in [
            |s: &mut BrainSpec| s.app_provider = Some("anthropic:claude-haiku-5-5".into()),
            |s: &mut BrainSpec| s.app_provider = Some("openai:gpt-6".into()),
            |s: &mut BrainSpec| s.stt = Some("whisper-local".into()),
            |s: &mut BrainSpec| s.stt_language = None,
            |s: &mut BrainSpec| s.key_accounts.push("GEMINI_API_KEY".into()),
            |s: &mut BrainSpec| s.url = "ws://127.0.0.1:9000/v1/session".into(),
        ] {
            let mut b = spec();
            change(&mut b);
            assert_eq!(change_kind(&a, &b, 1, 1), SettingsChange::Restart, "{b:?}");
        }
        assert_ne!(
            fingerprint(&[("A".into(), "1".into())]),
            fingerprint(&[("A".into(), "2".into())])
        );
        assert_ne!(
            fingerprint(&[("AB".into(), "".into())]),
            fingerprint(&[("A".into(), "B".into())])
        );
    }

    #[test]
    fn the_serve_arguments() {
        let mut s = spec();
        s.stt = Some("whisper-local".into());
        let args = serve_args(addr(8770), &s);
        assert_eq!(
            args,
            [
                "-I",
                "-B",
                "-u",
                "-m",
                "freefall.cli",
                "serve",
                "--host",
                "127.0.0.1",
                "--port",
                "8770",
                "--app-provider",
                "openai:gpt-6-luna",
                "--stt",
                "whisper-local",
                "--stt-language",
                "en",
                "--only-named-hosted"
            ]
        );
        s.app_provider = Some(String::new());
        assert!(!serve_args(addr(1), &s).contains(&"--app-provider".to_string()));
    }

    #[test]
    fn restart_versus_keep() {
        let (mut m, seen, vault) = manager(
            Place::Start {
                addr: addr(8765),
                moved: None,
            },
            true,
        );
        let (url, token, notes) = m.ensure(&spec()).unwrap();
        assert_eq!(url, "ws://127.0.0.1:8765/v1/session");
        let token = token.unwrap();
        assert_eq!(token.len(), 64);
        assert_eq!(notes, ["note: fake"]);
        {
            let launches = seen.launches.lock().unwrap();
            let l = &launches[0];
            let env: HashMap<_, _> = l.env.iter().cloned().collect();
            assert_eq!(env["OPENAI_API_KEY"], "sk-test-1234567890");
            assert!(!env.contains_key("GEMINI_API_KEY"), "only the spec's accounts");
            assert_eq!(env[owner::TOKEN_ENV], token);
            assert!(l.secrets.contains(&"sk-test-1234567890".to_string()));
            assert!(l.args.contains(&"--app-provider".to_string()));
            assert_eq!(l.log, Path::new("logs").join(LOG_NAME));
        }
        // Same spec, same keys: the running brain is kept.
        assert_eq!(m.classify(&spec()), SettingsChange::Nothing);
        let (_, again, _) = m.ensure(&spec()).unwrap();
        assert_eq!(again.as_deref(), Some(token.as_str()));
        assert_eq!(seen.launches.lock().unwrap().len(), 1);
        // A new key restarts it, with a fresh token.
        vault.set("OPENAI_API_KEY", "sk-new-0987654321").unwrap();
        assert_eq!(m.apply(&spec()).unwrap(), SettingsChange::Restart);
        assert_eq!(seen.launches.lock().unwrap().len(), 2);
        assert_eq!(*seen.stops.lock().unwrap(), 1, "the old brain stopped first");
        // A new model restarts it too.
        let mut other = spec();
        other.app_provider = Some("anthropic:claude-haiku-5-5".into());
        assert_eq!(m.apply(&other).unwrap(), SettingsChange::Restart);
        assert_eq!(seen.launches.lock().unwrap().len(), 3);
        // A brain that died is started again.
        seen.last_alive
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .store(false, Ordering::SeqCst);
        m.ensure(&other).unwrap();
        assert_eq!(seen.launches.lock().unwrap().len(), 4);
        assert!(m.running());
        m.stop();
        assert!(!m.running());
        assert_eq!(m.apply(&other).unwrap(), SettingsChange::Nothing, "nothing runs");
    }

    #[test]
    fn ports_foreign_brains_and_no_bundled_brain() {
        let moved = "Port 8765 is used by another program".to_string();
        let (mut m, _, _) = manager(
            Place::Start {
                addr: addr(8766),
                moved: Some(moved.clone()),
            },
            true,
        );
        let (url, _, notes) = m.ensure(&spec()).unwrap();
        assert_eq!(url, "ws://127.0.0.1:8766/v1/session");
        assert_eq!(notes[0], moved);
        let (mut m, seen, _) = manager(Place::Use(addr(8765)), true);
        let err = m.ensure(&spec()).unwrap_err();
        assert!(err.contains("did not start is using port 8765"), "{err}");
        assert!(
            !m.ensure_checked(&spec()).unwrap_err().launched,
            "a foreign listener is not a failed start of the update"
        );
        assert!(seen.launches.lock().unwrap().is_empty());
        let (mut m, _, _) = manager(Place::Use(addr(8765)), false);
        let (url, token, notes) = m.ensure(&spec()).unwrap();
        assert_eq!(url, spec().url);
        assert!(token.is_none());
        assert_eq!(notes, [NO_BUNDLED_BRAIN]);
        let mut bad = spec();
        bad.url = "ws://10.0.0.1:8765/v1/session".into();
        assert!(m.ensure(&bad).is_err(), "only a brain on this computer");
        assert!(
            !m.ensure_checked(&bad).unwrap_err().launched,
            "a bad URL launches nothing"
        );
    }

    #[test]
    fn only_a_launch_that_dies_counts_as_launched() {
        let (mut m, seen, _) = manager(
            Place::Start {
                addr: addr(8765),
                moved: None,
            },
            true,
        );
        seen.fail.store(true, Ordering::SeqCst);
        let f = m.ensure_checked(&spec()).unwrap_err();
        assert!(f.launched && f.reason.contains("before it listened"), "{f:?}");
        seen.fail.store(false, Ordering::SeqCst);
        assert!(m.ensure_checked(&spec()).is_ok());
    }
}
