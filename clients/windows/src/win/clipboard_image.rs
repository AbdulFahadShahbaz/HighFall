//! `copy X Y W H` on Windows (F32, proto-copy-clipboard): the brain's PNG
//! goes onto the clipboard twice, as the registered "PNG" format (the bytes
//! as sent: Office, browsers and image editors read it, alpha intact) and
//! as CF_DIBV5 decoded through WIC (every other app; Windows synthesizes
//! CF_DIB and CF_BITMAP from it). The session has already checked the PNG
//! (signature, size cap) and that the mode allows it; Dry-run never gets
//! here.

use freefall_client_core::backend::Clipboard;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_WICPixelFormat32bppBGRA, IWICImagingFactory, WICConvertBitmapSource,
    WICDecodeMetadataCacheOnDemand,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows::Win32::System::Ole::CF_DIBV5;
use windows::core::w;

/// The largest picture decoded for CF_DIBV5 (pixels): a 1280 px frame is
/// far below it; a hostile PNG cannot make us allocate gigabytes.
pub const MAX_PIXELS: u64 = 64 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct WinClipboard;

impl WinClipboard {
    pub fn new() -> Self {
        WinClipboard
    }
}

impl Clipboard for WinClipboard {
    fn put_png(&mut self, png: &[u8]) -> Result<(), String> {
        let (w, h, bgra) = decode_png(png)?;
        let dib = dibv5(w, h, &bgra)?;
        // SAFETY: registering a format name is always allowed.
        let png_format = unsafe { RegisterClipboardFormatW(w!("PNG")) };
        if png_format == 0 {
            return Err("copy_failed: the PNG clipboard format".into());
        }
        let _open = OpenGuard::open()?;
        // SAFETY: the clipboard is open on this thread (guard above).
        unsafe { EmptyClipboard() }.map_err(|e| format!("copy_failed: {e}"))?;
        put(png_format, png)?;
        put(CF_DIBV5.0 as u32, &dib)?;
        Ok(())
    }
}

/// Closes the clipboard when dropped.
struct OpenGuard;

impl OpenGuard {
    fn open() -> Result<OpenGuard, String> {
        // Another app may hold it for a moment: try for about 200 ms.
        for _ in 0..10 {
            // SAFETY: no owner window; closed by Drop.
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(OpenGuard);
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        Err("copy_failed: another app is using the clipboard".into())
    }
}

impl Drop for OpenGuard {
    fn drop(&mut self) {
        // SAFETY: opened by `open`.
        let _ = unsafe { CloseClipboard() };
    }
}

/// One format: the bytes in movable global memory, owned by the system
/// once SetClipboardData accepts them.
fn put(format: u32, bytes: &[u8]) -> Result<(), String> {
    // SAFETY: the memory is sized for `bytes`, locked only while copying,
    // and freed here unless the clipboard took it.
    unsafe {
        let mem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).map_err(|e| format!("copy_failed: {e}"))?;
        let p = GlobalLock(mem) as *mut u8;
        if p.is_null() {
            let _ = GlobalFree(Some(mem));
            return Err("copy_failed: memory".into());
        }
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
        let _ = GlobalUnlock(mem); // "fails" with NO_ERROR when unlocked: fine
        if let Err(e) = SetClipboardData(format, Some(HANDLE(mem.0))) {
            let _ = GlobalFree(Some(mem));
            return Err(format!("copy_failed: {e}"));
        }
    }
    Ok(())
}

/// The PNG as top-down, straight-alpha BGRA pixels, through WIC.
pub fn decode_png(png: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let e = |what: &'static str| move |err: windows::core::Error| format!("copy_failed: {what}: {err}");
    // SAFETY: COM for this call (balanced below when we started it); the
    // stream reads `png`, which outlives every object made from it.
    unsafe {
        let com = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
        let r = (|| {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).map_err(e("WIC"))?;
            let stream = factory.CreateStream().map_err(e("stream"))?;
            stream.InitializeFromMemory(png).map_err(e("stream"))?;
            let decoder = factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .map_err(e("not a picture"))?;
            let frame = decoder.GetFrame(0).map_err(e("frame"))?;
            let src = WICConvertBitmapSource(&GUID_WICPixelFormat32bppBGRA, &frame).map_err(e("convert"))?;
            let (mut w, mut h) = (0u32, 0u32);
            src.GetSize(&mut w, &mut h).map_err(e("size"))?;
            if w == 0 || h == 0 || w as u64 * h as u64 > MAX_PIXELS {
                return Err(format!("copy_failed: a {w}x{h} picture"));
            }
            let mut px = vec![0u8; w as usize * h as usize * 4];
            src.CopyPixels(std::ptr::null(), w * 4, &mut px).map_err(e("pixels"))?;
            Ok((w, h, px))
        })();
        if com {
            CoUninitialize();
        }
        r
    }
}

/// Size of BITMAPV5HEADER.
pub const DIBV5_HEADER: usize = 124;

/// CF_DIBV5 bytes for top-down BGRA pixels: a BITMAPV5HEADER (32 bpp,
/// BI_BITFIELDS with an alpha mask, sRGB) and bottom-up rows.
pub fn dibv5(width: u32, height: u32, bgra: &[u8]) -> Result<Vec<u8>, String> {
    let row = width as usize * 4;
    let size = row * height as usize;
    if width == 0 || height == 0 || bgra.len() != size || width > i32::MAX as u32 || height > i32::MAX as u32 {
        return Err("copy_failed: bad picture size".into());
    }
    let mut out = Vec::with_capacity(DIBV5_HEADER + size);
    let u32le = |o: &mut Vec<u8>, v: u32| o.extend_from_slice(&v.to_le_bytes());
    u32le(&mut out, DIBV5_HEADER as u32); // bV5Size
    out.extend_from_slice(&(width as i32).to_le_bytes()); // bV5Width
    out.extend_from_slice(&(height as i32).to_le_bytes()); // bV5Height > 0: bottom-up
    out.extend_from_slice(&1u16.to_le_bytes()); // bV5Planes
    out.extend_from_slice(&32u16.to_le_bytes()); // bV5BitCount
    u32le(&mut out, 3); // BI_BITFIELDS
    u32le(&mut out, size as u32); // bV5SizeImage
    out.extend_from_slice(&3780i32.to_le_bytes()); // 96 dpi
    out.extend_from_slice(&3780i32.to_le_bytes());
    u32le(&mut out, 0); // bV5ClrUsed
    u32le(&mut out, 0); // bV5ClrImportant
    u32le(&mut out, 0x00FF_0000); // red
    u32le(&mut out, 0x0000_FF00); // green
    u32le(&mut out, 0x0000_00FF); // blue
    u32le(&mut out, 0xFF00_0000); // alpha
    u32le(&mut out, 0x7352_4742); // LCS_sRGB
    out.extend_from_slice(&[0u8; 36]); // bV5Endpoints
    out.extend_from_slice(&[0u8; 12]); // gamma red, green, blue
    u32le(&mut out, 4); // LCS_GM_IMAGES
    u32le(&mut out, 0); // bV5ProfileData
    u32le(&mut out, 0); // bV5ProfileSize
    u32le(&mut out, 0); // bV5Reserved
    debug_assert_eq!(out.len(), DIBV5_HEADER);
    for y in (0..height as usize).rev() {
        out.extend_from_slice(&bgra[y * row..(y + 1) * row]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dibv5_has_the_v5_header_and_bottom_up_rows() {
        // 2x2: top row red, green; bottom row blue, half-transparent white.
        let px = [0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 128];
        let d = dibv5(2, 2, &px).unwrap();
        assert_eq!(d.len(), DIBV5_HEADER + 16);
        let u32at = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
        assert_eq!(u32at(0), 124);
        assert_eq!((u32at(4), u32at(8)), (2, 2));
        assert_eq!(u16::from_le_bytes([d[14], d[15]]), 32);
        assert_eq!(u32at(16), 3, "BI_BITFIELDS");
        assert_eq!(u32at(20), 16);
        assert_eq!(
            (u32at(40), u32at(44), u32at(48), u32at(52)),
            (0xFF0000, 0xFF00, 0xFF, 0xFF00_0000)
        );
        assert_eq!(u32at(56), 0x7352_4742, "sRGB");
        assert_eq!(u32at(108), 4);
        // The first stored row is the bottom one.
        assert_eq!(&d[124..132], &px[8..16]);
        assert_eq!(&d[132..140], &px[0..8]);
        assert!(dibv5(2, 2, &px[..12]).is_err());
        assert!(dibv5(0, 2, &[]).is_err());
    }

    #[test]
    fn a_png_decodes_to_bgra_and_garbage_is_refused() {
        // 1x1 opaque red PNG (no clipboard is touched).
        const RED: [u8; 69] = [
            0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53, 0xDE, 0x00, 0x00, 0x00,
            0x0C, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0xC9,
            0xFE, 0x92, 0xEF, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
        ];
        let (w, h, px) = decode_png(&RED).unwrap();
        assert_eq!((w, h), (1, 1));
        assert_eq!(px, vec![0, 0, 255, 255]);
        assert!(decode_png(b"\x89PNG not really").is_err());
    }
}
