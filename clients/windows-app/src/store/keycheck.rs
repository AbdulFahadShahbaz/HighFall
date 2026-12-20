//! Key check (F05, UI-05): a pasted API key is checked before it is saved
//! with one free request that lists models or describes the key. No
//! screenshot, no prompt, nothing billed. Port of FreefallCore/KeyCheck.swift.
//!
//! The request goes where the brain will send that key: the company's own
//! API, or the custom base URL the user set for it
//! (`FREEFALL_<VENDOR>_BASE_URL`). A base URL the brain itself would refuse
//! never gets the key: it is saved unchecked and shown as not verified.

use std::time::Duration;

/// The network, as the key check and the Ollama probe use it. Windows:
/// WinHTTP (`win_http`); tests: a fake.
pub trait Http: Send + Sync {
    /// GET `url` with `headers`; the status code and the body (capped).
    /// Err: no answer at all (offline, refused, timed out).
    fn get(&self, url: &str, headers: &[(&str, &str)], timeout: Duration) -> Result<(u16, String), String>;
}

/// What the check says.
#[derive(Clone, Debug, PartialEq)]
pub enum KeyVerdict {
    /// The company (or the gateway) accepted the key.
    Good,
    /// Accepted, but over its limit or out of credit.
    Limited,
    /// The company refused the key (the message to show).
    Refused(String),
    /// No answer we can trust (offline, a server error): the user decides.
    NoAnswer,
    /// Saved without a check: a custom base URL that was not checked, or a
    /// gateway that gave no usable answer.
    NotVerified,
}

pub const REFUSED_MESSAGE: &str = "The company refused this key. Check it and paste it again.";

impl KeyVerdict {
    /// Save without asking again.
    pub fn saves(&self) -> bool {
        matches!(self, KeyVerdict::Good | KeyVerdict::Limited | KeyVerdict::NotVerified)
    }

    /// One plain sentence for the page.
    pub fn message(&self) -> String {
        match self {
            KeyVerdict::Good => "Key checked and saved in Credential Manager.".into(),
            KeyVerdict::Limited => {
                "Key accepted and saved, but the company says it is over its limit or out of credit.".into()
            }
            KeyVerdict::Refused(m) => m.clone(),
            KeyVerdict::NoAnswer => "Could not check the key (no connection?). Save it anyway, or try again.".into(),
            KeyVerdict::NotVerified => {
                "Saved in Credential Manager, not verified: your custom base URL could not confirm the key.".into()
            }
        }
    }
}

/// The brain's vendor and default base URL for a provider
/// (config.py DEFAULT_BASE_URLS), the check's path and the key's headers.
struct Route {
    vendor: &'static str,
    base: &'static str,
    path: &'static str,
    headers: fn(&str) -> Vec<(String, String)>,
}

fn bearer(k: &str) -> Vec<(String, String)> {
    vec![("Authorization".into(), format!("Bearer {k}"))]
}

fn route(provider: &str) -> Option<Route> {
    Some(match provider {
        "OpenAI" => Route {
            vendor: "openai",
            base: "https://api.openai.com/v1",
            path: "/models",
            headers: bearer,
        },
        "Anthropic" => Route {
            vendor: "anthropic",
            base: "https://api.anthropic.com/v1",
            path: "/models",
            headers: |k| {
                vec![
                    ("x-api-key".into(), k.into()),
                    ("anthropic-version".into(), "2023-06-01".into()),
                ]
            },
        },
        "Gemini" => Route {
            vendor: "gemini",
            base: "https://generativelanguage.googleapis.com/v1beta",
            path: "/models",
            headers: |k| vec![("x-goog-api-key".into(), k.into())],
        },
        "OpenRouter" => Route {
            vendor: "openrouter",
            base: "https://openrouter.ai/api/v1",
            path: "/key",
            headers: bearer,
        },
        "DeepSeek" => Route {
            vendor: "deepseek",
            base: "https://api.deepseek.com",
            path: "/models",
            headers: bearer,
        },
        _ => return None,
    })
}

/// The brain's vendor name for a provider with a key check.
pub fn vendor(provider: &str) -> Option<&'static str> {
    route(provider).map(|r| r.vendor)
}

/// The parts of an absolute http(s) URL the checks need.
#[derive(Clone, Debug, PartialEq)]
pub struct UrlParts {
    pub scheme: String,
    /// Without brackets for IPv6.
    pub host: String,
    pub port: Option<u16>,
    /// Path and query, "/" when empty.
    pub path: String,
    pub has_userinfo: bool,
}

/// Split `url`; None when it is not `scheme://host...` or the port is bad.
pub fn parse_url(url: &str) -> Option<UrlParts> {
    let url = url.trim();
    let (scheme, rest) = url.split_once("://")?;
    if scheme.is_empty() || !scheme.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)) {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let tail = tail.split('#').next().unwrap_or("");
    let (has_userinfo, hostport) = match authority.rfind('@') {
        Some(i) => (true, &authority[i + 1..]),
        None => (false, authority),
    };
    let (host, port) = if let Some(v6) = hostport.strip_prefix('[') {
        let close = v6.find(']')?;
        let after = &v6[close + 1..];
        let port = match after.strip_prefix(':') {
            Some(p) => Some(p.parse::<u16>().ok()?),
            None if after.is_empty() => None,
            None => return None,
        };
        (v6[..close].to_string(), port)
    } else {
        match hostport.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p.parse::<u16>().ok()?)),
            None => (hostport.to_string(), None),
        }
    };
    if host.is_empty() {
        return None;
    }
    let path = if tail.is_empty() {
        "/".to_string()
    } else if tail.starts_with('?') {
        format!("/{tail}")
    } else {
        tail.to_string()
    };
    Some(UrlParts {
        scheme: scheme.to_ascii_lowercase(),
        host,
        port,
        path,
        has_userinfo,
    })
}

/// localhost, 127.0.0.0/8 or ::1.
pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim_end_matches('.');
    h.eq_ignore_ascii_case("localhost") || h.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// Would the brain send keys to this base URL? `check_base_url` in
/// config.py: http or https with a host, no credentials in the URL, and
/// cleartext http only to this computer (or with
/// FREEFALL_ALLOW_CLEARTEXT_BASE_URL=1).
pub fn brain_allows(base_url: &str, allow_cleartext: bool) -> bool {
    let Some(u) = parse_url(base_url) else {
        return false;
    };
    if u.has_userinfo {
        return false;
    }
    match u.scheme.as_str() {
        "https" => true,
        "http" => allow_cleartext || is_loopback_host(&u.host),
        _ => false,
    }
}

/// One check request.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// Sent to a custom base URL, not the company's own API.
    pub custom: bool,
}

/// What a check does for this provider and base URL.
#[derive(Clone, Debug, PartialEq)]
pub enum Plan {
    Send(KeyRequest),
    /// Save without sending the key anywhere: a base URL the brain would refuse.
    SaveUnchecked,
    /// Nothing to check (no key, or a provider without a key).
    Nothing,
}

/// The request timeout.
pub const TIMEOUT: Duration = Duration::from_secs(10);

/// `base_url`: the custom base URL the brain will use for this provider
/// (None or empty: the company's own API).
pub fn plan(provider: &str, key: &str, base_url: Option<&str>, allow_cleartext: bool) -> Plan {
    let k = key.trim();
    let Some(r) = route(provider) else {
        return Plan::Nothing;
    };
    if k.is_empty() {
        return Plan::Nothing;
    }
    // A key with a line break would split the header: never sent.
    if k.chars().any(|c| c.is_control()) {
        return Plan::SaveUnchecked;
    }
    let custom = base_url.map(|b| b.trim().trim_matches('/')).unwrap_or("");
    let is_custom = !custom.is_empty() && custom != r.base;
    if is_custom && !brain_allows(custom, allow_cleartext) {
        return Plan::SaveUnchecked;
    }
    let url = format!("{}{}", if is_custom { custom } else { r.base }, r.path);
    if parse_url(&url).is_none() {
        return Plan::SaveUnchecked;
    }
    Plan::Send(KeyRequest {
        url,
        headers: (r.headers)(k),
        custom: is_custom,
    })
}

/// The status of the check -> a verdict (None: no response at all). A
/// custom base URL that gives no usable answer saves the key as not
/// verified; a refusal is still a refusal.
pub fn verdict(status: Option<u16>, custom: bool) -> KeyVerdict {
    let Some(status) = status else {
        return if custom {
            KeyVerdict::NotVerified
        } else {
            KeyVerdict::NoAnswer
        };
    };
    match status {
        200..=299 => KeyVerdict::Good,
        401 | 403 => KeyVerdict::Refused(REFUSED_MESSAGE.into()),
        402 | 429 => KeyVerdict::Limited,
        400 if !custom => KeyVerdict::Refused(REFUSED_MESSAGE.into()), // Gemini: 400 API_KEY_INVALID
        _ if custom => KeyVerdict::NotVerified,
        _ => KeyVerdict::NoAnswer,
    }
}

/// Run the check with an explicit base URL and cleartext rule.
pub fn check_key_with(
    provider: &str,
    key: &str,
    base_url: Option<&str>,
    allow_cleartext: bool,
    http: &dyn Http,
) -> KeyVerdict {
    match plan(provider, key, base_url, allow_cleartext) {
        Plan::Nothing => KeyVerdict::NoAnswer,
        Plan::SaveUnchecked => KeyVerdict::NotVerified,
        Plan::Send(r) => {
            let headers: Vec<(&str, &str)> = r.headers.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
            let status = http.get(&r.url, &headers, TIMEOUT).ok().map(|(s, _)| s);
            verdict(status, r.custom)
        }
    }
}

/// Run the check. `base_url`: the custom base URL (None: the one this
/// environment gives the brain, FREEFALL_<VENDOR>_BASE_URL).
pub fn check_key(provider: &str, key: &str, base_url: Option<&str>, http: &dyn Http) -> KeyVerdict {
    let env_base = vendor(provider).and_then(freefall_client_core::disclosure::env_base_url);
    let base = base_url.map(str::to_string).or(env_base);
    let cleartext = std::env::var("FREEFALL_ALLOW_CLEARTEXT_BASE_URL").is_ok_and(|v| v == "1");
    check_key_with(provider, key, base.as_deref(), cleartext, http)
}

// --- Loopback HTTP without WinHTTP ----------------------------------------

/// Plain HTTP/1.1 GET over a TCP socket, for loopback addresses only (the
/// Ollama probe): no proxy, no TLS. Anything else is refused.
#[derive(Clone, Copy, Debug, Default)]
pub struct LoopbackHttp;

/// Body cap for every answer we read.
pub const MAX_BODY: usize = 256 * 1024;

impl Http for LoopbackHttp {
    fn get(&self, url: &str, headers: &[(&str, &str)], timeout: Duration) -> Result<(u16, String), String> {
        use std::io::{Read, Write};
        use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
        let u = parse_url(url).ok_or("not a URL")?;
        if u.scheme != "http" || !is_loopback_host(&u.host) || u.has_userinfo {
            return Err("only plain http to this computer".into());
        }
        let port = u.port.unwrap_or(80);
        let host = if u.host.eq_ignore_ascii_case("localhost") {
            "127.0.0.1"
        } else {
            u.host.as_str()
        };
        let addr: SocketAddr = (host, port)
            .to_socket_addrs()
            .map_err(|e| e.to_string())?
            .find(|a| a.ip().is_loopback())
            .ok_or("no loopback address")?;
        let mut s = TcpStream::connect_timeout(&addr, timeout).map_err(|e| e.to_string())?;
        s.set_read_timeout(Some(timeout)).map_err(|e| e.to_string())?;
        s.set_write_timeout(Some(timeout)).map_err(|e| e.to_string())?;
        let mut req = format!(
            "GET {} HTTP/1.1\r\nHost: {}:{port}\r\nConnection: close\r\nAccept: application/json\r\n",
            u.path, u.host
        );
        for (k, v) in headers {
            if k.contains(['\r', '\n', ':']) || v.contains(['\r', '\n']) {
                return Err("bad header".into());
            }
            req.push_str(&format!("{k}: {v}\r\n"));
        }
        req.push_str("\r\n");
        s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
        let mut buf = vec![];
        s.take((MAX_BODY + 16 * 1024) as u64)
            .read_to_end(&mut buf)
            .map_err(|e| e.to_string())?;
        parse_http_response(&buf)
    }
}

/// A raw HTTP/1.x response -> (status, body). Handles chunked bodies.
pub fn parse_http_response(raw: &[u8]) -> Result<(u16, String), String> {
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or("no header end")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let mut body = &raw[split + 4..];
    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    if !parts.next().is_some_and(|v| v.starts_with("HTTP/1.")) {
        return Err("not HTTP".into());
    }
    let status: u16 = parts.next().and_then(|c| c.parse().ok()).ok_or("no status")?;
    let chunked = lines.any(|l| {
        let l = l.to_ascii_lowercase();
        l.starts_with("transfer-encoding:") && l.contains("chunked")
    });
    let mut out = vec![];
    if chunked {
        while let Some(eol) = body.windows(2).position(|w| w == b"\r\n") {
            let size_text = String::from_utf8_lossy(&body[..eol]);
            let size =
                usize::from_str_radix(size_text.split(';').next().unwrap_or("").trim(), 16).map_err(|_| "bad chunk")?;
            body = &body[eol + 2..];
            if size == 0 || body.len() < size {
                out.extend_from_slice(&body[..size.min(body.len())]);
                break;
            }
            out.extend_from_slice(&body[..size]);
            body = body.get(size + 2..).unwrap_or(&[]);
        }
    } else {
        out.extend_from_slice(body);
    }
    out.truncate(MAX_BODY);
    Ok((status, String::from_utf8_lossy(&out).into_owned()))
}

#[cfg(test)]
pub(crate) mod fake {
    use super::*;
    use std::sync::Mutex;

    /// One request: the URL and its headers.
    pub type Seen = (String, Vec<(String, String)>);

    /// Answers from a script and records every request.
    pub struct FakeHttp {
        pub answer: Result<(u16, String), String>,
        pub seen: Mutex<Vec<Seen>>,
    }

    impl FakeHttp {
        pub fn status(s: u16) -> FakeHttp {
            FakeHttp {
                answer: Ok((s, String::new())),
                seen: Mutex::new(vec![]),
            }
        }
        pub fn body(s: u16, b: &str) -> FakeHttp {
            FakeHttp {
                answer: Ok((s, b.into())),
                seen: Mutex::new(vec![]),
            }
        }
        pub fn offline() -> FakeHttp {
            FakeHttp {
                answer: Err("offline".into()),
                seen: Mutex::new(vec![]),
            }
        }
    }

    impl Http for FakeHttp {
        fn get(&self, url: &str, headers: &[(&str, &str)], _: Duration) -> Result<(u16, String), String> {
            self.seen.lock().unwrap().push((
                url.into(),
                headers.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
            ));
            self.answer.clone()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::FakeHttp;
    use super::*;

    #[test]
    fn requests_per_provider() {
        let Plan::Send(r) = plan("OpenAI", " sk-x ", None, false) else {
            panic!()
        };
        assert_eq!(r.url, "https://api.openai.com/v1/models");
        assert_eq!(
            r.headers,
            vec![("Authorization".to_string(), "Bearer sk-x".to_string())]
        );
        assert!(!r.custom);
        let Plan::Send(r) = plan("Anthropic", "k", None, false) else {
            panic!()
        };
        assert_eq!(r.url, "https://api.anthropic.com/v1/models");
        assert!(r.headers.contains(&("anthropic-version".into(), "2023-06-01".into())));
        assert!(r.headers.contains(&("x-api-key".into(), "k".into())));
        let Plan::Send(r) = plan("Gemini", "k", None, false) else {
            panic!()
        };
        assert_eq!(r.headers, vec![("x-goog-api-key".to_string(), "k".to_string())]);
        let Plan::Send(r) = plan("OpenRouter", "k", None, false) else {
            panic!()
        };
        assert_eq!(r.url, "https://openrouter.ai/api/v1/key");
        let Plan::Send(r) = plan("DeepSeek", "k", Some("https://api.deepseek.com/"), false) else {
            panic!()
        };
        assert_eq!(r.url, "https://api.deepseek.com/models");
        assert!(!r.custom, "the company's own base URL is not custom");
        assert_eq!(plan("Local", "k", None, false), Plan::Nothing);
        assert_eq!(plan("OpenAI", "  ", None, false), Plan::Nothing);
        assert_eq!(plan("OpenAI", "a\r\nX: y", None, false), Plan::SaveUnchecked);
        assert_eq!(vendor("Gemini"), Some("gemini"));
    }

    #[test]
    fn custom_base_urls_follow_the_brain_rule() {
        let Plan::Send(r) = plan("OpenAI", "k", Some("https://gw.example/v1/"), false) else {
            panic!()
        };
        assert_eq!(r.url, "https://gw.example/v1/models");
        assert!(r.custom);
        assert!(matches!(
            plan("OpenAI", "k", Some("http://127.0.0.1:4000/v1"), false),
            Plan::Send(_)
        ));
        assert!(matches!(
            plan("OpenAI", "k", Some("http://[::1]:4000/v1"), false),
            Plan::Send(_)
        ));
        assert_eq!(
            plan("OpenAI", "k", Some("http://gw.example/v1"), false),
            Plan::SaveUnchecked
        );
        assert!(matches!(
            plan("OpenAI", "k", Some("http://gw.example/v1"), true),
            Plan::Send(_)
        ));
        assert_eq!(
            plan("OpenAI", "k", Some("https://u:p@gw.example/v1"), false),
            Plan::SaveUnchecked
        );
        assert_eq!(
            plan("OpenAI", "k", Some("ftp://gw.example"), false),
            Plan::SaveUnchecked
        );
        assert_eq!(plan("OpenAI", "k", Some("gw.example"), false), Plan::SaveUnchecked);
        assert!(!brain_allows("https://", false));
        assert!(brain_allows("http://localhost./v1", false));
    }

    #[test]
    fn the_response_classifier() {
        assert_eq!(verdict(Some(200), false), KeyVerdict::Good);
        assert_eq!(verdict(Some(204), true), KeyVerdict::Good);
        assert!(matches!(verdict(Some(401), false), KeyVerdict::Refused(_)));
        assert!(matches!(verdict(Some(403), true), KeyVerdict::Refused(_)));
        assert_eq!(verdict(Some(402), false), KeyVerdict::Limited);
        assert_eq!(verdict(Some(429), true), KeyVerdict::Limited);
        assert!(matches!(verdict(Some(400), false), KeyVerdict::Refused(_)));
        assert_eq!(verdict(Some(400), true), KeyVerdict::NotVerified);
        assert_eq!(verdict(Some(500), false), KeyVerdict::NoAnswer);
        assert_eq!(verdict(Some(404), true), KeyVerdict::NotVerified);
        assert_eq!(verdict(None, false), KeyVerdict::NoAnswer);
        assert_eq!(verdict(None, true), KeyVerdict::NotVerified);
        assert!(KeyVerdict::Good.saves() && KeyVerdict::Limited.saves() && KeyVerdict::NotVerified.saves());
        assert!(!KeyVerdict::NoAnswer.saves() && !KeyVerdict::Refused(String::new()).saves());
        assert!(KeyVerdict::NoAnswer.message().contains("Save it anyway"));
    }

    #[test]
    fn checks_go_through_the_http_seam() {
        let h = FakeHttp::status(401);
        assert!(matches!(
            check_key_with("OpenAI", "sk-1", None, false, &h),
            KeyVerdict::Refused(_)
        ));
        let seen = h.seen.lock().unwrap();
        assert_eq!(seen[0].0, "https://api.openai.com/v1/models");
        drop(seen);
        assert_eq!(
            check_key_with("Gemini", "k", None, false, &FakeHttp::offline()),
            KeyVerdict::NoAnswer
        );
        assert_eq!(
            check_key_with("OpenAI", "k", Some("https://gw.example"), false, &FakeHttp::offline()),
            KeyVerdict::NotVerified
        );
        // A refused base URL never sees the key.
        let h = FakeHttp::status(200);
        assert_eq!(
            check_key_with("OpenAI", "k", Some("http://gw.example"), false, &h),
            KeyVerdict::NotVerified
        );
        assert!(h.seen.lock().unwrap().is_empty());
        assert_eq!(
            check_key("Anthropic", "k", Some(""), &FakeHttp::status(200)),
            KeyVerdict::Good
        );
    }

    #[test]
    fn urls_parse() {
        let u = parse_url("https://user:pw@Example.com:8443/v1/x?y=1#f").unwrap();
        assert_eq!(
            (
                u.scheme.as_str(),
                u.host.as_str(),
                u.port,
                u.path.as_str(),
                u.has_userinfo
            ),
            ("https", "Example.com", Some(8443), "/v1/x?y=1", true)
        );
        assert_eq!(parse_url("http://h").unwrap().path, "/");
        assert_eq!(parse_url("http://h?q").unwrap().path, "/?q");
        assert_eq!(parse_url("http://[::1]:11434/v1").unwrap().host, "::1");
        assert!(parse_url("http://h:99999").is_none());
        assert!(parse_url("nope").is_none());
        assert!(is_loopback_host("127.0.0.2") && is_loopback_host("::1") && !is_loopback_host("10.0.0.1"));
    }

    #[test]
    fn raw_responses_parse() {
        let r = parse_http_response(b"HTTP/1.1 200 OK\r\nContent-Type: x\r\n\r\n{\"a\":1}").unwrap();
        assert_eq!(r, (200, "{\"a\":1}".into()));
        let r = parse_http_response(
            b"HTTP/1.1 404 NF\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\n\r\n",
        )
        .unwrap();
        assert_eq!(r, (404, "abcde".into()));
        assert!(parse_http_response(b"garbage").is_err());
        assert!(parse_http_response(b"SSH-2.0\r\n\r\n").is_err());
    }

    #[test]
    fn loopback_http_refuses_other_hosts() {
        // Refused before any socket is opened.
        let h = LoopbackHttp;
        assert!(h.get("https://api.openai.com/v1/models", &[], TIMEOUT).is_err());
        assert!(h.get("http://example.com/", &[], TIMEOUT).is_err());
    }
}
