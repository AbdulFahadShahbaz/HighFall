//! Notices outside the app's windows (F23): a Windows toast under the
//! app's AppUserModelID, falling back to a balloon from the tray icon.
//! Used when the companion overlay is hidden (showBuddy off) or not up.
//!
//! The toast XML and the text limits are pure. Toasts need the WinRT
//! `UI_Notifications` and `Data_Xml_Dom` features of the `windows` crate,
//! which this crate does not enable yet: that code is behind `cfg(any())`
//! (TODO(features) below), and [`toast`] uses the balloon meanwhile.

/// The app's AppUserModelID; the MSI's Start shortcut carries the same
/// System.AppUserModel.ID, which toasts need.
pub const AUMID: &str = "Freefall.App";

/// NOTIFYICONDATAW.szInfoTitle and szInfo without the NUL.
pub const BALLOON_TITLE_MAX: usize = 63;
pub const BALLOON_BODY_MAX: usize = 255;

/// Text escaped for XML.
pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            // XML 1.0 has no other control characters.
            c if (c as u32) < 0x20 && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
    out
}

/// A plain ToastGeneric toast with a title and a body.
pub fn toast_xml(title: &str, body: &str) -> String {
    format!(
        "<toast><visual><binding template=\"ToastGeneric\"><text>{}</text><text>{}</text></binding></visual><audio silent=\"true\"/></toast>",
        xml_escape(title),
        xml_escape(body)
    )
}

/// The balloon's title and body, cut to the shell's limits.
pub fn balloon_text(title: &str, body: &str) -> (String, String) {
    use super::app_model::clip_utf16;
    (clip_utf16(title, BALLOON_TITLE_MAX), clip_utf16(body, BALLOON_BODY_MAX))
}

#[cfg(windows)]
pub use win::{set_app_id, toast};

#[cfg(windows)]
mod win {
    use super::*;
    use crate::shell::ui_kit::wide;
    use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
    use windows::core::PCWSTR;

    /// Sets the process's AppUserModelID (once, at start, before any
    /// window), so toasts and the taskbar group under the Start shortcut.
    pub fn set_app_id() -> Result<(), String> {
        let id = wide(AUMID);
        // SAFETY: a NUL-terminated id.
        unsafe { SetCurrentProcessExplicitAppUserModelID(PCWSTR(id.as_ptr())) }.map_err(|e| e.to_string())
    }

    /// A toast, or a balloon from the tray icon when toasts are not
    /// available (no Start shortcut with our AUMID, or the WinRT features
    /// are not built in). UI thread only.
    pub fn toast(title: &str, body: &str) -> Result<(), String> {
        if winrt_toast(title, body).is_ok() {
            return Ok(());
        }
        let (t, b) = balloon_text(title, body);
        crate::shell::tray::balloon(&t, &b)
    }

    // TODO(features): enable "UI_Notifications" and "Data_Xml_Dom" in
    // windows-app/Cargo.toml, then change `cfg(any())` to `cfg(all())` here
    // and remove the fallback below it.
    #[cfg(windows)]
    fn winrt_toast(title: &str, body: &str) -> Result<(), String> {
        use windows::Data::Xml::Dom::XmlDocument;
        use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
        use windows::core::HSTRING;
        let run = || -> windows::core::Result<()> {
            let doc = XmlDocument::new()?;
            doc.LoadXml(&HSTRING::from(toast_xml(title, body)))?;
            let n = ToastNotification::CreateToastNotification(&doc)?;
            ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(AUMID))?.Show(&n)
        };
        run().map_err(|e| e.to_string())
    }

    #[cfg(not(windows))]
    fn winrt_toast(_title: &str, _body: &str) -> Result<(), String> {
        Err("toasts are not built in (UI_Notifications)".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toast_xml_is_escaped() {
        let x = toast_xml("Freefall", "a < b & \"c\"\u{1}");
        assert_eq!(
            x,
            "<toast><visual><binding template=\"ToastGeneric\"><text>Freefall</text><text>a &lt; b &amp; &quot;c&quot;</text></binding></visual><audio silent=\"true\"/></toast>"
        );
        assert_eq!(xml_escape("it's"), "it&apos;s");
    }

    #[test]
    fn balloon_text_fits() {
        let (t, b) = balloon_text(&"t".repeat(100), &"b".repeat(400));
        assert_eq!(t.encode_utf16().count(), BALLOON_TITLE_MAX);
        assert_eq!(b.encode_utf16().count(), BALLOON_BODY_MAX);
        assert_eq!(balloon_text("a", "b"), ("a".to_string(), "b".to_string()));
    }
}
