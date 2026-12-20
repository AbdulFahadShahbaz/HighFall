//! Theme and accessibility (UI-27): the Freefall palette in light and
//! dark (Mac `Theme.Palette`), the system's high-contrast colours, and the
//! settings that change how windows look: the taskbar and app themes, high
//! contrast, reduced motion and reduced transparency.
//!
//! The palette and the parsers are pure. The readers are `#[cfg(windows)]`:
//! the registry values under HKCU\...\Themes\Personalize and
//! SystemParametersInfoW. Windows send WM_SETTINGCHANGE with
//! "ImmersiveColorSet" when the theme changes ([`is_theme_change`]).

/// 0xRRGGBB.
pub type Rgb = u32;

/// The colours one window uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub dark: bool,
    pub high_contrast: bool,
    pub surface: Rgb,
    pub sunken: Rgb,
    pub ink: Rgb,
    pub ink2: Rgb,
    pub ink3: Rgb,
    pub hairline: Rgb,
    /// The accent (Freefall orange).
    pub canopy: Rgb,
    pub hold: Rgb,
    pub cutaway: Rgb,
    pub landed: Rgb,
    pub sky: Rgb,
}

/// `fg` at `alpha` over `bg` (both 0xRRGGBB).
pub fn blend(fg: Rgb, bg: Rgb, alpha: f32) -> Rgb {
    let a = alpha.clamp(0.0, 1.0);
    let ch = |shift: u32| {
        let f = ((fg >> shift) & 0xFF) as f32;
        let b = ((bg >> shift) & 0xFF) as f32;
        ((f * a + b * (1.0 - a)).round() as u32) & 0xFF
    };
    (ch(16) << 16) | (ch(8) << 8) | ch(0)
}

pub const LIGHT: Palette = Palette {
    dark: false,
    high_contrast: false,
    surface: 0xFFFFFF,
    sunken: 0xF2F3F5,
    ink: 0x15171C,
    ink2: 0x5A606C,
    ink3: 0x8C919C,
    // 0x15171C at 10% over white.
    hairline: 0xE8E8E8,
    canopy: 0xFF6233,
    hold: 0xF2A600,
    cutaway: 0xE3365A,
    landed: 0x1FA971,
    sky: 0x5E9BFF,
};

pub const DARK: Palette = Palette {
    dark: true,
    high_contrast: false,
    surface: 0x1D1F26,
    sunken: 0x15171C,
    ink: 0xF3F4F7,
    ink2: 0xA4A9B5,
    ink3: 0x6D7380,
    // White at 9% over the surface.
    hairline: 0x31333A,
    canopy: 0xFF7246,
    hold: 0xFFBB2E,
    cutaway: 0xFF5577,
    landed: 0x38C98B,
    sky: 0x7EAFFF,
};

/// The palette for the current settings. `system` are the high-contrast
/// colours (COLOR_WINDOW, COLOR_WINDOWTEXT, COLOR_GRAYTEXT, COLOR_HIGHLIGHT)
/// used when high contrast is on: Freefall's colours give way to them.
pub fn palette(dark: bool, high_contrast: Option<[Rgb; 4]>) -> Palette {
    match high_contrast {
        Some([window, text, gray, highlight]) => Palette {
            dark: luminance(window) < 0.5,
            high_contrast: true,
            surface: window,
            sunken: window,
            ink: text,
            ink2: text,
            ink3: gray,
            hairline: text,
            canopy: highlight,
            hold: highlight,
            cutaway: highlight,
            landed: highlight,
            sky: highlight,
        },
        None if dark => DARK,
        None => LIGHT,
    }
}

/// Relative luminance 0..1 (sRGB, approximate).
pub fn luminance(c: Rgb) -> f32 {
    let r = ((c >> 16) & 0xFF) as f32 / 255.0;
    let g = ((c >> 8) & 0xFF) as f32 / 255.0;
    let b = (c & 0xFF) as f32 / 255.0;
    0.2126 * r + 0.7152 * g + 0.0722 * b
}

/// 0xRRGGBB to a GDI COLORREF (0x00BBGGRR).
pub fn colorref(c: Rgb) -> u32 {
    ((c & 0xFF) << 16) | (c & 0xFF00) | ((c >> 16) & 0xFF)
}

/// A GDI COLORREF to 0xRRGGBB.
pub fn from_colorref(c: u32) -> Rgb {
    colorref(c)
}

/// A Personalize DWORD (`AppsUseLightTheme`, `SystemUsesLightTheme`,
/// `EnableTransparency`): missing means the Windows default, 1 (light, on).
pub fn personalize_flag(value: Option<u32>) -> bool {
    value.is_none_or(|v| v != 0)
}

/// WM_SETTINGCHANGE's lParam string for a theme or colour change.
pub fn is_theme_change(setting: Option<&str>) -> bool {
    matches!(setting, Some("ImmersiveColorSet") | Some("WindowsThemeElement"))
}

#[cfg(windows)]
pub use win::{apps_dark, current_palette, high_contrast, is_dark_taskbar, reduce_motion, reduce_transparency};

#[cfg(windows)]
mod win {
    use super::*;
    use windows::Win32::Graphics::Gdi::{COLOR_GRAYTEXT, COLOR_HIGHLIGHT, COLOR_WINDOW, COLOR_WINDOWTEXT, GetSysColor};
    use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };

    const PERSONALIZE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";

    fn personalize(name: &str) -> Option<u32> {
        crate::shell::ui_kit::reg_dword_hkcu(PERSONALIZE, name)
    }

    /// The taskbar (and tray) is dark: the tray icon uses its light glyph.
    pub fn is_dark_taskbar() -> bool {
        !personalize_flag(personalize("SystemUsesLightTheme"))
    }

    /// Apps use the dark theme.
    pub fn apps_dark() -> bool {
        !personalize_flag(personalize("AppsUseLightTheme"))
    }

    /// "Transparency effects" is off.
    pub fn reduce_transparency() -> bool {
        !personalize_flag(personalize("EnableTransparency"))
    }

    pub fn high_contrast() -> bool {
        let mut hc = HIGHCONTRASTW {
            cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32,
            ..Default::default()
        };
        // SAFETY: a sized out-struct for SPI_GETHIGHCONTRAST.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                hc.cbSize,
                Some(&mut hc as *mut _ as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        ok.is_ok() && hc.dwFlags.contains(HCF_HIGHCONTRASTON)
    }

    /// "Animation effects" is off.
    pub fn reduce_motion() -> bool {
        let mut on = windows::core::BOOL(1);
        // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some(&mut on as *mut _ as *mut _),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        ok.is_ok() && !on.as_bool()
    }

    /// The palette for the app's windows now.
    pub fn current_palette() -> Palette {
        let hc = high_contrast().then(|| {
            // SAFETY: GetSysColor reads a system colour.
            unsafe {
                [COLOR_WINDOW, COLOR_WINDOWTEXT, COLOR_GRAYTEXT, COLOR_HIGHLIGHT].map(|i| from_colorref(GetSysColor(i)))
            }
        });
        palette(apps_dark(), hc)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn palettes_and_colours() {
        assert_eq!(palette(false, None), LIGHT);
        assert_eq!(palette(true, None), DARK);
        let hc = palette(false, Some([0x000000, 0xFFFFFF, 0x3FF23F, 0x1AEBFF]));
        assert!(hc.high_contrast && hc.dark);
        assert_eq!((hc.surface, hc.ink, hc.canopy), (0x000000, 0xFFFFFF, 0x1AEBFF));
        assert!(!palette(true, Some([0xFFFFFF, 0, 0x808080, 0x0000FF])).dark);
        assert_eq!(colorref(0x112233), 0x332211);
        assert_eq!(from_colorref(0x332211), 0x112233);
        assert_eq!(blend(0x15171C, 0xFFFFFF, 0.10), 0xE8E8E8);
        assert_eq!(blend(0xFFFFFF, 0x1D1F26, 0.09), 0x31333A);
        assert_eq!(blend(0xFF0000, 0x0000FF, 1.0), 0xFF0000);
        assert!(luminance(LIGHT.surface) > 0.9 && luminance(DARK.surface) < 0.15);
        // Text stays readable on both surfaces.
        for p in [LIGHT, DARK] {
            assert!((luminance(p.ink) - luminance(p.surface)).abs() > 0.7);
        }
    }

    #[test]
    fn registry_flags_and_setting_changes() {
        assert!(personalize_flag(None));
        assert!(personalize_flag(Some(1)));
        assert!(!personalize_flag(Some(0)));
        assert!(is_theme_change(Some("ImmersiveColorSet")));
        assert!(!is_theme_change(Some("intl")));
        assert!(!is_theme_change(None));
    }
}
