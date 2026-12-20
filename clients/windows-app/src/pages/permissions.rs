//! The Windows permissions page (onboarding, Settings > Privacy).
//!
//! Windows asks for no grant to read the screen or the UI tree, so the
//! page covers what can still get in the way:
//! - the microphone privacy switch (Settings > Privacy > Microphone);
//! - the yellow border Windows draws around a captured screen, which
//!   Windows 11 lets an app drop once the user allows it;
//! - an app running as administrator in front: Windows keeps Freefall's
//!   keys and clicks (and Esc twice) away from it (UIPI).
//!
//! The rows fold like the Mac's (`PermissionFocus`): done ones collapse,
//! the first open one shows its button.

use super::onboarding::PermissionFocus;

/// Whether apps may use the microphone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MicAccess {
    Allowed,
    /// Off for desktop apps, or for this user.
    Denied,
    /// Off for the whole device (an administrator's switch).
    DeniedBySystem,
    /// Not read (the check is not available).
    Unknown,
}

/// What the permissions page shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PermissionStatus {
    pub mic: MicAccess,
    /// Windows 11 lets the capture border go: Some(true) allowed,
    /// Some(false) not yet; None where it cannot be changed (Windows 10).
    pub borderless_capture: Option<bool>,
    /// The window in front runs as administrator.
    pub elevated_foreground: bool,
}

/// One row of the page.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Row {
    Microphone,
    CaptureBorder,
    AdminWindows,
}

pub const ROWS: [Row; 3] = [Row::Microphone, Row::CaptureBorder, Row::AdminWindows];

/// Windows' own page for the microphone switch.
pub const MIC_SETTINGS_URI: &str = "ms-settings:privacy-microphone";

/// What a row's button does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowAction {
    OpenMicSettings,
    AllowBorderless,
    /// Nothing to press: the row explains.
    None,
}

/// A row as the page draws it.
#[derive(Clone, Debug, PartialEq)]
pub struct RowView {
    pub row: Row,
    pub focus: PermissionFocus,
    pub title: &'static str,
    pub text: String,
    pub button: Option<(&'static str, RowAction)>,
}

impl PermissionStatus {
    /// Each row is settled (nothing for the user to do), in page order.
    pub fn granted(&self) -> [bool; 3] {
        [
            self.mic == MicAccess::Allowed,
            self.borderless_capture != Some(false),
            !self.elevated_foreground,
        ]
    }

    /// Nothing left to do: onboarding passes the page over (`Gates`).
    pub fn all_set(&self) -> bool {
        self.granted().iter().all(|g| *g)
    }

    /// The rows with their focus, text and button.
    pub fn rows(&self) -> Vec<RowView> {
        let focus = PermissionFocus::rows(&self.granted());
        ROWS.iter()
            .zip(focus)
            .map(|(row, focus)| self.row_view(*row, focus))
            .collect()
    }

    fn row_view(&self, row: Row, focus: PermissionFocus) -> RowView {
        match row {
            Row::Microphone => {
                let (text, button) = match self.mic {
                    MicAccess::Allowed => ("Allowed. The microphone opens only while you hold the talk keys or Live is on.".to_string(), None),
                    MicAccess::Denied => (
                        "Off. Turn on \"Let desktop apps access your microphone\" in Windows Settings to talk to Freefall. Typing works without it.".to_string(),
                        Some(("Open microphone settings", RowAction::OpenMicSettings)),
                    ),
                    MicAccess::DeniedBySystem => (
                        "Off for this device. An administrator turned microphone access off; typing still works.".to_string(),
                        Some(("Open microphone settings", RowAction::OpenMicSettings)),
                    ),
                    MicAccess::Unknown => (
                        "Freefall could not read the microphone switch. If talking does not work, check it in Windows Settings.".to_string(),
                        Some(("Open microphone settings", RowAction::OpenMicSettings)),
                    ),
                };
                RowView {
                    row,
                    focus,
                    title: "Microphone",
                    text,
                    button,
                }
            }
            Row::CaptureBorder => {
                let (text, button) = match self.borderless_capture {
                    Some(true) => ("Allowed. Windows draws no yellow border while Freefall shares the screen.".to_string(), None),
                    Some(false) => (
                        "Windows draws a yellow border around what Freefall shares. You can let Freefall share without it; the tray icon still shows when it is sharing.".to_string(),
                        Some(("Share without the border", RowAction::AllowBorderless)),
                    ),
                    None => ("Windows draws a yellow border around what Freefall shares, so you always see when it does. This version of Windows cannot turn it off.".to_string(), None),
                };
                RowView {
                    row,
                    focus,
                    title: "Capture border",
                    text,
                    button,
                }
            }
            Row::AdminWindows => RowView {
                row,
                focus,
                title: "Apps run as administrator",
                text: if self.elevated_foreground {
                    "The app in front runs as administrator. Windows keeps Freefall's clicks and keys away from it, and Esc twice may not reach Freefall while it has focus. Close it or use it without administrator rights."
                        .to_string()
                } else {
                    "Freefall cannot click or type in apps that run as administrator, and Esc twice may not reach Freefall while one is in front.".to_string()
                },
                button: None,
            },
        }
    }
}

/// The status right now. Windows reads the switches; elsewhere nothing is
/// known (and nothing is asked).
pub fn permission_status() -> PermissionStatus {
    #[cfg(windows)]
    {
        win::status()
    }
    #[cfg(not(windows))]
    {
        PermissionStatus {
            mic: MicAccess::Unknown,
            borderless_capture: None,
            elevated_foreground: false,
        }
    }
}

/// Opens an https link in the default browser (the Codex sign-in page).
/// Only on a click, and only https.
pub fn open_link(url: &str) -> Result<(), String> {
    if !url.starts_with("https://") {
        return Err("Only https links are opened.".into());
    }
    #[cfg(windows)]
    {
        win::open_uri(url)
    }
    #[cfg(not(windows))]
    {
        Err("links open on Windows".into())
    }
}

/// Opens Windows Settings at the microphone page. Only on a click.
pub fn open_mic_settings() -> Result<(), String> {
    #[cfg(windows)]
    {
        win::open_uri(MIC_SETTINGS_URI)
    }
    #[cfg(not(windows))]
    {
        Err("microphone settings are a Windows page".into())
    }
}

/// The microphone switch from the ConsentStore values ("Allow"/"Deny"):
/// the device-wide one (HKLM) wins over the user's (HKCU); the desktop-app
/// switch (NonPackaged under HKCU) applies to Freefall.
pub fn mic_from_consent(machine: Option<&str>, user: Option<&str>, desktop_apps: Option<&str>) -> MicAccess {
    let deny = |v: Option<&str>| v.is_some_and(|v| v.eq_ignore_ascii_case("Deny"));
    let allow = |v: Option<&str>| v.is_some_and(|v| v.eq_ignore_ascii_case("Allow"));
    if deny(machine) {
        return MicAccess::DeniedBySystem;
    }
    if deny(user) || deny(desktop_apps) {
        return MicAccess::Denied;
    }
    if allow(user) || allow(desktop_apps) {
        return MicAccess::Allowed;
    }
    MicAccess::Unknown
}

/// The permissions page as a modal window (Settings > Privacy): each row
/// with its state and button, read again after a button.
#[cfg(windows)]
pub fn show_permissions(
    parent: Option<windows::Win32::Foundation::HWND>,
    host: &dyn super::PagesHost,
    see_freefall: bool,
) {
    win::show(parent, host.permission_status(), see_freefall)
}

#[cfg(windows)]
mod win {
    use super::*;

    pub fn status() -> PermissionStatus {
        PermissionStatus {
            mic: mic_access(),
            borderless_capture: borderless_capture(),
            elevated_foreground: elevated_foreground(),
        }
    }

    /// Opens a URI (ms-settings:) through Explorer, as a Start-menu click would.
    pub fn open_uri(uri: &str) -> Result<(), String> {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let windir = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
        std::process::Command::new(format!("{windir}\\explorer.exe"))
            .arg(uri)
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map(|_| ())
            .map_err(|e| format!("could not open Windows Settings: {e}"))
    }

    const CONSENT: &str =
        "Software\\Microsoft\\Windows\\CurrentVersion\\CapabilityAccessManager\\ConsentStore\\microphone";

    /// The microphone switch from the ConsentStore.
    #[cfg(windows)]
    fn mic_access() -> MicAccess {
        use windows::Win32::System::Registry::{
            HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
        };
        use windows::core::HSTRING;
        fn read(root: HKEY, path: &str) -> Option<String> {
            let mut buf = [0u16; 32];
            let mut len = (buf.len() * 2) as u32;
            let r = unsafe {
                RegGetValueW(
                    root,
                    &HSTRING::from(path),
                    &HSTRING::from("Value"),
                    RRF_RT_REG_SZ,
                    None,
                    Some(buf.as_mut_ptr().cast()),
                    Some(&mut len as *mut u32),
                )
            };
            r.is_ok()
                .then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
        }
        mic_from_consent(
            read(HKEY_LOCAL_MACHINE, CONSENT).as_deref(),
            read(HKEY_CURRENT_USER, CONSENT).as_deref(),
            read(HKEY_CURRENT_USER, &format!("{CONSENT}\\NonPackaged")).as_deref(),
        )
    }

    /// Without the registry projection the switch is not read.
    #[cfg(not(windows))]
    fn mic_access() -> MicAccess {
        let _ = CONSENT;
        MicAccess::Unknown
    }

    use super::super::win::{self as w, Page};
    use windows::Win32::Foundation::HWND;

    const ID_ROW: u16 = 40;
    const ID_DONE: u16 = 1;
    const ID_CLOSE: u16 = 2;

    struct PermissionsPage {
        status: PermissionStatus,
    }

    impl Page for PermissionsPage {
        fn command(&mut self, hwnd: HWND, id: u16, _code: u16) {
            match id {
                ID_DONE | ID_CLOSE => w::close(hwnd),
                n if n >= ID_ROW => {
                    let rows = self.status.rows();
                    let Some((_, action)) = rows.get((n - ID_ROW) as usize).and_then(|r| r.button) else {
                        return;
                    };
                    let msg = match action {
                        RowAction::OpenMicSettings => open_uri(MIC_SETTINGS_URI).err(),
                        RowAction::AllowBorderless => {
                            Some("Windows asks for this the first time Freefall shares the screen.".to_string())
                        }
                        RowAction::None => None,
                    };
                    if let Some(m) = msg {
                        w::set_text(w::item(hwnd, ID_ROW + 10), &m);
                    }
                }
                _ => {}
            }
        }
    }

    pub fn show(parent: Option<HWND>, status: PermissionStatus, see: bool) {
        let rows = status.rows();
        let page = PermissionsPage { status };
        let _ = w::run_modal(parent, "Permissions", 520, 400, see, Box::new(page), &mut |hwnd, f| {
            let mut y = 16;
            for (i, r) in rows.iter().enumerate() {
                let mark = match r.focus {
                    PermissionFocus::Done => "\u{2713} ",
                    PermissionFocus::Current => "\u{25B6} ",
                    PermissionFocus::Waiting => "",
                };
                f.label(hwnd, &format!("{mark}{}", r.title), 16, y, 480, 20, 0, true);
                y += 22;
                f.label(hwnd, &r.text, 16, y, 480, 52, 0, false);
                y += 56;
                if let Some((label, _)) = r.button {
                    f.button(
                        hwnd,
                        label,
                        16,
                        y,
                        220,
                        28,
                        ID_ROW + i as u16,
                        r.focus == PermissionFocus::Current,
                    );
                    y += 34;
                }
                y += 6;
            }
            f.label(hwnd, "", 16, y, 480, 34, ID_ROW + 10, false);
            f.button(hwnd, "Done", 396, 400 - 44, 100, 30, ID_DONE, false);
        });
    }

    /// Whether Windows lets Freefall capture without the yellow border,
    /// read with AppCapability.CheckAccess (no prompt). None: this Windows
    /// cannot turn the border off (or will not say), which never blocks
    /// onboarding.
    fn borderless_capture() -> Option<bool> {
        use windows::Security::Authorization::AppCapabilityAccess::{AppCapability, AppCapabilityAccessStatus};
        use windows::core::HSTRING;
        let cap = AppCapability::Create(&HSTRING::from("graphicsCaptureWithoutBorder")).ok()?;
        match cap.CheckAccess().ok()? {
            AppCapabilityAccessStatus::Allowed => Some(true),
            AppCapabilityAccessStatus::UserPromptRequired | AppCapabilityAccessStatus::DeniedByUser => Some(false),
            _ => None,
        }
    }

    /// The window in front runs as administrator (its token is elevated,
    /// or this user cannot even query its process).
    #[cfg(windows)]
    fn elevated_foreground() -> bool {
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::Security::{GetTokenInformation, TOKEN_ELEVATION, TOKEN_QUERY, TokenElevation};
        use windows::Win32::System::Threading::{OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION};
        use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
        unsafe {
            let mut pid = 0u32;
            GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
            if pid == 0 || pid == std::process::id() {
                return false;
            }
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return true;
            };
            let mut token = HANDLE::default();
            let mut elevated = false;
            if OpenProcessToken(process, TOKEN_QUERY, &mut token).is_ok() {
                let mut e = TOKEN_ELEVATION::default();
                let mut len = 0u32;
                if GetTokenInformation(
                    token,
                    TokenElevation,
                    Some((&mut e as *mut TOKEN_ELEVATION).cast()),
                    std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                    &mut len,
                )
                .is_ok()
                {
                    elevated = e.TokenIsElevated != 0;
                }
                let _ = CloseHandle(token);
            }
            let _ = CloseHandle(process);
            elevated
        }
    }

    /// Without the token projection nothing is known: not elevated.
    #[cfg(not(windows))]
    fn elevated_foreground() -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(mic: MicAccess, border: Option<bool>, elevated: bool) -> PermissionStatus {
        PermissionStatus {
            mic,
            borderless_capture: border,
            elevated_foreground: elevated,
        }
    }

    #[test]
    fn nothing_to_do_passes_the_page_over() {
        assert!(status(MicAccess::Allowed, None, false).all_set());
        assert!(status(MicAccess::Allowed, Some(true), false).all_set());
        assert!(!status(MicAccess::Allowed, Some(false), false).all_set());
        assert!(!status(MicAccess::Unknown, None, false).all_set());
        assert!(!status(MicAccess::Allowed, None, true).all_set());
    }

    #[test]
    fn rows_fold_and_the_first_open_one_has_its_button() {
        let rows = status(MicAccess::Denied, Some(false), false).rows();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].focus, PermissionFocus::Current);
        assert_eq!(rows[0].button.map(|b| b.1), Some(RowAction::OpenMicSettings));
        assert_eq!(rows[1].focus, PermissionFocus::Waiting);
        assert_eq!(rows[1].button.map(|b| b.1), Some(RowAction::AllowBorderless));
        assert_eq!(rows[2].focus, PermissionFocus::Done);
        let rows = status(MicAccess::Allowed, None, true).rows();
        assert_eq!(
            rows.iter().map(|r| r.focus).collect::<Vec<_>>(),
            vec![PermissionFocus::Done, PermissionFocus::Done, PermissionFocus::Current]
        );
        assert!(rows[0].button.is_none());
        assert!(rows[2].text.contains("administrator"));
    }

    #[test]
    fn the_device_switch_wins_over_the_users() {
        assert_eq!(
            mic_from_consent(Some("Deny"), Some("Allow"), Some("Allow")),
            MicAccess::DeniedBySystem
        );
        assert_eq!(mic_from_consent(Some("Allow"), Some("Deny"), None), MicAccess::Denied);
        assert_eq!(mic_from_consent(None, Some("Allow"), Some("Deny")), MicAccess::Denied);
        assert_eq!(mic_from_consent(None, Some("Allow"), None), MicAccess::Allowed);
        assert_eq!(mic_from_consent(Some("Allow"), None, Some("allow")), MicAccess::Allowed);
        assert_eq!(mic_from_consent(None, None, None), MicAccess::Unknown);
        assert_eq!(MIC_SETTINGS_URI, "ms-settings:privacy-microphone");
    }
}
