//! Spoken replies (F14): every `say` line is spoken as it arrives, in
//! order, and stop (Esc, the talk chord, barge-in) silences at once. A
//! generation counter makes "at once" hold across threads: stop bumps it,
//! and audio or queued lines of an older generation are dropped wherever
//! they are. Port of Speech.swift (SpeechSettings, Speech.make) on the Mac.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use crate::contracts::AppSettings;

/// The speaker's generation, shared with the threads that make and play audio.
#[derive(Clone, Debug, Default)]
pub struct Generation(Arc<AtomicU64>);

impl Generation {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }

    pub fn is_current(&self, gid: u64) -> bool {
        self.current() == gid
    }

    /// Stop: everything of the old generation is stale. Returns the new one.
    pub fn bump(&self) -> u64 {
        self.0.fetch_add(1, Ordering::SeqCst) + 1
    }
}

/// A text-to-speech engine. `speak` queues one line of generation `gid`;
/// `stop` drops everything queued and silences (the speaker has already
/// bumped the generation).
pub trait SpeechEngine: Send {
    fn name(&self) -> &'static str;
    fn speak(&mut self, text: &str, gid: u64);
    fn stop(&mut self);
}

/// Spoken replies as the app uses them.
pub struct Speaker {
    gid: Generation,
    engine: Option<Box<dyn SpeechEngine>>,
}

impl Speaker {
    /// `engine` None: spoken replies are off (only stop works).
    pub fn new(gid: Generation, engine: Option<Box<dyn SpeechEngine>>) -> Self {
        Speaker { gid, engine }
    }

    pub fn generation(&self) -> Generation {
        self.gid.clone()
    }

    pub fn enabled(&self) -> bool {
        self.engine.is_some()
    }

    pub fn engine_name(&self) -> Option<&'static str> {
        self.engine.as_ref().map(|e| e.name())
    }

    /// Settings changed: a new engine (the old one is stopped).
    pub fn set_engine(&mut self, engine: Option<Box<dyn SpeechEngine>>) {
        self.stop();
        self.engine = engine;
    }

    /// Speak one line; returns the generation it belongs to. Blank lines
    /// are not spoken.
    pub fn say(&mut self, text: &str) -> u64 {
        let gid = self.gid.current();
        let t = text.trim();
        if t.is_empty() {
            return gid;
        }
        if let Some(e) = &mut self.engine {
            e.speak(t, gid);
        }
        gid
    }

    /// Silence now and drop everything queued.
    pub fn stop(&mut self) {
        self.gid.bump();
        if let Some(e) = &mut self.engine {
            e.stop();
        }
    }

    pub fn current(&self) -> u64 {
        self.gid.current()
    }
}

/// The voices of the cloud engine (OpenAI).
pub const CLOUD_VOICES: [&str; 9] = [
    "alloy", "ash", "coral", "echo", "fable", "nova", "onyx", "sage", "shimmer",
];

/// Which engine settings ask for.
#[derive(Debug, Clone, PartialEq)]
pub enum EngineChoice {
    Off,
    /// On-device (WinRT SpeechSynthesizer). `voice`: a voice id, None = the
    /// system voice for the user's language.
    System {
        voice: Option<String>,
        rate: f64,
    },
    /// OpenAI, with the on-device voice as its fallback.
    OpenAi {
        voice: String,
        rate: f64,
        fallback_voice: Option<String>,
    },
}

/// Speech.make on the Mac: off unless voiceOn; the cloud voice needs an
/// OpenAI key, and without one the on-device voice speaks.
pub fn choose_engine(s: &AppSettings, has_openai_key: bool) -> EngineChoice {
    if !s.voice_on {
        return EngineChoice::Off;
    }
    let rate = s.voice_rate.clamp(0.0, 1.0);
    let name = s.voice_name.trim();
    if s.voice_engine == "openai" || s.voice_engine == "cloud" {
        if has_openai_key {
            let voice = if CLOUD_VOICES.contains(&name) { name } else { "alloy" };
            return EngineChoice::OpenAi {
                voice: voice.to_string(),
                rate,
                fallback_voice: None,
            };
        }
        return EngineChoice::System { voice: None, rate };
    }
    let voice = (!name.is_empty() && !CLOUD_VOICES.contains(&name)).then(|| name.to_string());
    EngineChoice::System { voice, rate }
}

/// The 0..1 rate setting as a speed multiple: 0.5 is 1x, 0 is 0.5x, 1 is 2x.
/// OpenAI rounds it to 2 places; WinRT SpeakingRate takes it as is.
pub fn speed(rate: f64) -> f64 {
    2f64.powf((rate.clamp(0.0, 1.0) - 0.5) * 2.0)
}

/// [`speed`] rounded to 2 places, as the OpenAI request carries it.
pub fn speed_2dp(rate: f64) -> f64 {
    (speed(rate) * 100.0).round() / 100.0
}

/// What a worker's renderer gets for one line.
pub struct Line<'a> {
    pub text: &'a str,
    pub gid: u64,
    /// False once the line went stale (stop): end early.
    pub current: &'a dyn Fn() -> bool,
}

/// Turns one line into audio. Runs on the worker thread.
pub type Render = Box<dyn FnMut(Line<'_>) + Send>;

/// One line at a time on its own thread, in order; stale lines are skipped.
/// The engines (system and cloud) are a [`SpeechWorker`] plus a renderer.
pub struct SpeechWorker {
    tx: Option<Sender<(String, u64)>>,
    gid: Generation,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl SpeechWorker {
    pub fn spawn(gid: Generation, name: &str, render: Render) -> Self {
        let (tx, rx) = channel::<(String, u64)>();
        let g = gid.clone();
        let thread = std::thread::Builder::new()
            .name(format!("freefall-tts-{name}"))
            .spawn(move || Self::run(rx, g, render))
            .ok();
        SpeechWorker {
            tx: Some(tx),
            gid,
            thread,
        }
    }

    fn run(rx: Receiver<(String, u64)>, gid: Generation, mut render: Render) {
        while let Ok((text, g)) = rx.recv() {
            if !gid.is_current(g) {
                continue;
            }
            let current = || gid.is_current(g);
            render(Line {
                text: &text,
                gid: g,
                current: &current,
            });
        }
    }

    /// Queue a line (dropped later if it goes stale first).
    pub fn push(&self, text: &str, gid: u64) {
        if self.gid.is_current(gid)
            && let Some(tx) = &self.tx
        {
            let _ = tx.send((text.to_string(), gid));
        }
    }
}

impl Drop for SpeechWorker {
    fn drop(&mut self) {
        self.tx = None;
        // The renderer checks `current`; a stale generation ends it quickly.
        self.gid.bump();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// A PCM sink handle for renderers.
pub type Sink = Arc<Mutex<dyn crate::voice::playback::PcmSink>>;

/// Push PCM if the line is still current.
/// Push PCM in 1 s pieces while the line is current, waiting while more
/// than [`AHEAD_MS`] is queued, so a long line (or a stream faster than
/// real time) never overruns the player's cap.
pub fn play(sink: &Sink, line: &Line<'_>, pcm: &[u8]) {
    for piece in pcm.chunks(48_000) {
        loop {
            if !(line.current)() {
                return;
            }
            let queued = sink.lock().map(|s| s.queued_ms()).unwrap_or(0);
            if queued < AHEAD_MS {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if let Ok(mut s) = sink.lock() {
            s.push_pcm(line.gid, piece);
        }
    }
}

/// How far ahead of the speaker a TTS line is queued.
pub const AHEAD_MS: u64 = 3_000;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::voice::playback::{PcmRing, PcmSink};
    use std::time::Duration;

    #[derive(Default)]
    struct Log(Arc<Mutex<Vec<String>>>);

    impl SpeechEngine for Log {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn speak(&mut self, text: &str, gid: u64) {
            self.0.lock().unwrap().push(format!("{gid}:{text}"));
        }
        fn stop(&mut self) {
            self.0.lock().unwrap().push("stop".into());
        }
    }

    #[test]
    fn say_and_stop_move_the_generation() {
        let log = Arc::new(Mutex::new(Vec::new()));
        let mut s = Speaker::new(Generation::new(), Some(Box::new(Log(log.clone()))));
        assert!(s.enabled());
        assert_eq!(s.engine_name(), Some("fake"));
        assert_eq!(s.say("  hello "), 0);
        assert_eq!(s.say("   "), 0, "blank lines are not spoken");
        s.stop();
        assert_eq!(s.current(), 1);
        assert_eq!(s.say("again"), 1);
        assert_eq!(*log.lock().unwrap(), vec!["0:hello", "stop", "1:again"]);
        // Off: stop still moves the generation, nothing is spoken.
        let mut off = Speaker::new(Generation::new(), None);
        off.say("x");
        off.stop();
        assert_eq!(off.current(), 1);
        assert!(!off.enabled());
        off.set_engine(Some(Box::new(Log::default())));
        assert_eq!(off.current(), 2);
    }

    #[test]
    fn engine_choice_follows_settings() {
        let mut s = AppSettings::default();
        assert_eq!(choose_engine(&s, true), EngineChoice::Off);
        s.voice_on = true;
        assert_eq!(choose_engine(&s, true), EngineChoice::System { voice: None, rate: 0.5 });
        s.voice_name = "MSTTS_V110_enUS_ZiraM".into();
        assert!(matches!(choose_engine(&s, false), EngineChoice::System { voice: Some(v), .. } if v.contains("Zira")));
        s.voice_engine = "openai".into();
        s.voice_name = "nova".into();
        assert!(matches!(choose_engine(&s, true), EngineChoice::OpenAi { voice, .. } if voice == "nova"));
        s.voice_name = "Zira".into();
        assert!(matches!(choose_engine(&s, true), EngineChoice::OpenAi { voice, .. } if voice == "alloy"));
        // No key: the on-device voice.
        assert_eq!(
            choose_engine(&s, false),
            EngineChoice::System { voice: None, rate: 0.5 }
        );
        s.voice_engine = "cloud".into();
        s.voice_rate = 7.0;
        assert!(matches!(choose_engine(&s, true), EngineChoice::OpenAi { rate, .. } if rate == 1.0));
    }

    #[test]
    fn long_lines_wait_for_the_player_and_stop_when_stale() {
        let ring = Arc::new(Mutex::new(PcmRing::default()));
        let sink: Sink = ring.clone();
        let gen_ = Generation::new();
        let g2 = gen_.clone();
        let current = move || g2.is_current(0);
        let line = Line {
            text: "x",
            gid: 0,
            current: &current,
        };
        // 10 s of audio: 3 s go in at once (1 s pieces up to AHEAD_MS),
        // then play() waits; a stop ends the wait without queueing more.
        let pcm = vec![0u8; 24_000 * 2 * 10];
        let (r2, gen3) = (ring.clone(), gen_.clone());
        let stopper = std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            while r2.lock().unwrap().queued_ms() < 3_000 && t0.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(100));
            gen3.bump();
        });
        play(&sink, &line, &pcm);
        stopper.join().unwrap();
        assert_eq!(ring.lock().unwrap().queued_ms(), 3_000);
    }

    #[test]
    fn rate_maps_to_speed() {
        assert_eq!(speed(0.5), 1.0);
        assert_eq!(speed(0.0), 0.5);
        assert_eq!(speed(1.0), 2.0);
        assert_eq!(speed_2dp(0.7), 1.32);
        assert_eq!(speed(-3.0), 0.5);
    }

    #[test]
    fn the_worker_plays_in_order_and_skips_stale_lines() {
        let gid = Generation::new();
        let ring = Arc::new(Mutex::new(PcmRing::default()));
        let sink: Sink = ring.clone();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (seen2, sink2) = (seen.clone(), sink.clone());
        let (gate_tx, gate_rx) = std::sync::mpsc::channel::<()>();
        let gate_rx = Mutex::new(gate_rx);
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let started_tx = Mutex::new(started_tx);
        let w = SpeechWorker::spawn(
            gid.clone(),
            "test",
            Box::new(move |line: Line<'_>| {
                if line.text == "wait" {
                    let _ = started_tx.lock().unwrap().send(());
                    // Hold the first line until the test has stopped.
                    let _ = gate_rx.lock().unwrap().recv_timeout(Duration::from_secs(5));
                }
                seen2.lock().unwrap().push(format!("{}:{}", line.gid, line.text));
                play(&sink2, &line, &crate::voice::pcm::le_bytes(&[line.text.len() as i16]));
            }),
        );
        w.push("wait", 0);
        w.push("stale", 0);
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // Stop while the first line renders.
        gid.bump();
        ring.lock().unwrap().cut(1);
        gate_tx.send(()).unwrap();
        w.push("dropped", 0);
        w.push("fresh", 1);
        let t0 = std::time::Instant::now();
        while seen.lock().unwrap().len() < 2 && t0.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        drop(w);
        assert_eq!(*seen.lock().unwrap(), vec!["0:wait", "1:fresh"]);
        let mut out = [0i16; 2];
        assert_eq!(ring.lock().unwrap().take(&mut out), 1, "only the fresh line's audio");
        assert_eq!(out[0], 5);
    }
}
