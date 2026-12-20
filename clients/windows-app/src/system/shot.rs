//! `freefall-app.exe --shot NAME` (F36): a picture of one of Freefall's own
//! windows (the command box, a settings pane, onboarding...) for the docs
//! and for review, as the Mac's DrawShotsCommand. Only this process's
//! windows are ever drawn: never another app, never the screen.
//!
//! P0's `--shot` path shows the page (P4) and then calls [`shot`]. The
//! window is drawn with PrintWindow(PW_RENDERFULLCONTENT), which also works
//! for a window behind others. PrintWindow needs the `windows` feature
//! `Win32_Storage_Xps`, which windows-app/Cargo.toml does not enable yet:
//! TODO(P0): enable it, then turn `cfg(any())` below into `cfg(windows)`
//! and `cfg(not(any()))` into `cfg(not(windows))`. Until then the window is
//! copied from its own device context with BitBlt, which is right for a
//! window in front (the `--shot` path brings it there). The PNG is encoded
//! with WIC.

use std::path::{Path, PathBuf};

/// The window of ours that `name` means: its title equals the name, else
/// the only one whose title contains it (case aside). Several: none.
pub fn pick_window(windows: &[(isize, String)], name: &str) -> Option<isize> {
    let q = name.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    if let Some((h, _)) = windows.iter().find(|(_, t)| t.trim().to_lowercase() == q) {
        return Some(*h);
    }
    let hits: Vec<isize> = windows
        .iter()
        .filter(|(_, t)| t.to_lowercase().contains(&q))
        .map(|(h, _)| *h)
        .collect();
    (hits.len() == 1).then(|| hits[0])
}

/// A file name for the picture of `name`: letters, digits, `-` and `_`.
pub fn file_name(name: &str) -> String {
    let s: String = name
        .trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let s = s.trim_matches('-').to_string();
    format!("{}.png", if s.is_empty() { "shot" } else { &s })
}

/// Where the picture goes: `out` itself, or `out/<name>.png` for a folder.
pub fn out_path(name: &str, out: &Path) -> PathBuf {
    let is_png = out.extension().is_some_and(|e| e.eq_ignore_ascii_case("png"));
    if out.is_dir() || !is_png {
        out.join(file_name(name))
    } else {
        out.to_path_buf()
    }
}

/// Draw Freefall's window `name` into a PNG at `out` (a file, or a folder).
pub fn shot(name: &str, out: &Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let own = freefall_windows::own_windows::own_pid();
        let mine: Vec<(isize, String)> = freefall_windows::win::probe::raw_windows()
            .into_iter()
            .filter(|w| w.pid == own && w.visible)
            .map(|w| (w.hwnd, freefall_windows::win::probe::title(w.hwnd)))
            .collect();
        let hwnd = pick_window(&mine, name).ok_or_else(|| format!("no Freefall window called \"{name}\""))?;
        let (w, h, bgra) = win::grab(hwnd)?;
        let png = win::encode_png(w, h, &bgra)?;
        let path = out_path(name, out);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("shot: {e}"))?;
        }
        std::fs::write(&path, png).map_err(|e| format!("shot: {e}"))
    }
    #[cfg(not(windows))]
    {
        let _ = (name, out);
        Err("--shot needs Windows".into())
    }
}

#[cfg(windows)]
pub mod win {
    use windows::Win32::Foundation::{HGLOBAL, HWND, RECT};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, CreateCompatibleBitmap, CreateCompatibleDC,
        DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDIBits, GetWindowDC, HDC, ReleaseDC, SRCCOPY, SelectObject,
    };
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA, IWICBitmapFrameEncode,
        IWICImagingFactory, WICBitmapEncoderNoCache,
    };
    use windows::Win32::System::Com::StructuredStorage::{CreateStreamOnHGlobal, IPropertyBag2};
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize, STATFLAG_NONAME,
        STATSTG, STREAM_SEEK_SET,
    };
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    use windows::core::GUID;

    /// The largest window drawn (pixels a side).
    const MAX_SIDE: i32 = 8192;

    #[cfg(windows)]
    fn print_window(hwnd: HWND, dc: HDC) -> bool {
        use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
        use windows::Win32::UI::WindowsAndMessaging::PW_RENDERFULLCONTENT;
        // SAFETY: a memory DC with a bitmap the window's size selected.
        unsafe { PrintWindow(hwnd, dc, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)) }.as_bool()
    }

    #[cfg(not(windows))]
    fn print_window(_hwnd: HWND, _dc: HDC) -> bool {
        false
    }

    /// The window's pixels, top-down BGRA, opaque.
    pub fn grab(hwnd: isize) -> Result<(u32, u32, Vec<u8>), String> {
        let hwnd = HWND(hwnd as *mut _);
        let mut r = RECT::default();
        // SAFETY: every GDI object made here is released before returning.
        unsafe {
            GetWindowRect(hwnd, &mut r).map_err(|e| format!("shot: {e}"))?;
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            if w <= 0 || h <= 0 || w > MAX_SIDE || h > MAX_SIDE {
                return Err(format!("shot: a {w}x{h} window"));
            }
            let src = GetWindowDC(Some(hwnd));
            if src.is_invalid() {
                return Err("shot: no window DC".into());
            }
            let mem = CreateCompatibleDC(Some(src));
            let bmp = CreateCompatibleBitmap(src, w, h);
            let old = SelectObject(mem, bmp.into());
            let drawn =
                print_window(hwnd, mem) || BitBlt(mem, 0, 0, w, h, Some(src), 0, 0, SRCCOPY | CAPTUREBLT).is_ok();
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut px = vec![0u8; w as usize * h as usize * 4];
            SelectObject(mem, old);
            let lines = GetDIBits(
                mem,
                bmp,
                0,
                h as u32,
                Some(px.as_mut_ptr().cast()),
                &mut info,
                DIB_RGB_COLORS,
            );
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            ReleaseDC(Some(hwnd), src);
            if !drawn || lines != h {
                return Err("shot: the window could not be drawn".into());
            }
            for p in px.chunks_exact_mut(4) {
                p[3] = 255;
            }
            Ok((w as u32, h as u32, px))
        }
    }

    /// PNG bytes for top-down BGRA pixels, through WIC.
    pub fn encode_png(w: u32, h: u32, bgra: &[u8]) -> Result<Vec<u8>, String> {
        let e = |what: &'static str| move |err: windows::core::Error| format!("shot: png {what}: {err}");
        if bgra.len() != w as usize * h as usize * 4 || w == 0 || h == 0 {
            return Err("shot: bad picture size".into());
        }
        // SAFETY: COM for this call (balanced when we started it); every
        // pointer is valid for its call.
        unsafe {
            let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
            let r = (|| {
                let factory: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(e("factory"))?;
                let stream = CreateStreamOnHGlobal(HGLOBAL::default(), true).map_err(e("stream"))?;
                let encoder = factory
                    .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
                    .map_err(e("encoder"))?;
                encoder
                    .Initialize(&stream, WICBitmapEncoderNoCache)
                    .map_err(e("init"))?;
                let mut frame: Option<IWICBitmapFrameEncode> = None;
                let mut props: Option<IPropertyBag2> = None;
                encoder.CreateNewFrame(&mut frame, &mut props).map_err(e("frame"))?;
                let frame = frame.ok_or("shot: png: no frame")?;
                frame.Initialize(props.as_ref()).map_err(e("frame init"))?;
                frame.SetSize(w, h).map_err(e("size"))?;
                let mut format: GUID = GUID_WICPixelFormat32bppBGRA;
                frame.SetPixelFormat(&mut format).map_err(e("format"))?;
                if format != GUID_WICPixelFormat32bppBGRA {
                    return Err("shot: png: the encoder refused BGRA".to_string());
                }
                frame.WritePixels(h, w * 4, bgra).map_err(e("pixels"))?;
                frame.Commit().map_err(e("frame commit"))?;
                encoder.Commit().map_err(e("commit"))?;
                let mut stat = STATSTG::default();
                stream.Stat(&mut stat, STATFLAG_NONAME).map_err(e("stat"))?;
                let len = usize::try_from(stat.cbSize).map_err(|_| "shot: png too large".to_string())?;
                stream.Seek(0, STREAM_SEEK_SET, None).map_err(e("seek"))?;
                let mut out = vec![0u8; len];
                let mut read = 0u32;
                stream
                    .Read(out.as_mut_ptr().cast(), len as u32, Some(&mut read))
                    .ok()
                    .map_err(e("read"))?;
                out.truncate(read as usize);
                Ok(out)
            })();
            if com {
                CoUninitialize();
            }
            r
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_named_window_is_picked_exactly_or_uniquely() {
        let w = vec![
            (1, "Freefall".to_string()),
            (2, "Freefall Settings — General".to_string()),
            (3, "Freefall Settings — Voice".to_string()),
            (4, "Welcome to Freefall".to_string()),
        ];
        assert_eq!(pick_window(&w, "freefall"), Some(1), "exact first");
        assert_eq!(pick_window(&w, "voice"), Some(3));
        assert_eq!(pick_window(&w, "welcome"), Some(4));
        assert_eq!(pick_window(&w, "settings"), None, "two");
        assert_eq!(pick_window(&w, "history"), None);
        assert_eq!(pick_window(&w, " "), None);
    }

    #[test]
    fn file_names_and_paths() {
        assert_eq!(file_name("Settings / Voice"), "settings---voice.png");
        assert_eq!(file_name("command-box"), "command-box.png");
        assert_eq!(file_name("///"), "shot.png");
        assert_eq!(
            out_path("box", Path::new("D:/shots/box.png")),
            PathBuf::from("D:/shots/box.png")
        );
        assert_eq!(
            out_path("box", Path::new("D:/shots")),
            PathBuf::from("D:/shots").join("box.png")
        );
    }

    #[cfg(windows)]
    #[test]
    fn bgra_encodes_to_png_in_memory() {
        // WIC only: no window, no screen.
        let px = [0, 0, 255, 255, 0, 255, 0, 255];
        let png = win::encode_png(2, 1, &px).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert!(win::encode_png(3, 1, &px).is_err());
    }
}
