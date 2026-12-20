//! Redaction (F22, UI-22): key values and credential shapes scrubbed from
//! text before it is shown, logged or copied into a report. A port of
//! `redact()` in src/freefall/redact.py (the brain's own scrubber), plus the
//! Mac's Groq (`gsk_`) and xAI (`xai-`) shapes (BrainLaunch.redactPatterns).
//!
//! The crate has no regex engine, and the brain's patterns use lookahead,
//! so each pattern is a small hand-written matcher with the same
//! leftmost-first, greedy semantics, applied in the same order. Every
//! matcher is linear per start position and the text is capped at 64 KB,
//! as in the brain. The tests are the brain's redact corpus.

/// What a scrubbed value becomes.
pub const MARK: &str = "[redacted]";
/// Only the first 64 KB (in characters) is scanned and kept.
pub const MAX_SCAN: usize = 64 * 1024;
/// Shorter values are not keys and would scrub ordinary words.
pub const MIN_SECRET_LEN: usize = 8;

/// `text` with every value of `secrets` (8+ characters, longest first),
/// URL credentials and token shapes scrubbed.
pub fn redact(text: &str, secrets: &[String]) -> String {
    if text.is_empty() {
        return String::new();
    }
    let mut t: String = text.chars().take(MAX_SCAN).collect();
    let mut values: Vec<&str> = secrets
        .iter()
        .map(String::as_str)
        .filter(|s| s.chars().count() >= MIN_SECRET_LEN)
        .collect();
    values.sort_by(|a, b| b.chars().count().cmp(&a.chars().count()).then(a.cmp(b)));
    values.dedup();
    for v in values {
        if t.contains(v) {
            t = t.replace(v, MARK);
        }
    }
    if t.contains("://") {
        t = scrub_url_credentials(&t);
    }
    let mut c: Vec<char> = t.chars().collect();
    for m in MATCHERS {
        c = substitute(&c, m);
    }
    c.into_iter().collect()
}

/// Passwords in proxy settings (`*_PROXY` variables), raw and
/// percent-decoded, so an error that quotes one outside a URL is scrubbed too.
pub fn proxy_passwords(env: &[(String, String)]) -> Vec<String> {
    let mut out: Vec<String> = vec![];
    for (k, v) in env {
        if !k.to_ascii_uppercase().ends_with("_PROXY") {
            continue;
        }
        let url = if v.contains("://") { v.clone() } else { format!("//{v}") };
        let rest = url.split_once("//").map_or("", |(_, r)| r);
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let Some((userinfo, _)) = authority.rsplit_once('@') else {
            continue;
        };
        let Some((_, pw)) = userinfo.split_once(':') else {
            continue;
        };
        if pw.is_empty() {
            continue;
        }
        for p in [pw.to_string(), percent_decode(pw)] {
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |c: u8| (c as char).to_digit(16);
    let mut out = vec![];
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2]))
        {
            out.push((h * 16 + l) as u8);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// user:password@ in a URL (a proxy URL in a connection error): from the
/// first "://" to the last "@" of each whitespace-free token, since the
/// password may hold "/" or "@". The host and port after it stay readable.
pub fn scrub_url_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut token = String::new();
    let flush = |token: &mut String, out: &mut String| {
        if let Some(start) = token.find("://")
            && let Some(at) = token.rfind('@')
            && at >= start + 3
        {
            out.push_str(&token[..start]);
            out.push_str("://");
            out.push_str(MARK);
            out.push_str(&token[at..]);
        } else {
            out.push_str(token);
        }
        token.clear();
    };
    for ch in text.chars() {
        if is_space(ch) {
            flush(&mut token, &mut out);
            out.push(ch);
        } else {
            token.push(ch);
        }
    }
    flush(&mut token, &mut out);
    out
}

// --- The matcher engine ----------------------------------------------------

/// One pattern: at `i`, the end of a match and its replacement.
type Matcher = fn(&[char], usize) -> Option<(usize, String)>;

/// `re.sub` over every leftmost, non-overlapping match.
fn substitute(t: &[char], m: Matcher) -> Vec<char> {
    let mut out = Vec::with_capacity(t.len());
    let mut i = 0;
    while i < t.len() {
        match m(t, i) {
            Some((end, rep)) if end > i => {
                out.extend(rep.chars());
                i = end;
            }
            _ => {
                out.push(t[i]);
                i += 1;
            }
        }
    }
    out
}

/// Python's `\s` for str.
fn is_space(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}

/// Python's `\w` for str.
fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// `\b` at position i.
fn boundary(t: &[char], i: usize) -> bool {
    let before = i > 0 && is_word(t[i - 1]);
    let after = i < t.len() && is_word(t[i]);
    before != after
}

/// The literal `lit` at `i`, ASCII case-insensitively when `ci`; its end.
fn lit(t: &[char], i: usize, lit: &str, ci: bool) -> Option<usize> {
    let mut j = i;
    for l in lit.chars() {
        let c = *t.get(j)?;
        let ok = if ci { c.eq_ignore_ascii_case(&l) } else { c == l };
        if !ok {
            return None;
        }
        j += 1;
    }
    Some(j)
}

/// The first alternative (in order) matching at `i`; its end.
fn alt(t: &[char], i: usize, alts: &[&str], ci: bool) -> Option<usize> {
    alts.iter().find_map(|a| lit(t, i, a, ci))
}

/// Every alternative's end at `i` (for patterns where a later piece decides).
fn alt_all(t: &[char], i: usize, alts: &[&str], ci: bool) -> Vec<usize> {
    alts.iter().filter_map(|a| lit(t, i, a, ci)).collect()
}

/// The end of the longest run from `i` of chars passing `f`.
fn run(t: &[char], i: usize, f: impl Fn(char) -> bool) -> usize {
    let mut j = i;
    while j < t.len() && f(t[j]) {
        j += 1;
    }
    j
}

fn text(t: &[char], a: usize, b: usize) -> String {
    t[a..b].iter().collect()
}

/// `[^\s"',;&}]`: a header or JSON value character.
fn value_char(c: char) -> bool {
    !is_space(c) && !"\"',;&}".contains(c)
}

/// `(?:Token|ApiKey|...|SCRAM-SHA-[0-9]+)` at `i`, each alternative's end
/// in order (SCRAM-SHA- takes its digits greedily).
fn scheme_ends(t: &[char], i: usize) -> Vec<usize> {
    const SCHEMES: [&str; 12] = [
        "Token",
        "ApiKey",
        "API-Key",
        "OAuth",
        "Digest",
        "Negotiate",
        "Hawk",
        "Mutual",
        "HOBA",
        "MAC",
        "HMAC",
        "AWS4-HMAC-SHA256",
    ];
    let mut v = alt_all(t, i, &SCHEMES, true);
    if let Some(j) = lit(t, i, "SCRAM-SHA-", true) {
        let k = run(t, j, |c| c.is_ascii_digit());
        if k > j {
            v.push(k);
        }
    }
    v
}

/// `(?:Bearer|Basic|<scheme>)\b` at `i` (the lookaheads).
fn scheme_word_at(t: &[char], i: usize, with_bearer: bool) -> bool {
    let mut ends = scheme_ends(t, i);
    if with_bearer {
        ends.extend(alt_all(t, i, &["Bearer", "Basic"], true));
    }
    ends.into_iter().any(|e| boundary(t, e))
}

/// `"?\s*[:=]\s*` after a key name at `i`: (end of the separator before the
/// trailing spaces, end after them).
fn separator(t: &[char], i: usize) -> Option<(usize, usize)> {
    let mut j = i;
    if t.get(j) == Some(&'"') {
        j += 1;
    }
    j = run(t, j, is_space);
    if !matches!(t.get(j), Some(':') | Some('=')) {
        return None;
    }
    let colon = j + 1;
    Some((colon, run(t, colon, is_space)))
}

const MATCHERS: [Matcher; 13] = [
    bearer_basic,
    authorization_known_scheme,
    authorization_other,
    query_secret,
    key_value,
    signature_value,
    |t, i| prefixed(t, i, "sk-", 8, |c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
    |t, i| prefixed(t, i, "gsk_", 16, |c| c.is_ascii_alphanumeric()),
    |t, i| prefixed(t, i, "xai-", 16, |c| c.is_ascii_alphanumeric()),
    slack,
    |t, i| prefixed(t, i, "vck_", 16, |c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
    |t, i| prefixed(t, i, "AIza", 30, |c| c.is_ascii_alphanumeric() || c == '_' || c == '-'),
    jwt,
];

/// `\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=\-]{6,}` (i) -> `\1 [redacted]`.
fn bearer_basic(t: &[char], i: usize) -> Option<(usize, String)> {
    if !boundary(t, i) {
        return None;
    }
    let w = alt(t, i, &["Bearer", "Basic"], true)?;
    let s = run(t, w, is_space);
    if s == w {
        return None;
    }
    let e = run(t, s, |c| c.is_ascii_alphanumeric() || "._~+/=-".contains(c));
    (e - s >= 6).then(|| (e, format!("{} {MARK}", text(t, i, w))))
}

/// `(authorization"?\s*[:=]\s*"?<scheme>\s+)[^\s"',;&}]{6,}` (i) -> `\1[redacted]`.
fn authorization_known_scheme(t: &[char], i: usize) -> Option<(usize, String)> {
    let a = lit(t, i, "authorization", true)?;
    let (_, mut j) = separator(t, a)?;
    if t.get(j) == Some(&'"') {
        j += 1;
    }
    for s in scheme_ends(t, j) {
        let w = run(t, s, is_space);
        if w == s {
            continue;
        }
        let e = run(t, w, value_char);
        if e - w >= 6 {
            return Some((e, format!("{}{MARK}", text(t, i, w))));
        }
    }
    None
}

/// `(authorization"?\s*[:=]\s*"?)(?!\s*(?:(?:Bearer|Basic)|<scheme>)\b)[^\r\n"']+`
/// (i) -> `\1[redacted]`: an unknown scheme cannot be told apart from the
/// token, so nothing of the value survives.
fn authorization_other(t: &[char], i: usize) -> Option<(usize, String)> {
    let a = lit(t, i, "authorization", true)?;
    let (colon, spaced) = separator(t, a)?;
    // The group's end, in the order the regex backtracks: the optional
    // quote taken, then the trailing spaces given back one by one.
    // Linear in the spaces: the lookahead skips them itself, so it says
    // the same for every unquoted end; the body then starts at the last
    // end whose character it can take.
    let body = |c: char| !"\r\n\"'".contains(c);
    let hit = |g: usize| Some((run(t, g, body), format!("{}{MARK}", text(t, i, g))));
    if t.get(spaced) == Some(&'"') {
        let g = spaced + 1;
        if !scheme_word_at(t, run(t, g, is_space), true) && t.get(g).is_some_and(|c| body(*c)) {
            return hit(g);
        }
    }
    if scheme_word_at(t, spaced, true) {
        return None;
    }
    (colon..=spaced)
        .rev()
        .find(|&g| t.get(g).is_some_and(|c| body(*c)))
        .and_then(hit)
}

/// `([?&;](?:key|api[_-]?key|...)=)[^&\s"'<>]+` (i) -> `\1[redacted]`.
fn query_secret(t: &[char], i: usize) -> Option<(usize, String)> {
    if !matches!(t.get(i), Some('?') | Some('&') | Some(';')) {
        return None;
    }
    const NAMES: [&str; 16] = [
        "key",
        "api_key",
        "api-key",
        "apikey",
        "access_token",
        "access-token",
        "accesstoken",
        "token",
        "secret",
        "sig",
        "signature",
        "x-amz-signature",
        "x-amz-security-token",
        "x-amz-credential",
        "x-goog-signature",
        "x-goog-credential",
    ];
    for n in alt_all(t, i + 1, &NAMES, true) {
        if t.get(n) != Some(&'=') {
            continue;
        }
        let e = run(t, n + 1, |c| !is_space(c) && !"&\"'<>".contains(c));
        if e > n + 1 {
            return Some((e, format!("{}{MARK}", text(t, i, n + 1))));
        }
    }
    None
}

/// `((?:x-goog-api-key|x-api-key|api[_-]?key|access[_-]?token|authorization)"?\s*[:=]\s*"?)
/// (?!Bearer\b|Basic\b|<scheme>\b)[^\s"',;&}]{6,}` (i) -> `\1[redacted]`.
fn key_value(t: &[char], i: usize) -> Option<(usize, String)> {
    const NAMES: [&str; 9] = [
        "x-goog-api-key",
        "x-api-key",
        "api_key",
        "api-key",
        "apikey",
        "access_token",
        "access-token",
        "accesstoken",
        "authorization",
    ];
    for n in alt_all(t, i, &NAMES, true) {
        let Some((_, mut j)) = separator(t, n) else {
            continue;
        };
        if t.get(j) == Some(&'"') {
            j += 1;
        }
        if scheme_word_at(t, j, true) {
            continue;
        }
        let e = run(t, j, value_char);
        if e - j >= 6 {
            return Some((e, format!("{}{MARK}", text(t, i, j))));
        }
    }
    None
}

/// `(\b(?:signature|accountkey|sharedaccesskey|sharedaccesssignature)"?\s*=\s*"?)[^\s"',;&}]{6,}` (i).
fn signature_value(t: &[char], i: usize) -> Option<(usize, String)> {
    if !boundary(t, i) {
        return None;
    }
    const NAMES: [&str; 4] = ["signature", "accountkey", "sharedaccesskey", "sharedaccesssignature"];
    for n in alt_all(t, i, &NAMES, true) {
        let mut j = n;
        if t.get(j) == Some(&'"') {
            j += 1;
        }
        j = run(t, j, is_space);
        if t.get(j) != Some(&'=') {
            continue;
        }
        j = run(t, j + 1, is_space);
        if t.get(j) == Some(&'"') {
            j += 1;
        }
        let e = run(t, j, value_char);
        if e - j >= 6 {
            return Some((e, format!("{}{MARK}", text(t, i, j))));
        }
    }
    None
}

/// `\b<prefix>[class]{min,}` (case-sensitive) -> `[redacted]`.
fn prefixed(t: &[char], i: usize, prefix: &str, min: usize, class: fn(char) -> bool) -> Option<(usize, String)> {
    if !boundary(t, i) {
        return None;
    }
    let p = lit(t, i, prefix, false)?;
    let e = run(t, p, class);
    (e - p >= min).then(|| (e, MARK.to_string()))
}

/// `\bxox[abposr]-[A-Za-z0-9\-]{8,}`.
fn slack(t: &[char], i: usize) -> Option<(usize, String)> {
    if !boundary(t, i) {
        return None;
    }
    let p = lit(t, i, "xox", false)?;
    if !t.get(p).is_some_and(|c| "abposr".contains(*c)) || t.get(p + 1) != Some(&'-') {
        return None;
    }
    let s = p + 2;
    let e = run(t, s, |c| c.is_ascii_alphanumeric() || c == '-');
    (e - s >= 8).then(|| (e, MARK.to_string()))
}

/// `\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]{4,}`.
fn jwt(t: &[char], i: usize) -> Option<(usize, String)> {
    if !boundary(t, i) {
        return None;
    }
    let b64 = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let p = lit(t, i, "eyJ", false)?;
    let a = run(t, p, b64);
    if a - p < 8 || t.get(a) != Some(&'.') {
        return None;
    }
    let b = run(t, a + 1, b64);
    if b - (a + 1) < 4 || t.get(b) != Some(&'.') {
        return None;
    }
    let c = run(t, b + 1, b64);
    (c - (b + 1) >= 4).then(|| (c, MARK.to_string()))
}

#[cfg(test)]
mod tests {
    //! The brain's corpus (tests/test_redact.py), case by case.
    use super::*;

    fn r(t: &str) -> String {
        redact(t, &[])
    }

    fn or_key() -> String {
        format!("sk-or-v1-{}", "0a".repeat(16))
    }
    const ODD_KEY: &str = "zz9plural-z-alpha-synthetic-777";
    fn google_key() -> String {
        format!("AIza{}", "S".repeat(35))
    }

    #[test]
    fn json_message_echoing_the_key() {
        let k = or_key();
        let body = format!(r#"{{"error": {{"message": "Invalid API key: {k}", "code": 401}}, "user_id": "u_123"}}"#);
        let out = redact(&body, std::slice::from_ref(&k));
        assert!(!out.contains(&k) && !out.contains("sk-or") && out.contains("Invalid API key") && out.contains(MARK));
    }

    #[test]
    fn plain_text_body_echoing_headers_and_query() {
        let (k, g) = (or_key(), google_key());
        let body =
            format!("502 Bad Gateway\nGET /v1/chat?key={g}&alt=sse\nAuthorization: Bearer {k}\nx-api-key: {ODD_KEY}\n");
        let out = redact(&body, &[k.clone(), ODD_KEY.into()]);
        for s in [&k, ODD_KEY, &g] {
            assert!(!out.contains(s), "{s} in {out}");
        }
        assert!(out.contains("502 Bad Gateway") && out.contains("alt=sse"));
        assert!(out.contains("Bearer [redacted]") && out.contains("key=[redacted]"));
        // Without the configured values the shapes alone still catch them.
        let out = r(&body);
        for s in [&k, ODD_KEY, &g] {
            assert!(!out.contains(s), "{s} in {out}");
        }
    }

    #[test]
    fn configured_value_without_a_known_shape() {
        let out = redact(&format!("bad token {ODD_KEY}"), &[ODD_KEY.into()]);
        assert_eq!(out, format!("bad token {MARK}"));
    }

    #[test]
    fn shapes_and_custom_key_values() {
        let plain = "plain-value-without-shape-42";
        let body = format!(
            r#"{{"api_key": "{}", "note": "{plain} sk-ant-api03-{}"}}"#,
            "ab".repeat(6),
            "a".repeat(8)
        );
        let out = redact(&body, &[plain.into()]);
        assert!(!out.contains(&"ab".repeat(6)) && !out.contains(plain) && !out.contains("sk-ant"));
        assert!(out.contains("\"note\""));
        assert_eq!(
            r("model not found (404), retry later"),
            "model not found (404), retry later"
        );
        assert_eq!(r("Bearer"), "Bearer");
    }

    #[test]
    fn authorization_other_schemes_scrub_the_token_not_the_scheme() {
        let token = "abcdef1234567890secret";
        for scheme in ["ApiKey", "Token", "OAuth", "Digest"] {
            let out = r(&format!("upstream said Authorization: {scheme} {token} (401)"));
            assert!(!out.contains(token), "{out}");
            assert!(out.contains(&format!("{scheme} {MARK}")), "{out}");
        }
    }

    #[test]
    fn jwt_is_scrubbed() {
        let jwt = [
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9",
            "eyJzdWIiOiJ0ZXN0LXN1YmplY3QifQ",
            "dGVzdHNpZ25hdHVyZWR1bW15",
        ]
        .join(".");
        let out = r(&format!("token rejected: {jwt} retry later"));
        assert!(!out.contains(&jwt));
        assert!(out.contains("token rejected:") && out.contains("retry later"));
    }

    #[test]
    fn longest_extra_secret_wins_over_its_prefix() {
        let long = "secret1234567890";
        let out = redact(&format!("a {long} b"), &[long[..9].into(), long.into()]);
        assert!(!out.contains(long) && !out.contains("4567890"));
        assert_eq!(out, format!("a {MARK} b"));
    }

    #[test]
    fn unknown_authorization_scheme_never_leaves_its_token() {
        let token = "abcdef1234567890secret";
        for scheme in ["CustomScheme", "Foo", "x"] {
            let out = r(&format!("upstream said Authorization: {scheme} {token} (401)"));
            assert!(!out.contains(token), "{out}");
            assert!(out.contains(MARK));
        }
    }

    #[test]
    fn url_credentials_whatever_the_password_holds() {
        let pass = "synthetic-proxy-pass";
        let cases = [
            (
                format!("InvalidProxy: socks5h://user:ab/{pass}@127.0.0.1:9"),
                "socks5h://[redacted]@127.0.0.1:9",
            ),
            (
                format!("cannot connect to http://u:p@ss/{pass}@proxy.example:3128 now"),
                "http://[redacted]@proxy.example:3128 now",
            ),
            (
                "https://api.example/v1/models is fine".to_string(),
                "https://api.example/v1/models is fine",
            ),
        ];
        for (t, kept) in cases {
            let out = r(&t);
            assert!(out.contains(kept) && !out.contains(pass), "{out}");
        }
    }

    #[test]
    fn proxy_passwords_are_scrubbed_anywhere() {
        let (raw, encoded) = ("synthetic/proxy-pass", "synthetic%2Fproxy-pass");
        let env = vec![(
            "SOCKS_PROXY".to_string(),
            format!("socks5://user:{encoded}@127.0.0.1:9"),
        )];
        let secrets = proxy_passwords(&env);
        assert_eq!(secrets, vec![encoded.to_string(), raw.to_string()]);
        let out = redact(&format!("auth failed: {raw} and {encoded}"), &secrets);
        assert!(!out.contains("proxy-pass"));
        assert_eq!(out.matches(MARK).count(), 2);
        assert!(proxy_passwords(&[("HTTP_PROXY".into(), "http://proxy:8080".into())]).is_empty());
        assert!(proxy_passwords(&[("PATH".into(), "u:p@x".into())]).is_empty());
    }

    #[test]
    fn stays_fast_on_long_text_without_spaces() {
        let limit = if cfg!(debug_assertions) { 5.0 } else { 0.2 };
        for unit in ["http://a/", "://", "a@", "http://u:p@h/"] {
            let text = unit.repeat(200_000 / unit.len());
            let start = std::time::Instant::now();
            let out = r(&text);
            assert!(start.elapsed().as_secs_f64() < limit, "{unit}: {:?}", start.elapsed());
            assert!(out.chars().count() <= text.chars().count());
        }
        for unit in ["authorization:", "authorization: ", "?key=", "Bearer ", "eyJ", "sk-"] {
            let text = unit.repeat(200_000 / unit.len());
            let start = std::time::Instant::now();
            let _ = r(&text);
            assert!(start.elapsed().as_secs_f64() < limit, "{unit}: {:?}", start.elapsed());
        }
        let spaces = format!("Authorization:{}", " ".repeat(60_000));
        let start = std::time::Instant::now();
        assert!(r(&spaces).ends_with(MARK));
        assert!(start.elapsed().as_secs_f64() < limit);
    }

    #[test]
    fn scans_only_the_first_64_kb() {
        let out = r(&format!("{}tail", "x".repeat(MAX_SCAN)));
        assert_eq!(out.chars().count(), MAX_SCAN);
        assert!(!out.contains("tail"));
    }

    #[test]
    fn more_shapes() {
        assert_eq!(r("key gsk_abcdefghijklmnop1234 x"), format!("key {MARK} x"));
        assert_eq!(r("xai-ABCDEFGHIJ0123456789"), MARK);
        assert_eq!(r("t=xoxb-12345678-abc"), format!("t={MARK}"));
        assert_eq!(r(&format!("vck_{}", "a".repeat(16))), MARK);
        assert_eq!(r("not-sk-12345678"), "not-sk-12345678".replace("sk-12345678", MARK));
        assert_eq!(r("task-12345678"), "task-12345678", "sk- inside a word is not a key");
        assert_eq!(
            r("GET /x?X-Amz-Signature=abcdef&X-Amz-Date=1"),
            format!("GET /x?X-Amz-Signature={MARK}&X-Amz-Date=1")
        );
        assert_eq!(
            r("AccountKey=abc/def+ghi==;EndpointSuffix=x"),
            format!("AccountKey={MARK};EndpointSuffix=x")
        );
        assert_eq!(
            r(r#"{"access_token": "abcdefgh"}"#),
            format!(r#"{{"access_token": "{MARK}"}}"#)
        );
        assert_eq!(r("x-api-key: short"), "x-api-key: short", "under six characters stays");
        assert_eq!(
            r("Authorization: Basic dXNlcjpwYXNz"),
            format!("Authorization: Basic {MARK}")
        );
        assert_eq!(
            r("authorization: Bearer abc"),
            "authorization: Bearer abc",
            "a short token is no token"
        );
        assert_eq!(r("authorization=\"Hawk\" x"), "authorization=\"Hawk\" x");
        assert_eq!(r("Authorization: \n"), format!("Authorization:{MARK}\n"));
        assert_eq!(r("SCRAM-SHA-256"), "SCRAM-SHA-256");
        assert_eq!(
            r("Authorization: SCRAM-SHA-256 abcdefgh"),
            format!("Authorization: SCRAM-SHA-256 {MARK}")
        );
        assert_eq!(r(""), "");
        assert_eq!(r("héllo wörld"), "héllo wörld");
    }
}
