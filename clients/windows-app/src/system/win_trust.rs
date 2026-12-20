//! The downloaded MSI's signature (F20): Authenticode through WinVerifyTrust
//! (WINTRUST_ACTION_GENERIC_VERIFY_V2, no UI, the whole chain checked for
//! revocation), then the signer's name must be the manifest's `publisher`.
//! The brain has already checked the signed manifest and the SHA-256; this
//! is the Windows half of the Mac's code-signature check (team id there).
//! Anything short of a match refuses the update.
//!
//! Off Windows `verify_msi` refuses every installer (the safe side).

use std::path::Path;

/// The signer's display name matches the manifest's publisher: the same
/// words, case and surrounding spaces aside. Nothing partial.
pub fn publisher_matches(signer: &str, publisher: &str) -> bool {
    let norm = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase();
    let p = norm(publisher);
    !p.is_empty() && norm(signer) == p
}

/// TRUST_E_NOSIGNATURE: the file carries no signature at all.
pub const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100u32 as i32;

/// This running Freefall's own Authenticode signature: what an update's
/// publisher is pinned to (the Mac pins the running app's team id).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunningSigner {
    /// Signed and trusted: by this signer.
    Signed(String),
    /// Not signed at all (a local or development build).
    Unsigned,
    /// Signed, but Windows does not trust the signature (or cannot check it).
    Broken(String),
}

pub const RUNNING_BROKEN: &str =
    "Your installed Freefall's signature does not verify, so updates are refused. Reinstall it from the releases page.";

/// The signer an update must carry. A signed Freefall accepts only its own
/// signer, and the signed manifest must name that signer too, so a feed
/// cannot pick the publisher. An unsigned build relies on the manifest's
/// publisher (checked by the brain against the keys shipped in it). A
/// broken signature trusts nothing.
pub fn expected_publisher(running: &RunningSigner, claimed: &str) -> Result<String, String> {
    if claimed.trim().is_empty() {
        return Err("The update does not say who signed it, so it was refused.".into());
    }
    match running {
        RunningSigner::Signed(me) if publisher_matches(me, claimed) => Ok(me.clone()),
        RunningSigner::Signed(me) => Err(format!(
            "The update names \"{claimed}\" as its publisher, but this Freefall is signed by \"{me}\", so it was refused."
        )),
        RunningSigner::Unsigned => Ok(claimed.to_string()),
        RunningSigner::Broken(_) => Err(RUNNING_BROKEN.into()),
    }
}

/// The running exe's signature ([`RunningSigner`]). Checks revocation over
/// the network: never on the UI thread.
pub fn running_signer() -> RunningSigner {
    match std::env::current_exe() {
        Ok(exe) => match signer_of(&exe) {
            Ok(name) => RunningSigner::Signed(name),
            Err((Some(TRUST_E_NOSIGNATURE), _)) => RunningSigner::Unsigned,
            Err((_, why)) => RunningSigner::Broken(why),
        },
        Err(e) => RunningSigner::Broken(e.to_string()),
    }
}

/// WinVerifyTrust's answer in words for the user.
pub fn trust_error(code: i32) -> String {
    let why = match code as u32 {
        0x800B_0100 => "it is not signed",
        0x8009_6010 => "its signature does not match its contents",
        0x800B_0109 | 0x800B_010A => "it is signed by a certificate Windows does not trust",
        0x800B_0101 => "its certificate has expired",
        0x800B_010C => "its certificate was revoked",
        0x800B_0111 => "its signer is explicitly distrusted on this computer",
        0x800B_0004 => "Windows has no trust provider for it",
        0x800B_0003 => "it is not a signed installer Windows can check",
        0x8009_2026 | 0x800B_010E => "Windows could not check its certificate (offline?)",
        _ => "Windows could not verify its signature",
    };
    format!("The installer was refused because {why} ({:#010x}).", code as u32)
}

/// Verify `msi`'s Authenticode signature and that its signer is
/// `publisher`. Ok only for a trusted signature by that publisher.
pub fn verify_msi(path: &Path, publisher: &str) -> Result<(), String> {
    if publisher.trim().is_empty() {
        return Err("The update does not say who signed it, so it was refused.".into());
    }
    if !path.is_file() {
        return Err("The installer is gone. Check for updates again.".into());
    }
    let signer = signer_of(path).map_err(|(_, why)| why)?;
    if publisher_matches(&signer, publisher) {
        Ok(())
    } else {
        Err(format!(
            "The installer is signed by \"{signer}\", not \"{publisher}\", so the update was refused."
        ))
    }
}

/// Why a signature was refused: WinVerifyTrust's code when it gave one,
/// and the words for the user.
type Refusal = (Option<i32>, String);

#[cfg(not(windows))]
fn signer_of(_path: &Path) -> Result<String, Refusal> {
    Err((
        None,
        "This build of Freefall cannot check installer signatures, so the update was refused. Download it from \
         the releases page."
            .into(),
    ))
}

#[cfg(windows)]
fn signer_of(path: &Path) -> Result<String, Refusal> {
    use windows::Win32::Foundation::{HANDLE, HWND};
    use windows::Win32::Security::Cryptography::{CERT_NAME_SIMPLE_DISPLAY_TYPE, CertGetNameStringW};
    use windows::Win32::Security::WinTrust::{
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO, WTD_CHOICE_FILE,
        WTD_REVOKE_WHOLECHAIN, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY, WTD_UI_NONE,
        WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
    };
    use windows::core::{GUID, HSTRING, PCWSTR};

    let wide = HSTRING::from(path.as_os_str());
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(wide.as_ptr()),
        hFile: HANDLE::default(),
        pgKnownSubject: std::ptr::null_mut(),
    };
    let mut data = WINTRUST_DATA {
        cbStruct: std::mem::size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_WHOLECHAIN,
        dwUnionChoice: WTD_CHOICE_FILE,
        Anonymous: WINTRUST_DATA_0 { pFile: &mut file },
        dwStateAction: WTD_STATEACTION_VERIFY,
        ..Default::default()
    };
    let mut action: GUID = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    // SAFETY: `data` and `file` outlive both calls; the state opened by
    // VERIFY is closed by CLOSE whatever happened in between.
    unsafe {
        let code = WinVerifyTrust(HWND(-1isize as *mut _), &mut action, &mut data as *mut _ as *mut _);
        let signer = if code == 0 {
            let prov = WTHelperProvDataFromStateData(data.hWVTStateData);
            let sgnr = if prov.is_null() {
                std::ptr::null_mut()
            } else {
                WTHelperGetProvSignerFromChain(prov, 0, false, 0)
            };
            if sgnr.is_null() || (*sgnr).csCertChain == 0 || (*sgnr).pasCertChain.is_null() {
                Err((
                    None,
                    "Windows verified the installer but did not say who signed it.".to_string(),
                ))
            } else {
                let cert = (*(*sgnr).pasCertChain).pCert;
                let mut buf = [0u16; 512];
                let n = CertGetNameStringW(cert, CERT_NAME_SIMPLE_DISPLAY_TYPE, 0, None, Some(&mut buf)) as usize;
                let name = String::from_utf16_lossy(&buf[..n.saturating_sub(1).min(buf.len())]);
                if name.trim().is_empty() {
                    Err((
                        None,
                        "Windows verified the installer but did not say who signed it.".to_string(),
                    ))
                } else {
                    Ok(name)
                }
            }
        } else {
            Err((Some(code), trust_error(code)))
        };
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        let _ = WinVerifyTrust(HWND(-1isize as *mut _), &mut action, &mut data as *mut _ as *mut _);
        signer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_signer_must_be_the_publisher_exactly() {
        assert!(publisher_matches("Freefall Labs Inc.", "Freefall Labs Inc."));
        assert!(publisher_matches("  freefall  labs inc. ", "Freefall Labs Inc."));
        assert!(!publisher_matches("Freefall Labs", "Freefall Labs Inc."));
        assert!(!publisher_matches("Freefall Labs Inc. Evil", "Freefall Labs Inc."));
        assert!(!publisher_matches("", ""));
        assert!(!publisher_matches("Anyone", "  "));
    }

    #[test]
    fn a_signed_freefall_accepts_only_its_own_publisher() {
        let me = RunningSigner::Signed("Freefall Labs Inc.".into());
        assert_eq!(
            expected_publisher(&me, " freefall labs  inc. "),
            Ok("Freefall Labs Inc.".into())
        );
        // A manifest naming anyone else is refused, whatever its key.
        let e = expected_publisher(&me, "Cheap Cert Ltd").unwrap_err();
        assert!(e.contains("Cheap Cert Ltd") && e.contains("Freefall Labs Inc."), "{e}");
        assert!(expected_publisher(&me, "  ").is_err());
        // An unsigned build has only the manifest to go by.
        assert_eq!(
            expected_publisher(&RunningSigner::Unsigned, "Freefall Labs Inc."),
            Ok("Freefall Labs Inc.".into())
        );
        assert!(expected_publisher(&RunningSigner::Unsigned, "").is_err());
        // A tampered install trusts nothing.
        assert_eq!(
            expected_publisher(&RunningSigner::Broken("revoked".into()), "Freefall Labs Inc."),
            Err(RUNNING_BROKEN.into())
        );
    }

    #[test]
    fn trust_errors_read_plainly() {
        assert!(trust_error(0x800B_0100u32 as i32).contains("not signed"));
        assert!(trust_error(0x8009_6010u32 as i32).contains("does not match"));
        assert!(trust_error(0x800B_010Cu32 as i32).contains("revoked"));
        // What WinVerifyTrust says for a file that is not an MSI at all.
        assert!(trust_error(0x800B_0003u32 as i32).contains("not a signed installer"));
        assert!(trust_error(0x1234).contains("could not verify") && trust_error(0x1234).contains("0x00001234"));
    }

    #[test]
    fn verify_refuses_without_a_publisher_or_a_file() {
        assert!(
            verify_msi(Path::new("D:/nope/x.msi"), "")
                .unwrap_err()
                .contains("who signed")
        );
        assert!(
            verify_msi(Path::new("D:/nope/x.msi"), "Freefall")
                .unwrap_err()
                .contains("gone")
        );
    }
}
