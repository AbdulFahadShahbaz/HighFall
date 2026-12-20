//! Where the app keeps its files (UI-04).
//!
//! - settings.json, history.json and status.json: `%APPDATA%\Freefall`
//!   (roams with the user, like the Mac's Application Support).
//! - Logs and downloaded updates: `%LOCALAPPDATA%\Freefall\{Logs,Updates}`.
//! - Task memory: `%USERPROFILE%\.freefall\memory.json`, beside the CLI's
//!   client-consent.json, as on the Mac.
//!
//! `FREEFALL_PROFILE=DIR` puts every one of them under DIR (self-test and
//! side-by-side profiles), so a test never reads or writes the user's files.

use std::path::{Path, PathBuf};

/// The environment variable that isolates every path under one folder.
pub const PROFILE_ENV: &str = "FREEFALL_PROFILE";

#[derive(Clone, Debug, PartialEq)]
pub struct Paths {
    /// The folder settings and history live in.
    pub root: PathBuf,
    pub settings: PathBuf,
    pub history: PathBuf,
    /// The brain's logs (brain.log, brain.1.log ... brain.3.log).
    pub logs: PathBuf,
    pub updates: PathBuf,
    /// What `doctor` reads (the Mac's readiness.json).
    pub status: PathBuf,
    pub memory: PathBuf,
    /// The disclosure consent shared with the CLI (core::consent).
    pub consent: PathBuf,
}

/// The base folders the paths are built from.
#[derive(Clone, Debug, PartialEq)]
pub struct Bases {
    /// `%APPDATA%` (FOLDERID_RoamingAppData).
    pub roaming: PathBuf,
    /// `%LOCALAPPDATA%` (FOLDERID_LocalAppData).
    pub local: PathBuf,
    /// `%USERPROFILE%` (FOLDERID_Profile).
    pub home: PathBuf,
}

impl Paths {
    /// The app's layout under the user's folders.
    pub fn from_bases(b: &Bases) -> Paths {
        let root = b.roaming.join("Freefall");
        let local = b.local.join("Freefall");
        let dot = b.home.join(".freefall");
        Paths {
            settings: root.join("settings.json"),
            history: root.join("history.json"),
            status: root.join("status.json"),
            logs: local.join("Logs"),
            updates: local.join("Updates"),
            memory: dot.join("memory.json"),
            consent: dot.join("client-consent.json"),
            root,
        }
    }

    /// Everything under one folder (FREEFALL_PROFILE, self-test).
    pub fn under(dir: &Path) -> Paths {
        Paths::from_bases(&Bases {
            roaming: dir.to_path_buf(),
            local: dir.to_path_buf(),
            home: dir.to_path_buf(),
        })
    }

    /// The brain log the app writes, then its rotated copies, newest first.
    pub fn brain_logs(&self) -> Vec<PathBuf> {
        let mut out = vec![self.logs.join("brain.log")];
        out.extend((1..=3).map(|i| self.logs.join(format!("brain.{i}.log"))));
        out
    }
}

/// The paths for this process: FREEFALL_PROFILE, else the user's known
/// folders.
pub fn paths() -> Paths {
    paths_with(&|name| std::env::var_os(name).map(PathBuf::from), &known_folders)
}

/// [`paths`] with the environment and the known-folder lookup injected.
pub fn paths_with(env: &dyn Fn(&str) -> Option<PathBuf>, known: &dyn Fn() -> Option<Bases>) -> Paths {
    if let Some(dir) = env(PROFILE_ENV).filter(|d| !d.as_os_str().is_empty()) {
        return Paths::under(&dir);
    }
    if let Some(b) = known() {
        return Paths::from_bases(&b);
    }
    Paths::from_bases(&bases_from_env(env))
}

/// The base folders from environment variables: what Windows sets for every
/// sign-in, or the XDG folders elsewhere (the crate builds and tests on Linux).
pub fn bases_from_env(env: &dyn Fn(&str) -> Option<PathBuf>) -> Bases {
    let get = |n: &str| env(n).filter(|p| !p.as_os_str().is_empty());
    let home = get("USERPROFILE")
        .or_else(|| get("HOME"))
        .unwrap_or_else(|| PathBuf::from("."));
    let roaming = get("APPDATA").or_else(|| get("XDG_CONFIG_HOME")).unwrap_or_else(|| {
        if cfg!(windows) {
            home.join("AppData").join("Roaming")
        } else {
            home.join(".config")
        }
    });
    let local = get("LOCALAPPDATA")
        .or_else(|| get("XDG_STATE_HOME"))
        .unwrap_or_else(|| {
            if cfg!(windows) {
                home.join("AppData").join("Local")
            } else {
                home.join(".local").join("state")
            }
        });
    Bases { roaming, local, home }
}

/// SHGetKnownFolderPath for RoamingAppData, LocalAppData and Profile.
#[cfg(windows)]
pub fn known_folders() -> Option<Bases> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{
        FOLDERID_LocalAppData, FOLDERID_Profile, FOLDERID_RoamingAppData, KF_FLAG_DEFAULT, SHGetKnownFolderPath,
    };
    fn one(id: &windows::core::GUID) -> Option<PathBuf> {
        // SAFETY: the returned buffer is a NUL-terminated string the shell
        // allocated; it is copied, then freed with CoTaskMemFree exactly once.
        unsafe {
            let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
            let s = p.to_string().ok();
            CoTaskMemFree(Some(p.0 as *const core::ffi::c_void));
            s.filter(|s| !s.is_empty()).map(PathBuf::from)
        }
    }
    Some(Bases {
        roaming: one(&FOLDERID_RoamingAppData)?,
        local: one(&FOLDERID_LocalAppData)?,
        home: one(&FOLDERID_Profile)?,
    })
}

#[cfg(not(windows))]
pub fn known_folders() -> Option<Bases> {
    None
}

/// Create `p`'s parent folder.
pub fn ensure_parent(p: &Path) -> Result<(), String> {
    match p.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => {
            std::fs::create_dir_all(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))
        }
        _ => Ok(()),
    }
}

/// Write `bytes` to `p` atomically: a temp file next to it, then a rename
/// over the old one (std's rename is MoveFileExW with
/// MOVEFILE_REPLACE_EXISTING on Windows), so a crash never leaves half a file.
pub fn write_atomic(p: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    ensure_parent(p)?;
    let name = p
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = p.with_file_name(format!(".{name}.tmp"));
    let res = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, p)
    })();
    if let Err(e) = res {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("could not save {}: {e}", p.display()));
    }
    Ok(())
}

#[cfg(test)]
pub(crate) mod test_dir {
    //! Unique scratch folders for tests, under the target's temp dir (the
    //! build sets TMP; nothing is written outside it).
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    static N: AtomicU32 = AtomicU32::new(0);

    pub struct TestDir(pub PathBuf);

    impl TestDir {
        pub fn new(tag: &str) -> TestDir {
            let n = N.fetch_add(1, Ordering::SeqCst);
            let dir = std::env::temp_dir().join(format!("freefall-store-{}-{tag}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TestDir(dir)
        }
        pub fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_dir::TestDir;
    use super::*;
    use std::collections::HashMap;

    fn env(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<PathBuf> {
        let m: HashMap<String, PathBuf> = vars.iter().map(|(k, v)| (k.to_string(), PathBuf::from(v))).collect();
        move |n| m.get(n).cloned()
    }

    #[test]
    fn the_profile_variable_isolates_every_path() {
        let e = env(&[("FREEFALL_PROFILE", "D:/p"), ("APPDATA", "C:/a")]);
        let p = paths_with(&e, &|| None);
        for f in [
            &p.settings,
            &p.history,
            &p.logs,
            &p.updates,
            &p.status,
            &p.memory,
            &p.consent,
        ] {
            assert!(f.starts_with("D:/p"), "{}", f.display());
        }
        assert_eq!(p.settings, Path::new("D:/p").join("Freefall").join("settings.json"));
        assert_eq!(p.memory, Path::new("D:/p").join(".freefall").join("memory.json"));
    }

    #[test]
    fn the_windows_layout() {
        let e = env(&[("APPDATA", "R"), ("LOCALAPPDATA", "L"), ("USERPROFILE", "H")]);
        let p = paths_with(&e, &|| None);
        assert_eq!(p.settings, Path::new("R").join("Freefall").join("settings.json"));
        assert_eq!(p.history, Path::new("R").join("Freefall").join("history.json"));
        assert_eq!(p.status, Path::new("R").join("Freefall").join("status.json"));
        assert_eq!(p.logs, Path::new("L").join("Freefall").join("Logs"));
        assert_eq!(p.updates, Path::new("L").join("Freefall").join("Updates"));
        assert_eq!(p.memory, Path::new("H").join(".freefall").join("memory.json"));
        assert_eq!(p.brain_logs().len(), 4);
        assert!(p.brain_logs()[3].ends_with("brain.3.log"));
        // Known folders win over the environment.
        let k = Bases {
            roaming: "KR".into(),
            local: "KL".into(),
            home: "KH".into(),
        };
        let p = paths_with(&e, &|| Some(k.clone()));
        assert!(p.settings.starts_with("KR"));
    }

    #[test]
    fn atomic_write_replaces_the_file() {
        let d = TestDir::new("atomic");
        let f = d.path().join("sub").join("x.json");
        write_atomic(&f, b"one").unwrap();
        write_atomic(&f, b"two").unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"two");
        let names: Vec<_> = std::fs::read_dir(f.parent().unwrap()).unwrap().collect();
        assert_eq!(names.len(), 1, "no temp file left behind");
    }

    #[cfg(windows)]
    #[test]
    fn known_folders_resolve() {
        // Read-only shell query; nothing is written.
        let b = known_folders().expect("known folders");
        assert!(b.roaming.is_absolute() && b.local.is_absolute() && b.home.is_absolute());
    }
}
