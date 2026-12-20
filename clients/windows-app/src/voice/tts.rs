//! The on-device voice (F14, default engine): WinRT SpeechSynthesizer with
//! the voice and rate from Settings > Voice. Each line is synthesized to a
//! WAVE stream in memory, converted to 24 kHz mono and played through the
//! same generation-aware player as the brain's voice, so stop silences both
//! at once. Port of SystemSpeech in app/Sources/FreefallClient/Speech.swift.

use super::speaker::{Generation, Line, Sink, SpeechEngine, SpeechWorker, play, speed};

/// Makes a WAVE file for one line. WinRT on Windows; fakes in tests.
pub trait Synth: Send {
    fn wav(&mut self, text: &str) -> Result<Vec<u8>, String>;
}

/// An installed voice: (id, "Name (language)").
pub type Voice = (String, String);

/// The Settings picker's rows: sorted by language then name, as on the Mac.
pub fn sort_voices(mut v: Vec<(String, String, String)>) -> Vec<Voice> {
    v.sort_by_key(|(_, name, lang)| (lang.to_lowercase(), name.to_lowercase()));
    v.into_iter()
        .map(|(id, name, lang)| (id, format!("{name} ({lang})")))
        .collect()
}

/// WinRT SpeakingRate for the 0..1 setting (0.5 is the voice's own speed).
pub fn speaking_rate(rate: f64) -> f64 {
    speed(rate)
}

/// The on-device engine.
pub struct SystemTts {
    worker: SpeechWorker,
    sink: Sink,
}

impl SystemTts {
    /// The voices installed on this computer (empty when unavailable).
    pub fn voices() -> Vec<Voice> {
        sort_voices(list_voices())
    }

    /// WinRT synthesis. Err when the speech platform is not available.
    pub fn new(voice: Option<&str>, rate: f64, gid: Generation, sink: Sink) -> Result<Self, String> {
        let synth = make_synth(voice, rate)?;
        Ok(Self::with_synth(synth, gid, sink, None))
    }

    /// Any synthesizer (tests use a fake). `on_error` gets plain-words errors.
    pub fn with_synth(
        mut synth: Box<dyn Synth>,
        gid: Generation,
        sink: Sink,
        on_error: Option<std::sync::Arc<dyn Fn(String) + Send + Sync>>,
    ) -> Self {
        let s = sink.clone();
        let worker = SpeechWorker::spawn(
            gid,
            "system",
            Box::new(move |line: Line<'_>| {
                let text: String = line.text.chars().take(super::openai_tts::MAX_CHARS).collect();
                let pcm = synth.wav(&text).and_then(|w| super::pcm::wav_to_pcm24k(&w));
                match pcm {
                    Ok(pcm) => play(&s, &line, &pcm),
                    Err(e) => {
                        if let Some(f) = &on_error {
                            f(format!("on-device voice failed: {e}"));
                        }
                    }
                }
            }),
        );
        SystemTts { worker, sink }
    }

    /// The plan's call shape: speak one line with this voice and rate.
    /// (The engine keeps the voice and rate it was made with.)
    pub fn speak_line(&mut self, text: &str, gid: u64) {
        SpeechEngine::speak(self, text, gid)
    }
}

impl SpeechEngine for SystemTts {
    fn name(&self) -> &'static str {
        "system"
    }

    fn speak(&mut self, text: &str, gid: u64) {
        let t = text.trim();
        if !t.is_empty() {
            self.worker.push(t, gid);
        }
    }

    fn stop(&mut self) {
        if let Ok(mut s) = self.sink.lock() {
            s.flush();
        }
    }
}

#[cfg(not(windows))] // VOICE-WIN-GATE
fn list_voices() -> Vec<(String, String, String)> {
    Vec::new()
}

#[cfg(not(windows))] // VOICE-WIN-GATE
fn make_synth(_voice: Option<&str>, _rate: f64) -> Result<Box<dyn Synth>, String> {
    Err("on-device speech is not available in this build".into())
}

#[cfg(windows)] // VOICE-WIN-GATE
fn list_voices() -> Vec<(String, String, String)> {
    win::voices().unwrap_or_default()
}

#[cfg(windows)] // VOICE-WIN-GATE
fn make_synth(voice: Option<&str>, rate: f64) -> Result<Box<dyn Synth>, String> {
    Ok(Box::new(win::WinRtSynth::new(
        voice.map(String::from),
        speaking_rate(rate),
    )))
}

#[cfg(windows)] // VOICE-WIN-GATE: cfg(windows) once windows-app enables Media_SpeechSynthesis, Media_Core, Storage_Streams.
mod win {
    use super::Synth;
    use crate::voice::devices::win::ComThread;
    use windows::Media::SpeechSynthesis::{SpeechSynthesizer, VoiceInformation};
    use windows::Storage::Streams::DataReader;
    use windows::core::HSTRING;

    pub fn voices() -> windows::core::Result<Vec<(String, String, String)>> {
        let _com = ComThread::init();
        let all = SpeechSynthesizer::AllVoices()?;
        let mut out = Vec::new();
        for v in all {
            out.push((
                v.Id()?.to_string(),
                v.DisplayName()?.to_string(),
                v.Language()?.to_string(),
            ));
        }
        Ok(out)
    }

    fn find(id: &str) -> Option<VoiceInformation> {
        SpeechSynthesizer::AllVoices()
            .ok()?
            .into_iter()
            .find(|v| v.Id().map(|i| i == id).unwrap_or(false))
    }

    /// Made on the TTS worker thread (first use), where COM is set up.
    pub struct WinRtSynth {
        voice: Option<String>,
        rate: f64,
        synth: Option<SpeechSynthesizer>,
        _com: Option<ComThread>,
    }

    // SpeechSynthesizer is agile; it is only touched on the worker thread.
    unsafe impl Send for WinRtSynth {}

    impl WinRtSynth {
        pub fn new(voice: Option<String>, rate: f64) -> Self {
            WinRtSynth {
                voice,
                rate,
                synth: None,
                _com: None,
            }
        }

        fn synth(&mut self) -> windows::core::Result<&SpeechSynthesizer> {
            if self.synth.is_none() {
                self._com = Some(ComThread::init());
                let s = SpeechSynthesizer::new()?;
                if let Some(v) = self.voice.as_deref().and_then(find) {
                    s.SetVoice(&v)?;
                }
                s.Options()?.SetSpeakingRate(self.rate.clamp(0.5, 6.0))?;
                self.synth = Some(s);
            }
            Ok(self.synth.as_ref().unwrap())
        }
    }

    impl Synth for WinRtSynth {
        fn wav(&mut self, text: &str) -> Result<Vec<u8>, String> {
            let mut run = || -> windows::core::Result<Vec<u8>> {
                let s = self.synth()?;
                let stream = s.SynthesizeTextToStreamAsync(&HSTRING::from(text))?.join()?;
                let size = stream.Size()? as u32;
                let reader = DataReader::CreateDataReader(&stream.GetInputStreamAt(0)?)?;
                let got = reader.LoadAsync(size)?.join()?;
                let mut buf = vec![0u8; got as usize];
                reader.ReadBytes(&mut buf)?;
                Ok(buf)
            };
            run().map_err(|e| format!("0x{:08x}", e.code().0))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::pcm::le_bytes;
    use crate::voice::playback::PcmRing;
    use std::sync::{Arc, Mutex};

    struct FakeSynth;
    impl Synth for FakeSynth {
        fn wav(&mut self, text: &str) -> Result<Vec<u8>, String> {
            if text == "fail" {
                return Err("no voice".into());
            }
            let data = le_bytes(&[text.len() as i16; 4]);
            let mut w = b"RIFF\0\0\0\0WAVEfmt \x10\0\0\0".to_vec();
            for v in [1u16, 1] {
                w.extend_from_slice(&v.to_le_bytes());
            }
            w.extend_from_slice(&24_000u32.to_le_bytes());
            w.extend_from_slice(&48_000u32.to_le_bytes());
            w.extend_from_slice(&2u16.to_le_bytes());
            w.extend_from_slice(&16u16.to_le_bytes());
            w.extend_from_slice(b"data");
            w.extend_from_slice(&(data.len() as u32).to_le_bytes());
            w.extend_from_slice(&data);
            Ok(w)
        }
    }

    #[test]
    fn voices_sort_by_language_then_name() {
        let v = sort_voices(vec![
            ("z".into(), "Zira".into(), "en-US".into()),
            ("h".into(), "Hedda".into(), "de-DE".into()),
            ("d".into(), "David".into(), "en-US".into()),
        ]);
        assert_eq!(
            v,
            vec![
                ("h".to_string(), "Hedda (de-DE)".to_string()),
                ("d".to_string(), "David (en-US)".to_string()),
                ("z".to_string(), "Zira (en-US)".to_string()),
            ]
        );
        assert_eq!(speaking_rate(0.5), 1.0);
        // Off Windows (and while gated) there are none; never speaks.
        if cfg!(not(windows)) {
            assert!(SystemTts::voices().is_empty());
        }
    }

    #[test]
    fn lines_play_through_the_sink_and_errors_are_reported() {
        let ring = Arc::new(Mutex::new(PcmRing::default()));
        let sink: Sink = ring.clone();
        let errors = Arc::new(Mutex::new(Vec::new()));
        let e2 = errors.clone();
        let gid = Generation::new();
        let mut tts = SystemTts::with_synth(
            Box::new(FakeSynth),
            gid.clone(),
            sink,
            Some(Arc::new(move |m| e2.lock().unwrap().push(m))),
        );
        assert_eq!(tts.name(), "system");
        tts.speak("fail", 0);
        tts.speak_line("hello", 0);
        tts.speak("   ", 0);
        let t0 = std::time::Instant::now();
        while ring.lock().unwrap().len() < 4 && t0.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let mut out = [0i16; 4];
        assert_eq!(ring.lock().unwrap().take(&mut out), 4);
        assert_eq!(out, [5; 4]);
        assert_eq!(errors.lock().unwrap().len(), 1);
        assert!(errors.lock().unwrap()[0].contains("no voice"));
        gid.bump();
        tts.stop();
        drop(tts);
    }
}
