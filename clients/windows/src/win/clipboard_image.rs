//! `copy X Y W H` on Windows (F32). MINIMAL VERSION from the P0 skeleton:
//! P7 puts the PNG on the clipboard as the registered "PNG" format plus a
//! CF_DIBV5 decoded through WIC. Until then the copy fails cleanly
//! (`copy_failed`) and the clipboard is never touched.

use freefall_client_core::backend::Clipboard;

#[derive(Debug, Default)]
pub struct WinClipboard;

impl Clipboard for WinClipboard {
    fn put_png(&mut self, _png: &[u8]) -> Result<(), String> {
        Err("the Windows clipboard writer is not built yet".into())
    }
}
