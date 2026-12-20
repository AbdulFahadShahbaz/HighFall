//! P7 SYSTEM: the open launcher, the clipboard picture and the password mask
//! as session seams, the frame gate and cadence, updates, elevation, the
//! self-test and screenshots.
//!
//! - [`seams`]: what the session worker (P1) installs on its `Client` and
//!   capture: `opener`, `clipboard`, `mask_filter` (F27) and `frame_gate`
//!   (F28; the cadence is [`crate::host::Cadence`]). The Win32 halves live
//!   in clients/windows (`win::launch`, `win::clipboard_image`,
//!   `win::secure_scan`).
//! - [`updates`]: `update check|download` through the brain, the two
//!   questions, the install gate, rollback, msiexec after exit (F20).
//! - [`update_flow`]: the update flow as a state machine (the tray item,
//!   the questions, the daily check).
//! - [`win_trust`]: the MSI's Authenticode signer against the manifest.
//! - [`elevation`]: the elevated-foreground notice (W-ELEVATION).
//! - [`self_test`] and [`shot`]: `--self-test DIR` and `--shot NAME` (F36).
//! - [`minimal_dumps`]: crash dumps without heap (F37).
//! - [`crash_log`]: Logs/app.log, the app's start, quit and panics.

pub mod crash_log;
pub mod elevation;
pub mod first_look;
pub mod seams;
pub mod self_test;
pub mod shot;
pub mod update_flow;
pub mod updates;
pub mod win_trust;

pub use elevation::foreground_elevated;
pub use self_test::{run_self_test, run_self_test_with};
pub use shot::shot;
pub use updates::{UpdateInfo, install_downloaded, install_rollback, may_install, parse_update, schedule_install};
pub use win_trust::verify_msi;

/// F37: a crash report never carries the process heap (where microphone,
/// speech and frame buffers live). Call once at start-up.
///
/// Off Windows this does nothing and says so.
pub fn minimal_dumps() -> Result<(), String> {
    #[cfg(windows)]
    {
        use windows::Win32::System::ErrorReporting::{WER_FAULT_REPORTING_FLAG_NOHEAP, WerSetFlags};
        // SAFETY: a process-wide flag; no pointers.
        unsafe { WerSetFlags(WER_FAULT_REPORTING_FLAG_NOHEAP) }.map_err(|e| format!("WerSetFlags: {e}"))
    }
    #[cfg(not(windows))]
    {
        Err("minimal dumps are not built in yet (Win32_System_ErrorReporting)".into())
    }
}

#[cfg(test)]
mod tests {
    /// F37: no media buffer is ever written to disk. Every file write in the
    /// app's sources is checked: none may sit in a file that handles
    /// microphone, speech or frame buffers.
    #[test]
    fn no_media_is_written_to_disk() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files = Vec::new();
        let mut dirs = vec![src];
        while let Some(d) = dirs.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    dirs.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    files.push(p);
                }
            }
        }
        let writes = ["fs::write(", "File::create(", "OpenOptions::new("];
        let media = ["pcm", "audio", "wav", "jpeg", "voice_pcm", "mic_buffer"];
        for f in files {
            let text = std::fs::read_to_string(&f).unwrap();
            for (i, line) in text.lines().enumerate() {
                if writes.iter().any(|w| line.contains(w)) {
                    let low = line.to_lowercase();
                    assert!(
                        !media.iter().any(|m| low.contains(m)),
                        "{}:{}: a media buffer written to disk: {line}",
                        f.display(),
                        i + 1
                    );
                }
            }
        }
    }
}
