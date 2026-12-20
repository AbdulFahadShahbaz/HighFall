//! One Freefall per user session (F01). The first launch holds a named
//! mutex; a second launch finds the first one's tray window and sends its
//! arguments in a WM_COPYDATA message, then exits. The first opens the
//! command box (the Mac's `applicationShouldHandleReopen`), unless the
//! second was a `--background` sign-in launch.
//!
//! The message codec and the names are pure; the mutex and the message are
//! `#[cfg(windows)]`.

/// COPYDATASTRUCT.dwData of our message: "FFAP".
pub const COPYDATA_TAG: usize = 0x4646_4150;
/// The payload starts with this line.
const HEADER: &[u8] = b"freefall-app/1\n";

/// The tray window's class: [`acquire_single_instance`] of a second launch
/// finds the first one's window by it (top-level or message-only).
pub fn window_class(profile: Option<&str>) -> String {
    match profile_tag(profile) {
        Some(t) => format!("Freefall.App.Tray.{t}"),
        None => "Freefall.App.Tray".into(),
    }
}

/// The mutex: per user session (`Local\`), and per FREEFALL_PROFILE, so a
/// self-test with its own profile runs beside the user's app.
pub fn mutex_name(profile: Option<&str>) -> String {
    match profile_tag(profile) {
        Some(t) => format!("Local\\Freefall.App.{t}"),
        None => "Local\\Freefall.App".into(),
    }
}

/// A short stable tag for a profile path (FNV-1a, case-insensitive as
/// Windows paths are).
fn profile_tag(profile: Option<&str>) -> Option<String> {
    let p = profile?.trim();
    if p.is_empty() {
        return None;
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in p.to_lowercase().replace('/', "\\").trim_end_matches('\\').bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    Some(format!("{h:016x}"))
}

/// The WM_COPYDATA payload for a second launch's arguments.
pub fn encode_args(args: &[String]) -> Vec<u8> {
    let mut out = HEADER.to_vec();
    for (i, a) in args.iter().enumerate() {
        if i > 0 {
            out.push(0);
        }
        // An argument with a NUL cannot come from a command line; drop it.
        out.extend(a.bytes().filter(|b| *b != 0));
    }
    out
}

/// The arguments in a WM_COPYDATA payload; None when it is not ours.
pub fn decode_args(tag: usize, bytes: &[u8]) -> Option<Vec<String>> {
    if tag != COPYDATA_TAG {
        return None;
    }
    let body = bytes.strip_prefix(HEADER)?;
    if body.is_empty() {
        return Some(Vec::new());
    }
    let text = std::str::from_utf8(body).ok()?;
    Some(text.split('\0').map(str::to_string).collect())
}

/// What the running app does when another launch forwards to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reopen {
    /// Open the command box (a launch from Start or the shortcut).
    OpenCommandBox,
    /// Nothing: the sign-in launch while the app already runs.
    Nothing,
}

pub fn reopen_action(args: &[String]) -> Reopen {
    if args.iter().any(|a| a == "--background") {
        Reopen::Nothing
    } else {
        Reopen::OpenCommandBox
    }
}

#[cfg(windows)]
pub use win::{InstanceGuard, acquire_single_instance, read_copydata};

#[cfg(windows)]
mod win {
    use super::*;
    use crate::shell::ui_kit::wide;
    use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HWND, LPARAM, WPARAM};
    use windows::Win32::System::DataExchange::COPYDATASTRUCT;
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{
        AllowSetForegroundWindow, FindWindowExW, FindWindowW, GetWindowThreadProcessId, HWND_MESSAGE, SMTO_ABORTIFHUNG,
        SendMessageTimeoutW, WM_COPYDATA,
    };
    use windows::core::PCWSTR;

    /// Held for the app's life: the mutex is released when it drops.
    pub struct InstanceGuard(HANDLE);

    // SAFETY: a mutex handle is a process-wide kernel handle; closing it
    // from another thread is fine.
    unsafe impl Send for InstanceGuard {}

    impl Drop for InstanceGuard {
        fn drop(&mut self) {
            // SAFETY: we own the handle, closed once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }

    fn profile() -> Option<String> {
        std::env::var("FREEFALL_PROFILE").ok().filter(|p| !p.trim().is_empty())
    }

    fn find_running(class: &str) -> Option<HWND> {
        let c = wide(class);
        // SAFETY: plain lookups with NUL-terminated strings that outlive the calls.
        unsafe {
            FindWindowExW(Some(HWND_MESSAGE), None, PCWSTR(c.as_ptr()), PCWSTR::null())
                .ok()
                .or_else(|| FindWindowW(PCWSTR(c.as_ptr()), PCWSTR::null()).ok())
                .filter(|h| !h.is_invalid())
        }
    }

    /// Some(guard) when this is the first instance. None when another runs:
    /// the arguments were forwarded to it (WM_COPYDATA), and this process
    /// should exit.
    pub fn acquire_single_instance(forward_args: &[String]) -> Option<InstanceGuard> {
        let p = profile();
        let name = wide(&mutex_name(p.as_deref()));
        // SAFETY: a named mutex with default security; the name outlives the call.
        let handle = unsafe { CreateMutexW(None, false, PCWSTR(name.as_ptr())) };
        let handle = match handle {
            // Without a mutex there is no way to tell; run.
            Err(_) => return Some(InstanceGuard(HANDLE::default())),
            Ok(h) => h,
        };
        // SAFETY: read right after CreateMutexW on this thread.
        let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        if !existed {
            return Some(InstanceGuard(handle));
        }
        // SAFETY: we own the handle.
        unsafe {
            let _ = CloseHandle(handle);
        }
        let Some(hwnd) = find_running(&window_class(p.as_deref())) else {
            // The first instance is still starting (no window yet): it shows
            // itself, so this launch has nothing to add.
            return None;
        };
        let payload = encode_args(forward_args);
        let cds = COPYDATASTRUCT {
            dwData: COPYDATA_TAG,
            cbData: payload.len() as u32,
            lpData: payload.as_ptr() as *mut _,
        };
        // SAFETY: the target may bring itself to the front (it is the
        // user's own app being reopened); the payload and the struct live
        // until SendMessageTimeoutW returns, as WM_COPYDATA requires.
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid != 0 {
                let _ = AllowSetForegroundWindow(pid);
            }
            SendMessageTimeoutW(
                hwnd,
                WM_COPYDATA,
                WPARAM(0),
                LPARAM(&cds as *const _ as isize),
                SMTO_ABORTIFHUNG,
                3000,
                None,
            );
        }
        None
    }

    /// The forwarded arguments in a WM_COPYDATA `lparam`; None when the
    /// message is not ours.
    ///
    /// # Safety
    /// `lparam` must be the LPARAM of a WM_COPYDATA message being handled.
    pub unsafe fn read_copydata(lparam: LPARAM) -> Option<Vec<String>> {
        let cds = lparam.0 as *const COPYDATASTRUCT;
        if cds.is_null() {
            return None;
        }
        // SAFETY: the caller passes a live WM_COPYDATA lparam; the system
        // keeps the data mapped while the message is handled.
        unsafe {
            let c = &*cds;
            if c.lpData.is_null() || c.cbData > 64 * 1024 {
                return decode_args(c.dwData, &[]);
            }
            let bytes = std::slice::from_raw_parts(c.lpData as *const u8, c.cbData as usize);
            decode_args(c.dwData, bytes)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_codec_round_trips() {
        let args = vec![
            "--background".to_string(),
            "C:\\Users\\a b\\x".to_string(),
            "é".to_string(),
        ];
        let bytes = encode_args(&args);
        assert!(bytes.starts_with(HEADER));
        assert_eq!(decode_args(COPYDATA_TAG, &bytes), Some(args));
        assert_eq!(decode_args(COPYDATA_TAG, &encode_args(&[])), Some(vec![]));
        assert_eq!(
            decode_args(COPYDATA_TAG, &encode_args(&["".into(), "x".into()])),
            Some(vec!["".to_string(), "x".to_string()])
        );
        // Not ours: another tag, another header, broken UTF-8.
        assert_eq!(decode_args(1, &bytes), None);
        assert_eq!(decode_args(COPYDATA_TAG, b"hello"), None);
        let mut bad = HEADER.to_vec();
        bad.extend([0xFF, 0xFE]);
        assert_eq!(decode_args(COPYDATA_TAG, &bad), None);
        // A NUL inside an argument cannot split it.
        assert_eq!(
            decode_args(COPYDATA_TAG, &encode_args(&["a\0b".into()])),
            Some(vec!["ab".to_string()])
        );
    }

    #[test]
    fn a_second_launch_reopens_unless_it_is_the_sign_in_one() {
        assert_eq!(reopen_action(&[]), Reopen::OpenCommandBox);
        assert_eq!(reopen_action(&["--background".into()]), Reopen::Nothing);
    }

    #[test]
    fn names_follow_the_profile() {
        assert_eq!(mutex_name(None), "Local\\Freefall.App");
        assert_eq!(mutex_name(Some("  ")), "Local\\Freefall.App");
        assert_eq!(window_class(None), "Freefall.App.Tray");
        let a = mutex_name(Some("D:\\ffw\\profile"));
        assert_ne!(a, mutex_name(None));
        assert_eq!(a, mutex_name(Some("d:/FFW/profile/")));
        assert_ne!(a, mutex_name(Some("D:\\ffw\\other")));
        assert!(window_class(Some("D:\\ffw\\profile")).starts_with("Freefall.App.Tray."));
        assert!(!a.contains('/') && a.len() < 64);
    }
}
