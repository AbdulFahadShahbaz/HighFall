//! P4 PAGES: the Settings window (seven panes), History, onboarding with
//! its first look, the disclosure, the app and display pickers, the Drive
//! consent dialog and the Windows permissions page.
//!
//! Every page is a pure model with tests ([`settings_panes`],
//! [`onboarding`], [`disclosure`], [`app_picker`], [`drive_consent`],
//! [`permissions`], [`history_window`]) plus a thin native Win32 renderer
//! (user32 controls and GDI, `#[cfg(windows)]`). The pages reach the rest
//! of the app only through [`PagesHost`], which P0 implements on top of
//! the store (P2), host (P1), shell (P3) and voice (P6) packages.

pub mod app_picker;
pub mod disclosure;
pub mod drive_consent;
pub mod history_window;
pub mod onboarding;
#[cfg(windows)]
pub mod onboarding_window;
pub mod permissions;
pub mod settings_panes;
#[cfg(windows)]
pub mod settings_window;

pub use app_picker::{AppEntry, shareable_apps};
pub use disclosure::DisclosureAnswer;
pub use history_window::{HistoryCallbacks, HistoryStep, HistoryTask};
pub use onboarding::{Gates, OnboardingFlow, Step};
pub use permissions::{MicAccess, PermissionStatus, permission_status};
pub use settings_panes::Pane;

#[cfg(windows)]
pub use app_picker::pick_app;
#[cfg(windows)]
pub use disclosure::ask_disclosure;
#[cfg(windows)]
pub use drive_consent::ask_drive_consent;
#[cfg(windows)]
pub use history_window::{open_history, refresh_history};
#[cfg(windows)]
pub use onboarding_window::open_onboarding;
#[cfg(windows)]
pub use settings_window::open_settings;
#[cfg(windows)]
pub use win::page_message;

/// Work done off the UI thread finished and may have changed settings or
/// lists: the open Settings and onboarding windows show `line` and read
/// their values again, keeping what the user is typing or choosing.
#[cfg(windows)]
pub fn background_done(line: Option<&str>) {
    settings_window::background_done(line);
    onboarding_window::background_done(line);
}

/// A progress or outcome line of work that changed no settings (a
/// download's percent, the sign-in page being ready, the signed-in apps):
/// only the status lines of the open Settings and onboarding windows.
#[cfg(windows)]
pub fn background_status(line: &str) {
    settings_window::background_status(line);
    onboarding_window::background_status(line);
}

use crate::contracts::{AppSettings, ConnStatus, HostCommand, SettingsChange};
use settings_panes::OptionList;

/// What the pages need from the rest of the app, on the UI thread. P0
/// implements it in phase B; the defaults say a part is not there yet.
pub trait PagesHost {
    /// The settings now.
    fn settings(&self) -> AppSettings;
    /// Save `new`, then run brainSettingsChanged for `change` (restart our
    /// brain, or reconnect, or nothing) and apply local effects.
    fn save(&self, new: AppSettings, change: SettingsChange, effect: settings_panes::Effect) -> Result<(), String>;
    /// To the session worker (P1).
    fn send(&self, c: HostCommand);
    fn status(&self) -> ConnStatus {
        ConnStatus::Off
    }
    /// A run-time list for a drop-down: (value, label).
    fn options(&self, _list: OptionList) -> Vec<(String, String)> {
        Vec::new()
    }
    /// Checks a key with its provider and saves it in Credential Manager
    /// (never read back): a line to show now. The check runs off the UI
    /// thread; its outcome comes through `background_done`.
    fn save_key(&self, _account: &str, _key: &str) -> Result<String, String> {
        Err("Keys cannot be saved yet.".into())
    }
    /// A button: Retry, Run onboarding again, Copy a report, Clear memory,
    /// Play a test reply, Check for updates. Ok holds a line to show.
    fn action(&self, _a: settings_panes::Action) -> Result<Option<String>, String> {
        Err("Not available yet.".into())
    }
    /// Open at sign-in (HKCU Run); None when unknown.
    fn login_item(&self) -> Option<bool> {
        None
    }
    fn set_login_item(&self, _on: bool) -> Result<(), String> {
        Err("Not available yet.".into())
    }
    /// Notes for one app: (app, note).
    fn app_notes(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    fn add_note(&self, _app: &str, _note: &str) -> Result<(), String> {
        Err("Not available yet.".into())
    }
    fn remove_note(&self, _app: &str) -> Result<(), String> {
        Err("Not available yet.".into())
    }
    /// Who receives data with the current settings, and the core's line
    /// saying which job each does.
    fn recipients(&self) -> (Vec<String>, String) {
        (Vec::new(), String::new())
    }
    /// Keep the consent (client-consent.json, shared with the CLI, and
    /// `disclosureRecipients`) for `recipients`.
    fn accept_disclosure(&self, recipients: &[String]) -> Result<(), String> {
        let s = disclosure::accept_into(&self.settings(), recipients);
        self.save(s, SettingsChange::Nothing, settings_panes::Effect::None)
    }
    /// A session is open (the first look needs none).
    fn session_open(&self) -> bool {
        !matches!(self.status(), ConnStatus::Off)
    }
    fn permission_status(&self) -> PermissionStatus {
        permission_status()
    }
    fn running_apps(&self) -> Vec<AppEntry> {
        app_picker::running_apps()
    }
    /// The first look: our brain with the Demo model and no keys, a dry
    /// run of [`onboarding::FIRST_LOOK_TEXT`] with nothing captured.
    fn first_look(&self) -> Result<(), String> {
        Err("Not available yet.".into())
    }
    /// The practice: a dry run on the user's own screen (after consent).
    fn practice(&self, _text: &str) -> Result<(), String> {
        Err("Not available yet.".into())
    }
    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }
}

/// The top-left corner of a `w` x `h` window centred on `area` (left, top,
/// right, bottom) and kept inside `work` (a window larger than the work
/// area keeps its top-left corner in it).
pub fn centre_in(area: (i32, i32, i32, i32), work: (i32, i32, i32, i32), w: i32, h: i32) -> (i32, i32) {
    let x = area.0 + ((area.2 - area.0) - w) / 2;
    let y = area.1 + ((area.3 - area.1) - h) / 2;
    let x = x.min(work.2 - w).max(work.0);
    let y = y.min(work.3 - h).max(work.1);
    (x, y)
}

/// Win32 helpers the pages share: one window class, a modal loop, user32
/// controls laid out in DIPs, and a small GDI painter.
#[cfg(windows)]
pub(crate) mod win {
    use std::any::Any;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::rc::Rc;

    use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        BeginPaint, COLOR_WINDOW, CreateFontW, CreateHatchBrush, CreateSolidBrush, DEFAULT_CHARSET, DRAW_TEXT_FORMAT,
        DT_END_ELLIPSIS, DT_NOPREFIX, DT_RIGHT, DT_WORDBREAK, DeleteObject, DrawTextW, EndPaint, FillRect, GetSysColor,
        GetSysColorBrush, HBRUSH, HDC, HFONT, HGDIOBJ, HS_BDIAGONAL, InvalidateRect, PAINTSTRUCT, SelectObject,
        SetBkColor, SetBkMode, SetTextColor, TRANSPARENT,
    };
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{PCWSTR, w};

    pub fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// One page's behaviour; the window calls it on the UI thread.
    pub trait Page: Any {
        fn command(&mut self, _hwnd: HWND, _id: u16, _code: u16) {}
        fn paint(&mut self, _hwnd: HWND, _hdc: HDC) {}
        fn wheel(&mut self, _hwnd: HWND, _delta: i32) {}
        fn timer(&mut self, _hwnd: HWND, _id: usize) {}
        /// May the window close (the close box, Esc)?
        fn closing(&mut self, _hwnd: HWND) -> bool {
            true
        }
        fn destroyed(&mut self) {}
    }

    type Slot = RefCell<Box<dyn Page>>;

    const CLASS: PCWSTR = w!("FreefallPage");

    // user32 messages and styles (raw values, so no extra features).
    const BM_GETCHECK: u32 = 0x00F0;
    const BM_SETCHECK: u32 = 0x00F1;
    const CB_ADDSTRING: u32 = 0x0143;
    const CB_GETCURSEL: u32 = 0x0147;
    const CB_RESETCONTENT: u32 = 0x014B;
    const CB_SETCURSEL: u32 = 0x014E;
    const LB_ADDSTRING: u32 = 0x0180;
    const LB_RESETCONTENT: u32 = 0x0184;
    const LB_SETCURSEL: u32 = 0x0186;
    const LB_GETCURSEL: u32 = 0x0188;
    const EM_SETCUEBANNER: u32 = 0x1501;
    const WS_TABSTOP_: u32 = 0x0001_0000;
    const WS_VSCROLL_: u32 = 0x0020_0000;
    const WS_BORDER_: u32 = 0x0080_0000;
    const BS_DEFPUSHBUTTON: u32 = 0x1;
    const BS_AUTOCHECKBOX: u32 = 0x3;
    const BS_MULTILINE: u32 = 0x2000;
    const SS_NOPREFIX: u32 = 0x80;
    const ES_AUTOHSCROLL: u32 = 0x80;
    const ES_MULTILINE: u32 = 0x4;
    const ES_PASSWORD: u32 = 0x20;
    const LBS_NOTIFY: u32 = 0x1;
    const LBS_NOINTEGRALHEIGHT: u32 = 0x100;
    const CBS_DROPDOWNLIST: u32 = 0x3;

    thread_local! {
        /// Open page windows, for [`page_message`].
        static OPEN_PAGES: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
        static REGISTERED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static FONTS: RefCell<HashMap<(u32, bool), isize>> = RefCell::new(HashMap::new());
    }

    /// A user32 export by its NUL-terminated name.
    fn user32_proc(name: &'static [u8]) -> Option<unsafe extern "system" fn() -> isize> {
        debug_assert_eq!(name.last(), Some(&0));
        unsafe {
            let m = GetModuleHandleW(w!("user32.dll")).ok()?;
            GetProcAddress(m, windows::core::PCSTR(name.as_ptr()))
        }
    }

    /// The window's DPI (GetDpiForWindow, Windows 10 1607+; 96 before).
    pub fn dpi(hwnd: HWND) -> u32 {
        match user32_proc(b"GetDpiForWindow\0") {
            Some(f) => {
                let f: unsafe extern "system" fn(HWND) -> u32 = unsafe { std::mem::transmute(f) };
                match unsafe { f(hwnd) } {
                    0 => 96,
                    d => d,
                }
            }
            None => 96,
        }
    }

    pub fn dpi_scale(hwnd: HWND) -> f32 {
        dpi(hwnd) as f32 / 96.0
    }

    /// EnableWindow (user32; its projection needs another feature).
    pub fn enable(hwnd: HWND, on: bool) {
        if let Some(f) = user32_proc(b"EnableWindow\0") {
            let f: unsafe extern "system" fn(HWND, i32) -> i32 = unsafe { std::mem::transmute(f) };
            unsafe { f(hwnd, on as i32) };
        }
    }

    fn font(dpi: u32, bold: bool) -> HFONT {
        FONTS.with(|fonts| {
            let mut fonts = fonts.borrow_mut();
            let h = *fonts.entry((dpi, bold)).or_insert_with(|| {
                let height = -((9 * dpi as i32 + 36) / 72);
                let weight = if bold { 600 } else { 400 };
                unsafe {
                    CreateFontW(
                        height,
                        0,
                        0,
                        0,
                        weight,
                        0,
                        0,
                        0,
                        DEFAULT_CHARSET,
                        Default::default(),
                        Default::default(),
                        Default::default(),
                        0,
                        w!("Segoe UI"),
                    )
                }
                .0 as isize
            });
            HFONT(h as *mut _)
        })
    }

    /// The window procedure: a panic in a handler is caught and noted
    /// (app.log) and the message gets the default handling, instead of
    /// aborting the whole app.
    unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        crate::system::crash_log::guard(
            "a page window",
            // SAFETY: the default handling of the message being handled.
            || unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
            // SAFETY: as called by the system, on this thread.
            || unsafe { proc_body(hwnd, msg, wp, lp) },
        )
    }

    unsafe fn proc_body(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            if msg == WM_NCCREATE {
                let cs = &*(lp.0 as *const CREATESTRUCTW);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            let raw = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Slot;
            if raw.is_null() {
                return DefWindowProcW(hwnd, msg, wp, lp);
            }
            // This message holds its own reference: a window destroyed
            // while one of its page's methods runs (a nested modal loop,
            // Quit from the tray meanwhile) frees the page only when that
            // method has returned, never under it.
            Rc::increment_strong_count(raw);
            let slot: Rc<Slot> = Rc::from_raw(raw);
            match msg {
                WM_COMMAND => {
                    let (id, code) = ((wp.0 & 0xFFFF) as u16, ((wp.0 >> 16) & 0xFFFF) as u16);
                    if let Ok(mut p) = slot.try_borrow_mut() {
                        p.command(hwnd, id, code);
                    }
                    LRESULT(0)
                }
                WM_PAINT => {
                    let mut ps = PAINTSTRUCT::default();
                    let hdc = BeginPaint(hwnd, &mut ps);
                    if let Ok(mut p) = slot.try_borrow_mut() {
                        p.paint(hwnd, hdc);
                    }
                    let _ = EndPaint(hwnd, &ps);
                    LRESULT(0)
                }
                WM_MOUSEWHEEL => {
                    let delta = ((wp.0 >> 16) & 0xFFFF) as u16 as i16 as i32;
                    if let Ok(mut p) = slot.try_borrow_mut() {
                        p.wheel(hwnd, delta);
                    }
                    LRESULT(0)
                }
                WM_TIMER => {
                    if let Ok(mut p) = slot.try_borrow_mut() {
                        p.timer(hwnd, wp.0);
                    }
                    LRESULT(0)
                }
                WM_CTLCOLORSTATIC => {
                    let hdc = HDC(wp.0 as *mut _);
                    SetBkColor(hdc, COLORREF(GetSysColor(COLOR_WINDOW)));
                    LRESULT(GetSysColorBrush(COLOR_WINDOW).0 as isize)
                }
                WM_CLOSE => {
                    let ok = slot.try_borrow_mut().map(|mut p| p.closing(hwnd)).unwrap_or(false);
                    if ok {
                        let _ = DestroyWindow(hwnd);
                    }
                    LRESULT(0)
                }
                WM_NCDESTROY => {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    OPEN_PAGES.with(|o| o.borrow_mut().retain(|h| *h != hwnd.0 as isize));
                    freefall_windows::own_windows::unregister(hwnd.0 as isize);
                    // The window's own reference goes; the page is freed
                    // when the last message using it returns.
                    drop(Rc::from_raw(raw));
                    if let Ok(mut p) = slot.try_borrow_mut() {
                        p.destroyed();
                    }
                    DefWindowProcW(hwnd, msg, wp, lp)
                }
                _ => DefWindowProcW(hwnd, msg, wp, lp),
            }
        }
    }

    fn register() -> Result<(), String> {
        if REGISTERED.with(|r| r.get()) {
            return Ok(());
        }
        let instance = unsafe { GetModuleHandleW(None) }.map_err(|e| e.to_string())?;
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(proc),
            hInstance: instance.into(),
            hCursor: unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default(),
            hbrBackground: unsafe { GetSysColorBrush(COLOR_WINDOW) },
            lpszClassName: CLASS,
            ..Default::default()
        };
        if unsafe { RegisterClassExW(&wc) } == 0 {
            return Err("could not register the page window class".into());
        }
        REGISTERED.with(|r| r.set(true));
        Ok(())
    }

    /// Lays out controls in DIPs (96-dpi pixels) at the window's DPI.
    pub struct Form {
        scale: f32,
        dpi: u32,
    }

    impl Form {
        /// A form at `scale` (DPI / 96).
        pub fn at(scale: f32) -> Form {
            Form {
                scale,
                dpi: (scale * 96.0).round() as u32,
            }
        }

        pub fn scale(&self) -> f32 {
            self.scale
        }

        pub fn px(&self, v: i32) -> i32 {
            (v as f32 * self.scale).round() as i32
        }

        #[allow(clippy::too_many_arguments)]
        fn control(
            &self,
            parent: HWND,
            class: PCWSTR,
            text: &str,
            style: u32,
            ex: u32,
            r: (i32, i32, i32, i32),
            id: u16,
            bold: bool,
        ) -> HWND {
            let t = wide(text);
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(ex),
                    class,
                    PCWSTR(t.as_ptr()),
                    WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style),
                    self.px(r.0),
                    self.px(r.1),
                    self.px(r.2),
                    self.px(r.3),
                    Some(parent),
                    Some(HMENU(id as usize as *mut _)),
                    None,
                    None,
                )
            }
            .unwrap_or_default();
            unsafe {
                SendMessageW(
                    hwnd,
                    WM_SETFONT,
                    Some(WPARAM(font(self.dpi, bold).0 as usize)),
                    Some(LPARAM(1)),
                );
            }
            hwnd
        }

        #[allow(clippy::too_many_arguments)]
        pub fn label(&self, p: HWND, text: &str, x: i32, y: i32, w: i32, h: i32, id: u16, bold: bool) -> HWND {
            self.control(p, w!("STATIC"), text, SS_NOPREFIX, 0, (x, y, w, h), id, bold)
        }

        #[allow(clippy::too_many_arguments)]
        pub fn button(&self, p: HWND, text: &str, x: i32, y: i32, w: i32, h: i32, id: u16, default: bool) -> HWND {
            let style = WS_TABSTOP_ | if default { BS_DEFPUSHBUTTON } else { 0 };
            self.control(p, w!("BUTTON"), text, style, 0, (x, y, w, h), id, false)
        }

        #[allow(clippy::too_many_arguments)]
        pub fn checkbox(&self, p: HWND, text: &str, x: i32, y: i32, w: i32, h: i32, id: u16, on: bool) -> HWND {
            let c = self.control(
                p,
                w!("BUTTON"),
                text,
                WS_TABSTOP_ | BS_AUTOCHECKBOX | BS_MULTILINE,
                0,
                (x, y, w, h),
                id,
                false,
            );
            set_check(c, on);
            c
        }

        #[allow(clippy::too_many_arguments)]
        pub fn edit(&self, p: HWND, text: &str, x: i32, y: i32, w: i32, h: i32, id: u16, secret: bool) -> HWND {
            let style = WS_TABSTOP_ | WS_BORDER_ | ES_AUTOHSCROLL | if secret { ES_PASSWORD } else { 0 };
            self.control(p, w!("EDIT"), text, style, 0, (x, y, w, h), id, false)
        }

        #[allow(clippy::too_many_arguments)]
        pub fn text_box(&self, p: HWND, text: &str, x: i32, y: i32, w: i32, h: i32, id: u16) -> HWND {
            let style = WS_TABSTOP_ | WS_BORDER_ | WS_VSCROLL_ | ES_MULTILINE | 0x0800; // ES_READONLY
            self.control(p, w!("EDIT"), text, style, 0, (x, y, w, h), id, false)
        }

        pub fn listbox(&self, p: HWND, x: i32, y: i32, w: i32, h: i32, id: u16) -> HWND {
            let style = WS_TABSTOP_ | WS_BORDER_ | WS_VSCROLL_ | LBS_NOTIFY | LBS_NOINTEGRALHEIGHT;
            self.control(p, w!("LISTBOX"), "", style, 0, (x, y, w, h), id, false)
        }

        pub fn combo(&self, p: HWND, x: i32, y: i32, w: i32, id: u16) -> HWND {
            let style = WS_TABSTOP_ | WS_VSCROLL_ | CBS_DROPDOWNLIST;
            self.control(p, w!("COMBOBOX"), "", style, 0, (x, y, w, 240), id, false)
        }
    }

    pub fn item(hwnd: HWND, id: u16) -> HWND {
        unsafe { GetDlgItem(Some(hwnd), id as i32) }.unwrap_or_default()
    }

    fn send(hwnd: HWND, msg: u32, wp: usize, lp: isize) -> isize {
        unsafe { SendMessageW(hwnd, msg, Some(WPARAM(wp)), Some(LPARAM(lp))) }.0
    }

    pub fn set_text(hwnd: HWND, text: &str) {
        let t = wide(text);
        let _ = unsafe { SetWindowTextW(hwnd, PCWSTR(t.as_ptr())) };
    }

    pub fn get_text(hwnd: HWND) -> String {
        let mut buf = vec![0u16; 4096];
        let n = unsafe { GetWindowTextW(hwnd, &mut buf) };
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }

    pub fn set_cue(hwnd: HWND, text: &str) {
        let t = wide(text);
        send(hwnd, EM_SETCUEBANNER, 1, t.as_ptr() as isize);
    }

    pub fn set_check(hwnd: HWND, on: bool) {
        send(hwnd, BM_SETCHECK, on as usize, 0);
    }

    pub fn checked(hwnd: HWND) -> bool {
        send(hwnd, BM_GETCHECK, 0, 0) == 1
    }

    pub fn combo_fill(hwnd: HWND, labels: &[String], selected: Option<usize>) {
        send(hwnd, CB_RESETCONTENT, 0, 0);
        for l in labels {
            let t = wide(l);
            send(hwnd, CB_ADDSTRING, 0, t.as_ptr() as isize);
        }
        send(hwnd, CB_SETCURSEL, selected.unwrap_or(usize::MAX), 0);
    }

    pub fn combo_selected(hwnd: HWND) -> Option<usize> {
        usize::try_from(send(hwnd, CB_GETCURSEL, 0, 0)).ok()
    }

    pub fn combo_select(hwnd: HWND, i: usize) {
        send(hwnd, CB_SETCURSEL, i, 0);
    }

    /// A drop-down's list is open.
    pub fn combo_dropped(hwnd: HWND) -> bool {
        send(hwnd, CB_GETDROPPEDSTATE, 0, 0) != 0
    }

    /// `hwnd` has the keyboard focus.
    pub fn has_focus(hwnd: HWND) -> bool {
        !hwnd.is_invalid() && unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() } == hwnd
    }

    /// The control with the keyboard focus.
    pub fn focused() -> HWND {
        unsafe { windows::Win32::UI::Input::KeyboardAndMouse::GetFocus() }
    }

    pub fn set_focus(hwnd: HWND) {
        let _ = unsafe { windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(Some(hwnd)) };
    }

    pub fn list_clear(hwnd: HWND) {
        send(hwnd, LB_RESETCONTENT, 0, 0);
    }

    pub fn list_add(hwnd: HWND, text: &str) {
        let t = wide(text);
        send(hwnd, LB_ADDSTRING, 0, t.as_ptr() as isize);
    }

    pub fn list_select(hwnd: HWND, i: usize) {
        send(hwnd, LB_SETCURSEL, i, 0);
    }

    pub fn list_selected(hwnd: HWND) -> Option<usize> {
        usize::try_from(send(hwnd, LB_GETCURSEL, 0, 0)).ok()
    }

    pub fn show(hwnd: HWND, on: bool) {
        let _ = unsafe { ShowWindow(hwnd, if on { SW_SHOW } else { SW_HIDE }) };
    }

    pub fn invalidate(hwnd: HWND) {
        let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
    }

    /// Closes after the current message (never while a page is running).
    pub fn close(hwnd: HWND) {
        let _ = unsafe { PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }

    pub fn client_rect(hwnd: HWND) -> RECT {
        let mut r = RECT::default();
        let _ = unsafe { GetClientRect(hwnd, &mut r) };
        r
    }

    /// A window handle kept as an integer that still names a window.
    pub fn live(raw: isize) -> Option<HWND> {
        let h = HWND(raw as *mut _);
        (raw != 0 && unsafe { IsWindow(Some(h)) }.as_bool()).then_some(h)
    }

    pub fn bring_forward(hwnd: HWND) {
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }

    /// Runs `f` on the page of `hwnd` if it is a `T`.
    pub fn with_page<T: Page>(hwnd: HWND, f: impl FnOnce(&mut T)) {
        let raw = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const Slot;
        if raw.is_null() {
            return;
        }
        // SAFETY: `raw` came from Rc::into_raw in open_window and the
        // window still holds that reference; this call holds its own.
        let slot: Rc<Slot> = unsafe {
            Rc::increment_strong_count(raw);
            Rc::from_raw(raw)
        };
        if let Ok(mut p) = slot.try_borrow_mut() {
            let any: &mut dyn Any = &mut **p;
            if let Some(t) = any.downcast_mut::<T>() {
                f(t);
            }
        }
    }

    /// A Yes/No question whose default is No.
    /// A Yes/No question (No is the default), on top of other windows.
    pub fn confirm_box(parent: Option<HWND>, title: &str, text: &str) -> bool {
        let (t, c) = (wide(text), wide(title));
        let r = unsafe {
            MessageBoxW(
                parent,
                PCWSTR(t.as_ptr()),
                PCWSTR(c.as_ptr()),
                // On top and in front: a question raised when a download
                // ends may come while the user works in another app.
                MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2 | MB_TOPMOST | MB_SETFOREGROUND,
            )
        };
        r == IDYES
    }

    /// Creates a top-level page window of `w` x `h` DIPs (client area),
    /// centred on `parent` or the screen, hidden from screen capture unless
    /// the user lets the model see Freefall, and registered as our own.
    pub fn open_window(
        parent: Option<HWND>,
        title: &str,
        w: i32,
        h: i32,
        see_freefall: bool,
        page: Box<dyn Page>,
        build: &mut dyn FnMut(HWND, &Form),
    ) -> Result<HWND, String> {
        register()?;
        let slot: *const Slot = Rc::into_raw(Rc::new(RefCell::new(page)));
        let t = wide(title);
        let style = WINDOW_STYLE(WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_CLIPCHILDREN.0);
        let hwnd = match unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(WS_EX_CONTROLPARENT.0),
                CLASS,
                PCWSTR(t.as_ptr()),
                style,
                CW_USEDEFAULT,
                CW_USEDEFAULT,
                w,
                h,
                parent,
                None,
                None,
                Some(slot.cast()),
            )
        } {
            Ok(h) => h,
            Err(e) => {
                // WM_NCCREATE never stored it: free it here.
                drop(unsafe { Rc::from_raw(slot) });
                return Err(format!("could not open {title}: {e}"));
            }
        };
        let affinity = if see_freefall { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
        let _ = unsafe { SetWindowDisplayAffinity(hwnd, affinity) };
        freefall_windows::own_windows::register(hwnd.0 as isize, false);
        OPEN_PAGES.with(|o| o.borrow_mut().push(hwnd.0 as isize));
        let d = dpi(hwnd);
        let form = Form {
            scale: d as f32 / 96.0,
            dpi: d,
        };
        let mut r = RECT {
            left: 0,
            top: 0,
            right: form.px(w),
            bottom: form.px(h),
        };
        let _ = unsafe { AdjustWindowRectEx(&mut r, style, false, WS_EX_CONTROLPARENT) };
        let (ow, oh) = (r.right - r.left, r.bottom - r.top);
        let (x, y) = place_window(parent, ow, oh);
        let _ = unsafe { SetWindowPos(hwnd, None, x, y, ow, oh, SWP_NOZORDER) };
        build(hwnd, &form);
        let _ = unsafe { ShowWindow(hwnd, SW_SHOW) };
        let _ = unsafe { SetForegroundWindow(hwnd) };
        Ok(hwnd)
    }

    /// Where a window of `ow` x `oh` pixels opens: centred on a visible
    /// parent with a real size, else on the work area of the monitor the
    /// cursor is on (the app's own window is hidden and 0 x 0), and kept
    /// inside that monitor's work area.
    fn place_window(parent: Option<HWND>, ow: i32, oh: i32) -> (i32, i32) {
        use windows::Win32::Foundation::POINT;
        use windows::Win32::Graphics::Gdi::{
            GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
        };
        let mut parent_rect = None;
        if let Some(p) = parent {
            let mut pr = RECT::default();
            let shown = unsafe { IsWindowVisible(p) }.as_bool();
            if shown && unsafe { GetWindowRect(p, &mut pr) }.is_ok() {
                parent_rect = Some(pr);
            }
        }
        let parent_rect = parent_rect.filter(|r| r.right - r.left > 0 && r.bottom - r.top > 0);
        let monitor = match (parent_rect, parent) {
            (Some(_), Some(p)) => unsafe { MonitorFromWindow(p, MONITOR_DEFAULTTONEAREST) },
            _ => {
                let mut pt = POINT::default();
                let _ = unsafe { GetCursorPos(&mut pt) };
                unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) }
            }
        };
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let work = if unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            info.rcWork
        } else {
            RECT {
                left: 0,
                top: 0,
                right: unsafe { GetSystemMetrics(SM_CXSCREEN) },
                bottom: unsafe { GetSystemMetrics(SM_CYSCREEN) },
            }
        };
        let area = parent_rect.unwrap_or(work);
        let r = super::centre_in(
            (area.left, area.top, area.right, area.bottom),
            (work.left, work.top, work.right, work.bottom),
            ow,
            oh,
        );
        (r.0, r.1)
    }

    /// [`open_window`] as a modal: the parent is disabled and a message loop
    /// runs until the page window closes (Tab, Enter and Esc work through
    /// IsDialogMessage). A WM_QUIT seen here is posted again for the app.
    pub fn run_modal(
        parent: Option<HWND>,
        title: &str,
        w: i32,
        h: i32,
        see_freefall: bool,
        page: Box<dyn Page>,
        build: &mut dyn FnMut(HWND, &Form),
    ) -> Result<(), String> {
        let hwnd = open_window(parent, title, w, h, see_freefall, page, build)?;
        if let Some(p) = parent {
            enable(p, false);
        }
        let mut msg = MSG::default();
        while unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            let r = unsafe { GetMessageW(&mut msg, None, 0, 0) };
            if r.0 == 0 {
                unsafe { PostQuitMessage(msg.wParam.0 as i32) };
                break;
            }
            if r.0 == -1 {
                break;
            }
            if !unsafe { IsDialogMessageW(hwnd, &msg) }.as_bool() {
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        if let Some(p) = parent {
            enable(p, true);
            let _ = unsafe { SetForegroundWindow(p) };
        }
        if unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        Ok(())
    }

    /// Keyboard navigation for the page windows that are not modal
    /// (Settings, History, onboarding): the app's message loop calls this
    /// for every message and skips Translate/Dispatch when it returns true.
    /// Tab moves between controls, Enter presses the default button, Esc
    /// closes.
    pub fn page_message(msg: &MSG) -> bool {
        let pages = OPEN_PAGES.with(|o| o.borrow().clone());
        for raw in pages {
            let page = HWND(raw as *mut _);
            let ours = msg.hwnd == page || unsafe { IsChild(page, msg.hwnd) }.as_bool();
            if ours && unsafe { IsDialogMessageW(page, msg) }.as_bool() {
                return true;
            }
        }
        false
    }

    /// GDI drawing in DIPs.
    pub struct Painter {
        hdc: HDC,
        scale: f32,
    }

    fn colorref(rgb: u32) -> COLORREF {
        COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
    }

    impl Painter {
        pub fn new(hdc: HDC, scale: f32) -> Self {
            unsafe { SetBkMode(hdc, TRANSPARENT) };
            Painter { hdc, scale }
        }

        pub fn px(&self, v: i32) -> i32 {
            (v as f32 * self.scale).round() as i32
        }

        pub fn pxf(&self, v: f64) -> i32 {
            (v * self.scale as f64).round() as i32
        }

        pub fn fill(&mut self, r: RECT, rgb: u32) {
            unsafe {
                let b: HBRUSH = CreateSolidBrush(colorref(rgb));
                FillRect(self.hdc, &r, b);
                let _ = DeleteObject(HGDIOBJ(b.0));
            }
        }

        /// Light fill with diagonal stripes (time spent waiting).
        pub fn hatch(&mut self, r: RECT, rgb: u32) {
            let light = {
                let mix = |c: u32| (c + 3 * 0xFF) / 4;
                (mix((rgb >> 16) & 0xFF) << 16) | (mix((rgb >> 8) & 0xFF) << 8) | mix(rgb & 0xFF)
            };
            self.fill(r, light);
            unsafe {
                let b = CreateHatchBrush(HS_BDIAGONAL, colorref(rgb));
                FillRect(self.hdc, &r, b);
                let _ = DeleteObject(HGDIOBJ(b.0));
            }
        }

        fn draw(&mut self, text: &str, mut r: RECT, rgb: u32, bold: bool, format: DRAW_TEXT_FORMAT) {
            let dpi = (self.scale * 96.0).round() as u32;
            let mut t: Vec<u16> = text.encode_utf16().collect();
            unsafe {
                let old = SelectObject(self.hdc, HGDIOBJ(font(dpi, bold).0));
                SetTextColor(self.hdc, colorref(rgb));
                DrawTextW(self.hdc, &mut t, &mut r, format | DT_NOPREFIX);
                SelectObject(self.hdc, old);
            }
        }

        #[allow(clippy::too_many_arguments)]
        pub fn text(&mut self, text: &str, l: i32, t: i32, r: i32, b: i32, rgb: u32, bold: bool) {
            let rect = RECT {
                left: l,
                top: t,
                right: r,
                bottom: b,
            };
            self.draw(text, rect, rgb, bold, DT_WORDBREAK | DT_END_ELLIPSIS);
        }

        #[allow(clippy::too_many_arguments)]
        pub fn text_right(&mut self, text: &str, l: i32, t: i32, r: i32, b: i32, rgb: u32, bold: bool) {
            let rect = RECT {
                left: l,
                top: t,
                right: r,
                bottom: b,
            };
            self.draw(text, rect, rgb, bold, DT_RIGHT);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::centre_in;

    #[test]
    fn page_windows_open_on_screen() {
        let work = (0, 0, 1920, 1040);
        // The app's hidden 0 x 0 window is no parent: the work area is.
        assert_eq!(centre_in(work, work, 800, 600), (560, 220));
        // A parent near the left edge: kept inside, never half off screen.
        assert_eq!(centre_in((-100, 10, 100, 210), work, 800, 600), (0, 0));
        assert_eq!(centre_in((1900, 1000, 1920, 1040), work, 800, 600), (1120, 440));
        // A monitor left of the primary one.
        let left = (-1280, 0, 0, 984);
        assert_eq!(centre_in(left, left, 600, 400), (-940, 292));
        // Larger than the work area: the title bar stays reachable.
        assert_eq!(centre_in(work, work, 2400, 1400), (0, 0));
    }
}
