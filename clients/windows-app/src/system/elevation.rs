//! Elevation (W-ELEVATION, F07): Windows keeps a normal process from
//! sending input to, hooking or reading most of an elevated ("Run as
//! administrator") window (UIPI). When the window in front is elevated and
//! Freefall is not, Drive and Background cannot act there, so the app says
//! so once per window instead of failing silently.
//!
//! Detection: the foreground window's process token (TokenElevation). A
//! normal process usually may not open an elevated process's token at all;
//! that refusal counts as elevated too.

/// What the foreground process's token said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenProbe {
    Elevated,
    NotElevated,
    /// The token could not be opened: an elevated (or protected) process.
    AccessDenied,
    /// No window in front, or the process is gone.
    Unknown,
}

/// Whether input and UI Automation from this process are blocked there.
pub fn blocked(own_elevated: bool, fg: TokenProbe) -> bool {
    !own_elevated && matches!(fg, TokenProbe::Elevated | TokenProbe::AccessDenied)
}

/// The notice for the user (F23 shows it as a toast or in the box).
pub fn notice(app: Option<&str>) -> String {
    let who = app.filter(|a| !a.trim().is_empty()).unwrap_or("The window in front");
    format!(
        "{who} runs as administrator, so Windows does not let Freefall click or type in it. Use it yourself, \
         or open it without \"Run as administrator\"."
    )
}

/// Says it once per foreground window: on the change to an elevated one,
/// not again while it stays in front.
#[derive(Debug, Default)]
pub struct ElevationWatch {
    last: Option<(isize, bool)>,
}

impl ElevationWatch {
    /// `Some(true)`: show the notice now. `Some(false)`: the elevated window
    /// left the front (clear it). None: nothing changed.
    pub fn on_foreground(&mut self, hwnd: isize, blocked: bool) -> Option<bool> {
        let was = self.last.replace((hwnd, blocked));
        match (was, blocked) {
            (Some((h, b)), now) if h == hwnd && b == now => None,
            (Some((_, true)), false) => Some(false),
            (_, true) => Some(true),
            _ => None,
        }
    }
}

/// Whether the foreground window belongs to an elevated process this one
/// cannot reach. False off Windows.
pub fn foreground_elevated() -> bool {
    #[cfg(windows)]
    {
        blocked(win::own_elevated(), win::foreground_probe())
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
pub mod win {
    use windows::Win32::Foundation::{CloseHandle, ERROR_ACCESS_DENIED, HANDLE};
    use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

    use super::TokenProbe;

    fn token_of(process: HANDLE) -> TokenProbe {
        let mut token = HANDLE::default();
        // SAFETY: out-parameters sized for their types; the token is closed.
        unsafe {
            if let Err(e) = OpenProcessToken(process, TOKEN_QUERY, &mut token) {
                return if e.code() == ERROR_ACCESS_DENIED.to_hresult() {
                    TokenProbe::AccessDenied
                } else {
                    TokenProbe::Unknown
                };
            }
            let mut el = TOKEN_ELEVATION::default();
            let mut len = 0u32;
            let r = GetTokenInformation(
                token,
                TokenElevation,
                Some(&mut el as *mut _ as *mut _),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut len,
            );
            let _ = CloseHandle(token);
            match r {
                Ok(()) if el.TokenIsElevated != 0 => TokenProbe::Elevated,
                Ok(()) => TokenProbe::NotElevated,
                Err(_) => TokenProbe::Unknown,
            }
        }
    }

    /// This process runs elevated.
    pub fn own_elevated() -> bool {
        // SAFETY: the pseudo handle needs no closing.
        token_of(unsafe { GetCurrentProcess() }) == TokenProbe::Elevated
    }

    /// The process of `pid`.
    pub fn probe_pid(pid: u32) -> TokenProbe {
        if pid == 0 {
            return TokenProbe::Unknown;
        }
        // SAFETY: the handle is closed below.
        unsafe {
            match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                Ok(h) => {
                    let t = token_of(h);
                    let _ = CloseHandle(h);
                    t
                }
                Err(e) if e.code() == ERROR_ACCESS_DENIED.to_hresult() => TokenProbe::AccessDenied,
                Err(_) => TokenProbe::Unknown,
            }
        }
    }

    /// The foreground window's process.
    pub fn foreground_probe() -> TokenProbe {
        // SAFETY: plain reads of the foreground window and its process id.
        let pid = unsafe {
            let h = GetForegroundWindow();
            if h.0.is_null() {
                return TokenProbe::Unknown;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            pid
        };
        probe_pid(pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocked_only_when_the_front_is_elevated_and_we_are_not() {
        assert!(blocked(false, TokenProbe::Elevated));
        assert!(blocked(false, TokenProbe::AccessDenied));
        assert!(!blocked(false, TokenProbe::NotElevated));
        assert!(!blocked(false, TokenProbe::Unknown));
        assert!(!blocked(true, TokenProbe::Elevated));
        assert!(!blocked(true, TokenProbe::AccessDenied));
        assert!(notice(Some("Registry Editor")).starts_with("Registry Editor runs as administrator"));
        assert!(notice(None).starts_with("The window in front"));
    }

    #[test]
    fn the_notice_is_said_once_per_window() {
        let mut w = ElevationWatch::default();
        assert_eq!(w.on_foreground(1, false), None);
        assert_eq!(w.on_foreground(2, true), Some(true));
        assert_eq!(w.on_foreground(2, true), None);
        assert_eq!(w.on_foreground(3, true), Some(true), "another elevated window");
        assert_eq!(w.on_foreground(1, false), Some(false));
        assert_eq!(w.on_foreground(4, false), None);
    }

    #[cfg(windows)]
    #[test]
    fn this_test_process_is_readable() {
        // Our own token is always readable; no window or input involved.
        let me = win::probe_pid(std::process::id());
        assert!(matches!(me, TokenProbe::Elevated | TokenProbe::NotElevated));
        assert_eq!(win::own_elevated(), me == TokenProbe::Elevated);
        assert_eq!(win::probe_pid(0), TokenProbe::Unknown);
    }
}
