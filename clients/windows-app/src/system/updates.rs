//! Built-in updates (F20, UI-20), the app's half. As on the Mac
//! (UpdateController.swift, FreefallCore/UpdateCheck.swift and
//! UpdateInstall.swift): the network, the signed manifest and the SHA-256
//! live in the brain (`python -I -m freefall.cli update check|download
//! --json`, src/freefall/update.py); the app reads one JSON object, asks
//! twice (download, then restart), never installs while anything is under
//! way, checks the MSI's Authenticode signer against the manifest's
//! `publisher` (`win_trust::verify_msi`), and runs msiexec only after it has
//! exited, then opens itself again.
//!
//! Everything here is pure and tested on any OS except [`PythonRunner`]
//! (a child process) and [`schedule_install`] (Windows).

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub use super::win_trust::{RunningSigner, expected_publisher};

/// This app's version: what `--current` says.
pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// The brain's platform id for this build (src/freefall/update.py PLATFORMS).
pub const PLATFORM: &str = "windows-x64";
/// The brain module and subcommand.
pub const MODULE: [&str; 4] = ["-I", "-m", "freefall.cli", "update"];

pub const UNREADABLE: &str = "Freefall could not read the update check's answer. Try again later.";
pub const STOP_TASK_FIRST: &str = "Stop the current task first. Freefall restarts to install the update.";
/// An install or "Go back" is already being checked (the second click waits).
pub const INSTALL_UNDER_WAY: &str = "Freefall is already getting an installer ready.";
pub const NO_PUBLISHER: &str =
    "This update does not say who signed it for Windows, so it was refused. Download it from the releases page.";

// --- Versions -------------------------------------------------------------

/// MAJOR.MINOR.PATCH only: no "v", no suffix, no leading zeros, at most six
/// digits a part (the Mac's `UpdateCheck.Version`).
pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let parts: Vec<&str> = text.trim().split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let mut n = [0u32; 3];
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty() || p.len() > 6 || !p.bytes().all(|b| b.is_ascii_digit()) || (p.len() > 1 && p.starts_with('0'))
        {
            return None;
        }
        n[i] = p.parse().ok()?;
    }
    Some((n[0], n[1], n[2]))
}

/// Strictly newer and well formed: never a downgrade or the same version.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    matches!((parse_version(candidate), parse_version(current)), (Some(c), Some(k)) if c > k)
}

// --- The brain's answer ---------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    pub sha256: String,
    /// The Authenticode signer the MSI must carry (Windows assets).
    #[serde(default)]
    pub publisher: Option<String>,
}

/// A verified newer release (`check`), or a verified file on disk (`download`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Offer {
    pub current: String,
    pub version: String,
    pub tag: String,
    pub notes_url: Option<String>,
    pub releases_url: Option<String>,
    pub asset: Asset,
    /// The downloaded MSI (`download` only).
    pub path: Option<String>,
}

/// What `update check|download --json` said (the Mac's `Outcome`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateInfo {
    Available(Offer),
    Downloaded(Offer),
    UpToDate(String),
    /// This build ships no update key: nothing can be verified, nothing was asked.
    NoKey {
        message: String,
        releases_url: Option<String>,
    },
    NoBuild(String),
    Failed {
        message: String,
        releases_url: Option<String>,
    },
}

#[derive(Deserialize)]
struct Raw {
    status: String,
    version: Option<String>,
    tag: Option<String>,
    notes_url: Option<String>,
    releases_url: Option<String>,
    asset: Option<Asset>,
    path: Option<String>,
    message: Option<String>,
    error: Option<String>,
}

/// Parse the brain's output against this app's version. Err only when no
/// JSON object can be read at all (the caller shows [`UNREADABLE`]).
pub fn parse_update(json: &str) -> Result<UpdateInfo, String> {
    parse_update_for(json, CURRENT)
}

/// [`parse_update`] for an explicit current version. The last line that
/// starts with `{` is the answer. Any surprise is a plain failure, an offer
/// not strictly newer than `current` is refused, a Windows asset without a
/// publisher is refused, and a downloaded path must be an absolute `.msi`.
pub fn parse_update_for(json: &str, current: &str) -> Result<UpdateInfo, String> {
    let line = json
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| l.starts_with('{'))
        .ok_or_else(|| UNREADABLE.to_string())?;
    let raw: Raw = serde_json::from_str(line).map_err(|_| UNREADABLE.to_string())?;
    let releases = raw.releases_url.clone().filter(|u| u.starts_with("https://"));
    let failed = |m: &str| UpdateInfo::Failed {
        message: m.to_string(),
        releases_url: releases.clone(),
    };
    Ok(match raw.status.as_str() {
        "up_to_date" => UpdateInfo::UpToDate(raw.message.unwrap_or_else(|| "Freefall is up to date.".into())),
        "no_key" => UpdateInfo::NoKey {
            message: raw
                .message
                .unwrap_or_else(|| "This build cannot verify updates.".into()),
            releases_url: releases,
        },
        "no_build" => UpdateInfo::NoBuild(
            raw.message
                .unwrap_or_else(|| "There is no build for this computer.".into()),
        ),
        "error" => failed(raw.error.as_deref().unwrap_or(UNREADABLE)),
        "available" | "downloaded" => {
            let (Some(v), Some(tag), Some(asset)) = (raw.version, raw.tag, raw.asset) else {
                return Ok(failed(UNREADABLE));
            };
            let hex = asset.sha256.len() == 64 && asset.sha256.bytes().all(|b| b.is_ascii_hexdigit());
            if tag != format!("v{v}") || asset.size == 0 || !hex {
                return Ok(failed(UNREADABLE));
            }
            if !is_newer(&v, current) {
                return Ok(failed(&format!(
                    "The update would not be newer than {current}, so it was refused."
                )));
            }
            if asset.publisher.as_deref().is_none_or(|p| p.trim().is_empty()) {
                return Ok(failed(NO_PUBLISHER));
            }
            let offer = Offer {
                current: current.to_string(),
                version: v,
                tag,
                notes_url: raw.notes_url.filter(|u| u.starts_with("https://")),
                releases_url: releases.clone(),
                asset,
                path: raw.path.clone(),
            };
            if raw.status == "available" {
                UpdateInfo::Available(offer)
            } else {
                match raw.path.as_deref() {
                    Some(p) if is_absolute_msi(p) => UpdateInfo::Downloaded(offer),
                    _ => failed(UNREADABLE),
                }
            }
        }
        _ => failed(UNREADABLE),
    })
}

fn is_absolute_msi(p: &str) -> bool {
    let b = p.as_bytes();
    let drive = b.len() > 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/');
    drive && p.to_ascii_lowercase().ends_with(".msi") && !p.contains("..")
}

/// A download progress line on stderr: `{"progress": N, "total": M}`.
pub fn parse_progress(line: &str) -> Option<(u64, u64)> {
    #[derive(Deserialize)]
    struct P {
        progress: u64,
        total: u64,
    }
    let p: P = serde_json::from_str(line.trim()).ok()?;
    (p.total > 0).then_some((p.progress, p.total))
}

/// Percent for the menu, 0-100.
pub fn percent(done: u64, total: u64) -> u8 {
    (done.saturating_mul(100) / total.max(1)).min(100) as u8
}

// --- Commands -------------------------------------------------------------

pub fn check_args(current: &str) -> Vec<String> {
    let mut a: Vec<String> = MODULE.iter().map(|s| s.to_string()).collect();
    a.extend(["check", "--json", "--current", current, "--platform", PLATFORM].map(String::from));
    a
}

pub fn download_args(current: &str, dir: &Path) -> Vec<String> {
    let mut a: Vec<String> = MODULE.iter().map(|s| s.to_string()).collect();
    a.extend(
        [
            "download",
            "--json",
            "--progress",
            "--current",
            current,
            "--platform",
            PLATFORM,
            "--to",
        ]
        .map(String::from),
    );
    a.push(dir.display().to_string());
    a
}

/// Runs the brain's updater; tests use a fake.
pub trait UpdateRunner {
    /// stdout, or None when it could not run or took longer than `timeout`.
    /// Progress lines on stderr go to `progress`.
    fn run(&mut self, args: &[String], timeout: Duration, progress: &mut dyn FnMut(u64, u64)) -> Option<String>;
}

pub fn check(r: &mut dyn UpdateRunner, current: &str) -> UpdateInfo {
    match r.run(&check_args(current), Duration::from_secs(60), &mut |_, _| {}) {
        None => UpdateInfo::Failed {
            message: "The update check did not finish. Try again later.".into(),
            releases_url: None,
        },
        Some(out) => parse_update_for(&out, current).unwrap_or_else(|m| UpdateInfo::Failed {
            message: m,
            releases_url: None,
        }),
    }
}

pub fn download(r: &mut dyn UpdateRunner, current: &str, dir: &Path, progress: &mut dyn FnMut(u64, u64)) -> UpdateInfo {
    match r.run(&download_args(current, dir), Duration::from_secs(1800), progress) {
        None => UpdateInfo::Failed {
            message: "The download did not finish. Try again later.".into(),
            releases_url: None,
        },
        Some(out) => parse_update_for(&out, current).unwrap_or_else(|m| UpdateInfo::Failed {
            message: m,
            releases_url: None,
        }),
    }
}

/// The bundled python running the brain's updater: no window, this
/// process's environment without any `*_API_KEY` or (release builds)
/// `FREEFALL_UPDATE_*` test feed (`host::env::is_withheld`), plus `env`
/// (P1's brain settings such as FREEFALL_PROFILE). It runs in a job object
/// (KILL_ON_JOB_CLOSE), so it dies with the app even after a crash, and
/// whatever it started goes with it; `cancel` (Quit) or the timeout stops
/// the whole job.
pub struct PythonRunner {
    pub python: PathBuf,
    pub env: Vec<(String, String)>,
    pub cancel: crate::host::Cancel,
}

impl UpdateRunner for PythonRunner {
    fn run(&mut self, args: &[String], timeout: Duration, progress: &mut dyn FnMut(u64, u64)) -> Option<String> {
        let mut cmd = Command::new(&self.python);
        cmd.args(args);
        // The updater needs no key, and a release build never lets its
        // environment point it at another feed or key file.
        crate::host::subproc::withhold(
            &mut cmd,
            std::env::vars_os().map(|(k, _)| k),
            crate::host::env::DEV_BUILD,
        );
        cmd.envs(self.env.iter().map(|(k, v)| (k.as_str(), v.as_str())))
            .env("PYTHONUNBUFFERED", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        crate::host::subproc::no_window(&mut cmd);
        let mut child = cmd.spawn().ok()?;
        // Off Windows there is no job: the timeout still kills python.
        let mut job = crate::host::win_job::Job::for_child(&child).ok();
        let mut out = child.stdout.take()?;
        let err = child.stderr.take()?;
        let (tx, rx) = mpsc::channel::<Option<(u64, u64)>>();
        let (out_tx, out_rx) = mpsc::channel::<String>();
        std::thread::spawn(move || {
            let mut s = String::new();
            let _ = out.read_to_string(&mut s);
            let _ = out_tx.send(s);
        });
        std::thread::spawn(move || {
            for line in BufReader::new(err).lines().map_while(Result::ok) {
                if let Some(p) = parse_progress(&line) {
                    let _ = tx.send(Some(p));
                }
            }
            let _ = tx.send(None);
        });
        let deadline = std::time::Instant::now() + timeout;
        let stop = |child: &mut std::process::Child, job: &Option<crate::host::win_job::Job>| {
            if let Some(j) = job {
                j.terminate();
            }
            let _ = child.kill();
            let _ = child.wait();
        };
        let mut stderr_open = true;
        loop {
            if self.cancel.is_cancelled() || std::time::Instant::now() >= deadline {
                stop(&mut child, &job);
                return None;
            }
            if stderr_open {
                match rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(Some((d, t))) => progress(d, t),
                    Ok(None) | Err(mpsc::RecvTimeoutError::Disconnected) => stderr_open = false,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            } else {
                std::thread::sleep(Duration::from_millis(50));
            }
            if let Ok(Some(_)) = child.try_wait() {
                // Python is done. Whatever it left running (and holding its
                // pipes) ends with the job, so the readers see the end.
                job = None;
                if !stderr_open {
                    break;
                }
            }
        }
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        out_rx.recv_timeout(left).ok()
    }
}

// --- When to check and when to install -----------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trigger {
    /// "Check for Updates…"
    User,
    /// Settings: the daily check (off by default).
    Daily,
}

/// Off: never on its own. On: at most once a day (a clock set back counts
/// as due). A click always checks.
pub fn should_check(t: Trigger, daily_opt_in: bool, last_check_s: Option<u64>, now_s: u64) -> bool {
    match t {
        Trigger::User => true,
        Trigger::Daily => daily_opt_in && last_check_s.is_none_or(|last| now_s < last || now_s - last >= 24 * 3600),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Next {
    AskToDownload,
    NotifyOnly,
    TellUser(String),
    StayQuiet,
}

/// The daily check only tells; it never downloads on its own.
pub fn next(after: &UpdateInfo, t: Trigger) -> Next {
    match (after, t) {
        (UpdateInfo::Available(_), Trigger::User) => Next::AskToDownload,
        (UpdateInfo::Available(_), Trigger::Daily) => Next::NotifyOnly,
        (UpdateInfo::Downloaded(_), _) => Next::AskToDownload,
        (UpdateInfo::UpToDate(m) | UpdateInfo::NoBuild(m), Trigger::User) => Next::TellUser(m.clone()),
        (UpdateInfo::Failed { message, .. } | UpdateInfo::NoKey { message, .. }, Trigger::User) => {
            Next::TellUser(message.clone())
        }
        _ => Next::StayQuiet,
    }
}

/// Restarting stops the brain and the session: never while a task runs, a
/// confirmation is on screen, a key or button is held, or text waits for
/// the brain.
pub fn may_install(busy: bool, confirm_open: bool, held_keys: bool, pending_text: bool) -> bool {
    !(busy || confirm_open || held_keys || pending_text)
}

/// [`may_install`] with the words for the user.
pub fn install_gate(busy: bool, confirm_open: bool, held_keys: bool, pending_text: bool) -> Result<(), &'static str> {
    if may_install(busy, confirm_open, held_keys, pending_text) {
        Ok(())
    } else {
        Err(STOP_TASK_FIRST)
    }
}

// --- The menu item --------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Checking,
    Available(Offer),
    Downloading(Offer, u8),
    Ready(Offer),
    Installing,
}

pub fn menu_title(p: &Phase) -> String {
    match p {
        Phase::Idle => "Check for Updates…".into(),
        Phase::Checking => "Checking for Updates…".into(),
        Phase::Available(o) => format!("Download Freefall {}…", o.version),
        Phase::Downloading(o, pct) => format!("Downloading Freefall {}… {pct}%", o.version),
        Phase::Ready(o) => format!("Restart to Install Freefall {}…", o.version),
        Phase::Installing => "Installing…".into(),
    }
}

pub fn menu_enabled(p: &Phase) -> bool {
    !matches!(p, Phase::Checking | Phase::Downloading(..) | Phase::Installing)
}

/// The words of the first question (TaskDialog: Download / Later / Release
/// notes; Later is the default).
pub fn download_question(o: &Offer) -> (String, String) {
    let mb = o.asset.size as f64 / 1_000_000.0;
    (
        format!(
            "Freefall {} is available (you have {}). Download?",
            o.version, o.current
        ),
        format!("{mb:.1} MB from GitHub. Freefall checks its signature before anything is installed."),
    )
}

/// The second question (Restart / Later; Later is the default).
pub fn restart_question(o: &Offer) -> (String, String) {
    (
        "Ready. Restart and install?".into(),
        format!(
            "Freefall {} is downloaded and verified. Freefall quits, Windows installs it (it may ask for \
             permission), and Freefall opens again.",
            o.version
        ),
    )
}

// --- State kept across the restart (rollback) -----------------------------

/// %LOCALAPPDATA%\Freefall\Updates\update-state.json: what was installed over
/// what, the MSIs kept to go back, and how the new build's brain has done.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateState {
    pub from_version: String,
    pub to_version: String,
    /// The MSI just installed (kept: the next update's way back).
    pub installed_msi: String,
    /// The MSI of `from_version`, when an earlier update kept it.
    pub previous_msi: Option<String>,
    /// The signer `installed_msi` carried (the manifest's publisher).
    #[serde(default)]
    pub installed_publisher: String,
    /// The signer `previous_msi` carried: checked again before going back.
    #[serde(default)]
    pub previous_publisher: Option<String>,
    /// The SHA-256 the signed manifest gave for `installed_msi`.
    #[serde(default)]
    pub installed_sha256: String,
    /// The SHA-256 recorded for `previous_msi`, checked again before going back.
    #[serde(default)]
    pub previous_sha256: Option<String>,
    pub launches: u32,
    pub brain_failures: u32,
    pub healthy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Health {
    NothingPending,
    Confirmed,
    Watching(u32),
    /// The new build's brain failed twice in a row: offer the previous one.
    OfferRollback(String),
}

pub const FAILURES_BEFORE_ROLLBACK: u32 = 2;

/// Keeps the MSIs and the state in one folder (`Updates`).
#[derive(Debug, Clone)]
pub struct Installer {
    pub dir: PathBuf,
}

impl Installer {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Installer { dir: dir.into() }
    }

    fn state_path(&self) -> PathBuf {
        self.dir.join("update-state.json")
    }

    fn kept_dir(&self) -> PathBuf {
        self.dir.join("kept")
    }

    /// Where `update download --to` writes.
    pub fn downloads_dir(&self) -> PathBuf {
        self.dir.join("download")
    }

    pub fn load(&self) -> Option<UpdateState> {
        serde_json::from_slice(&std::fs::read(self.state_path()).ok()?).ok()
    }

    fn save(&self, s: &UpdateState) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let tmp = self.dir.join("update-state.json.tmp");
        let body = serde_json::to_vec_pretty(s).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, self.state_path()).map_err(|e| e.to_string())
    }

    /// Before installing `msi` (verified, signed by `publisher`, with the
    /// manifest's `sha256`) over `from`: keep it as `kept\<to>.msi`, keep
    /// the MSI of `from` if an earlier update left it, drop every other
    /// kept MSI and the download, and write the state. Staging the kept
    /// file again (an install put off because a task started) leaves it
    /// where it is and keeps the way back recorded the first time.
    pub fn stage(
        &self,
        msi: &Path,
        from: &str,
        to: &str,
        publisher: &str,
        sha256: &str,
    ) -> Result<UpdateState, String> {
        if parse_version(to).is_none() || parse_version(from).is_none() {
            return Err("bad version".into());
        }
        let kept = self.kept_dir();
        std::fs::create_dir_all(&kept).map_err(|e| format!("Could not keep the installer: {e}"))?;
        let installed = kept.join(format!("{to}.msi"));
        let same = |a: &Path, b: &Path| match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
            (Ok(a), Ok(b)) => a == b,
            _ => a == b,
        };
        if !same(msi, &installed) && std::fs::rename(msi, &installed).is_err() {
            std::fs::copy(msi, &installed).map_err(|e| format!("Could not keep the installer: {e}"))?;
            let _ = std::fs::remove_file(msi);
        }
        let previous = kept.join(format!("{from}.msi"));
        let previous = previous.is_file().then(|| previous.display().to_string());
        // The signer and hash of `from`'s MSI: what the last state said
        // they were (or, staging the same update again, what it kept).
        let prior = self.load();
        let (previous_publisher, previous_sha256) = match prior {
            Some(s) if s.to_version == from => (Some(s.installed_publisher), Some(s.installed_sha256)),
            Some(s) if s.to_version == to && s.from_version == from => (s.previous_publisher, s.previous_sha256),
            _ => (None, None),
        };
        let previous_publisher = previous_publisher.filter(|p| !p.is_empty());
        let previous_sha256 = previous_sha256.filter(|h| !h.is_empty());
        if let Ok(rd) = std::fs::read_dir(&kept) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if n != format!("{to}.msi") && n != format!("{from}.msi") {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        let _ = std::fs::remove_dir_all(self.downloads_dir());
        let s = UpdateState {
            from_version: from.into(),
            to_version: to.into(),
            installed_msi: installed.display().to_string(),
            previous_msi: previous,
            installed_publisher: publisher.into(),
            previous_publisher,
            installed_sha256: sha256.into(),
            previous_sha256,
            ..Default::default()
        };
        self.save(&s)?;
        Ok(s)
    }

    /// The new build counts its launches.
    pub fn record_launch(&self, version: &str) {
        if let Some(mut s) = self.load()
            && s.to_version == version
            && !s.healthy
        {
            s.launches += 1;
            let _ = self.save(&s);
        }
    }

    /// One good brain start confirms the update; two failures in a row
    /// offer the previous version (when its MSI was kept).
    pub fn record_brain(&self, ok: bool, version: &str) -> Health {
        let Some(mut s) = self.load().filter(|s| s.to_version == version) else {
            return Health::NothingPending;
        };
        if s.healthy {
            return Health::Confirmed;
        }
        if ok {
            s.healthy = true;
            s.brain_failures = 0;
            let _ = self.save(&s);
            return Health::Confirmed;
        }
        s.brain_failures += 1;
        let _ = self.save(&s);
        if s.brain_failures >= FAILURES_BEFORE_ROLLBACK && self.way_back(&s).is_some() {
            Health::OfferRollback(s.from_version.clone())
        } else {
            Health::Watching(s.brain_failures)
        }
    }

    /// The kept MSI of `s.from_version`, only where this app keeps it
    /// (`kept\<from>.msi`, links resolved): update-state.json is a file
    /// any program of the user can write, so a path it names elsewhere is
    /// never run.
    fn way_back(&self, s: &UpdateState) -> Option<PathBuf> {
        parse_version(&s.from_version)?;
        let p = PathBuf::from(s.previous_msi.as_deref()?);
        let want = self.kept_dir().join(format!("{}.msi", s.from_version));
        let (got, want) = (std::fs::canonicalize(&p).ok()?, std::fs::canonicalize(&want).ok()?);
        (got == want && got.is_file()).then_some(p)
    }

    /// "Go back to vX" for the running version `current`: the version, its
    /// kept MSI and the signer recorded for it, when offered. Only the build
    /// the state was written for offers it (a build already rolled back to
    /// does not offer itself), and only after its brain failed twice. The
    /// recorded signer is still pinned to this Freefall's own before
    /// anything runs (`prepare_rollback`).
    pub fn rollback(&self, current: &str) -> Option<(String, PathBuf, String)> {
        self.rollback_state(current)
            .map(|(v, p, publisher, _)| (v, p, publisher))
    }

    /// [`Installer::rollback`] with the SHA-256 recorded for the MSI.
    fn rollback_state(&self, current: &str) -> Option<(String, PathBuf, String, Option<String>)> {
        let s = self.load()?;
        if s.to_version != current || s.healthy || s.brain_failures < FAILURES_BEFORE_ROLLBACK {
            return None;
        }
        let p = self.way_back(&s)?;
        let publisher = s.previous_publisher.filter(|p| !p.is_empty())?;
        Some((s.from_version, p, publisher, s.previous_sha256))
    }

    /// After "Later" or a failed install: the download goes.
    pub fn clean_downloads(&self) {
        let _ = std::fs::remove_dir_all(self.downloads_dir());
    }
}

// --- The install step, in order -------------------------------------------

/// What blocks a restart right now (see [`may_install`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Busy {
    pub task: bool,
    pub confirm_open: bool,
    pub held_keys: bool,
    pub pending_text: bool,
}

/// What the installer must still find when it runs: checked in the app
/// before staging, and again by the install script, holding the file
/// against changes, right before msiexec opens it ([`install_script`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expect {
    /// The signer, pinned to this Freefall's own (`expected_publisher`).
    pub publisher: String,
    /// The SHA-256 from the signed manifest, when known.
    pub sha256: Option<String>,
}

/// A verified, staged installer waiting for the last gate check and the
/// scheduled msiexec ([`finish_install`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    pub version: String,
    pub msi: PathBuf,
    pub expect: Expect,
}

fn sha256_hex(h: &str) -> Option<String> {
    (h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())).then(|| h.to_ascii_lowercase())
}

/// The slow half of installing a downloaded update (a job thread: the
/// signature checks fetch revocation lists), in this order: the gate
/// (nothing under way), the publisher (the manifest's, pinned to this
/// running Freefall's own signer: `win_trust::expected_publisher`), the
/// signature (`verify(msi, publisher)`, normally `win_trust::verify_msi`),
/// staging (the MSI kept, the way back recorded), the kept file checked
/// again. Nothing is staged unless every earlier step passed.
pub fn prepare_install(
    offer: &Offer,
    busy: Busy,
    inst: &Installer,
    running: &RunningSigner,
    verify: &mut dyn FnMut(&Path, &str) -> Result<(), String>,
) -> Result<Staged, String> {
    install_gate(busy.task, busy.confirm_open, busy.held_keys, busy.pending_text)?;
    let path = offer.path.as_deref().filter(|p| is_absolute_msi(p)).ok_or(UNREADABLE)?;
    let claimed = offer
        .asset
        .publisher
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .ok_or(NO_PUBLISHER)?;
    let publisher = expected_publisher(running, claimed)?;
    let sha256 = sha256_hex(&offer.asset.sha256).ok_or(UNREADABLE)?;
    verify(Path::new(path), &publisher)?;
    let state = inst.stage(Path::new(path), &offer.current, &offer.version, &publisher, &sha256)?;
    let kept = PathBuf::from(&state.installed_msi);
    verify(&kept, &publisher)?;
    Ok(Staged {
        version: offer.version.clone(),
        msi: kept,
        expect: Expect {
            publisher,
            sha256: Some(sha256),
        },
    })
}

/// "Go back to vX", the slow half: the gate, the kept MSI of the version
/// before (`Installer::rollback`), its recorded signer pinned to this
/// Freefall's own, the signature. (Windows Installer refuses an older MSI
/// over a newer one unless the package allows downgrades: packaging, P0.)
pub fn prepare_rollback(
    busy: Busy,
    inst: &Installer,
    running: &RunningSigner,
    verify: &mut dyn FnMut(&Path, &str) -> Result<(), String>,
) -> Result<Staged, String> {
    install_gate(busy.task, busy.confirm_open, busy.held_keys, busy.pending_text)?;
    let (version, msi, recorded, sha256) = inst
        .rollback_state(CURRENT)
        .ok_or("The previous version is no longer on this computer.")?;
    let publisher = expected_publisher(running, &recorded)?;
    verify(&msi, &publisher)?;
    Ok(Staged {
        version,
        msi,
        expect: Expect {
            publisher,
            sha256: sha256.as_deref().and_then(sha256_hex),
        },
    })
}

/// The quick half, on the UI thread right before quitting: the gate again
/// (a task may have started while the signature was checked), then
/// `schedule(msi, expect)` (normally [`schedule_install`] with this exe).
/// On Ok the caller quits.
pub fn finish_install(
    staged: &Staged,
    busy: Busy,
    schedule: &mut dyn FnMut(&Path, &Expect) -> Result<(), String>,
) -> Result<(), String> {
    install_gate(busy.task, busy.confirm_open, busy.held_keys, busy.pending_text)?;
    schedule(&staged.msi, &staged.expect)
}

/// [`prepare_install`] then [`finish_install`] with the same `busy`.
pub fn install_downloaded(
    offer: &Offer,
    busy: Busy,
    inst: &Installer,
    running: &RunningSigner,
    verify: &mut dyn FnMut(&Path, &str) -> Result<(), String>,
    schedule: &mut dyn FnMut(&Path, &Expect) -> Result<(), String>,
) -> Result<Staged, String> {
    let staged = prepare_install(offer, busy, inst, running, verify)?;
    finish_install(&staged, busy, schedule)?;
    Ok(staged)
}

/// [`prepare_rollback`] then [`finish_install`] with the same `busy`;
/// Ok is the version going back to.
pub fn install_rollback(
    busy: Busy,
    inst: &Installer,
    running: &RunningSigner,
    verify: &mut dyn FnMut(&Path, &str) -> Result<(), String>,
    schedule: &mut dyn FnMut(&Path, &Expect) -> Result<(), String>,
) -> Result<String, String> {
    let staged = prepare_rollback(busy, inst, running, verify)?;
    finish_install(&staged, busy, schedule)?;
    Ok(staged.version)
}

// --- Install after exit ---------------------------------------------------

/// Standard base64 (for PowerShell's -EncodedCommand).
pub fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

fn ps_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "''"))
}

/// The PowerShell script that waits for this process (`pid`) to exit, then
/// opens `msi` for reading with read-only sharing (from then on nothing can
/// change, replace or delete it), checks again that it is what the app
/// verified (`expect`: the manifest's SHA-256, read through that handle,
/// and a valid Authenticode signature by the pinned publisher), and only
/// then runs msiexec on it with a basic UI (Windows asks for permission:
/// the MSI is per-machine), logging to `log`, still holding the file.
/// Whatever the result it opens `relaunch` again (a refused, cancelled or
/// failed install leaves the old app, which then runs again); a refusal is
/// written to `log`. The MSI sits in a folder every program of the user
/// can write, so the check the app made before quitting is not enough on
/// its own.
pub fn install_script(pid: u32, msi: &Path, relaunch: &Path, log: &Path, expect: &Expect) -> String {
    let arg = |s: &str| ps_quote(&format!("\"{s}\""));
    let sha = expect.sha256.as_deref().and_then(sha256_hex).unwrap_or_default();
    format!(
        "$ErrorActionPreference = 'Continue'\n\
         Wait-Process -Id {pid} -Timeout 120 -ErrorAction SilentlyContinue\n\
         $msi = {msi_path}\n\
         $log = {log_path}\n\
         $app = {app}\n\
         function Stop-Install([string]$why) {{\n\
         \x20   Add-Content -LiteralPath $log -Value ('Freefall refused the installer: ' + $why) -ErrorAction SilentlyContinue\n\
         \x20   Start-Process -FilePath $app -ArgumentList '--background'\n\
         \x20   exit 1\n\
         }}\n\
         function Get-Words([string]$s) {{ ((($s -split '\\s+') | Where-Object {{ $_ }}) -join ' ').ToLowerInvariant() }}\n\
         try {{ $lock = [System.IO.File]::Open($msi, 'Open', 'Read', 'Read') }} catch {{ Stop-Install 'it could not be opened' }}\n\
         $want = {sha}\n\
         if ($want) {{\n\
         \x20   $got = [System.BitConverter]::ToString([System.Security.Cryptography.SHA256]::Create().ComputeHash($lock)).Replace('-', '')\n\
         \x20   if ($got -ne $want) {{ $lock.Close(); Stop-Install 'its SHA-256 is not the one the update named' }}\n\
         }}\n\
         $sig = Get-AuthenticodeSignature -LiteralPath $msi\n\
         if ($sig.Status -ne 'Valid') {{ $lock.Close(); Stop-Install ('its signature is ' + $sig.Status) }}\n\
         $who = $sig.SignerCertificate.GetNameInfo([System.Security.Cryptography.X509Certificates.X509NameType]::SimpleName, $false)\n\
         if ((Get-Words $who) -ne (Get-Words {publisher})) {{ $lock.Close(); Stop-Install ('it is signed by ' + $who) }}\n\
         $msiexec = Join-Path $env:SystemRoot 'System32\\msiexec.exe'\n\
         Start-Process -FilePath $msiexec -ArgumentList @('/i', {msi}, '/passive', '/norestart', '/l*v', {log}) -Wait\n\
         $lock.Close()\n\
         Start-Process -FilePath $app -ArgumentList '--background'\n",
        msi_path = ps_quote(&msi.display().to_string()),
        log_path = ps_quote(&log.display().to_string()),
        msi = arg(&msi.display().to_string()),
        log = arg(&log.display().to_string()),
        app = ps_quote(&relaunch.display().to_string()),
        sha = ps_quote(&sha),
        publisher = ps_quote(&expect.publisher),
    )
}

/// powershell.exe's arguments for [`install_script`].
pub fn install_command(script: &str) -> Vec<String> {
    let utf16: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    [
        "-NoProfile",
        "-NonInteractive",
        "-WindowStyle",
        "Hidden",
        "-ExecutionPolicy",
        "Bypass",
        "-EncodedCommand",
    ]
    .iter()
    .map(|s| s.to_string())
    .chain([base64(&utf16)])
    .collect()
}

/// Start the installer that runs once this process has exited; the caller
/// quits right after (stopping the brain and releasing held input first).
/// `msi` must already be verified (`win_trust::verify_msi`); the script
/// checks it against `expect` again before msiexec ([`install_script`]).
pub fn schedule_install(msi: &Path, relaunch: &Path, expect: &Expect) -> Result<(), String> {
    if !msi.is_file() {
        return Err("The installer is gone. Check for updates again.".into());
    }
    if !relaunch.is_file() {
        return Err("Freefall cannot find itself to open again after the update.".into());
    }
    let log = msi.with_extension("install.log");
    let script = install_script(std::process::id(), msi, relaunch, &log, expect);
    spawn_installer(&install_command(&script))
}

#[cfg(windows)]
fn spawn_installer(args: &[String]) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let ps = Path::new(&root).join("System32\\WindowsPowerShell\\v1.0\\powershell.exe");
    Command::new(ps)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not start the installer: {e}"))
}

#[cfg(not(windows))]
fn spawn_installer(_args: &[String]) -> Result<(), String> {
    Err("Installing an MSI needs Windows.".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    /// The shape `Found.as_json` (src/freefall/update.py) prints.
    fn available(version: &str, publisher: Option<&str>) -> String {
        serde_json::json!({
            "status": "available", "current": "0.3.0", "version": version, "tag": format!("v{version}"),
            "published": "2026-12-01T00:00:00Z",
            "notes_url": format!("https://github.com/freefall/freefall/releases/tag/v{version}"),
            "releases_url": "https://github.com/freefall/freefall/releases",
            "platform": "windows-x64",
            "asset": {"name": format!("Freefall-{version}-x64.msi"), "size": 52_000_000, "sha256": SHA,
                      "team_id": null, "publisher": publisher},
        })
        .to_string()
    }

    #[test]
    fn versions_compare_strictly() {
        assert_eq!(parse_version("1.2.3"), Some((1, 2, 3)));
        for bad in [
            "v1.2.3",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.2.3-rc1",
            "1..3",
            "1234567.0.0",
            "",
        ] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
        assert!(is_newer("0.4.0", "0.3.9") && is_newer("0.3.10", "0.3.9"));
        assert!(!is_newer("0.3.0", "0.3.0") && !is_newer("0.2.9", "0.3.0") && !is_newer("x", "0.3.0"));
    }

    #[test]
    fn the_brains_answers_parse() {
        let info = parse_update_for(&available("0.4.0", Some("Freefall Labs")), "0.3.0").unwrap();
        let UpdateInfo::Available(o) = info else {
            panic!("{info:?}")
        };
        assert_eq!((o.version.as_str(), o.tag.as_str()), ("0.4.0", "v0.4.0"));
        assert_eq!(o.asset.publisher.as_deref(), Some("Freefall Labs"));
        assert_eq!(o.asset.size, 52_000_000);
        assert!(o.notes_url.unwrap().starts_with("https://"));

        // The CLI prints warnings first sometimes; the last JSON line counts.
        let noisy = format!(
            "note: update feed is the local test feed\n{}\n",
            available("0.4.0", Some("F"))
        );
        assert!(matches!(
            parse_update_for(&noisy, "0.3.0"),
            Ok(UpdateInfo::Available(_))
        ));

        let up = r#"{"current":"0.3.0","message":"Freefall is up to date.","platform":"windows-x64","releases_url":"https://github.com/x/y/releases","status":"up_to_date"}"#;
        assert_eq!(
            parse_update_for(up, "0.3.0"),
            Ok(UpdateInfo::UpToDate("Freefall is up to date.".into()))
        );
        let nokey = r#"{"current":"0.3.0","message":"This build has no update key, so it cannot verify updates. Download new versions from the releases page.","platform":"windows-x64","releases_url":"https://github.com/x/y/releases","status":"no_key"}"#;
        assert!(matches!(
            parse_update_for(nokey, "0.3.0"),
            Ok(UpdateInfo::NoKey {
                releases_url: Some(_),
                ..
            })
        ));
        let nobuild = r#"{"status":"no_build","version":"0.4.0","message":"Freefall 0.4.0 has no build for this computer (windows-x64)."}"#;
        assert!(matches!(parse_update_for(nobuild, "0.3.0"), Ok(UpdateInfo::NoBuild(_))));
        let err = r#"{"status":"error","current":"0.3.0","error":"The update's manifest is not signed, so the update was refused.","releases_url":"https://github.com/x/y/releases"}"#;
        assert_eq!(
            parse_update_for(err, "0.3.0"),
            Ok(UpdateInfo::Failed {
                message: "The update's manifest is not signed, so the update was refused.".into(),
                releases_url: Some("https://github.com/x/y/releases".into())
            })
        );
    }

    #[test]
    fn surprises_are_refused() {
        let failed = |s: &str| matches!(parse_update_for(s, "0.3.0"), Ok(UpdateInfo::Failed { .. }));
        assert!(parse_update_for("Traceback (most recent call last):", "0.3.0").is_err());
        assert!(parse_update_for("{not json", "0.3.0").is_err());
        assert!(failed(r#"{"status":"weird"}"#));
        assert!(failed(&available("0.3.0", Some("F"))), "same version");
        assert!(failed(&available("0.2.0", Some("F"))), "downgrade");
        assert!(failed(&available("0.4.0", None)), "no publisher");
        assert!(failed(&available("0.4.0", Some("  "))), "blank publisher");
        let bad_tag = available("0.4.0", Some("F")).replace("\"v0.4.0\"", "\"v0.5.0\"");
        assert!(failed(&bad_tag));
        let bad_sha = available("0.4.0", Some("F")).replace(SHA, "abc");
        assert!(failed(&bad_sha));
        // A downloaded file must be an absolute .msi.
        let dl = |path: &str| {
            let mut v: serde_json::Value = serde_json::from_str(&available("0.4.0", Some("F"))).unwrap();
            v["status"] = "downloaded".into();
            v["path"] = path.into();
            parse_update_for(&v.to_string(), "0.3.0").unwrap()
        };
        assert!(
            matches!(dl("C:\\Users\\u\\AppData\\Local\\Freefall\\Updates\\download\\Freefall-0.4.0-x64.msi"), UpdateInfo::Downloaded(o) if o.path.is_some())
        );
        assert!(matches!(dl("relative.msi"), UpdateInfo::Failed { .. }));
        assert!(matches!(dl("C:\\x\\setup.exe"), UpdateInfo::Failed { .. }));
        assert!(matches!(dl("C:\\x\\..\\y.msi"), UpdateInfo::Failed { .. }));
    }

    #[test]
    fn progress_lines_and_arguments() {
        assert_eq!(
            parse_progress(r#"{"progress": 1048576, "total": 52000000}"#),
            Some((1048576, 52000000))
        );
        assert_eq!(parse_progress(r#"{"progress": 1, "total": 0}"#), None);
        assert_eq!(parse_progress("note: something"), None);
        assert_eq!(percent(26, 52), 50);
        assert_eq!(percent(5, 0), 100);
        assert_eq!(
            check_args("0.3.0"),
            [
                "-I",
                "-m",
                "freefall.cli",
                "update",
                "check",
                "--json",
                "--current",
                "0.3.0",
                "--platform",
                "windows-x64"
            ]
        );
        let d = download_args("0.3.0", Path::new("D:/x/Updates/download"));
        assert_eq!(&d[4..7], ["download", "--json", "--progress"]);
        assert_eq!(d.last().unwrap(), "D:/x/Updates/download");
    }

    struct Fake(Option<String>, Vec<(u64, u64)>, Vec<Vec<String>>);
    impl UpdateRunner for Fake {
        fn run(&mut self, args: &[String], _t: Duration, progress: &mut dyn FnMut(u64, u64)) -> Option<String> {
            self.2.push(args.to_vec());
            for (d, t) in &self.1 {
                progress(*d, *t);
            }
            self.0.clone()
        }
    }

    #[test]
    fn check_and_download_through_a_runner() {
        let mut r = Fake(Some(available("0.4.0", Some("F"))), vec![], vec![]);
        assert!(matches!(check(&mut r, "0.3.0"), UpdateInfo::Available(_)));
        assert_eq!(r.2[0][4], "check");
        let mut r = Fake(None, vec![(1, 2), (2, 2)], vec![]);
        let mut seen = vec![];
        let out = download(&mut r, "0.3.0", Path::new("D:/d"), &mut |d, t| seen.push((d, t)));
        assert!(matches!(out, UpdateInfo::Failed { ref message, .. } if message.contains("did not finish")));
        assert_eq!(seen, vec![(1, 2), (2, 2)]);
    }

    /// A stand-in for the bundled python: a batch file with `body`.
    #[cfg(windows)]
    fn fake_python(name: &str, body: &str) -> (PathBuf, PythonRunner) {
        let dir = scratch(name);
        let py = dir.join("python.bat");
        std::fs::write(&py, format!("@echo off\r\n{body}")).unwrap();
        let r = PythonRunner {
            python: py,
            env: vec![],
            cancel: crate::host::Cancel::new(),
        };
        (dir, r)
    }

    #[cfg(windows)]
    #[test]
    fn the_python_runner_reads_the_answer_and_progress() {
        let (dir, mut r) = fake_python(
            "runner-ok",
            "echo {\"progress\": 1, \"total\": 2} 1>&2\r\necho {\"status\":\"up_to_date\"}\r\n",
        );
        let mut seen = vec![];
        let out = r.run(&check_args("0.3.0"), Duration::from_secs(30), &mut |d, t| {
            seen.push((d, t))
        });
        assert!(out.unwrap().contains("up_to_date"));
        assert_eq!(seen, [(1, 2)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn cancel_stops_the_updater() {
        let (dir, mut r) = fake_python("runner-cancel", "ping -n 60 127.0.0.1 >nul\r\n");
        let c = r.cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            c.cancel();
        });
        let start = std::time::Instant::now();
        assert_eq!(
            r.run(&check_args("0.3.0"), Duration::from_secs(120), &mut |_, _| {}),
            None
        );
        assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn what_the_updater_leaves_running_does_not_hold_the_answer() {
        // A grandchild keeps python's pipes open after python exits: the
        // job ends it, and the answer comes back without waiting it out.
        let (dir, mut r) = fake_python(
            "runner-orphan",
            "start /b ping -n 60 127.0.0.1\r\necho {\"status\":\"up_to_date\"}\r\n",
        );
        let start = std::time::Instant::now();
        let out = r.run(&check_args("0.3.0"), Duration::from_secs(120), &mut |_, _| {});
        assert!(out.unwrap().contains("up_to_date"));
        assert!(start.elapsed() < Duration::from_secs(20), "{:?}", start.elapsed());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn when_to_check_and_what_follows() {
        let day = 24 * 3600;
        assert!(should_check(Trigger::User, false, Some(100), 101));
        assert!(!should_check(Trigger::Daily, false, None, 10 * day));
        assert!(should_check(Trigger::Daily, true, None, 10 * day));
        assert!(!should_check(Trigger::Daily, true, Some(10 * day), 10 * day + 5));
        assert!(should_check(Trigger::Daily, true, Some(10 * day), 11 * day));
        assert!(
            should_check(Trigger::Daily, true, Some(10 * day), 9 * day),
            "clock set back"
        );

        let offer = match parse_update_for(&available("0.4.0", Some("F")), "0.3.0").unwrap() {
            UpdateInfo::Available(o) => o,
            _ => unreachable!(),
        };
        let avail = UpdateInfo::Available(offer.clone());
        assert_eq!(next(&avail, Trigger::User), Next::AskToDownload);
        assert_eq!(next(&avail, Trigger::Daily), Next::NotifyOnly);
        assert_eq!(
            next(&UpdateInfo::Downloaded(offer.clone()), Trigger::Daily),
            Next::AskToDownload
        );
        let up = UpdateInfo::UpToDate("Freefall is up to date.".into());
        assert_eq!(
            next(&up, Trigger::User),
            Next::TellUser("Freefall is up to date.".into())
        );
        assert_eq!(next(&up, Trigger::Daily), Next::StayQuiet);
        let f = UpdateInfo::Failed {
            message: "no".into(),
            releases_url: None,
        };
        assert_eq!(next(&f, Trigger::Daily), Next::StayQuiet);

        assert_eq!(menu_title(&Phase::Idle), "Check for Updates…");
        assert_eq!(
            menu_title(&Phase::Downloading(offer.clone(), 42)),
            "Downloading Freefall 0.4.0… 42%"
        );
        assert_eq!(
            menu_title(&Phase::Ready(offer.clone())),
            "Restart to Install Freefall 0.4.0…"
        );
        assert!(menu_enabled(&Phase::Available(offer.clone())) && !menu_enabled(&Phase::Checking));
        assert!(download_question(&offer).1.starts_with("52.0 MB"));
        assert!(restart_question(&offer).1.contains("0.4.0"));
    }

    #[test]
    fn may_install_only_when_nothing_is_under_way() {
        for bits in 0..16u8 {
            let (busy, confirm, held, pending) = (bits & 1 != 0, bits & 2 != 0, bits & 4 != 0, bits & 8 != 0);
            assert_eq!(may_install(busy, confirm, held, pending), bits == 0, "{bits:04b}");
            assert_eq!(install_gate(busy, confirm, held, pending).is_ok(), bits == 0);
        }
        assert_eq!(install_gate(true, false, false, false), Err(STOP_TASK_FIRST));
    }

    fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("freefall-updates-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn staging_keeps_the_way_back_and_health_offers_it() {
        let dir = scratch("stage");
        let inst = Installer::new(dir.join("Updates"));
        // First update: nothing kept from before, so no way back.
        std::fs::create_dir_all(inst.downloads_dir()).unwrap();
        let dl = inst.downloads_dir().join("Freefall-0.4.0-x64.msi");
        std::fs::write(&dl, b"msi 0.4.0").unwrap();
        let s = inst.stage(&dl, "0.3.0", "0.4.0", "Freefall Labs", SHA).unwrap();
        assert!(s.previous_msi.is_none() && !dl.exists() && !inst.downloads_dir().exists());
        assert_eq!(std::fs::read(&s.installed_msi).unwrap(), b"msi 0.4.0");
        assert_eq!(inst.record_brain(false, "0.4.0"), Health::Watching(1));
        assert_eq!(
            inst.record_brain(false, "0.4.0"),
            Health::Watching(2),
            "nothing to go back to"
        );
        assert_eq!(inst.rollback("0.4.0"), None);

        // Second update: 0.4.0's MSI is the way back.
        std::fs::create_dir_all(inst.downloads_dir()).unwrap();
        let dl = inst.downloads_dir().join("Freefall-0.5.0-x64.msi");
        std::fs::write(&dl, b"msi 0.5.0").unwrap();
        std::fs::write(dir.join("Updates/kept/0.1.0.msi"), b"old").unwrap();
        let s = inst.stage(&dl, "0.4.0", "0.5.0", "Freefall Labs", SHA).unwrap();
        assert!(s.previous_msi.as_deref().unwrap().ends_with("0.4.0.msi"));
        assert!(!dir.join("Updates/kept/0.1.0.msi").exists(), "older MSIs go");
        inst.record_launch("0.5.0");
        inst.record_launch("0.4.0"); // another version: ignored
        assert_eq!(inst.load().unwrap().launches, 1);
        assert_eq!(inst.record_brain(true, "0.9.9"), Health::NothingPending);
        assert_eq!(inst.record_brain(false, "0.5.0"), Health::Watching(1));
        assert_eq!(inst.record_brain(false, "0.5.0"), Health::OfferRollback("0.4.0".into()));
        let (v, p, publisher) = inst.rollback("0.5.0").unwrap();
        assert_eq!((v.as_str(), publisher.as_str()), ("0.4.0", "Freefall Labs"));
        assert_eq!(std::fs::read(p).unwrap(), b"msi 0.4.0");
        // Once 0.4.0 runs again it does not offer to go back to itself.
        assert_eq!(inst.rollback("0.4.0"), None);
        assert_eq!(inst.rollback("0.6.0"), None);
        // A good start confirms it for good.
        let mut st = inst.load().unwrap();
        st.brain_failures = 0;
        inst.save(&st).unwrap();
        assert_eq!(inst.record_brain(true, "0.5.0"), Health::Confirmed);
        assert_eq!(inst.record_brain(false, "0.5.0"), Health::Confirmed);
        assert_eq!(inst.rollback("0.5.0"), None);
        assert!(inst.stage(&dl, "0.5", "0.6.0", "Freefall Labs", SHA).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_install_put_off_by_a_task_starts_again_from_the_kept_file() {
        let dir = scratch("put-off");
        let inst = Installer::new(dir.join("Updates"));
        // 0.3.0 came by an update over 0.2.0, whose MSI was kept.
        std::fs::create_dir_all(inst.kept_dir()).unwrap();
        std::fs::write(inst.kept_dir().join("0.3.0.msi"), b"msi 0.3.0").unwrap();
        inst.save(&UpdateState {
            from_version: "0.2.0".into(),
            to_version: "0.3.0".into(),
            installed_msi: inst.kept_dir().join("0.3.0.msi").display().to_string(),
            installed_publisher: "Freefall Labs".into(),
            installed_sha256: "b".repeat(64),
            healthy: true,
            ..Default::default()
        })
        .unwrap();
        std::fs::create_dir_all(inst.downloads_dir()).unwrap();
        let dl = inst.downloads_dir().join("Freefall-0.4.0-x64.msi");
        std::fs::write(&dl, b"msi 0.4.0").unwrap();
        let mut offer = match parse_update_for(&available("0.4.0", Some("Freefall Labs")), "0.3.0").unwrap() {
            UpdateInfo::Available(o) => o,
            other => panic!("{other:?}"),
        };
        offer.path = Some(dl.display().to_string());
        let unsigned = RunningSigner::Unsigned;
        let staged = prepare_install(&offer, Busy::default(), &inst, &unsigned, &mut |_, _| Ok(())).unwrap();
        // A task started while the signature was checked: nothing runs.
        let mut scheduled = vec![];
        let busy = Busy {
            task: true,
            ..Default::default()
        };
        let r = finish_install(&staged, busy, &mut |p, _| {
            scheduled.push(p.to_path_buf());
            Ok(())
        });
        assert_eq!(r, Err(STOP_TASK_FIRST.into()));
        assert!(scheduled.is_empty() && !dl.exists());
        // The next try starts from the kept file, which stays put, and the
        // way back recorded the first time is kept.
        offer.path = Some(staged.msi.display().to_string());
        let again = prepare_install(&offer, Busy::default(), &inst, &unsigned, &mut |_, _| Ok(())).unwrap();
        assert_eq!(again, staged);
        assert_eq!(std::fs::read(&again.msi).unwrap(), b"msi 0.4.0");
        let st = inst.load().unwrap();
        assert_eq!(st.previous_publisher.as_deref(), Some("Freefall Labs"));
        assert_eq!(st.previous_sha256, Some("b".repeat(64)));
        assert!(st.previous_msi.unwrap().ends_with("0.3.0.msi"));
        finish_install(&again, Busy::default(), &mut |p, e| {
            scheduled.push(p.to_path_buf());
            assert_eq!(e.sha256.as_deref(), Some(SHA));
            Ok(())
        })
        .unwrap();
        assert_eq!(scheduled, std::slice::from_ref(&again.msi));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_forged_state_offers_no_way_back() {
        let dir = scratch("forged");
        let inst = Installer::new(dir.join("Updates"));
        std::fs::create_dir_all(inst.kept_dir()).unwrap();
        std::fs::write(inst.kept_dir().join("0.4.0.msi"), b"kept").unwrap();
        let elsewhere = dir.join("other-vendor.msi");
        std::fs::write(&elsewhere, b"signed by someone").unwrap();
        let forged = |previous: &Path, from: &str| UpdateState {
            from_version: from.into(),
            to_version: CURRENT.into(),
            installed_msi: String::new(),
            previous_msi: Some(previous.display().to_string()),
            installed_publisher: String::new(),
            previous_publisher: Some("Someone".into()),
            brain_failures: 2,
            ..Default::default()
        };
        // Any signed MSI elsewhere on disk: never offered.
        inst.save(&forged(&elsewhere, "0.4.0")).unwrap();
        assert_eq!(inst.rollback(CURRENT), None);
        assert_eq!(inst.record_brain(false, CURRENT), Health::Watching(3));
        // Another kept file than the one for `from`: refused too.
        inst.save(&forged(&inst.kept_dir().join("0.4.0.msi"), "0.3.9")).unwrap();
        assert_eq!(inst.rollback(CURRENT), None);
        // A version that is not one (a path in disguise): refused.
        inst.save(&forged(&elsewhere, "..\\..\\other-vendor")).unwrap();
        assert_eq!(inst.rollback(CURRENT), None);
        // The real kept file is offered, its signer still to be pinned.
        inst.save(&forged(&inst.kept_dir().join("0.4.0.msi"), "0.4.0")).unwrap();
        assert!(inst.rollback(CURRENT).is_some());
        let signed = RunningSigner::Signed("Freefall Labs".into());
        let r = install_rollback(Busy::default(), &inst, &signed, &mut |_, _| Ok(()), &mut |_, _| Ok(()));
        assert!(r.unwrap_err().contains("Someone"), "the recorded signer is pinned");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_installer_script_waits_quotes_and_relaunches() {
        let s = install_script(
            4242,
            Path::new("C:\\Users\\O'Brien\\AppData\\Local\\Freefall\\Updates\\kept\\0.4.0.msi"),
            Path::new("C:\\Program Files\\Freefall\\bin\\freefall-app.exe"),
            Path::new("C:\\Users\\O'Brien\\x.log"),
            &Expect {
                publisher: "O'Brien Labs".into(),
                sha256: Some(SHA.to_ascii_uppercase()),
            },
        );
        assert!(s.contains("Wait-Process -Id 4242"));
        // The script holds the file (read sharing only), checks the hash
        // through that handle and the signer, and only then runs msiexec.
        let at = |w: &str| s.find(w).unwrap_or_else(|| panic!("{w} in {s}"));
        assert!(at("[System.IO.File]::Open($msi, 'Open', 'Read', 'Read')") < at("ComputeHash($lock)"));
        assert!(at("ComputeHash($lock)") < at("Get-AuthenticodeSignature -LiteralPath $msi"));
        assert!(at("Get-AuthenticodeSignature") < at("$msiexec = "));
        assert!(at("-Wait") < at("$lock.Close()\nStart-Process -FilePath $app"));
        assert!(s.contains(&format!("$want = '{SHA}'")), "the hash, lower case hex");
        assert!(s.contains("(Get-Words 'O''Brien Labs')"), "the publisher, quoted");
        assert!(s.contains("$msi = 'C:\\Users\\O''Brien\\AppData\\Local\\Freefall\\Updates\\kept\\0.4.0.msi'"));
        // A hash that is not one (an old or forged rollback state) is left
        // out, never pasted into the script: only the signer is checked.
        let no_hash = install_script(
            1,
            Path::new("C:\\k\\0.3.0.msi"),
            Path::new("C:\\a.exe"),
            Path::new("C:\\l.log"),
            &Expect {
                publisher: "P".into(),
                sha256: Some("not hex'; Remove-Item C:\\ -Recurse #".into()),
            },
        );
        assert!(no_hash.contains("$want = ''") && !no_hash.contains("Remove-Item"));
        assert!(s.contains("'\"C:\\Users\\O''Brien\\AppData\\Local\\Freefall\\Updates\\kept\\0.4.0.msi\"'"));
        assert!(s.contains("'/passive', '/norestart'"));
        assert!(s.contains("$app = 'C:\\Program Files\\Freefall\\bin\\freefall-app.exe'"));
        assert!(s.ends_with("Start-Process -FilePath $app -ArgumentList '--background'\n"));
        let args = install_command(&s);
        assert_eq!(args[args.len() - 2], "-EncodedCommand");
        assert_eq!(base64(b"Man"), "TWFu");
        assert_eq!(base64(b"Ma"), "TWE=");
        assert_eq!(base64(b"M"), "TQ==");
        assert_eq!(base64(b""), "");
        // UTF-16LE of "a" is 61 00.
        assert_eq!(install_command("a").last().unwrap(), "YQA=");
        let e = Expect {
            publisher: "P".into(),
            sha256: None,
        };
        assert!(schedule_install(Path::new("D:/nope/x.msi"), Path::new("D:/nope/app.exe"), &e).is_err());
    }

    #[test]
    fn install_runs_gate_verify_stage_schedule_in_that_order() {
        let dir = scratch("install");
        let inst = Installer::new(dir.join("Updates"));
        let offer_at = |path: &Path| {
            let mut v: serde_json::Value = serde_json::from_str(&available("0.4.0", Some("Freefall Labs"))).unwrap();
            v["status"] = "downloaded".into();
            v["path"] = path.display().to_string().into();
            match parse_update_for(&v.to_string(), "0.3.0").unwrap() {
                UpdateInfo::Downloaded(o) => o,
                other => panic!("{other:?}"),
            }
        };
        let fresh = || {
            std::fs::create_dir_all(inst.downloads_dir()).unwrap();
            let p = inst.downloads_dir().join("Freefall-0.4.0-x64.msi");
            std::fs::write(&p, b"msi").unwrap();
            p
        };
        let calls = std::cell::RefCell::new(Vec::<String>::new());
        let mut verify_ok = |p: &Path, who: &str| {
            calls
                .borrow_mut()
                .push(format!("verify {} {who}", p.file_name().unwrap().to_string_lossy()));
            Ok(())
        };
        let mut schedule_ok = |p: &Path, e: &Expect| {
            calls.borrow_mut().push(format!(
                "schedule {} {} {}",
                p.file_name().unwrap().to_string_lossy(),
                e.publisher,
                e.sha256.as_deref().unwrap_or("-")
            ));
            Ok(())
        };

        let unsigned = RunningSigner::Unsigned;
        // Busy: nothing verified, staged or scheduled.
        let dl = fresh();
        let busy = Busy {
            task: true,
            ..Default::default()
        };
        assert_eq!(
            install_downloaded(&offer_at(&dl), busy, &inst, &unsigned, &mut verify_ok, &mut schedule_ok),
            Err(STOP_TASK_FIRST.to_string())
        );
        assert!(calls.borrow().is_empty() && dl.exists() && inst.load().is_none());

        // A refused signature: nothing staged or scheduled, the file left alone.
        let mut verify_no = |_: &Path, _: &str| Err("signed by someone else".to_string());
        let r = install_downloaded(
            &offer_at(&dl),
            Busy::default(),
            &inst,
            &unsigned,
            &mut verify_no,
            &mut schedule_ok,
        );
        assert_eq!(r, Err("signed by someone else".into()));
        assert!(calls.borrow().is_empty() && dl.exists() && inst.load().is_none());

        // A signed Freefall refuses a manifest naming another publisher,
        // before anything is verified, staged or scheduled.
        let other = RunningSigner::Signed("Someone Else".into());
        let r = install_downloaded(
            &offer_at(&dl),
            Busy::default(),
            &inst,
            &other,
            &mut verify_ok,
            &mut schedule_ok,
        );
        assert!(r.unwrap_err().contains("Someone Else"));
        assert!(calls.borrow().is_empty() && dl.exists() && inst.load().is_none());

        // All good: verify, stage, verify the kept copy, schedule it.
        let st = install_downloaded(
            &offer_at(&dl),
            Busy::default(),
            &inst,
            &unsigned,
            &mut verify_ok,
            &mut schedule_ok,
        )
        .unwrap();
        assert_eq!(
            *calls.borrow(),
            [
                "verify Freefall-0.4.0-x64.msi Freefall Labs",
                "verify 0.4.0.msi Freefall Labs",
                &format!("schedule 0.4.0.msi Freefall Labs {SHA}")
            ]
        );
        assert_eq!(st.expect.publisher, "Freefall Labs");
        assert_eq!(inst.load().unwrap().installed_sha256, SHA);
        assert!(!dl.exists());

        // No way back after a first update.
        let r = install_rollback(Busy::default(), &inst, &unsigned, &mut verify_ok, &mut schedule_ok);
        assert!(r.unwrap_err().contains("no longer"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
