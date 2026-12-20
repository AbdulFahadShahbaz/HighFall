//! Copy text to the clipboard (the answer card's Copy and Copy a report).
//! The text conversion is pure; the clipboard is `#[cfg(windows)]`
//! (OpenClipboard, EmptyClipboard, SetClipboardData(CF_UNICODETEXT)).

/// CF_UNICODETEXT.
pub const CF_UNICODETEXT: u32 = 13;

/// `s` as clipboard text: CRLF line ends (Notepad and friends expect them),
/// UTF-16 with a terminating NUL, any NUL inside dropped.
pub fn clipboard_text(s: &str) -> Vec<u16> {
    let mut out = Vec::with_capacity(s.len() + 1);
    let mut prev_cr = false;
    for ch in s.chars() {
        match ch {
            '\0' => continue,
            '\n' if !prev_cr => out.extend([13u16, 10]),
            _ => {
                let mut buf = [0u16; 2];
                out.extend_from_slice(ch.encode_utf16(&mut buf));
            }
        }
        prev_cr = ch == '\r';
    }
    out.push(0);
    out
}

#[cfg(windows)]
pub use win::copy_text;

#[cfg(windows)]
mod win {
    use super::*;
    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

    /// Puts `s` on the clipboard as Unicode text. Retries for a moment when
    /// another app holds the clipboard open.
    pub fn copy_text(s: &str) -> Result<(), String> {
        let text = clipboard_text(s);
        let bytes = text.len() * 2;
        let mut opened = false;
        for _ in 0..10 {
            // SAFETY: no owner window; closed below on every path.
            if unsafe { OpenClipboard(None) }.is_ok() {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if !opened {
            return Err("Another app is using the clipboard. Try again.".into());
        }
        let result = (|| {
            // SAFETY: the clipboard is open on this thread. The global block
            // is filled under its lock; once SetClipboardData succeeds the
            // system owns it, otherwise we free it.
            unsafe {
                EmptyClipboard().map_err(|e| e.to_string())?;
                let mem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|e| e.to_string())?;
                let p = GlobalLock(mem) as *mut u16;
                if p.is_null() {
                    let _ = GlobalFree(Some(mem));
                    return Err("out of memory".to_string());
                }
                std::ptr::copy_nonoverlapping(text.as_ptr(), p, text.len());
                let _ = GlobalUnlock(mem);
                if let Err(e) = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(mem.0))) {
                    let _ = GlobalFree(Some(mem));
                    return Err(e.to_string());
                }
                Ok(())
            }
        })();
        // SAFETY: we opened it above.
        unsafe {
            let _ = CloseClipboard();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_gets_crlf_and_a_nul() {
        let w = clipboard_text("a\nb\r\nc\0d");
        assert_eq!(String::from_utf16(&w[..w.len() - 1]).unwrap(), "a\r\nb\r\ncd");
        assert_eq!(*w.last().unwrap(), 0);
        let e = clipboard_text("😀");
        assert_eq!(e.len(), 3);
        assert_eq!(clipboard_text(""), vec![0]);
    }
}
