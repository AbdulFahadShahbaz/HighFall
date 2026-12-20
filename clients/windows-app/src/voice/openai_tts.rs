//! The optional cloud voice (F14): OpenAI text to speech with the key the
//! vault keeps (OPENAI_API_KEY), streamed as 24 kHz PCM and played from
//! the first chunk. Off by default; it falls back to the on-device voice
//! for a line when nothing of it played. Port of OpenAISpeech in
//! app/Sources/FreefallClient/Speech.swift. The key is never logged.

use std::sync::{Arc, Mutex};

use super::speaker::Sink;
use super::speaker::{Generation, Line, SpeechEngine, SpeechWorker, play, speed_2dp};

pub const HOST: &str = "api.openai.com";
pub const PATH: &str = "/v1/audio/speech";
pub const MODEL: &str = "gpt-4o-mini-tts";
/// 100 ms of 24 kHz PCM16: the first chunk played, and each after it.
pub const CHUNK_BYTES: usize = 4_800;
/// The longest line sent.
pub const MAX_CHARS: usize = 4_000;
/// Seconds before a request gives up.
pub const TIMEOUT_S: u32 = 20;

/// One request, ready for an HTTP client.
#[derive(Clone, PartialEq)]
pub struct TtsRequest {
    pub host: &'static str,
    pub path: &'static str,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

impl std::fmt::Debug for TtsRequest {
    // Never print the Authorization header.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TtsRequest")
            .field("host", &self.host)
            .field("path", &self.path)
            .field("body", &self.body)
            .finish()
    }
}

pub fn request(key: &str, text: &str, voice: &str, rate: f64) -> TtsRequest {
    let input: String = text.trim().chars().take(MAX_CHARS).collect();
    let voice = if super::speaker::CLOUD_VOICES.contains(&voice) {
        voice
    } else {
        "alloy"
    };
    let body = serde_json::json!({
        "input": input,
        "model": MODEL,
        "response_format": "pcm",
        "speed": speed_2dp(rate),
        "voice": voice,
    });
    TtsRequest {
        host: HOST,
        path: PATH,
        headers: vec![
            ("Authorization".into(), format!("Bearer {}", key.trim())),
            ("Content-Type".into(), "application/json".into()),
        ],
        body: body.to_string(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum FetchError {
    Status(u16),
    Network(String),
}

/// Plain words for the log (never the key).
pub fn describe(e: &FetchError) -> String {
    match e {
        FetchError::Status(c) => format!("HTTP {c}"),
        FetchError::Network(m) => format!("network error {m}"),
    }
}

/// A streaming HTTPS POST. `on_bytes` gets the body as it arrives and
/// returns false to stop early (the line went stale).
pub trait TtsFetch: Send {
    fn post(&mut self, req: &TtsRequest, on_bytes: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), FetchError>;
}

/// Streams one line into the sink in 4800-byte pieces and an even-length
/// tail. Ok(true) when any audio played.
pub fn stream_line(
    fetch: &mut dyn TtsFetch,
    req: &TtsRequest,
    line: &Line<'_>,
    sink: &Sink,
) -> Result<bool, FetchError> {
    let mut pending: Vec<u8> = Vec::with_capacity(CHUNK_BYTES * 2);
    let mut played = false;
    let r = fetch.post(req, &mut |bytes| {
        if !(line.current)() {
            return false;
        }
        pending.extend_from_slice(bytes);
        while pending.len() >= CHUNK_BYTES {
            play(sink, line, &pending[..CHUNK_BYTES]);
            pending.drain(..CHUNK_BYTES);
            played = true;
        }
        true
    });
    match r {
        Ok(()) => {
            let even = pending.len() - pending.len() % 2;
            if even > 0 && (line.current)() {
                play(sink, line, &pending[..even]);
                played = true;
            }
            Ok(played)
        }
        // Part of the line played: no fallback (it would repeat the line).
        Err(_) if played => Ok(true),
        Err(e) => Err(e),
    }
}

/// Shared engine handle (the fallback is stopped with the cloud engine).
pub type SharedEngine = Arc<Mutex<Box<dyn SpeechEngine>>>;

/// The cloud voice settings. Debug never shows the key.
#[derive(Clone)]
pub struct CloudVoice {
    pub key: String,
    pub voice: String,
    pub rate: f64,
}

impl std::fmt::Debug for CloudVoice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloudVoice")
            .field("voice", &self.voice)
            .field("rate", &self.rate)
            .finish()
    }
}

/// The cloud engine.
pub struct OpenAiTts {
    worker: SpeechWorker,
    sink: Sink,
    fallback: Option<SharedEngine>,
}

impl OpenAiTts {
    /// `on_error` gets plain-words errors for the client log.
    pub fn new(
        voice: CloudVoice,
        gid: Generation,
        sink: Sink,
        mut fetch: Box<dyn TtsFetch>,
        fallback: Option<SharedEngine>,
        on_error: Arc<dyn Fn(String) + Send + Sync>,
    ) -> Self {
        let (s, fb) = (sink.clone(), fallback.clone());
        let worker = SpeechWorker::spawn(
            gid,
            "openai",
            Box::new(move |line: Line<'_>| {
                let req = request(&voice.key, line.text, &voice.voice, voice.rate);
                match stream_line(fetch.as_mut(), &req, &line, &s) {
                    Ok(_) => {}
                    Err(e) => {
                        if !(line.current)() {
                            return;
                        }
                        on_error(format!(
                            "cloud voice failed: {}; using the on-device voice",
                            describe(&e)
                        ));
                        if let Some(f) = &fb
                            && let Ok(mut f) = f.lock()
                        {
                            f.speak(line.text, line.gid);
                        }
                    }
                }
            }),
        );
        OpenAiTts { worker, sink, fallback }
    }
}

impl SpeechEngine for OpenAiTts {
    fn name(&self) -> &'static str {
        "openai"
    }

    fn speak(&mut self, text: &str, gid: u64) {
        let t = text.trim();
        if !t.is_empty() {
            self.worker.push(t, gid);
        }
    }

    fn stop(&mut self) {
        if let Ok(mut s) = self.sink.lock() {
            // The speaker bumped the generation before calling stop.
            s.flush();
        }
        if let Some(f) = &self.fallback
            && let Ok(mut f) = f.lock()
        {
            f.stop();
        }
    }
}

#[cfg(windows)] // VOICE-WIN-GATE: cfg(windows) once windows-app enables Win32_Networking_WinHttp.
pub use win::WinHttpFetch;

#[cfg(windows)] // VOICE-WIN-GATE: cfg(windows) once windows-app enables Win32_Networking_WinHttp.
mod win {
    use super::{FetchError, TIMEOUT_S, TtsFetch, TtsRequest};
    use std::ffi::c_void;
    use windows::Win32::Networking::WinHttp::{
        INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
        WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
        WinHttpSendRequest, WinHttpSetTimeouts,
    };
    use windows::core::{HSTRING, PCWSTR, w};

    struct H(*mut c_void);
    impl Drop for H {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    /// WinHTTP, system proxy settings, TLS.
    #[derive(Default)]
    pub struct WinHttpFetch;

    fn net(what: &str, e: windows::core::Error) -> FetchError {
        FetchError::Network(format!("{what} 0x{:08x}", e.code().0))
    }

    impl TtsFetch for WinHttpFetch {
        fn post(&mut self, req: &TtsRequest, on_bytes: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), FetchError> {
            unsafe {
                let session = H(WinHttpOpen(
                    w!("Freefall"),
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    PCWSTR::null(),
                    PCWSTR::null(),
                    0,
                ));
                if session.0.is_null() {
                    return Err(net("open", windows::core::Error::from_thread()));
                }
                let ms = (TIMEOUT_S * 1000) as i32;
                let _ = WinHttpSetTimeouts(session.0, ms, ms, ms, ms);
                let connect = H(WinHttpConnect(
                    session.0,
                    &HSTRING::from(req.host),
                    INTERNET_DEFAULT_HTTPS_PORT,
                    0,
                ));
                if connect.0.is_null() {
                    return Err(net("connect", windows::core::Error::from_thread()));
                }
                let request = H(WinHttpOpenRequest(
                    connect.0,
                    w!("POST"),
                    &HSTRING::from(req.path),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    std::ptr::null(),
                    WINHTTP_FLAG_SECURE,
                ));
                if request.0.is_null() {
                    return Err(net("request", windows::core::Error::from_thread()));
                }
                let headers: String = req.headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
                let headers: Vec<u16> = headers.encode_utf16().collect();
                let body = req.body.as_bytes();
                WinHttpSendRequest(
                    request.0,
                    Some(&headers),
                    Some(body.as_ptr() as *const c_void),
                    body.len() as u32,
                    body.len() as u32,
                    0,
                )
                .map_err(|e| net("send", e))?;
                WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|e| net("response", e))?;
                let mut status = 0u32;
                let mut len = 4u32;
                let mut index = 0u32;
                WinHttpQueryHeaders(
                    request.0,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    PCWSTR::null(),
                    Some(&mut status as *mut u32 as *mut c_void),
                    &mut len,
                    &mut index,
                )
                .map_err(|e| net("status", e))?;
                if !(200..300).contains(&status) {
                    return Err(FetchError::Status(status as u16));
                }
                let mut buf = vec![0u8; 16 * 1024];
                loop {
                    let mut avail = 0u32;
                    WinHttpQueryDataAvailable(request.0, &mut avail).map_err(|e| net("read", e))?;
                    if avail == 0 {
                        return Ok(());
                    }
                    let want = (avail as usize).min(buf.len()) as u32;
                    let mut got = 0u32;
                    WinHttpReadData(request.0, buf.as_mut_ptr() as *mut c_void, want, &mut got)
                        .map_err(|e| net("read", e))?;
                    if got == 0 {
                        return Ok(());
                    }
                    if !on_bytes(&buf[..got as usize]) {
                        return Ok(());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::playback::{PcmRing, PcmSink};

    struct Fake {
        parts: Vec<Vec<u8>>,
        fail: Option<FetchError>,
        bodies: Arc<Mutex<Vec<String>>>,
    }

    impl TtsFetch for Fake {
        fn post(&mut self, req: &TtsRequest, on_bytes: &mut dyn FnMut(&[u8]) -> bool) -> Result<(), FetchError> {
            self.bodies.lock().unwrap().push(req.body.clone());
            for p in &self.parts {
                if !on_bytes(p) {
                    return Ok(());
                }
            }
            self.fail.clone().map_or(Ok(()), Err)
        }
    }

    #[test]
    fn the_request_matches_the_mac_app() {
        let r = request(" sk-test ", "  Hello there ", "nova", 0.7);
        assert_eq!((r.host, r.path), ("api.openai.com", "/v1/audio/speech"));
        assert_eq!(r.headers[0], ("Authorization".into(), "Bearer sk-test".into()));
        let v: serde_json::Value = serde_json::from_str(&r.body).unwrap();
        assert_eq!(v["model"], "gpt-4o-mini-tts");
        assert_eq!(v["response_format"], "pcm");
        assert_eq!(v["voice"], "nova");
        assert_eq!(v["input"], "Hello there");
        assert_eq!(v["speed"], 1.32);
        assert!(!format!("{r:?}").contains("sk-test"), "Debug never shows the key");
        let long = "é".repeat(5_000);
        let v: serde_json::Value = serde_json::from_str(&request("k", &long, "bogus", 0.5).body).unwrap();
        assert_eq!(v["input"].as_str().unwrap().chars().count(), MAX_CHARS);
        assert_eq!(v["voice"], "alloy");
        assert_eq!(v["speed"], 1.0);
        assert_eq!(describe(&FetchError::Status(401)), "HTTP 401");
    }

    fn sink() -> (Arc<Mutex<PcmRing>>, Sink) {
        let r = Arc::new(Mutex::new(PcmRing::default()));
        let s: Sink = r.clone();
        (r, s)
    }

    #[test]
    fn streams_in_100ms_pieces_and_an_even_tail() {
        let (ring, s) = sink();
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let mut f = Fake {
            parts: vec![vec![1; 3000], vec![2; 3000], vec![3; 1001]],
            fail: None,
            bodies,
        };
        let yes = || true;
        let line = Line {
            text: "x",
            gid: 0,
            current: &yes,
        };
        assert_eq!(
            stream_line(&mut f, &request("k", "x", "alloy", 0.5), &line, &s),
            Ok(true)
        );
        // 7001 bytes: 4800 + 2200 (even tail), the odd byte dropped.
        assert_eq!(ring.lock().unwrap().len(), 3500);
    }

    #[test]
    fn a_stale_line_stops_streaming() {
        let (ring, s) = sink();
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let mut f = Fake {
            parts: vec![vec![1; 6000], vec![2; 6000]],
            fail: None,
            bodies,
        };
        let no = || false;
        let line = Line {
            text: "x",
            gid: 0,
            current: &no,
        };
        assert_eq!(
            stream_line(&mut f, &request("k", "x", "alloy", 0.5), &line, &s),
            Ok(false)
        );
        assert!(ring.lock().unwrap().is_empty());
    }

    #[test]
    fn errors_fall_back_only_when_nothing_played() {
        let (_ring, s) = sink();
        let yes = || true;
        let line = Line {
            text: "x",
            gid: 0,
            current: &yes,
        };
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let mut f = Fake {
            parts: vec![],
            fail: Some(FetchError::Status(401)),
            bodies: bodies.clone(),
        };
        assert_eq!(
            stream_line(&mut f, &request("k", "x", "alloy", 0.5), &line, &s),
            Err(FetchError::Status(401))
        );
        let mut f = Fake {
            parts: vec![vec![0; 5000]],
            fail: Some(FetchError::Network("reset".into())),
            bodies,
        };
        assert_eq!(
            stream_line(&mut f, &request("k", "x", "alloy", 0.5), &line, &s),
            Ok(true)
        );
    }

    struct Rec(Arc<Mutex<Vec<String>>>);
    impl SpeechEngine for Rec {
        fn name(&self) -> &'static str {
            "rec"
        }
        fn speak(&mut self, text: &str, gid: u64) {
            self.0.lock().unwrap().push(format!("{gid}:{text}"));
        }
        fn stop(&mut self) {
            self.0.lock().unwrap().push("stop".into());
        }
    }

    #[test]
    fn the_engine_uses_the_fallback_voice_on_failure() {
        let (ring, s) = sink();
        let spoken = Arc::new(Mutex::new(Vec::new()));
        let fb: SharedEngine = Arc::new(Mutex::new(Box::new(Rec(spoken.clone()))));
        let errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let e2 = errors.clone();
        let bodies = Arc::new(Mutex::new(Vec::new()));
        let gid = Generation::new();
        let mut tts = OpenAiTts::new(
            CloudVoice {
                key: "sk-secret".into(),
                voice: "echo".into(),
                rate: 0.5,
            },
            gid.clone(),
            s,
            Box::new(Fake {
                parts: vec![],
                fail: Some(FetchError::Status(500)),
                bodies: bodies.clone(),
            }),
            Some(fb),
            Arc::new(move |m| e2.lock().unwrap().push(m)),
        );
        assert_eq!(tts.name(), "openai");
        tts.speak("  hi  ", 0);
        tts.speak(" ", 0);
        let t0 = std::time::Instant::now();
        while spoken.lock().unwrap().is_empty() && t0.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(*spoken.lock().unwrap(), vec!["0:hi"]);
        let errs = errors.lock().unwrap().clone();
        assert_eq!(errs.len(), 1);
        assert!(errs[0].contains("HTTP 500") && !errs[0].contains("sk-secret"));
        assert_eq!(bodies.lock().unwrap().len(), 1, "blank lines are not sent");
        ring.lock().unwrap().push_pcm(0, &[1, 0]);
        gid.bump();
        tts.stop();
        assert!(ring.lock().unwrap().is_empty());
        assert_eq!(spoken.lock().unwrap().last().map(String::as_str), Some("stop"));
    }
}
