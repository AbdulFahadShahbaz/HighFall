//! The tray icon (F01): the Freefall drop with light, dark and busy
//! variants, the tooltip ("Freefall: Screen → OpenAI"), left click to
//! toggle the command box, and the right-click menu (Check for Updates,
//! Go back to vX, Settings…, Quit). Re-added when Explorer restarts
//! (the "TaskbarCreated" message). Mirrors `AppDelegate` in
//! `app/Sources/FreefallApp/main.swift`.
//!
//! Callback decoding and the menu are pure; Shell_NotifyIconW is
//! `#[cfg(windows)]`.

/// WM_APP + 2: the tray icon's callback message.
pub const WM_APP_TRAY: u32 = 0x8000 + 2;
/// Our one icon's id.
pub const TRAY_ID: u32 = 1;

pub const WM_CONTEXTMENU: u32 = 0x007B;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const NIN_SELECT: u32 = 0x0400;
pub const NIN_KEYSELECT: u32 = 0x0401;
pub const NIN_BALLOONUSERCLICK: u32 = 0x0405;

/// Menu command ids (WM_COMMAND, or TrackPopupMenuEx's return).
pub const ID_CHECK_UPDATES: u16 = 1001;
pub const ID_ROLLBACK: u16 = 1002;
pub const ID_SETTINGS: u16 = 1003;
pub const ID_QUIT: u16 = 1004;
pub const ID_OPEN_BOX: u16 = 1005;
pub const ID_RETRY: u16 = 1006;
pub const ID_DRIVE: u16 = 1007;
/// The status lines (greyed, never chosen).
pub const ID_INFO: u16 = 1100;
/// The longest status line, in UTF-16 units.
pub const INFO_MAX: usize = 90;

/// What a tray callback means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayClick {
    /// Left click or Enter/Space on the icon: toggle the command box.
    Toggle,
    /// Right click or the menu key: the menu at this screen point.
    Menu {
        x: i32,
        y: i32,
    },
    /// The user clicked a balloon notice.
    Balloon,
    None,
}

/// Decodes a NOTIFYICON_VERSION_4 callback: LOWORD(lParam) is the event,
/// HIWORD(lParam) the icon id, wParam the anchor point (x low, y high).
pub fn decode_callback(wparam: usize, lparam: isize) -> TrayClick {
    let event = (lparam as usize & 0xFFFF) as u32;
    let id = ((lparam as usize >> 16) & 0xFFFF) as u32;
    if id != TRAY_ID {
        return TrayClick::None;
    }
    let x = (wparam & 0xFFFF) as u16 as i16 as i32;
    let y = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
    // With NOTIFYICON_VERSION_4 one left click sends WM_LBUTTONDOWN,
    // WM_LBUTTONUP and then NIN_SELECT, and one right click WM_RBUTTONUP
    // and then WM_CONTEXTMENU: only the version-4 events count, so one
    // click toggles the box once.
    match event {
        NIN_SELECT | NIN_KEYSELECT => TrayClick::Toggle,
        WM_CONTEXTMENU => TrayClick::Menu { x, y },
        NIN_BALLOONUSERCLICK => TrayClick::Balloon,
        _ => TrayClick::None,
    }
}

/// One menu entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuItem {
    Item { id: u16, text: String, enabled: bool },
    Separator,
}

/// The right-click menu. `updates`: the update item's title and whether it
/// can be clicked (None hides it); `rollback`: the version to go back to.
pub fn menu(updates: Option<(&str, bool)>, rollback: Option<&str>) -> Vec<MenuItem> {
    let mut m = Vec::new();
    if let Some((title, enabled)) = updates {
        m.push(MenuItem::Item {
            id: ID_CHECK_UPDATES,
            text: title.to_string(),
            enabled,
        });
        if let Some(v) = rollback {
            m.push(MenuItem::Item {
                id: ID_ROLLBACK,
                text: format!("Go back to Freefall {v}…"),
                enabled: true,
            });
        }
        m.push(MenuItem::Separator);
    }
    m.push(MenuItem::Item {
        id: ID_SETTINGS,
        text: "Settings…".into(),
        enabled: true,
    });
    m.push(MenuItem::Item {
        id: ID_QUIT,
        text: "Quit Freefall".into(),
        enabled: true,
    });
    m
}

/// What the menu's top says: the connection, the model, the mode and the
/// problem, if any, so the tray always shows whether Freefall works.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuStatus {
    pub connection: String,
    pub model: String,
    pub mode: String,
    pub problem: Option<String>,
    /// "Start the brain again" (a brain or model problem).
    pub retry: bool,
    /// "Switch to Drive…" (any other mode).
    pub drive: bool,
}

/// The status as the menu shows it, from the app model and the provider
/// and model names.
pub fn menu_status(m: &super::AppModel, provider: &str, model: &str) -> MenuStatus {
    use super::modes;
    use crate::contracts::{ConnStatus, Mode};
    let connection = match &m.status {
        ConnStatus::Ready => match m.display_activity() {
            super::app_model::Activity::Idle => "Connected to the brain".to_string(),
            a => format!("Connected to the brain: {}", a.word()),
        },
        ConnStatus::Connecting => "Connecting to the brain…".into(),
        ConnStatus::Unreachable(why) if !why.trim().is_empty() => format!("Brain not running: {}", why.trim()),
        ConnStatus::Unreachable(_) => "Brain not running".into(),
        ConnStatus::Off if m.blocked.is_some() => "Not connected: pick an app first".into(),
        ConnStatus::Off => "Not connected".into(),
    };
    let model_name = model.trim();
    let model = match (provider.trim(), model_name) {
        ("", _) => "Model: none picked".to_string(),
        (p, "" | "default") => format!("Model: {p}"),
        (p, name) => format!("Model: {p} ({name})"),
    };
    let what = match (m.mode, &m.share) {
        (Mode::DryRun, _) => "plans only, nothing is clicked",
        (Mode::Guide, _) => "points and explains, never acts",
        (Mode::Background, super::Share::App(a)) if a.is_empty() => "needs an app picked",
        (Mode::Background, _) => "acts inside one app",
        (Mode::Drive, _) => "uses your mouse and keyboard",
    };
    let mode = format!("Mode: {} ({what})", modes::title(m.mode));
    let problem = m
        .model_problem
        .clone()
        .or_else(|| m.blocked.clone())
        .or_else(|| m.problem.clone().filter(|_| m.status != ConnStatus::Ready));
    let retry = m.model_problem.is_some() || matches!(m.status, ConnStatus::Unreachable(_));
    MenuStatus {
        connection,
        model,
        mode,
        problem,
        retry,
        drive: m.mode != Mode::Drive,
    }
}

/// A menu item's text: "&" shown as itself (not a mnemonic), one line, cut
/// to fit.
fn menu_text(s: &str) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    super::app_model::clip_utf16(&one, INFO_MAX).replace('&', "&&")
}

/// The menu with the status on top: greyed lines, then what can be done
/// about them (open the box, start the brain again, switch to Drive).
pub fn menu_with_status(st: &MenuStatus, updates: Option<(&str, bool)>, rollback: Option<&str>) -> Vec<MenuItem> {
    let info = |text: &str| MenuItem::Item {
        id: ID_INFO,
        text: menu_text(text),
        enabled: false,
    };
    let mut m = vec![info(&st.connection), info(&st.model), info(&st.mode)];
    if let Some(p) = &st.problem {
        m.push(info(&format!("⚠ {p}")));
    }
    m.push(MenuItem::Separator);
    m.push(MenuItem::Item {
        id: ID_OPEN_BOX,
        text: "Open Freefall".into(),
        enabled: true,
    });
    if st.retry {
        m.push(MenuItem::Item {
            id: ID_RETRY,
            text: "Start the brain again".into(),
            enabled: true,
        });
    }
    if st.drive {
        m.push(MenuItem::Item {
            id: ID_DRIVE,
            text: "Switch to Drive…".into(),
            enabled: true,
        });
    }
    m.push(MenuItem::Separator);
    m.extend(menu(updates, rollback));
    m
}

/// `s` into a fixed UTF-16 buffer with a NUL, cut to fit.
pub fn fill_utf16<const N: usize>(buf: &mut [u16; N], s: &str) {
    let clipped = super::app_model::clip_utf16(s, N - 1);
    let mut n = 0;
    for u in clipped.encode_utf16().take(N - 1) {
        buf[n] = u;
        n += 1;
    }
    buf[n..].fill(0);
}

/// What to do about the tray icon now ([`repair`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repair {
    Nothing,
    /// No icon yet (the first add failed): create it.
    Create,
    /// Explorer restarted, or adding it again failed: add it again.
    Readd,
}

/// The tray icon's repair: `has_tray` (the app holds one), `lost` (Explorer
/// restarted and the icon is not back yet). The open menu holds the tray,
/// so nothing is done until it hands it back; nothing while quitting.
pub fn repair(has_tray: bool, lost: bool, menu_open: bool, quitting: bool) -> Repair {
    match () {
        _ if quitting || menu_open => Repair::Nothing,
        _ if !has_tray => Repair::Create,
        _ if lost => Repair::Readd,
        _ => Repair::Nothing,
    }
}

#[cfg(windows)]
pub use win::{Tray, balloon, taskbar_created_message};

#[cfg(windows)]
mod win {
    use super::*;
    use crate::shell::app_model::TrayState;
    use crate::shell::icons;
    use crate::shell::ui_kit::wide;
    use std::sync::atomic::{AtomicIsize, Ordering};
    use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
    use windows::Win32::UI::Shell::{
        NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIIF_RESPECT_QUIET_TIME, NIM_ADD, NIM_DELETE,
        NIM_MODIFY, NIM_SETVERSION, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
        Shell_NotifyIconGetRect, Shell_NotifyIconW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreatePopupMenu, DestroyMenu, GetSystemMetrics, HICON, MF_GRAYED, MF_SEPARATOR, MF_STRING,
        PostMessageW, RegisterWindowMessageW, SM_CXSMICON, SetForegroundWindow, TPM_RETURNCMD, TPM_RIGHTBUTTON,
        TrackPopupMenuEx, WM_NULL,
    };
    use windows::core::PCWSTR;

    /// The window that owns the icon, for balloons from anywhere.
    static OWNER: AtomicIsize = AtomicIsize::new(0);

    /// The registered "TaskbarCreated" message: Explorer restarted, add the
    /// icon again ([`Tray::readd`]).
    pub fn taskbar_created_message() -> u32 {
        let name = wide("TaskbarCreated");
        // SAFETY: a NUL-terminated name.
        unsafe { RegisterWindowMessageW(PCWSTR(name.as_ptr())) }
    }

    pub struct Tray {
        hwnd: HWND,
        state: TrayState,
        dark: bool,
        tip: String,
        icon: HICON,
    }

    fn icon_px() -> u32 {
        // SAFETY: a metric query.
        let px = unsafe { GetSystemMetrics(SM_CXSMICON) };
        if px > 0 { px as u32 } else { 16 }
    }

    impl Tray {
        fn data(&self) -> NOTIFYICONDATAW {
            let mut d = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_ID,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP,
                uCallbackMessage: WM_APP_TRAY,
                hIcon: self.icon,
                ..Default::default()
            };
            fill_utf16(&mut d.szTip, &self.tip);
            d
        }

        fn add(&self) -> Result<(), String> {
            let mut d = self.data();
            // SAFETY: a filled NOTIFYICONDATAW for our window.
            unsafe {
                if !Shell_NotifyIconW(NIM_ADD, &d).as_bool() {
                    return Err("The tray icon could not be added.".into());
                }
                d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
                let _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
            }
            Ok(())
        }

        /// Adds the icon for `hwnd`, whose window procedure receives
        /// [`WM_APP_TRAY`] (see [`decode_callback`]).
        pub fn create(hwnd: HWND, s: TrayState, dark: bool) -> Result<Self, String> {
            let icon = icons::load_icon(icons::tray_icon(s, dark), icon_px())?;
            let t = Tray {
                hwnd,
                state: s,
                dark,
                tip: "Freefall".into(),
                icon,
            };
            t.add()?;
            OWNER.store(hwnd.0 as isize, Ordering::SeqCst);
            Ok(t)
        }

        fn modify(&self) {
            let d = self.data();
            // SAFETY: a filled NOTIFYICONDATAW for our icon.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
            }
        }

        fn reload_icon(&mut self) {
            if let Ok(i) = icons::load_icon(icons::tray_icon(self.state, self.dark), icon_px()) {
                icons::destroy_icon(std::mem::replace(&mut self.icon, i));
            }
        }

        /// New state and tooltip; only what changed is sent.
        pub fn update(&mut self, s: TrayState, tip: &str) {
            let icon_changed = s != self.state;
            if !icon_changed && tip == self.tip {
                return;
            }
            self.state = s;
            self.tip = tip.to_string();
            if icon_changed {
                self.reload_icon();
            }
            self.modify();
        }

        /// The taskbar theme changed (WM_SETTINGCHANGE "ImmersiveColorSet").
        pub fn set_dark(&mut self, dark: bool) {
            if dark != self.dark {
                self.dark = dark;
                self.reload_icon();
                self.modify();
            }
        }

        /// Explorer restarted: add the icon again. Err: not added (Explorer
        /// is not ready yet); the caller tries again later. Any icon left
        /// over is removed first, so a retry never fails on "exists".
        pub fn readd(&mut self) -> Result<(), String> {
            self.reload_icon(); // the DPI may have changed too
            let d = self.data();
            // SAFETY: removes our icon if the shell still has it.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &d);
            }
            self.add()
        }

        /// Where the icon is on screen; None in the overflow flyout when it
        /// is closed, or when the shell does not say.
        pub fn anchor_rect(&self) -> Option<RECT> {
            let id = NOTIFYICONIDENTIFIER {
                cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32,
                hWnd: self.hwnd,
                uID: TRAY_ID,
                ..Default::default()
            };
            // SAFETY: a sized identifier of our icon.
            let r = unsafe { Shell_NotifyIconGetRect(&id) }.ok()?;
            (r.right > r.left && r.bottom > r.top).then_some(r)
        }

        /// A balloon notice from the icon (the toast fallback).
        pub fn balloon(&self, title: &str, body: &str) {
            show_balloon(self.hwnd, title, body);
        }

        /// Shows the menu at a screen point; returns the chosen id.
        pub fn show_menu(&self, items: &[MenuItem], x: i32, y: i32) -> Option<u16> {
            // SAFETY: a popup menu we create, track and destroy here; the
            // owner is brought to the front first so the menu closes when
            // the user clicks elsewhere, and WM_NULL after it (KB135788).
            unsafe {
                let menu = CreatePopupMenu().ok()?;
                for it in items {
                    match it {
                        MenuItem::Separator => {
                            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                        }
                        MenuItem::Item { id, text, enabled } => {
                            let w = wide(text);
                            let flags = if *enabled { MF_STRING } else { MF_STRING | MF_GRAYED };
                            let _ = AppendMenuW(menu, flags, *id as usize, PCWSTR(w.as_ptr()));
                        }
                    }
                }
                let _ = SetForegroundWindow(self.hwnd);
                let cmd = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON).0, x, y, self.hwnd, None);
                let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
                let _ = DestroyMenu(menu);
                let id = cmd.0 as u32;
                (id != 0).then_some(id as u16)
            }
        }
    }

    impl Drop for Tray {
        fn drop(&mut self) {
            let d = self.data();
            // SAFETY: removes our icon; the window still exists.
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &d);
            }
            icons::destroy_icon(self.icon);
            OWNER.store(0, Ordering::SeqCst);
        }
    }

    fn show_balloon(hwnd: HWND, title: &str, body: &str) -> bool {
        let mut d = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ID,
            uFlags: NIF_INFO,
            dwInfoFlags: NIIF_INFO | NIIF_RESPECT_QUIET_TIME,
            ..Default::default()
        };
        fill_utf16(&mut d.szInfoTitle, title);
        fill_utf16(&mut d.szInfo, if body.is_empty() { " " } else { body });
        // SAFETY: a balloon for our own icon.
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &d).as_bool() }
    }

    /// A balloon from the tray icon, when one exists. Callable from the UI
    /// thread only (like every shell call here).
    pub fn balloon(title: &str, body: &str) -> Result<(), String> {
        let owner = OWNER.load(Ordering::SeqCst);
        if owner == 0 {
            return Err("No tray icon to show the notice from.".into());
        }
        if show_balloon(HWND(owner as *mut std::ffi::c_void), title, body) {
            Ok(())
        } else {
            Err("The notice could not be shown.".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_icon_is_repaired_when_the_menu_gives_it_back() {
        assert_eq!(repair(true, false, false, false), Repair::Nothing);
        assert_eq!(
            repair(false, false, false, false),
            Repair::Create,
            "the first add failed"
        );
        assert_eq!(repair(true, true, false, false), Repair::Readd, "Explorer restarted");
        assert_eq!(
            repair(false, true, true, false),
            Repair::Nothing,
            "the menu holds the tray"
        );
        assert_eq!(repair(true, true, false, true), Repair::Nothing, "quitting");
    }

    fn lp(event: u32, id: u32) -> isize {
        ((id << 16) | event) as isize
    }

    #[test]
    fn callbacks_decode() {
        assert_eq!(decode_callback(0, lp(NIN_SELECT, TRAY_ID)), TrayClick::Toggle);
        assert_eq!(decode_callback(0, lp(NIN_KEYSELECT, TRAY_ID)), TrayClick::Toggle);
        let wp = (900usize & 0xFFFF) | ((1040usize & 0xFFFF) << 16);
        assert_eq!(
            decode_callback(wp, lp(WM_CONTEXTMENU, TRAY_ID)),
            TrayClick::Menu { x: 900, y: 1040 }
        );
        // A monitor left of the primary one has negative x.
        let wp = ((-300i16 as u16) as usize) | (20usize << 16);
        assert_eq!(
            decode_callback(wp, lp(WM_CONTEXTMENU, TRAY_ID)),
            TrayClick::Menu { x: -300, y: 20 }
        );
        assert_eq!(
            decode_callback(0, lp(NIN_BALLOONUSERCLICK, TRAY_ID)),
            TrayClick::Balloon
        );
        assert_eq!(decode_callback(0, lp(0x0200, TRAY_ID)), TrayClick::None);
        // The legacy mouse messages that come with the version-4 events.
        assert_eq!(decode_callback(0, lp(WM_LBUTTONUP, TRAY_ID)), TrayClick::None);
        assert_eq!(decode_callback(wp, lp(WM_RBUTTONUP, TRAY_ID)), TrayClick::None);
        assert_eq!(decode_callback(0, lp(NIN_SELECT, 7)), TrayClick::None);
    }

    #[test]
    fn the_menu_says_how_freefall_is_doing() {
        use crate::contracts::{ConnStatus, Mode};
        let mut m = crate::shell::AppModel::new();
        m.status = ConnStatus::Unreachable("port 8765 is in use".into());
        m.mode = Mode::DryRun;
        let st = menu_status(&m, "ChatGPT plan", "default");
        assert_eq!(st.connection, "Brain not running: port 8765 is in use");
        assert_eq!(st.model, "Model: ChatGPT plan");
        assert_eq!(st.mode, "Mode: Dry-run (plans only, nothing is clicked)");
        assert!(st.retry && st.drive);
        m.status = ConnStatus::Ready;
        m.problem = None;
        m.mode = Mode::Drive;
        m.model_problem = Some("The ChatGPT plan is not ready: the Codex CLI is not signed in & idle.".into());
        let st = menu_status(&m, "OpenAI", "gpt-5.5");
        assert_eq!(st.connection, "Connected to the brain");
        assert_eq!(st.model, "Model: OpenAI (gpt-5.5)");
        assert!(st.retry && !st.drive);
        let items = menu_with_status(&st, None, None);
        assert!(
            matches!(&items[3], MenuItem::Item { id: ID_INFO, enabled: false, text } if text.starts_with("⚠ The ChatGPT plan") && text.contains("&&"))
        );
        assert!(items.iter().any(|i| matches!(i, MenuItem::Item { id: ID_RETRY, .. })));
        assert!(!items.iter().any(|i| matches!(i, MenuItem::Item { id: ID_DRIVE, .. })));
        assert!(matches!(items.last(), Some(MenuItem::Item { id: ID_QUIT, .. })));
        m.status = ConnStatus::Off;
        m.model_problem = None;
        m.mode = Mode::Background;
        m.share = crate::shell::Share::App(String::new());
        m.blocked = crate::shell::modes::blocked(Mode::Background, true);
        let st = menu_status(&m, "", "");
        assert_eq!(st.connection, "Not connected: pick an app first");
        assert_eq!(st.model, "Model: none picked");
        assert!(st.mode.contains("needs an app"));
        assert!(st.problem.unwrap().starts_with("Background works"));
        assert!(!st.retry);
    }

    #[test]
    fn the_menu() {
        let m = menu(None, None);
        assert_eq!(
            m,
            vec![
                MenuItem::Item {
                    id: ID_SETTINGS,
                    text: "Settings…".into(),
                    enabled: true
                },
                MenuItem::Item {
                    id: ID_QUIT,
                    text: "Quit Freefall".into(),
                    enabled: true
                },
            ]
        );
        let m = menu(Some(("Check for Updates…", false)), Some("0.2.9"));
        assert_eq!(m.len(), 5);
        assert!(matches!(
            &m[0],
            MenuItem::Item {
                id: ID_CHECK_UPDATES,
                enabled: false,
                ..
            }
        ));
        assert!(matches!(&m[1], MenuItem::Item { id: ID_ROLLBACK, text, .. } if text == "Go back to Freefall 0.2.9…"));
        assert_eq!(m[2], MenuItem::Separator);
    }

    #[test]
    fn fixed_buffers_are_cut_and_terminated() {
        let mut b = [7u16; 8];
        fill_utf16(&mut b, "abc");
        assert_eq!(&b[..4], &[97, 98, 99, 0]);
        assert!(b[4..].iter().all(|u| *u == 0));
        fill_utf16(&mut b, "abcdefghijk");
        assert_eq!(b[7], 0);
        assert_eq!(String::from_utf16(&b[..7]).unwrap(), "abcdef…");
    }
}
