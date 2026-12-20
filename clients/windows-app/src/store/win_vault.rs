//! Credential Manager vault (F05, RT-14): generic credentials named
//! `Freefall/<ACCOUNT>`, persisted per user on this machine
//! (CRED_PERSIST_LOCAL_MACHINE, DPAPI-protected, not roaming). The user can
//! see and remove them in Control Panel > Credential Manager.
//!
//! Needs the `Win32_Security_Credentials` feature of the `windows` crate,
//! which windows-app/Cargo.toml does not enable yet: this file is compiled
//! out until P0 adds the feature and replaces `all(windows, any())` with
//! `windows` below.
// TODO(P0): enable Win32_Security_Credentials, then `all(windows, any())` -> `windows`.
#![cfg(all(windows, any()))]

use windows::Win32::Foundation::{ERROR_NOT_FOUND, FILETIME};
use windows::Win32::Security::Credentials::{
    CRED_FLAGS, CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW,
    CredEnumerateW, CredFree, CredReadW, CredWriteW,
};
use windows::core::{HSTRING, PWSTR};

use super::vault::{TARGET_PREFIX, account_of, clean_key, target_name, valid_account};
use crate::contracts::SecretStore;

/// The vault in Credential Manager. Stateless: every call goes to the
/// system, so it is Send + Sync and several handles see the same keys.
#[derive(Clone, Copy, Debug, Default)]
pub struct CredVault;

fn not_found(e: &windows::core::Error) -> bool {
    e.code() == ERROR_NOT_FOUND.to_hresult()
}

impl SecretStore for CredVault {
    fn get(&self, account: &str) -> Option<String> {
        if !valid_account(account) {
            return None;
        }
        let mut p: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: CredReadW hands back one allocation, read here and freed
        // with CredFree exactly once; the blob is copied, then the copy is
        // the only one left once the system buffer is freed.
        unsafe {
            CredReadW(&HSTRING::from(target_name(account)), CRED_TYPE_GENERIC, None, &mut p).ok()?;
            let c = &*p;
            let text = if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
                None
            } else {
                decode(std::slice::from_raw_parts(
                    c.CredentialBlob,
                    c.CredentialBlobSize as usize,
                ))
            };
            CredFree(p as *const core::ffi::c_void);
            text
        }
    }

    fn set(&self, account: &str, v: &str) -> Result<(), String> {
        if !valid_account(account) {
            return Err(format!("not a key name: {account}"));
        }
        let key = clean_key(v)?;
        // UTF-16LE without the terminator, as cmdkey and most tools store it.
        let mut blob: Vec<u8> = key.encode_utf16().flat_map(u16::to_le_bytes).collect();
        if blob.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize {
            return Err("That key is too long for Credential Manager.".into());
        }
        let mut target: Vec<u16> = target_name(account).encode_utf16().chain(Some(0)).collect();
        let mut user: Vec<u16> = account.encode_utf16().chain(Some(0)).collect();
        let mut comment: Vec<u16> = "Freefall API key".encode_utf16().chain(Some(0)).collect();
        let cred = CREDENTIALW {
            Flags: CRED_FLAGS(0),
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(target.as_mut_ptr()),
            Comment: PWSTR(comment.as_mut_ptr()),
            LastWritten: FILETIME::default(),
            CredentialBlobSize: blob.len() as u32,
            CredentialBlob: blob.as_mut_ptr(),
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            AttributeCount: 0,
            Attributes: std::ptr::null_mut(),
            TargetAlias: PWSTR::null(),
            UserName: PWSTR(user.as_mut_ptr()),
        };
        // SAFETY: every pointer in `cred` points into a live local buffer.
        let r = unsafe { CredWriteW(&cred, 0) };
        blob.iter_mut().for_each(|b| *b = 0);
        r.map_err(|e| format!("Could not save the key in Credential Manager: {e}"))
    }

    fn delete(&self, account: &str) -> Result<(), String> {
        if !valid_account(account) {
            return Ok(());
        }
        // SAFETY: plain call with an owned target string.
        match unsafe { CredDeleteW(&HSTRING::from(target_name(account)), CRED_TYPE_GENERIC, None) } {
            Ok(()) => Ok(()),
            Err(e) if not_found(&e) => Ok(()),
            Err(e) => Err(format!("Could not remove the key from Credential Manager: {e}")),
        }
    }

    fn accounts(&self) -> Vec<String> {
        let mut count = 0u32;
        let mut list: *mut *mut CREDENTIALW = std::ptr::null_mut();
        let filter = HSTRING::from(format!("{TARGET_PREFIX}*"));
        // SAFETY: the array and its entries are one allocation freed once.
        unsafe {
            if CredEnumerateW(&filter, None, &mut count, &mut list).is_err() {
                return vec![];
            }
            let mut out: Vec<String> = std::slice::from_raw_parts(list, count as usize)
                .iter()
                .filter(|c| (***c).Type == CRED_TYPE_GENERIC)
                .filter_map(|c| (**c).TargetName.to_string().ok())
                .filter_map(|t| account_of(&t).map(str::to_string))
                .collect();
            CredFree(list as *const core::ffi::c_void);
            out.sort();
            out.dedup();
            out
        }
    }
}

/// A blob as text: UTF-16LE (what we and cmdkey write: an ASCII key has
/// every second byte zero), else UTF-8 (other tools), else UTF-16LE.
fn decode(blob: &[u8]) -> Option<String> {
    if blob.is_empty() {
        return None;
    }
    let utf16 = || {
        let w: Vec<u16> = blob.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16(&w)
            .ok()
            .map(|s| s.trim_end_matches('\0').to_string())
    };
    let even = blob.len() % 2 == 0;
    if even && blob.iter().skip(1).step_by(2).all(|&b| b == 0) {
        return utf16();
    }
    match std::str::from_utf8(blob) {
        Ok(s) => Some(s.to_string()),
        Err(_) if even => utf16(),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests {
    // The real vault is never written in tests (no user state is touched);
    // only the blob decoding is tested here.
    use super::decode;

    #[test]
    fn blobs_decode() {
        let w: Vec<u8> = "sk-abc".encode_utf16().flat_map(u16::to_le_bytes).collect();
        assert_eq!(decode(&w).as_deref(), Some("sk-abc"));
        assert_eq!(decode(b"utf8-key!").as_deref(), Some("utf8-key!"));
        assert_eq!(decode(b"utf8-key").as_deref(), Some("utf8-key"));
        assert_eq!(decode(&[]), None);
    }
}
