//! `open "App or folder"` on Windows (F31). MINIMAL VERSION from the P0
//! skeleton: the resolution (AppsFolder through SHGetKnownFolderItem, known
//! folders, `launch_match::best_match`) and the launch
//! (IApplicationActivationManager / ShellExecuteExW) are P7's. Until then
//! every name is `open_not_found`, so the session reports it instead of
//! acting.

use freefall_client_core::backend::{OpenResult, Opener};

#[derive(Debug, Default)]
pub struct WinOpener;

impl Opener for WinOpener {
    fn open(&mut self, _name: &str, _background: bool) -> Result<OpenResult, String> {
        Err("open_not_found".into())
    }
}
