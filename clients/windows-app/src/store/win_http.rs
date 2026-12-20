//! WinHTTP behind `keycheck::Http` (F05, F18): the key check's one GET and
//! the Ollama probe. Loopback goes with WINHTTP_ACCESS_TYPE_NO_PROXY (a
//! proxy must never see a local request); everything else uses the
//! system's proxy settings. Redirects are never followed (a key must not
//! follow one to another host), cookies are off, and the body is capped.
//!
//! Needs the `Win32_Networking_WinHttp` feature of the `windows` crate,
//! which windows-app/Cargo.toml does not enable yet: this file is compiled
//! out until P0 adds the feature and replaces `all(windows, any())` with
//! `windows` below.
// TODO(P0): enable Win32_Networking_WinHttp, then `all(windows, any())` -> `windows`.
#![cfg(all(windows, any()))]

use std::ffi::c_void;
use std::time::Duration;

use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
    WINHTTP_DISABLE_COOKIES, WINHTTP_FLAG_REFRESH, WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS,
    WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest,
    WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::core::{HSTRING, PCWSTR};

use super::keycheck::{Http, MAX_BODY, is_loopback_host, parse_url};

/// One handle, closed on drop.
struct H(*mut c_void);

impl Drop for H {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: a handle WinHTTP gave us, closed exactly once.
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn last_error(what: &str) -> String {
    format!("{what}: {}", windows::core::Error::from_thread())
}

/// WinHTTP, synchronous; one session per request (rare calls).
#[derive(Clone, Copy, Debug, Default)]
pub struct WinHttp;

impl Http for WinHttp {
    fn get(&self, url: &str, headers: &[(&str, &str)], timeout: Duration) -> Result<(u16, String), String> {
        let u = parse_url(url).ok_or("not a URL")?;
        let secure = match u.scheme.as_str() {
            "https" => true,
            "http" => false,
            _ => return Err("only http and https".into()),
        };
        if u.has_userinfo {
            return Err("credentials in a URL are never sent".into());
        }
        for (k, v) in headers {
            if k.contains(['\r', '\n', ':']) || v.contains(['\r', '\n']) {
                return Err("bad header".into());
            }
        }
        let loopback = is_loopback_host(&u.host);
        let ms = timeout.as_millis().clamp(1, i32::MAX as u128) as i32;
        // SAFETY: handles are wrapped in `H` and closed in reverse order;
        // every buffer passed in outlives the call that reads it.
        unsafe {
            let access = if loopback {
                WINHTTP_ACCESS_TYPE_NO_PROXY
            } else {
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
            };
            let session = H(WinHttpOpen(
                &HSTRING::from("Freefall"),
                access,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ));
            if session.0.is_null() {
                return Err(last_error("WinHttpOpen"));
            }
            WinHttpSetTimeouts(session.0, ms, ms, ms, ms).map_err(|e| e.to_string())?;
            let port = u.port.unwrap_or(if secure { 443 } else { 80 });
            let connect = H(WinHttpConnect(session.0, &HSTRING::from(u.host.as_str()), port, 0));
            if connect.0.is_null() {
                return Err(last_error("WinHttpConnect"));
            }
            let mut flags = WINHTTP_FLAG_REFRESH.0;
            if secure {
                flags |= WINHTTP_FLAG_SECURE.0;
            }
            let request = H(WinHttpOpenRequest(
                connect.0,
                &HSTRING::from("GET"),
                &HSTRING::from(u.path.as_str()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_OPEN_REQUEST_FLAGS(flags),
            ));
            if request.0.is_null() {
                return Err(last_error("WinHttpOpenRequest"));
            }
            let never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_le_bytes();
            WinHttpSetOption(Some(request.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&never))
                .map_err(|e| e.to_string())?;
            let no_cookies = WINHTTP_DISABLE_COOKIES.to_le_bytes();
            let _ = WinHttpSetOption(Some(request.0), WINHTTP_OPTION_DISABLE_FEATURE, Some(&no_cookies));
            if !headers.is_empty() {
                let all: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
                let wide: Vec<u16> = all.encode_utf16().collect();
                WinHttpAddRequestHeaders(request.0, &wide, WINHTTP_ADDREQ_FLAG_ADD).map_err(|e| e.to_string())?;
            }
            WinHttpSendRequest(request.0, None, None, 0, 0, 0).map_err(|e| e.to_string())?;
            WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|e| e.to_string())?;
            let mut status = 0u32;
            let mut len = std::mem::size_of::<u32>() as u32;
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&mut status as *mut u32).cast()),
                &mut len,
                std::ptr::null_mut(),
            )
            .map_err(|e| e.to_string())?;
            let mut body = vec![];
            let mut chunk = vec![0u8; 16 * 1024];
            loop {
                let mut got = 0u32;
                WinHttpReadData(request.0, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut got)
                    .map_err(|e| e.to_string())?;
                if got == 0 {
                    break;
                }
                body.extend_from_slice(&chunk[..got as usize]);
                if body.len() >= MAX_BODY {
                    body.truncate(MAX_BODY);
                    break;
                }
            }
            Ok((status as u16, String::from_utf8_lossy(&body).into_owned()))
        }
    }
}
