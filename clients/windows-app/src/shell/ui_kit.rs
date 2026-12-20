//! The UI kit: native ComCtl32 v6 controls with the app's font, DPI
//! scaling, dark title bars, rounded corners and capture exclusion. Used by
//! the command box here and by the pages (P4) and the overlay's pill (P5).
//!
//! The arithmetic is pure; the controls are `#[cfg(windows)]`.
//!
//! A few Win32 functions whose `windows` crate features this crate does not
//! enable (Win32_System_Registry, Win32_UI_Controls) are declared here
//! directly against their system import libraries: RegGetValueW,
//! InitCommonControlsEx and SetWindowTheme.

/// `s` as UTF-16 with a terminating NUL, for Win32 string parameters.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16 up to the first NUL.
pub fn from_wide(w: &[u16]) -> String {
    let end = w.iter().position(|c| *c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

/// `px` device-independent pixels at `dpi` (96 = 100%), rounded like MulDiv.
pub fn scale(px: i32, dpi: u32) -> i32 {
    let d = dpi.max(1) as i64;
    let v = px as i64 * d;
    ((v + if v >= 0 { 48 } else { -48 }) / 96) as i32
}

/// A rectangle `[x, y, w, h]` scaled from DIPs to `dpi`.
pub fn scale_rect(r: [i32; 4], dpi: u32) -> [i32; 4] {
    r.map(|v| scale(v, dpi))
}

/// Point size to a LOGFONT height at `dpi` (negative: character height).
pub fn font_height(points: f32, dpi: u32) -> i32 {
    -((points * dpi.max(1) as f32 / 72.0).round() as i32)
}

/// Font sizes in points (Mac `Theme.Typography`, in Windows terms).
pub mod type_scale {
    pub const BODY: f32 = 10.0;
    pub const CALLOUT: f32 = 9.0;
    pub const CAPTION: f32 = 8.5;
    pub const HEADLINE: f32 = 10.0;
    pub const TITLE: f32 = 11.5;
}

/// Vertical layout in DIPs: rows placed top to bottom with gaps.
#[derive(Clone, Debug)]
pub struct Column {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub gap: i32,
}

impl Column {
    pub fn new(x: i32, y: i32, width: i32, gap: i32) -> Self {
        Column { x, y, width, gap }
    }

    /// The next row of height `h`: `[x, y, w, h]`.
    pub fn row(&mut self, h: i32) -> [i32; 4] {
        let r = [self.x, self.y, self.width, h];
        self.y += h + self.gap;
        r
    }

    /// The next row split into columns of the given widths (the last one
    /// takes what is left when its width is 0).
    pub fn split(&mut self, h: i32, widths: &[i32]) -> Vec<[i32; 4]> {
        let mut x = self.x;
        let mut out = Vec::with_capacity(widths.len());
        for (i, w) in widths.iter().enumerate() {
            let w = if *w == 0 && i + 1 == widths.len() {
                (self.x + self.width - x).max(0)
            } else {
                *w
            };
            out.push([x, self.y, w, h]);
            x += w + self.gap;
        }
        self.y += h + self.gap;
        out
    }

    pub fn skip(&mut self, h: i32) {
        self.y += h;
    }
}

#[cfg(windows)]
pub use win::*;

#[cfg(windows)]
mod win {
    use super::*;
    use std::ffi::c_void;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DWM_WINDOW_CORNER_PREFERENCE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
        DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{
        CLEARTYPE_QUALITY, CreateFontIndirectW, DEFAULT_CHARSET, DeleteObject, FW_NORMAL, FW_SEMIBOLD, HFONT, HGDIOBJ,
        LOGFONTW,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        BM_GETCHECK, BM_SETCHECK, BS_AUTOCHECKBOX, BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CB_ADDSTRING, CB_GETCURSEL,
        CB_RESETCONTENT, CB_SETCURSEL, CBS_DROPDOWNLIST, CreateWindowExW, ES_AUTOHSCROLL, ES_AUTOVSCROLL, ES_MULTILINE,
        ES_READONLY, GetWindowTextLengthW, GetWindowTextW, HMENU, MoveWindow, SendMessageW, SetWindowDisplayAffinity,
        SetWindowTextW, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WINDOW_EX_STYLE, WINDOW_STYLE, WM_SETFONT, WS_CHILD,
        WS_EX_CLIENTEDGE, WS_TABSTOP, WS_VISIBLE, WS_VSCROLL,
    };
    use windows::core::{BOOL, PCWSTR};

    // --- Functions declared here (their features are not enabled) ------

    #[repr(C)]
    struct InitCommonControlsExArgs {
        size: u32,
        icc: u32,
    }

    #[link(name = "comctl32")]
    unsafe extern "system" {
        fn InitCommonControlsEx(picce: *const InitCommonControlsExArgs) -> BOOL;
    }

    #[link(name = "uxtheme")]
    unsafe extern "system" {
        fn SetWindowTheme(hwnd: HWND, app_name: PCWSTR, id_list: PCWSTR) -> i32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(
            hkey: isize,
            sub_key: PCWSTR,
            value: PCWSTR,
            flags: u32,
            kind: *mut u32,
            data: *mut c_void,
            data_len: *mut u32,
        ) -> u32;
    }

    const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;
    const RRF_RT_REG_SZ: u32 = 0x0000_0002;

    /// A DWORD under HKEY_CURRENT_USER; None when missing or not a DWORD.
    pub fn reg_dword_hkcu(key: &str, value: &str) -> Option<u32> {
        let k = wide(key);
        let v = wide(value);
        let mut data = 0u32;
        let mut len = 4u32;
        // SAFETY: a read of one DWORD into a 4-byte buffer.
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(k.as_ptr()),
                PCWSTR(v.as_ptr()),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                &mut data as *mut u32 as *mut c_void,
                &mut len,
            )
        };
        (rc == 0).then_some(data)
    }

    /// A string under HKEY_CURRENT_USER.
    pub fn reg_string_hkcu(key: &str, value: &str) -> Option<String> {
        let k = wide(key);
        let v = wide(value);
        let mut buf = vec![0u16; 512];
        let mut len = (buf.len() * 2) as u32;
        // SAFETY: the buffer and its byte length match.
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PCWSTR(k.as_ptr()),
                PCWSTR(v.as_ptr()),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr() as *mut c_void,
                &mut len,
            )
        };
        (rc == 0).then(|| from_wide(&buf))
    }

    const ICC_STANDARD_CLASSES: u32 = 0x4000;
    const ICC_LISTVIEW_CLASSES: u32 = 0x0001;
    const ICC_BAR_CLASSES: u32 = 0x0004;
    const ICC_LINK_CLASS: u32 = 0x8000;

    /// Registers the ComCtl32 v6 classes (list view, trackbar, link). Once
    /// per process, on the UI thread, before the first window.
    pub fn init_common_controls() -> bool {
        let args = InitCommonControlsExArgs {
            size: std::mem::size_of::<InitCommonControlsExArgs>() as u32,
            icc: ICC_STANDARD_CLASSES | ICC_LISTVIEW_CLASSES | ICC_BAR_CLASSES | ICC_LINK_CLASS,
        };
        // SAFETY: a sized struct on the stack.
        unsafe { InitCommonControlsEx(&args).as_bool() }
    }

    /// The window's DPI scale (1.0 = 96 DPI).
    pub fn dpi_scale(hwnd: HWND) -> f32 {
        dpi(hwnd) as f32 / 96.0
    }

    /// The window's DPI (96 when unknown).
    pub fn dpi(hwnd: HWND) -> u32 {
        // SAFETY: a query on a window handle; 0 for an invalid one.
        let d = unsafe { GetDpiForWindow(hwnd) };
        if d == 0 { 96 } else { d }
    }

    /// The app's UI font (Segoe UI Variable, falling back to Segoe UI).
    /// Delete it with [`delete_font`] when the window goes.
    pub fn font(points: f32, bold: bool, dpi: u32) -> HFONT {
        let mut lf = LOGFONTW {
            lfHeight: font_height(points, dpi),
            lfWeight: if bold { FW_SEMIBOLD.0 as i32 } else { FW_NORMAL.0 as i32 },
            lfCharSet: DEFAULT_CHARSET,
            lfQuality: CLEARTYPE_QUALITY,
            ..Default::default()
        };
        let face: Vec<u16> = "Segoe UI Variable Text".encode_utf16().collect();
        lf.lfFaceName[..face.len()].copy_from_slice(&face);
        // SAFETY: a filled LOGFONTW; GDI picks Segoe UI when the face is missing.
        unsafe { CreateFontIndirectW(&lf) }
    }

    pub fn delete_font(f: HFONT) {
        if !f.is_invalid() {
            // SAFETY: a font we created and no longer select anywhere.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(f.0));
            }
        }
    }

    pub fn set_font(hwnd: HWND, f: HFONT) {
        // SAFETY: WM_SETFONT with redraw.
        unsafe {
            SendMessageW(hwnd, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
        }
    }

    /// A dark title bar and dark scroll bars and controls where Windows
    /// has them (Explorer's dark theme).
    pub fn apply_dark(hwnd: HWND, dark: bool) {
        let v = BOOL::from(dark);
        // SAFETY: a BOOL attribute; ignored on Windows versions without it.
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &v as *const _ as *const c_void,
                std::mem::size_of::<BOOL>() as u32,
            );
        }
        set_control_theme(hwnd, dark);
    }

    /// The visual style of one control: Explorer's dark theme or the default.
    pub fn set_control_theme(hwnd: HWND, dark: bool) {
        let name = wide(if dark { "DarkMode_Explorer" } else { "Explorer" });
        // SAFETY: a theme name that outlives the call.
        unsafe {
            SetWindowTheme(hwnd, PCWSTR(name.as_ptr()), PCWSTR::null());
        }
    }

    /// Windows 11 rounded corners for a popup.
    pub fn round_corners(hwnd: HWND) {
        let v: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
        // SAFETY: a 4-byte enum attribute; ignored before Windows 11.
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &v as *const _ as *const c_void,
                std::mem::size_of::<DWM_WINDOW_CORNER_PREFERENCE>() as u32,
            );
        }
    }

    /// Keeps our window out of screen captures (and so out of the frames
    /// the model sees) unless "Let the model see Freefall" is on. Call it
    /// right after CreateWindowExW, before the window is shown.
    pub fn exclude_from_capture(hwnd: HWND, see: bool) -> Result<(), String> {
        let affinity = if see { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
        // SAFETY: a top-level window of this process.
        unsafe { SetWindowDisplayAffinity(hwnd, affinity) }.map_err(|e| e.to_string())
    }

    /// One child control. `r` is `[x, y, w, h]` in physical pixels.
    pub fn control(parent: HWND, class: &str, text: &str, style: u32, ex_style: u32, id: u16, r: [i32; 4]) -> HWND {
        let c = wide(class);
        let t = wide(text);
        // SAFETY: a child window of `parent` with strings that outlive the call.
        unsafe {
            let inst = GetModuleHandleW(None).ok().map(|m| m.into());
            CreateWindowExW(
                WINDOW_EX_STYLE(ex_style),
                PCWSTR(c.as_ptr()),
                PCWSTR(t.as_ptr()),
                WINDOW_STYLE(style) | WS_CHILD | WS_VISIBLE,
                r[0],
                r[1],
                r[2],
                r[3],
                Some(parent),
                Some(HMENU(id as usize as *mut c_void)),
                inst,
                None,
            )
            .unwrap_or_default()
        }
    }

    pub fn button(parent: HWND, id: u16, text: &str, r: [i32; 4]) -> HWND {
        control(parent, "BUTTON", text, (WS_TABSTOP.0) | BS_PUSHBUTTON as u32, 0, id, r)
    }

    /// The button Enter presses.
    pub fn default_button(parent: HWND, id: u16, text: &str, r: [i32; 4]) -> HWND {
        control(parent, "BUTTON", text, WS_TABSTOP.0 | BS_DEFPUSHBUTTON as u32, 0, id, r)
    }

    /// A one-line field (or a read-only multi-line text with `multiline`).
    pub fn edit(parent: HWND, id: u16, text: &str, r: [i32; 4], multiline: bool) -> HWND {
        let style = if multiline {
            WS_TABSTOP.0 | WS_VSCROLL.0 | (ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY) as u32
        } else {
            WS_TABSTOP.0 | ES_AUTOHSCROLL as u32
        };
        control(parent, "EDIT", text, style, WS_EX_CLIENTEDGE.0, id, r)
    }

    const EM_SETCUEBANNER: u32 = 0x1501;

    /// The grey hint in an empty field ("Ask Freefall to do something").
    pub fn set_cue(edit: HWND, cue: &str) {
        let w = wide(cue);
        // SAFETY: the string outlives the synchronous message.
        unsafe {
            SendMessageW(
                edit,
                EM_SETCUEBANNER,
                Some(WPARAM(1)),
                Some(LPARAM(w.as_ptr() as isize)),
            );
        }
    }

    pub fn checkbox(parent: HWND, id: u16, text: &str, r: [i32; 4], checked: bool) -> HWND {
        let h = control(parent, "BUTTON", text, WS_TABSTOP.0 | BS_AUTOCHECKBOX as u32, 0, id, r);
        set_checked(h, checked);
        h
    }

    pub fn set_checked(h: HWND, on: bool) {
        // SAFETY: BM_SETCHECK on a check box.
        unsafe {
            SendMessageW(h, BM_SETCHECK, Some(WPARAM(on as usize)), None);
        }
    }

    pub fn is_checked(h: HWND) -> bool {
        // SAFETY: BM_GETCHECK on a check box.
        unsafe { SendMessageW(h, BM_GETCHECK, None, None).0 == 1 }
    }

    /// A drop-down list of `items` with `selected` chosen. `r[3]` is the
    /// height of the open list.
    pub fn combo(parent: HWND, id: u16, items: &[&str], selected: usize, r: [i32; 4]) -> HWND {
        let h = control(
            parent,
            "COMBOBOX",
            "",
            WS_TABSTOP.0 | WS_VSCROLL.0 | CBS_DROPDOWNLIST as u32,
            0,
            id,
            r,
        );
        set_combo_items(h, items, selected);
        h
    }

    pub fn set_combo_items(h: HWND, items: &[&str], selected: usize) {
        // SAFETY: combo box messages with strings that outlive each call.
        unsafe {
            SendMessageW(h, CB_RESETCONTENT, None, None);
            for it in items {
                let w = wide(it);
                SendMessageW(h, CB_ADDSTRING, None, Some(LPARAM(w.as_ptr() as isize)));
            }
            SendMessageW(h, CB_SETCURSEL, Some(WPARAM(selected)), None);
        }
    }

    pub fn combo_selection(h: HWND) -> Option<usize> {
        // SAFETY: CB_GETCURSEL; CB_ERR (-1) when nothing is selected.
        let i = unsafe { SendMessageW(h, CB_GETCURSEL, None, None).0 };
        (i >= 0).then_some(i as usize)
    }

    const TBS_HORZ: u32 = 0;
    const TBS_AUTOTICKS: u32 = 1;
    const TBM_SETPOS: u32 = 0x0400 + 5;
    const TBM_GETPOS: u32 = 0x0400;
    const TBM_SETRANGEMIN: u32 = 0x0400 + 7;
    const TBM_SETRANGEMAX: u32 = 0x0400 + 8;

    /// A slider from `min` to `max` at `pos` (needs [`init_common_controls`]).
    pub fn trackbar(parent: HWND, id: u16, min: i32, max: i32, pos: i32, r: [i32; 4]) -> HWND {
        let h = control(
            parent,
            "msctls_trackbar32",
            "",
            WS_TABSTOP.0 | TBS_HORZ | TBS_AUTOTICKS,
            0,
            id,
            r,
        );
        // SAFETY: trackbar messages on our control.
        unsafe {
            SendMessageW(h, TBM_SETRANGEMIN, Some(WPARAM(0)), Some(LPARAM(min as isize)));
            SendMessageW(h, TBM_SETRANGEMAX, Some(WPARAM(0)), Some(LPARAM(max as isize)));
            SendMessageW(h, TBM_SETPOS, Some(WPARAM(1)), Some(LPARAM(pos as isize)));
        }
        h
    }

    pub fn trackbar_pos(h: HWND) -> i32 {
        // SAFETY: TBM_GETPOS on a trackbar.
        unsafe { SendMessageW(h, TBM_GETPOS, None, None).0 as i32 }
    }

    const SS_LEFT: u32 = 0x0000;
    const SS_NOPREFIX: u32 = 0x0080;

    /// Static text (no '&' mnemonics).
    pub fn label(parent: HWND, id: u16, text: &str, r: [i32; 4]) -> HWND {
        control(parent, "STATIC", text, SS_LEFT | SS_NOPREFIX, 0, id, r)
    }

    const LVS_REPORT: u32 = 0x0001;
    const LVS_SINGLESEL: u32 = 0x0004;
    const LVS_SHOWSELALWAYS: u32 = 0x0008;
    const LVS_NOSORTHEADER: u32 = 0x8000;

    /// A report-style list view (needs [`init_common_controls`]); columns
    /// and rows are added with the LVM_* messages by its owner.
    pub fn listview(parent: HWND, id: u16, r: [i32; 4]) -> HWND {
        control(
            parent,
            "SysListView32",
            "",
            WS_TABSTOP.0 | LVS_REPORT | LVS_SINGLESEL | LVS_SHOWSELALWAYS | LVS_NOSORTHEADER,
            0,
            id,
            r,
        )
    }

    pub fn set_text(h: HWND, text: &str) {
        let w = wide(text);
        // SAFETY: the string outlives the call.
        unsafe {
            let _ = SetWindowTextW(h, PCWSTR(w.as_ptr()));
        }
    }

    pub fn get_text(h: HWND) -> String {
        // SAFETY: a buffer sized from GetWindowTextLengthW plus the NUL.
        unsafe {
            let n = GetWindowTextLengthW(h).max(0) as usize;
            let mut buf = vec![0u16; n + 1];
            let got = GetWindowTextW(h, &mut buf).max(0) as usize;
            String::from_utf16_lossy(&buf[..got.min(n)])
        }
    }

    /// Moves a control to `r` (physical pixels).
    pub fn place(h: HWND, r: [i32; 4]) {
        // SAFETY: a child window of ours.
        unsafe {
            let _ = MoveWindow(h, r[0], r[1], r[2], r[3], true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_and_scaling() {
        assert_eq!(wide("ab"), vec![97, 98, 0]);
        assert_eq!(from_wide(&[104, 105, 0, 120]), "hi");
        assert_eq!(from_wide(&[104, 105]), "hi");
        assert_eq!(scale(10, 96), 10);
        assert_eq!(scale(10, 144), 15);
        assert_eq!(scale(7, 120), 9); // 8.75 rounds up
        assert_eq!(scale(-7, 120), -9);
        assert_eq!(scale_rect([0, 4, 360, 40], 192), [0, 8, 720, 80]);
        assert_eq!(font_height(9.0, 96), -12);
        assert_eq!(font_height(9.0, 144), -18);
    }

    #[test]
    fn columns_lay_out_rows() {
        let mut c = Column::new(14, 12, 332, 8);
        assert_eq!(c.row(20), [14, 12, 332, 20]);
        assert_eq!(c.row(40), [14, 40, 332, 40]);
        let parts = c.split(24, &[100, 0]);
        assert_eq!(parts, vec![[14, 88, 100, 24], [122, 88, 224, 24]]);
        c.skip(10);
        assert_eq!(c.y, 130);
    }
}
