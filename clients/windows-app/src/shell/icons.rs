//! The tray and app icons, built into the binary (include_bytes!, no
//! resource compiler): `tray-light` for a light taskbar (a dark glyph),
//! `tray-dark` for a dark one, and the `busy` variants with the ring.
//!
//! The .ico parser is pure (it picks the image for a size); loading an
//! HICON is `#[cfg(windows)]` (CreateIconFromResourceEx takes one image's
//! bytes, not the whole file).

use super::app_model::TrayState;

pub const TRAY_LIGHT: &[u8] = include_bytes!("../../assets/tray-light.ico");
pub const TRAY_DARK: &[u8] = include_bytes!("../../assets/tray-dark.ico");
pub const TRAY_BUSY_LIGHT: &[u8] = include_bytes!("../../assets/tray-busy-light.ico");
pub const TRAY_BUSY_DARK: &[u8] = include_bytes!("../../assets/tray-busy-dark.ico");
pub const APP: &[u8] = include_bytes!("../../assets/app.ico");

/// One image of an .ico file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IcoImage {
    pub width: u32,
    pub height: u32,
    pub bits: u16,
    pub offset: usize,
    pub len: usize,
}

/// The images of an .ico file; Err when it is not a valid one.
pub fn parse_ico(data: &[u8]) -> Result<Vec<IcoImage>, String> {
    let u16_at = |o: usize| data.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32_at = |o: usize| data.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    if u16_at(0) != Some(0) || u16_at(2) != Some(1) {
        return Err("not an icon file".into());
    }
    let count = u16_at(4).ok_or("truncated header")? as usize;
    if count == 0 {
        return Err("no images".into());
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let e = 6 + 16 * i;
        let w = *data.get(e).ok_or("truncated directory")?;
        let h = *data.get(e + 1).ok_or("truncated directory")?;
        let bits = u16_at(e + 6).ok_or("truncated directory")?;
        let len = u32_at(e + 8).ok_or("truncated directory")? as usize;
        let offset = u32_at(e + 12).ok_or("truncated directory")? as usize;
        if offset.checked_add(len).is_none_or(|end| end > data.len()) || len < 40 {
            return Err(format!("image {i} is outside the file"));
        }
        out.push(IcoImage {
            width: if w == 0 { 256 } else { w as u32 },
            height: if h == 0 { 256 } else { h as u32 },
            bits,
            offset,
            len,
        });
    }
    Ok(out)
}

/// The image to show at `px`: the smallest at least that big, else the
/// largest; deeper colour wins a tie.
pub fn pick(images: &[IcoImage], px: u32) -> Option<IcoImage> {
    let bigger = images
        .iter()
        .filter(|i| i.width >= px)
        .min_by_key(|i| (i.width, std::cmp::Reverse(i.bits)));
    bigger
        .or_else(|| images.iter().max_by_key(|i| (i.width, i.bits)))
        .copied()
}

/// The bytes of the image for `px` (what CreateIconFromResourceEx takes).
pub fn image_bytes(data: &[u8], px: u32) -> Result<&[u8], String> {
    let img = pick(&parse_ico(data)?, px).ok_or("no images")?;
    Ok(&data[img.offset..img.offset + img.len])
}

/// The tray icon file for a state and taskbar theme.
pub fn tray_icon(state: TrayState, dark_taskbar: bool) -> &'static [u8] {
    match (state, dark_taskbar) {
        (TrayState::Idle, false) => TRAY_LIGHT,
        (TrayState::Idle, true) => TRAY_DARK,
        (_, false) => TRAY_BUSY_LIGHT,
        (_, true) => TRAY_BUSY_DARK,
    }
}

#[cfg(windows)]
pub use win::{destroy_icon, load_icon};

#[cfg(windows)]
mod win {
    use super::image_bytes;
    use windows::Win32::UI::WindowsAndMessaging::{CreateIconFromResourceEx, DestroyIcon, HICON, LR_DEFAULTCOLOR};

    /// An HICON for `px` pixels from an .ico file. Destroy it with
    /// [`destroy_icon`].
    pub fn load_icon(ico: &[u8], px: u32) -> Result<HICON, String> {
        let bits = image_bytes(ico, px)?;
        // SAFETY: `bits` is one complete BMP icon image (header, XOR, AND).
        unsafe { CreateIconFromResourceEx(bits, true, 0x0003_0000, px as i32, px as i32, LR_DEFAULTCOLOR) }
            .map_err(|e| e.to_string())
    }

    pub fn destroy_icon(h: HICON) {
        if !h.is_invalid() {
            // SAFETY: an icon we created.
            unsafe {
                let _ = DestroyIcon(h);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_built_in_icons_parse() {
        for data in [TRAY_LIGHT, TRAY_DARK, TRAY_BUSY_LIGHT, TRAY_BUSY_DARK] {
            let imgs = parse_ico(data).unwrap();
            let sizes: Vec<u32> = imgs.iter().map(|i| i.width).collect();
            assert_eq!(sizes, vec![16, 20, 24, 32]);
            assert!(imgs.iter().all(|i| i.bits == 32));
            // Each image starts with a BITMAPINFOHEADER of double height.
            for i in &imgs {
                let b = &data[i.offset..i.offset + i.len];
                assert_eq!(u32::from_le_bytes(b[0..4].try_into().unwrap()), 40);
                assert_eq!(i32::from_le_bytes(b[8..12].try_into().unwrap()), 2 * i.height as i32);
            }
        }
        let app = parse_ico(APP).unwrap();
        assert_eq!(app.last().unwrap().width, 128);
    }

    #[test]
    fn the_right_size_is_picked() {
        let imgs = parse_ico(TRAY_LIGHT).unwrap();
        assert_eq!(pick(&imgs, 16).unwrap().width, 16);
        assert_eq!(pick(&imgs, 18).unwrap().width, 20);
        assert_eq!(pick(&imgs, 24).unwrap().width, 24);
        assert_eq!(pick(&imgs, 40).unwrap().width, 32);
        assert_eq!(pick(&[], 16), None);
        assert_eq!(image_bytes(TRAY_LIGHT, 16).unwrap().len(), 1128);
    }

    #[test]
    fn broken_files_are_refused() {
        assert!(parse_ico(b"").is_err());
        assert!(parse_ico(&[0, 0, 2, 0, 1, 0]).is_err()); // a cursor file
        assert!(parse_ico(&[0, 0, 1, 0, 0, 0]).is_err());
        let mut cut = TRAY_LIGHT.to_vec();
        cut.truncate(200);
        assert!(parse_ico(&cut).is_err());
    }

    #[test]
    fn tray_variants() {
        assert_eq!(tray_icon(TrayState::Idle, false), TRAY_LIGHT);
        assert_eq!(tray_icon(TrayState::Idle, true), TRAY_DARK);
        assert_eq!(tray_icon(TrayState::Busy, false), TRAY_BUSY_LIGHT);
        assert_eq!(tray_icon(TrayState::Listening, true), TRAY_BUSY_DARK);
    }
}
