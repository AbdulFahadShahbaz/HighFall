//! Owner-only access for files that hold the user's own words (memory.json,
//! the Mac's 0600): a protected DACL with one entry, the current user's SID.
//!
//! Windows needs the `Win32_Security_Authorization` feature of the
//! `windows` crate, which windows-app/Cargo.toml does not enable yet: that
//! code is compiled out (`cfg(all(windows, any()))`) until P0 adds the
//! feature and changes each `any()` in this file to `all()`. Until then the
//! file keeps the ACL it inherits from `%USERPROFILE%` (the user, SYSTEM
//! and Administrators), and [`OWNER_ONLY`] says so.

use std::path::Path;

/// Whether [`restrict_to_owner`] really narrows the ACL in this build.
pub const OWNER_ONLY: bool = cfg!(any(unix, all(windows, any())));

/// Make `p` readable and writable by this user only.
pub fn restrict_to_owner(p: &Path) -> Result<(), String> {
    imp::restrict(p)
}

#[cfg(unix)]
mod imp {
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;

    pub fn restrict(p: &Path) -> Result<(), String> {
        if let Some(dir) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
        }
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())
    }
}

// TODO(P0): enable `Win32_Security_Authorization` in windows-app/Cargo.toml,
// then change `any()` to `all()` in the two cfgs below.
#[cfg(all(windows, any()))]
mod imp {
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;

    use windows::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, GENERIC_ALL, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::{
        EXPLICIT_ACCESS_W, SE_FILE_OBJECT, SET_ACCESS, SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_SID,
        TRUSTEE_IS_USER, TRUSTEE_W,
    };
    use windows::Win32::Security::{
        ACL, DACL_SECURITY_INFORMATION, GetTokenInformation, NO_INHERITANCE, PROTECTED_DACL_SECURITY_INFORMATION,
        TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::{PCWSTR, PWSTR};

    pub fn restrict(p: &Path) -> Result<(), String> {
        let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
        // SAFETY: every buffer outlives the calls that use it; the token
        // handle is closed and the ACL freed with LocalFree exactly once.
        unsafe {
            let mut token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).map_err(|e| e.to_string())?;
            let mut len = 0u32;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
            let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
            let got = GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), len, &mut len);
            let _ = CloseHandle(token);
            got.map_err(|e| e.to_string())?;
            let user = &*(buf.as_ptr() as *const TOKEN_USER);
            let entry = EXPLICIT_ACCESS_W {
                grfAccessPermissions: GENERIC_ALL.0,
                grfAccessMode: SET_ACCESS,
                grfInheritance: NO_INHERITANCE,
                Trustee: TRUSTEE_W {
                    TrusteeForm: TRUSTEE_IS_SID,
                    TrusteeType: TRUSTEE_IS_USER,
                    ptstrName: PWSTR(user.User.Sid.0.cast()),
                    ..Default::default()
                },
            };
            let mut acl: *mut ACL = std::ptr::null_mut();
            let r = SetEntriesInAclW(Some(&[entry]), None, &mut acl);
            if r != ERROR_SUCCESS {
                return Err(format!("SetEntriesInAclW failed: {}", r.0));
            }
            let r = SetNamedSecurityInfoW(
                PCWSTR(wide.as_ptr()),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(acl),
                None,
            );
            let _ = LocalFree(Some(HLOCAL(acl.cast())));
            if r != ERROR_SUCCESS {
                return Err(format!("could not make {} private: error {}", p.display(), r.0));
            }
        }
        Ok(())
    }
}

#[cfg(all(windows, not(any())))]
mod imp {
    use std::path::Path;

    /// The inherited profile ACL stays (see the module comment).
    pub fn restrict(_p: &Path) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    use std::path::Path;

    pub fn restrict(_p: &Path) -> Result<(), String> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::paths::test_dir::TestDir;
    use super::*;

    #[test]
    fn restricting_a_test_file_works() {
        let d = TestDir::new("acl");
        let f = d.path().join("m.json");
        std::fs::write(&f, b"{}").unwrap();
        restrict_to_owner(&f).unwrap();
        assert_eq!(std::fs::read(&f).unwrap(), b"{}", "still readable by us");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let _ = OWNER_ONLY;
    }
}
