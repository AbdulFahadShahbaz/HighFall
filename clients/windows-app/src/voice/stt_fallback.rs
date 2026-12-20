//! Push to talk's last speech path (F13): when the brain cannot transcribe
//! a recording (no key, voice kept local, model not ready, the service
//! failed), its `audio` error carries `speech_fallback`, and the app
//! transcribes its own kept copy (up to 120 s) with Windows speech
//! recognition (SAPI, in-process, on this computer only). The text then
//! goes to the brain as a spoken input.text.append. Port of SpeechFallback
//! and ClientSession.transcribeOnDevice on the Mac.

use crate::contracts::HostCommand;

use super::kept_audio::KeptAudio;

/// Said once per session the first time the fallback is used.
pub const NOTICE: &str = "Using Windows speech recognition until your speech setting works (Settings > Voice).";

/// Transcribes 24 kHz mono s16 on this computer. SAPI on Windows; fakes in tests.
pub trait Recognizer: Send {
    /// `language` is a Settings > Voice code ("" = the user's own).
    fn transcribe(&self, pcm24k: &[u8], language: &str) -> Result<String, String>;
}

/// What the app does after the brain's error.
#[derive(Debug, Clone)]
pub enum FallbackOutcome {
    /// Send this as spoken text; show `notice` (first time) or the
    /// transcript in the bubble.
    Send {
        command: HostCommand,
        notice: Option<String>,
        transcript: String,
    },
    /// Nothing on this computer could transcribe it: show the brain's
    /// message, which says what to set up.
    ShowError { code: String, message: String },
    /// Not ours to handle (another error): pass it on unchanged.
    NotFallback,
}

/// Session state: whether the notice was said.
#[derive(Debug, Default, Clone)]
pub struct SpeechFallback {
    said_notice: bool,
}

impl SpeechFallback {
    pub fn new() -> Self {
        Self::default()
    }

    /// A new session: the notice is said again the first time.
    pub fn reset(&mut self) {
        self.said_notice = false;
    }

    /// Whether this error asks for the fallback and there is audio for it.
    pub fn applies(code: &str, speech_fallback: bool, kept: &KeptAudio) -> bool {
        code == "audio" && speech_fallback && !kept.is_empty()
    }

    /// The whole flow. Takes the kept recording (it is used once).
    pub fn handle(
        &mut self,
        code: &str,
        message: &str,
        speech_fallback: bool,
        kept: &mut KeptAudio,
        recognizer: Option<&dyn Recognizer>,
        language: &str,
    ) -> FallbackOutcome {
        if !Self::applies(code, speech_fallback, kept) {
            return FallbackOutcome::NotFallback;
        }
        let pcm = kept.take();
        let show = || FallbackOutcome::ShowError {
            code: code.to_string(),
            message: message.to_string(),
        };
        let Some(r) = recognizer else { return show() };
        let text = match r.transcribe(&pcm, language) {
            Ok(t) => t.trim().to_string(),
            Err(_) => return show(),
        };
        if text.is_empty() {
            return show();
        }
        let notice = (!self.said_notice).then(|| NOTICE.to_string());
        self.said_notice = true;
        FallbackOutcome::Send {
            command: HostCommand::SendText {
                text: text.clone(),
                replay: false,
                spoken: true,
                pointer: None,
            },
            notice,
            transcript: text,
        }
    }
}

/// The SAPI recognizer language for a Settings > Voice code: the LANGID
/// in hex as the token attribute "Language=409" takes it. "" or unknown:
/// None (the default recognizer).
pub fn sapi_language(code: &str) -> Option<&'static str> {
    Some(match code {
        "en" => "409",
        "es" => "c0a",
        "fr" => "40c",
        "de" => "407",
        "pt" => "416",
        "ar" => "401",
        "hi" => "439",
        "zh" => "804",
        "ja" => "411",
        "ko" => "412",
        "ru" => "419",
        _ => return None,
    })
}

/// 24 kHz recordings to the 16 kHz mono s16 SAPI's stream takes.
pub fn to_sapi_pcm(pcm24k: &[u8]) -> Vec<u8> {
    let s = super::pcm::from_le_bytes(pcm24k);
    super::pcm::le_bytes(&super::pcm::resample_i16(&s, 24_000, 16_000))
}

/// SAPI dictation over an in-memory stream (no microphone, no network).
pub fn transcribe_on_device(pcm24k: &[u8], language: &str) -> Result<String, String> {
    if pcm24k.len() < 2 {
        return Err("no audio".into());
    }
    sapi_transcribe(&to_sapi_pcm(pcm24k), language)
}

/// [`Recognizer`] over [`transcribe_on_device`].
#[derive(Debug, Default, Clone, Copy)]
pub struct SapiRecognizer;

impl Recognizer for SapiRecognizer {
    fn transcribe(&self, pcm24k: &[u8], language: &str) -> Result<String, String> {
        transcribe_on_device(pcm24k, language)
    }
}

#[cfg(not(windows))] // VOICE-WIN-GATE
fn sapi_transcribe(_pcm16k: &[u8], _language: &str) -> Result<String, String> {
    Err("speech recognition is not available in this build".into())
}

#[cfg(windows)] // VOICE-WIN-GATE
fn sapi_transcribe(pcm16k: &[u8], language: &str) -> Result<String, String> {
    win::transcribe(pcm16k, sapi_language(language))
}

#[cfg(windows)] // VOICE-WIN-GATE: cfg(windows) once windows-app enables Win32_Media_Speech and Win32_Media_Audio.
mod win {
    use crate::voice::devices::win::ComThread;
    use windows::Win32::Media::Audio::{WAVE_FORMAT_PCM, WAVEFORMATEX};
    use windows::Win32::Media::Speech::{
        ISpObjectToken, ISpObjectTokenCategory, ISpRecoGrammar, ISpRecoResult, ISpRecognizer, ISpStream,
        SPCAT_RECOGNIZERS, SPEI_END_SR_STREAM, SPEI_FALSE_RECOGNITION, SPEI_RECOGNITION, SPEI_RESERVED1,
        SPEI_RESERVED2, SPEVENT, SPLO_STATIC, SPRS_ACTIVE, SpInprocRecognizer, SpObjectTokenCategory, SpStream,
    };
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, CoTaskMemFree};
    use windows::Win32::UI::Shell::SHCreateMemStream;
    use windows::core::{GUID, HSTRING, Interface, PCWSTR, PWSTR};

    /// SPDFID_WaveFormatEx (sapi.h).
    const SPDFID_WAVEFORMATEX: GUID = GUID::from_u128(0xc31adbae_527f_4ff5_a230_f62bb61ff70c);

    /// SPFEI(): the event bit plus SPFEI_FLAGCHECK (SPEI_RESERVED1 and 2),
    /// which SetInterest requires (sapi.h).
    fn bit(e: i32) -> u64 {
        (1u64 << e) | (1u64 << SPEI_RESERVED1.0) | (1u64 << SPEI_RESERVED2.0)
    }

    fn err(what: &str) -> impl Fn(windows::core::Error) -> String + '_ {
        move |e| format!("{what}: 0x{:08x}", e.code().0)
    }

    fn recognizer_token(lang: &str) -> Option<ISpObjectToken> {
        unsafe {
            let cat: ISpObjectTokenCategory = CoCreateInstance(&SpObjectTokenCategory, None, CLSCTX_ALL).ok()?;
            cat.SetId(SPCAT_RECOGNIZERS, false).ok()?;
            let list = cat
                .EnumTokens(&HSTRING::from(format!("Language={lang}")), PCWSTR::null())
                .ok()?;
            let mut tok = [None];
            list.Next(1, tok.as_mut_ptr(), None).ok()?;
            tok[0].take()
        }
    }

    pub fn transcribe(pcm16k: &[u8], lang: Option<&str>) -> Result<String, String> {
        let _com = ComThread::init();
        unsafe {
            let rec: ISpRecognizer =
                CoCreateInstance(&SpInprocRecognizer, None, CLSCTX_ALL).map_err(err("recognizer"))?;
            // A language with no recognizer here is an error (the brain's
            // message then shows), never a transcript in another language.
            if let Some(lang) = lang {
                let tok = recognizer_token(lang).ok_or("no speech recognizer for this language")?;
                rec.SetRecognizer(&tok).map_err(err("language"))?;
            }
            let mem = SHCreateMemStream(Some(pcm16k)).ok_or("memory stream")?;
            let stream: ISpStream = CoCreateInstance(&SpStream, None, CLSCTX_ALL).map_err(err("stream"))?;
            let fmt = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: 1,
                nSamplesPerSec: 16_000,
                nAvgBytesPerSec: 32_000,
                nBlockAlign: 2,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            stream
                .SetBaseStream(&mem, &SPDFID_WAVEFORMATEX, &fmt)
                .map_err(err("stream format"))?;
            rec.SetInput(&stream, true).map_err(err("input"))?;
            let ctx = rec.CreateRecoContext().map_err(err("context"))?;
            ctx.SetNotifyWin32Event().map_err(err("notify"))?;
            let interest = bit(SPEI_RECOGNITION.0) | bit(SPEI_END_SR_STREAM.0) | bit(SPEI_FALSE_RECOGNITION.0);
            ctx.SetInterest(interest, interest).map_err(err("interest"))?;
            let grammar: ISpRecoGrammar = ctx.CreateGrammar(0).map_err(err("grammar"))?;
            grammar
                .LoadDictation(PCWSTR::null(), SPLO_STATIC)
                .map_err(err("dictation"))?;
            grammar.SetDictationState(SPRS_ACTIVE).map_err(err("dictation"))?;
            // Faster than real time; 120 s of audio is the cap, so a minute
            // of waiting is plenty.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
            let mut parts: Vec<String> = Vec::new();
            'wait: while std::time::Instant::now() < deadline {
                let _ = ctx.WaitForNotifyEvent(500);
                loop {
                    let mut ev = [SPEVENT::default()];
                    let mut got = 0u32;
                    if ctx.GetEvents(1, ev.as_mut_ptr(), &mut got).is_err() || got == 0 {
                        break;
                    }
                    let e = ev[0];
                    let id = e._bitfield & 0xffff;
                    // The event owns what lParam points to (SpClearEvent):
                    // 1 token, 2 object (released), 3 pointer, 4 string (freed).
                    let lp_type = (e._bitfield >> 16) & 0xffff;
                    let raw = e.lParam.0 as *mut core::ffi::c_void;
                    if id == SPEI_RECOGNITION.0 && lp_type == 2 && !raw.is_null() {
                        let result = ISpRecoResult::from_raw(raw);
                        let mut text = PWSTR::null();
                        if result.GetText(u32::MAX, u32::MAX, true, &mut text, None).is_ok() && !text.is_null() {
                            parts.push(text.to_string().unwrap_or_default());
                            CoTaskMemFree(Some(text.0 as *const _));
                        }
                    } else if !raw.is_null() {
                        match lp_type {
                            1 | 2 => drop(windows::core::IUnknown::from_raw(raw)),
                            3 | 4 => CoTaskMemFree(Some(raw as *const _)),
                            _ => {}
                        }
                    }
                    if id == SPEI_END_SR_STREAM.0 {
                        break 'wait;
                    }
                }
            }
            let _ = grammar.SetDictationState(windows::Win32::Media::Speech::SPRS_INACTIVE);
            Ok(parts.join(" ").trim().to_string())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Fake {
        answer: Result<String, String>,
        seen: Mutex<Vec<(usize, String)>>,
    }

    impl Recognizer for Fake {
        fn transcribe(&self, pcm: &[u8], language: &str) -> Result<String, String> {
            self.seen.lock().unwrap().push((pcm.len(), language.to_string()));
            self.answer.clone()
        }
    }

    fn fake(a: Result<&str, &str>) -> Fake {
        Fake {
            answer: a.map(String::from).map_err(String::from),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn kept(n: usize) -> KeptAudio {
        let mut k = KeptAudio::new();
        k.begin(true);
        k.push(&vec![1; n]);
        k.end();
        k
    }

    #[test]
    fn transcribes_the_kept_copy_and_sends_spoken_text() {
        let mut f = SpeechFallback::new();
        let r = fake(Ok("  open the settings "));
        let mut k = kept(1920);
        let out = f.handle("audio", "no key", true, &mut k, Some(&r), "de");
        match out {
            FallbackOutcome::Send {
                command:
                    HostCommand::SendText {
                        text,
                        spoken,
                        replay,
                        pointer,
                    },
                notice,
                transcript,
            } => {
                assert_eq!(text, "open the settings");
                assert!(spoken && !replay && pointer.is_none());
                assert_eq!(notice.as_deref(), Some(NOTICE));
                assert_eq!(transcript, "open the settings");
            }
            o => panic!("{o:?}"),
        }
        assert_eq!(r.seen.lock().unwrap()[0], (1920, "de".to_string()));
        assert!(k.is_empty(), "used once");
        // The notice is said once per session.
        let mut k = kept(4);
        assert!(matches!(
            f.handle("audio", "", true, &mut k, Some(&r), ""),
            FallbackOutcome::Send { notice: None, .. }
        ));
        f.reset();
        let mut k = kept(4);
        assert!(matches!(
            f.handle("audio", "", true, &mut k, Some(&r), ""),
            FallbackOutcome::Send { notice: Some(_), .. }
        ));
    }

    #[test]
    fn otherwise_the_brain_message_shows() {
        let mut f = SpeechFallback::new();
        let show = |o: FallbackOutcome| matches!(o, FallbackOutcome::ShowError { ref message, .. } if message == "set up speech");
        assert!(show(f.handle("audio", "set up speech", true, &mut kept(4), None, "")));
        assert!(show(f.handle(
            "audio",
            "set up speech",
            true,
            &mut kept(4),
            Some(&fake(Ok("   "))),
            ""
        )));
        assert!(show(f.handle(
            "audio",
            "set up speech",
            true,
            &mut kept(4),
            Some(&fake(Err("no engine"))),
            ""
        )));
        // Not a fallback: other codes, no flag, nothing kept.
        assert!(matches!(
            f.handle("insert", "x", true, &mut kept(4), None, ""),
            FallbackOutcome::NotFallback
        ));
        assert!(matches!(
            f.handle("audio", "x", false, &mut kept(4), None, ""),
            FallbackOutcome::NotFallback
        ));
        assert!(matches!(
            f.handle("audio", "x", true, &mut KeptAudio::new(), None, ""),
            FallbackOutcome::NotFallback
        ));
    }

    /// The PCM of a 24 kHz mono s16 WAVE file (its `data` chunk).
    fn wave_data(bytes: &[u8]) -> Option<&[u8]> {
        let mut i = 12;
        while i + 8 <= bytes.len() {
            let len = u32::from_le_bytes(bytes[i + 4..i + 8].try_into().ok()?) as usize;
            if &bytes[i..i + 4] == b"data" {
                return bytes.get(i + 8..(i + 8 + len).min(bytes.len()));
            }
            i += 8 + len + (len & 1);
        }
        None
    }

    /// Windows speech recognition on a recording, with no microphone: a
    /// 24 kHz mono s16 WAVE named by FREEFALL_SAPI_WAV (make one with
    /// System.Speech's SpeechSynthesizer). Run by hand:
    /// `cargo test -p freefall-app sapi_probe -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn sapi_probe() {
        let Ok(path) = std::env::var("FREEFALL_SAPI_WAV") else {
            eprintln!("set FREEFALL_SAPI_WAV");
            return;
        };
        let bytes = std::fs::read(&path).expect("wave");
        let pcm = wave_data(&bytes).expect("data chunk");
        let t0 = std::time::Instant::now();
        let got = SapiRecognizer.transcribe(pcm, "");
        eprintln!("sapi: {got:?} in {} ms", t0.elapsed().as_millis());
        assert!(got.is_ok(), "{got:?}");
    }

    #[test]
    fn language_codes_and_resampling() {
        assert_eq!(sapi_language("en"), Some("409"));
        assert_eq!(sapi_language("zh"), Some("804"));
        assert_eq!(sapi_language(""), None);
        assert_eq!(sapi_language("--x"), None);
        let pcm = super::super::pcm::le_bytes(&vec![500i16; 2400]);
        let out = to_sapi_pcm(&pcm);
        assert!((out.len() as i64 / 2 - 1600).abs() <= 1);
        assert!(transcribe_on_device(&[], "en").is_err());
        if cfg!(not(windows)) {
            assert!(transcribe_on_device(&pcm, "en").is_err());
        }
    }
}
