//! Open at login (F21, UI-21): `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
//! value `Freefall` = `"<exe>" --background`. Task Manager's Startup apps
//! switch (`...\Explorer\StartupApproved\Run`) is respected: when the user
//! turned Freefall off there, the app says so instead of overriding it.
//!
//! The registry calls need the `Win32_System_Registry` feature of the
//! `windows` crate, which windows-app/Cargo.toml does not enable yet: they
//! are compiled out (`cfg(all(windows, any()))`) until P0 adds the feature
//! and replaces `all(windows, any())` with `windows` in this file. Until then the
//! functions answer Err([`NOT_IN_THIS_BUILD`]).

use std::path::Path;

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const APPROVED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
pub const VALUE_NAME: &str = "Freefall";
pub const NOT_IN_THIS_BUILD: &str = "Open at login is not available in this build.";

/// The Run value for `exe`: quoted, so a path with spaces starts the right
/// program, and `--background` so sign-in shows nothing but the tray icon.
pub fn run_value(exe: &Path) -> String {
    format!("\"{}\" --background", exe.display())
}

/// Whether a Run value starts `exe` (any case, quoted or not).
pub fn is_our_value(value: &str, exe: &Path) -> bool {
    let v = value.trim();
    let path = if let Some(rest) = v.strip_prefix('"') {
        rest.split('"').next().unwrap_or("")
    } else {
        v.split(" --").next().unwrap_or(v).trim()
    };
    let norm = |s: &str| s.replace('/', "\\").to_lowercase();
    norm(path) == norm(&exe.display().to_string())
}

/// The StartupApproved value: the first byte's low bit set means the user
/// turned the item off in Task Manager (02/06 on, 03/07 off, followed by
/// the FILETIME of the change). Missing or empty: on.
pub fn startup_approved_disabled(bytes: &[u8]) -> bool {
    bytes.first().is_some_and(|b| b & 1 == 1)
}

/// What Settings shows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LoginItem {
    Off,
    On,
    /// Our Run value is there, but Task Manager's Startup apps turned it off.
    DisabledInTaskManager,
    /// A Run value named Freefall starts another copy of the app.
    OtherCopy,
}

impl LoginItem {
    pub fn enabled(self) -> bool {
        self == LoginItem::On
    }

    /// The note under the switch, if any.
    pub fn note(self) -> Option<&'static str> {
        match self {
            LoginItem::DisabledInTaskManager => Some(
                "Freefall is turned off in Task Manager > Startup apps. Turn it on there to open Freefall at sign-in.",
            ),
            LoginItem::OtherCopy => Some("Another copy of Freefall opens at sign-in. Turn this on to use this one."),
            _ => None,
        }
    }
}

/// The state from the two registry values.
pub fn state(run: Option<&str>, approved: Option<&[u8]>, exe: &Path) -> LoginItem {
    match run {
        None => LoginItem::Off,
        Some(v) if !is_our_value(v, exe) => LoginItem::OtherCopy,
        Some(_) if approved.is_some_and(startup_approved_disabled) => LoginItem::DisabledInTaskManager,
        Some(_) => LoginItem::On,
    }
}

/// The state for this executable.
pub fn login_item_state(exe: &Path) -> Result<LoginItem, String> {
    let run = imp::read_string(RUN_KEY, VALUE_NAME)?;
    let approved = imp::read_bytes(APPROVED_KEY, VALUE_NAME)?;
    Ok(state(run.as_deref(), approved.as_deref(), exe))
}

/// Whether Freefall opens at sign-in (this executable, not disabled).
pub fn login_item_enabled() -> Result<bool, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Ok(login_item_state(&exe)?.enabled())
}

/// Turn opening at sign-in on (for `exe`) or off. Task Manager's switch is
/// left as the user set it; [`login_item_state`] reports it.
pub fn set_login_item(on: bool, exe: &Path) -> Result<(), String> {
    if on {
        imp::write_string(RUN_KEY, VALUE_NAME, &run_value(exe))
    } else {
        // Only our own value goes; another copy's stays.
        match imp::read_string(RUN_KEY, VALUE_NAME)? {
            Some(v) if is_our_value(&v, exe) => imp::delete_value(RUN_KEY, VALUE_NAME),
            _ => Ok(()),
        }
    }
}

/// "10.0.26100.2605 (24H2)" from HKLM CurrentVersion; None when unknown.
pub fn os_version() -> Option<String> {
    imp::os_version()
}

/// The version text from the CurrentVersion values.
pub fn format_os_version(
    major: Option<u32>,
    minor: Option<u32>,
    build: Option<&str>,
    ubr: Option<u32>,
    display: Option<&str>,
) -> Option<String> {
    let build = build?.trim();
    if build.is_empty() {
        return None;
    }
    let mut s = format!("{}.{}.{build}", major.unwrap_or(10), minor.unwrap_or(0));
    if let Some(u) = ubr {
        s.push_str(&format!(".{u}"));
    }
    if let Some(d) = display.map(str::trim).filter(|d| !d.is_empty()) {
        s.push_str(&format!(" ({d})"));
    }
    Some(s)
}

// TODO(P0): enable `Win32_System_Registry` in windows-app/Cargo.toml, then
// replace `all(windows, any())` with `windows` in this file.
#[cfg(all(windows, any()))]
mod imp {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, WIN32_ERROR};
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_QUERY_VALUE, KEY_SET_VALUE, KEY_WOW64_64KEY,
        REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };
    use windows::core::{HSTRING, PCWSTR};

    fn err(what: &str, e: WIN32_ERROR) -> String {
        format!("{what} failed: error {}", e.0)
    }

    /// Open `sub` under `root` for reading; None when it does not exist.
    fn open(
        root: HKEY,
        sub: &str,
        sam: windows::Win32::System::Registry::REG_SAM_FLAGS,
    ) -> Result<Option<HKEY>, String> {
        let mut k = HKEY::default();
        // SAFETY: `k` receives an open key closed by the caller.
        let r = unsafe { RegOpenKeyExW(root, &HSTRING::from(sub), None, sam, &mut k) };
        match r {
            ERROR_SUCCESS => Ok(Some(k)),
            ERROR_FILE_NOT_FOUND => Ok(None),
            e => Err(err("RegOpenKeyExW", e)),
        }
    }

    /// The raw value and its type; None when missing.
    fn query(root: HKEY, sub: &str, name: &str) -> Result<Option<(REG_VALUE_TYPE, Vec<u8>)>, String> {
        let Some(k) = open(root, sub, KEY_QUERY_VALUE | KEY_WOW64_64KEY)? else {
            return Ok(None);
        };
        let name = HSTRING::from(name);
        let mut ty = REG_VALUE_TYPE::default();
        let mut len = 0u32;
        // SAFETY: sizes come from the first call; the key is closed once.
        let out = unsafe {
            let r = RegQueryValueExW(k, &name, None, Some(&mut ty), None, Some(&mut len));
            if r == ERROR_FILE_NOT_FOUND {
                Ok(None)
            } else if r != ERROR_SUCCESS {
                Err(err("RegQueryValueExW", r))
            } else {
                let mut buf = vec![0u8; len as usize];
                let r = RegQueryValueExW(k, &name, None, Some(&mut ty), Some(buf.as_mut_ptr()), Some(&mut len));
                if r == ERROR_SUCCESS {
                    buf.truncate(len as usize);
                    Ok(Some((ty, buf)))
                } else {
                    Err(err("RegQueryValueExW", r))
                }
            }
        };
        unsafe {
            let _ = RegCloseKey(k);
        }
        out
    }

    fn utf16_string(b: &[u8]) -> String {
        let w: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
        String::from_utf16_lossy(&w[..end])
    }

    pub fn read_string(sub: &str, name: &str) -> Result<Option<String>, String> {
        Ok(query(HKEY_CURRENT_USER, sub, name)?.map(|(_, b)| utf16_string(&b)))
    }

    pub fn read_bytes(sub: &str, name: &str) -> Result<Option<Vec<u8>>, String> {
        Ok(query(HKEY_CURRENT_USER, sub, name)?.map(|(_, b)| b))
    }

    pub fn write_string(sub: &str, name: &str, value: &str) -> Result<(), String> {
        let mut k = HKEY::default();
        // SAFETY: the key is created or opened, written, then closed once.
        unsafe {
            let r = RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &HSTRING::from(sub),
                None,
                PCWSTR::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut k,
                None,
            );
            if r != ERROR_SUCCESS {
                return Err(err("RegCreateKeyExW", r));
            }
            let data: Vec<u8> = value.encode_utf16().chain(Some(0)).flat_map(u16::to_le_bytes).collect();
            let r = RegSetValueExW(k, &HSTRING::from(name), None, REG_SZ, Some(&data));
            let _ = RegCloseKey(k);
            if r != ERROR_SUCCESS {
                return Err(err("RegSetValueExW", r));
            }
        }
        Ok(())
    }

    pub fn delete_value(sub: &str, name: &str) -> Result<(), String> {
        let Some(k) = open(HKEY_CURRENT_USER, sub, KEY_SET_VALUE)? else {
            return Ok(());
        };
        // SAFETY: the key is closed once.
        let r = unsafe {
            let r = RegDeleteValueW(k, &HSTRING::from(name));
            let _ = RegCloseKey(k);
            r
        };
        match r {
            ERROR_SUCCESS | ERROR_FILE_NOT_FOUND => Ok(()),
            e => Err(err("RegDeleteValueW", e)),
        }
    }

    pub fn os_version() -> Option<String> {
        const CV: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        let q = |n: &str| query(HKEY_LOCAL_MACHINE, CV, n).ok().flatten();
        let dword = |n: &str| q(n).and_then(|(_, b)| b.get(..4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])));
        let text = |n: &str| q(n).map(|(_, b)| utf16_string(&b));
        super::format_os_version(
            dword("CurrentMajorVersionNumber"),
            dword("CurrentMinorVersionNumber"),
            text("CurrentBuildNumber").as_deref(),
            dword("UBR"),
            text("DisplayVersion").as_deref(),
        )
    }
}

#[cfg(not(all(windows, any())))]
mod imp {
    pub fn read_string(_sub: &str, _name: &str) -> Result<Option<String>, String> {
        Err(super::NOT_IN_THIS_BUILD.into())
    }

    pub fn read_bytes(_sub: &str, _name: &str) -> Result<Option<Vec<u8>>, String> {
        Err(super::NOT_IN_THIS_BUILD.into())
    }

    pub fn write_string(_sub: &str, _name: &str, _value: &str) -> Result<(), String> {
        Err(super::NOT_IN_THIS_BUILD.into())
    }

    pub fn delete_value(_sub: &str, _name: &str) -> Result<(), String> {
        Err(super::NOT_IN_THIS_BUILD.into())
    }

    pub fn os_version() -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_run_value() {
        let exe = Path::new(r"C:\Program Files\Freefall\bin\freefall-app.exe");
        assert_eq!(
            run_value(exe),
            r#""C:\Program Files\Freefall\bin\freefall-app.exe" --background"#
        );
        assert!(is_our_value(&run_value(exe), exe));
        assert!(is_our_value(r#""c:/program files/freefall/BIN/freefall-app.exe""#, exe));
        assert!(is_our_value(
            r"C:\Program Files\Freefall\bin\freefall-app.exe --background",
            exe
        ));
        assert!(!is_our_value(r#""D:\old\freefall-app.exe" --background"#, exe));
    }

    #[test]
    fn the_startup_approved_bytes() {
        assert!(!startup_approved_disabled(&[]));
        assert!(!startup_approved_disabled(&[0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]));
        assert!(!startup_approved_disabled(&[0x06, 0, 0, 0]));
        assert!(startup_approved_disabled(&[
            0x03, 0, 0, 0, 0x9a, 0x1b, 0x2c, 0x3d, 0x4e, 0x5f, 0xd9, 0x01
        ]));
        assert!(startup_approved_disabled(&[0x07]));
    }

    #[test]
    fn the_state() {
        let exe = Path::new(r"C:\F\freefall-app.exe");
        let ours = run_value(exe);
        assert_eq!(state(None, None, exe), LoginItem::Off);
        assert_eq!(state(Some(&ours), None, exe), LoginItem::On);
        assert_eq!(state(Some(&ours), Some(&[2, 0]), exe), LoginItem::On);
        assert_eq!(state(Some(&ours), Some(&[3, 0]), exe), LoginItem::DisabledInTaskManager);
        assert_eq!(state(Some(r#""D:\x.exe""#), None, exe), LoginItem::OtherCopy);
        assert!(LoginItem::On.enabled() && !LoginItem::DisabledInTaskManager.enabled());
        assert!(
            LoginItem::DisabledInTaskManager
                .note()
                .unwrap()
                .contains("Task Manager")
        );
        assert!(LoginItem::On.note().is_none());
    }

    #[test]
    fn the_os_version_text() {
        assert_eq!(
            format_os_version(Some(10), Some(0), Some("26100"), Some(2605), Some("24H2")).as_deref(),
            Some("10.0.26100.2605 (24H2)")
        );
        assert_eq!(
            format_os_version(None, None, Some("19045"), None, None).as_deref(),
            Some("10.0.19045")
        );
        assert_eq!(format_os_version(None, None, None, None, None), None);
    }

    #[cfg(not(all(windows, any())))]
    #[test]
    fn without_registry_access_it_says_so() {
        assert_eq!(login_item_enabled(), Err(NOT_IN_THIS_BUILD.into()));
        assert!(set_login_item(true, Path::new("x")).is_err());
    }
}
