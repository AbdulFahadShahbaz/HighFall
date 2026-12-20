//! Win32 side of the overlay (F24, F25): layered, top-most, click-through,
//! never-activating windows fed with premultiplied BGRA through
//! `UpdateLayeredWindow` from a 32-bit DIB, kept out of screen captures
//! with `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` from creation,
//! registered with `own_windows` so Drive never clicks them; monitors and
//! their DPI; the pointer; reduced motion and high contrast; GDI text as a
//! coverage mask; and a per-window timer that drives the overlay's tick.
//!
//! The app is per-monitor DPI aware v2 (app.manifest), so every coordinate
//! here is a physical virtual-screen pixel.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Weak;

use freefall_windows::own_windows;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    AC_SRC_ALPHA, AC_SRC_OVER, ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CLIP_DEFAULT_PRECIS, CreateCompatibleDC, CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, EnumDisplayMonitors, GetDC, GetMonitorInfoW, GetTextExtentPoint32W,
    HBITMAP, HDC, HFONT, HGDIOBJ, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    OUT_DEFAULT_PRECIS, ReleaseDC, SelectObject, SetBkMode, SetTextColor, TRANSPARENT, TextOutW,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Input::{GetCurrentInputMessageSource, IMO_INJECTED, INPUT_MESSAGE_SOURCE};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GA_ROOT, GWL_EXSTYLE, GetAncestor, GetCursorPos,
    GetMessageExtraInfo, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, HTCLIENT, IDC_ARROW, KillTimer,
    LoadCursorW, MA_NOACTIVATE, RegisterClassExW, SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SW_HIDE,
    SW_SHOWNOACTIVATE, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SetTimer, SetWindowDisplayAffinity, SetWindowLongPtrW,
    ShowWindow, SystemParametersInfoW, ULW_ALPHA, UpdateLayeredWindow, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
    WINDOW_EX_STYLE, WM_DISPLAYCHANGE, WM_DPICHANGED, WM_LBUTTONDOWN, WM_MOUSEACTIVATE, WM_NCHITTEST, WM_TIMER,
    WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
    WindowFromPoint,
};
use windows::core::{PCWSTR, w};

use super::render::{Canvas, Mask, TextRaster};

const CLASS: PCWSTR = w!("FreefallOverlay");
const TIMER_ID: usize = 1;

/// A click the user made on an overlay window that takes clicks (the
/// pill): global pixels, and whether Windows says it was injected.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Click {
    pub hwnd: isize,
    pub x: f64,
    pub y: f64,
    pub injected: bool,
}

/// Something the window's timer drives (the overlay).
pub trait Ticker {
    /// Advance one frame; returns the next timer interval in ms.
    fn tick(&mut self) -> u32;
}

/// A window's ticker and its current period.
type TickerEntry = (Weak<RefCell<dyn Ticker>>, u32);

thread_local! {
    static DISPLAY_CHANGED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CLICKS: RefCell<Vec<Click>> = const { RefCell::new(Vec::new()) };
    static TICKERS: RefCell<HashMap<isize, TickerEntry>> = RefCell::new(HashMap::new());
}

/// Displays were added, removed or changed resolution or scale since the
/// last call (WM_DISPLAYCHANGE or WM_DPICHANGED on a window of this
/// thread; the overlay re-reads the monitors and keeps its windows when
/// nothing changed).
pub fn take_display_changed() -> bool {
    DISPLAY_CHANGED.with(|d| d.replace(false))
}

/// Clicks since the last call (this thread's overlay windows).
pub fn take_clicks() -> Vec<Click> {
    CLICKS.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

fn hwnd_of(h: isize) -> HWND {
    HWND(h as *mut core::ffi::c_void)
}

/// Whether the message being handled now was posted by software: Windows'
/// input source, our own SendInput tag, or the agent acting just now.
fn current_input_injected() -> bool {
    let mut src = INPUT_MESSAGE_SOURCE::default();
    // SAFETY: valid out pointer; only meaningful inside an input message,
    // which is where this is called.
    let by_os = unsafe { GetCurrentInputMessageSource(&mut src) }.is_ok() && src.originId == IMO_INJECTED;
    // SAFETY: reads this thread's last input message's extra info.
    let extra = unsafe { GetMessageExtraInfo() }.0 as i64;
    let now = freefall_windows::injected::now_ms();
    by_os || extra == freefall_client_core::safety::EVENT_TAG || freefall_windows::injected::recently_acting(now, 300)
}

/// The window procedure: a panic in a handler is caught and noted
/// (app.log) and the message gets the default handling, instead of
/// aborting the whole app.
unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    crate::system::crash_log::guard(
        "the companion overlay",
        // SAFETY: the default handling of the message being handled.
        || unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
        // SAFETY: as called by the system, on this thread.
        || unsafe { wndproc_body(hwnd, msg, wp, lp) },
    )
}

unsafe fn wndproc_body(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Never take focus from the app the user works in.
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_NCHITTEST => LRESULT(HTCLIENT as isize),
        WM_LBUTTONDOWN => {
            let (cx, cy) = ((lp.0 & 0xFFFF) as i16 as i32, ((lp.0 >> 16) & 0xFFFF) as i16 as i32);
            let mut r = RECT::default();
            // SAFETY: `hwnd` is the window this procedure serves; `r` is a
            // valid out pointer.
            let _ = unsafe { GetWindowRect(hwnd, &mut r) };
            let click = Click {
                hwnd: hwnd.0 as isize,
                x: (r.left + cx) as f64,
                y: (r.top + cy) as f64,
                injected: current_input_injected(),
            };
            CLICKS.with(|c| c.borrow_mut().push(click));
            run_ticker(hwnd);
            LRESULT(0)
        }
        WM_DISPLAYCHANGE | WM_DPICHANGED => {
            DISPLAY_CHANGED.with(|d| d.set(true));
            // SAFETY: the default handling of these broadcasts.
            unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_TIMER if wp.0 == TIMER_ID => {
            run_ticker(hwnd);
            LRESULT(0)
        }
        // SAFETY: the default procedure for every other message.
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

fn run_ticker(hwnd: HWND) {
    let key = hwnd.0 as isize;
    let Some((weak, last)) = TICKERS.with(|t| t.borrow().get(&key).cloned()) else {
        return;
    };
    let Some(rc) = weak.upgrade() else {
        TICKERS.with(|t| t.borrow_mut().remove(&key));
        return;
    };
    // Busy (the app is inside an overlay call that pumped messages): skip.
    let Ok(mut t) = rc.try_borrow_mut() else { return };
    let next = t.tick().max(8);
    drop(t);
    if next != last {
        TICKERS.with(|t| {
            if let Some(e) = t.borrow_mut().get_mut(&key) {
                e.1 = next;
            }
        });
        // SAFETY: re-arms this window's timer with a new period.
        unsafe { SetTimer(Some(hwnd), TIMER_ID, next, None) };
    }
}

/// Drive `ticker` from `hwnd`'s timer every `ms` (it sets its own pace).
pub fn start_ticker(hwnd: isize, ticker: Weak<RefCell<dyn Ticker>>, ms: u32) {
    TICKERS.with(|t| t.borrow_mut().insert(hwnd, (ticker, ms)));
    // SAFETY: a thread timer on our own window; WM_TIMER comes through the
    // UI thread's message loop.
    unsafe { SetTimer(Some(hwnd_of(hwnd)), TIMER_ID, ms, None) };
}

fn register_class() -> Result<(), String> {
    thread_local!(static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) });
    if DONE.with(|d| d.get()) {
        return Ok(());
    }
    // SAFETY: plain class registration with a static name and procedure.
    unsafe {
        let inst = GetModuleHandleW(PCWSTR::null()).map_err(|e| e.to_string())?;
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: inst.into(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        // 0 is also returned when the class exists (another overlay on this
        // thread registered it first): creation below tells.
        RegisterClassExW(&wc);
    }
    DONE.with(|d| d.set(true));
    Ok(())
}

/// A 32-bit top-down DIB selected into a memory DC.
struct Dib {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: usize,
    h: usize,
}

impl Dib {
    fn new(w: usize, h: usize) -> Result<Dib, String> {
        let bi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: a DIB section for a memory DC; `bits` receives its pixels,
        // owned by the bitmap until DeleteObject in Drop.
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err("CreateCompatibleDC failed".into());
            }
            let bmp = match CreateDIBSection(Some(dc), &bi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !bits.is_null() => b,
                _ => {
                    let _ = DeleteDC(dc);
                    return Err("CreateDIBSection failed".into());
                }
            };
            let old = SelectObject(dc, bmp.into());
            Ok(Dib {
                dc,
                bmp,
                old,
                bits: bits as *mut u32,
                w,
                h,
            })
        }
    }

    fn pixels(&mut self) -> &mut [u32] {
        // SAFETY: the DIB holds w*h 32-bit pixels at `bits` for its lifetime.
        unsafe { std::slice::from_raw_parts_mut(self.bits, self.w * self.h) }
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        // SAFETY: undo SelectObject, then free what Dib::new created.
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

/// One layered overlay window.
pub struct LayeredWindow {
    hwnd: HWND,
    dib: Option<Dib>,
    click_through: bool,
    shown: bool,
    excluded: bool,
}

impl LayeredWindow {
    /// A hidden layered window, top-most, never activated, click-through
    /// (`click_through`), out of captures unless `visible_to_capture`.
    pub fn create(name: &str, visible_to_capture: bool) -> Result<LayeredWindow, String> {
        register_class()?;
        let title: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
        // SAFETY: creates a popup of our registered class; `title` outlives
        // the call.
        let hwnd = unsafe {
            let inst = GetModuleHandleW(PCWSTR::null()).map_err(|e| e.to_string())?;
            CreateWindowExW(
                ex,
                CLASS,
                PCWSTR(title.as_ptr()),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(inst.into()),
                None,
            )
            .map_err(|e| format!("overlay window: {e}"))?
        };
        own_windows::register(hwnd.0 as isize, true);
        let mut w = LayeredWindow {
            hwnd,
            dib: None,
            click_through: true,
            shown: false,
            excluded: false,
        };
        // Before it is ever shown, so no capture sees it.
        w.set_visible_to_capture(visible_to_capture)?;
        Ok(w)
    }

    pub fn hwnd(&self) -> isize {
        self.hwnd.0 as isize
    }

    /// WDA_EXCLUDEFROMCAPTURE (Windows 10 2004+) or WDA_NONE. Before 2004
    /// the call fails (or shows black): the error says so.
    pub fn set_visible_to_capture(&mut self, visible: bool) -> Result<(), String> {
        let affinity = if visible { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
        // SAFETY: our own window.
        unsafe { SetWindowDisplayAffinity(self.hwnd, affinity) }
            .map_err(|e| format!("SetWindowDisplayAffinity: {e} (needs Windows 10 2004 or later)"))?;
        self.excluded = !visible;
        Ok(())
    }

    pub fn excluded_from_capture(&self) -> bool {
        self.excluded
    }

    /// Clicks pass through (WS_EX_TRANSPARENT) or land on this window.
    pub fn set_click_through(&mut self, through: bool) {
        if through == self.click_through {
            return;
        }
        // SAFETY: toggles one extended style bit on our own window.
        unsafe {
            let ex = WINDOW_EX_STYLE(GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32);
            let ex = if through {
                ex | WS_EX_TRANSPARENT
            } else {
                ex & !WS_EX_TRANSPARENT
            };
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex.0 as isize);
        }
        self.click_through = through;
    }

    /// Show `canvas` with its top-left at global (x, y).
    pub fn present(&mut self, canvas: &Canvas, x: i32, y: i32) -> Result<(), String> {
        if canvas.w == 0 || canvas.h == 0 {
            self.hide();
            return Ok(());
        }
        if self.dib.as_ref().is_none_or(|d| d.w != canvas.w || d.h != canvas.h) {
            self.dib = None;
            self.dib = Some(Dib::new(canvas.w, canvas.h)?);
        }
        let Some(dib) = self.dib.as_mut() else { return Ok(()) };
        dib.pixels().copy_from_slice(&canvas.px);
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        let (pos, size, src) = (
            POINT { x, y },
            SIZE {
                cx: canvas.w as i32,
                cy: canvas.h as i32,
            },
            POINT { x: 0, y: 0 },
        );
        // SAFETY: our window, a screen DC released below, and the DIB's DC.
        unsafe {
            let screen = GetDC(None);
            let r = UpdateLayeredWindow(
                self.hwnd,
                Some(screen),
                Some(&pos),
                Some(&size),
                Some(dib.dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            ReleaseDC(None, screen);
            r.map_err(|e| format!("UpdateLayeredWindow: {e}"))?;
            if !self.shown {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.shown = true;
            }
        }
        Ok(())
    }

    pub fn hide(&mut self) {
        if self.shown {
            // SAFETY: our own window.
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
            self.shown = false;
        }
    }

    pub fn shown(&self) -> bool {
        self.shown
    }
}

impl Drop for LayeredWindow {
    fn drop(&mut self) {
        let h = self.hwnd.0 as isize;
        own_windows::unregister(h);
        TICKERS.with(|t| t.borrow_mut().remove(&h));
        self.dib = None;
        // SAFETY: our own window, destroyed on the thread that made it.
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER_ID);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

/// One display: its rect and DPI scale (1.0 at 96 dpi).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MonitorInfo {
    pub rect: [i32; 4],
    pub scale: f64,
}

fn monitor_scale(m: HMONITOR) -> f64 {
    let (mut x, mut y) = (96u32, 96u32);
    // SAFETY: valid out pointers; a monitor from the system.
    if unsafe { GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y) }.is_ok() && x > 0 {
        x as f64 / 96.0
    } else {
        1.0
    }
}

unsafe extern "system" fn enum_monitor(m: HMONITOR, _dc: HDC, _r: *mut RECT, data: LPARAM) -> windows::core::BOOL {
    // SAFETY: `data` is the Vec passed by `monitors` for this call only.
    let out = unsafe { &mut *(data.0 as *mut Vec<MonitorInfo>) };
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: valid MONITORINFO with its size set.
    if unsafe { GetMonitorInfoW(m, &mut mi) }.as_bool() {
        let r = mi.rcMonitor;
        out.push(MonitorInfo {
            rect: [r.left, r.top, r.right - r.left, r.bottom - r.top],
            scale: monitor_scale(m),
        });
    }
    true.into()
}

/// Every display, in physical pixels.
pub fn monitors() -> Vec<MonitorInfo> {
    let mut out: Vec<MonitorInfo> = vec![];
    // SAFETY: the callback only writes into `out`, which outlives the call.
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(enum_monitor), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// The DPI scale of the display at a global point.
pub fn scale_at(p: (f64, f64)) -> f64 {
    // SAFETY: MonitorFromPoint always returns a monitor with NEAREST.
    let m = unsafe {
        MonitorFromPoint(
            POINT {
                x: p.0 as i32,
                y: p.1 as i32,
            },
            MONITOR_DEFAULTTONEAREST,
        )
    };
    monitor_scale(m)
}

pub fn cursor_pos() -> (f64, f64) {
    let mut p = POINT::default();
    // SAFETY: valid out pointer.
    let _ = unsafe { GetCursorPos(&mut p) };
    (p.x as f64, p.y as f64)
}

/// Settings > Accessibility > Animation effects off.
pub fn reduce_motion() -> bool {
    let mut on = windows::core::BOOL(1);
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut on as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    ok && !on.as_bool()
}

pub fn high_contrast() -> bool {
    let mut hc = HIGHCONTRASTW {
        cbSize: size_of::<HIGHCONTRASTW>() as u32,
        ..Default::default()
    };
    // SAFETY: SPI_GETHIGHCONTRAST fills a HIGHCONTRASTW with its size set.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            hc.cbSize,
            Some(&mut hc as *mut _ as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    ok && (hc.dwFlags & HCF_HIGHCONTRASTON).0 != 0
}

/// The top-level window (not ours) under a global point: what a drawing
/// follows. Safe from any thread.
pub fn window_at(p: (f64, f64)) -> Option<isize> {
    // SAFETY: read-only window manager queries.
    unsafe {
        let h = WindowFromPoint(POINT {
            x: p.0 as i32,
            y: p.1 as i32,
        });
        if h.is_invalid() {
            return None;
        }
        let root = GetAncestor(h, GA_ROOT);
        let root = if root.is_invalid() { h } else { root };
        let mut pid = 0u32;
        GetWindowThreadProcessId(root, Some(&mut pid));
        let id = root.0 as isize;
        (pid != own_windows::own_pid() && !own_windows::is_own(id)).then_some(id)
    }
}

/// GDI text as coverage: grey anti-aliasing (not ClearType, whose colour
/// fringes would show on a transparent layer), drawn white on black and
/// read back as alpha.
pub struct GdiText {
    dc: HDC,
    fonts: RefCell<HashMap<(u32, bool), HFONT>>,
}

impl GdiText {
    pub fn new() -> Result<GdiText, String> {
        // SAFETY: a memory DC for measuring, freed in Drop.
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.is_invalid() {
            return Err("CreateCompatibleDC failed".into());
        }
        Ok(GdiText {
            dc,
            fonts: RefCell::new(HashMap::new()),
        })
    }

    fn font(&self, px: f64, bold: bool) -> HFONT {
        let key = ((px * 4.0).round() as u32, bold);
        *self.fonts.borrow_mut().entry(key).or_insert_with(|| {
            // SAFETY: creates a font object, freed in Drop.
            unsafe {
                CreateFontW(
                    -(px.round() as i32).max(1),
                    0,
                    0,
                    0,
                    if bold { 600 } else { 400 },
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    ANTIALIASED_QUALITY,
                    DEFAULT_PITCH.0 as u32,
                    w!("Segoe UI"),
                )
            }
        })
    }

    fn extent(&self, dc: HDC, s: &[u16]) -> (i32, i32) {
        let mut sz = SIZE::default();
        // SAFETY: valid DC with a font selected; `sz` is an out pointer.
        unsafe {
            let _ = GetTextExtentPoint32W(dc, s, &mut sz);
        }
        (sz.cx, sz.cy)
    }
}

impl TextRaster for GdiText {
    fn measure(&self, text: &str, px: f64, bold: bool) -> (f64, f64) {
        let s: Vec<u16> = text.encode_utf16().collect();
        let f = self.font(px, bold);
        // SAFETY: select our font into our DC, measure, restore.
        let (w, h) = unsafe {
            let old = SelectObject(self.dc, f.into());
            let e = self.extent(self.dc, &s);
            SelectObject(self.dc, old);
            e
        };
        (w as f64, h.max((px * 1.25) as i32) as f64)
    }

    fn raster(&self, text: &str, px: f64, bold: bool) -> Option<Mask> {
        let (w, h) = self.measure(text, px, bold);
        let (w, h) = (w.ceil() as usize + 2, h.ceil() as usize);
        if text.is_empty() || w <= 2 || h == 0 {
            return None;
        }
        let mut dib = Dib::new(w, h).ok()?;
        let s: Vec<u16> = text.encode_utf16().collect();
        // SAFETY: draw into our own DIB's DC with our font, then restore.
        unsafe {
            let old = SelectObject(dib.dc, self.font(px, bold).into());
            SetBkMode(dib.dc, TRANSPARENT);
            SetTextColor(dib.dc, COLORREF(0x00FF_FFFF));
            let _ = TextOutW(dib.dc, 1, 0, &s);
            SelectObject(dib.dc, old);
        }
        let data = dib.pixels().iter().map(|p| ((p >> 8) & 0xFF) as u8).collect();
        Some(Mask { w, h, data })
    }
}

impl Drop for GdiText {
    fn drop(&mut self) {
        // SAFETY: free the fonts and DC this object created.
        unsafe {
            for (_, f) in self.fonts.borrow_mut().drain() {
                let _ = DeleteObject(f.into());
            }
            let _ = DeleteDC(self.dc);
        }
    }
}
