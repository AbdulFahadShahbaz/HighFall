//! P6 VOICE: microphone, push to talk, spoken replies, playback, Live, the
//! speech fallback and on-device speech models (WINDOWS_APP_PLAN.md F12-F15).
//!
//! Pure, OS-neutral logic (tested everywhere with fakes):
//! [`pcm`] (chunker, level, stall watch, resampler, WAVE), [`kept_audio`],
//! [`talk`] (push-to-talk state machine), [`live`] (Live reducer),
//! [`speaker`] (generations, engine choice, the TTS worker),
//! [`speech_models`] (the `speech-model` installer), and the pure halves of
//! [`devices`], [`mic`], [`mic_permission`], [`playback`], [`tts`],
//! [`openai_tts`] and [`stt_fallback`]. [`Voice`] ties them together behind
//! `contracts::VoiceControl`.
//!
//! Windows parts (WASAPI capture and render, IMMDeviceEnumerator, the
//! consent-store registry, WinRT SpeechSynthesizer, SAPI dictation,
//! WinHTTP) sit in `win` submodules marked `VOICE-WIN-GATE`, behind
//! `cfg(windows)`.

pub mod devices;
pub mod kept_audio;
pub mod live;
pub mod mic;
pub mod mic_permission;
pub mod openai_tts;
pub mod pcm;
pub mod playback;
pub mod speaker;
pub mod speech_models;
pub mod stt_fallback;
pub mod talk;
pub mod tts;

pub use devices::input_devices;
pub use kept_audio::KeptAudio;
pub use live::{LiveAction, LiveController};
pub use mic::{Mic, MicSource, MicStream, WasapiMic};
pub use mic_permission::{MicAccess, mic_access};
pub use pcm::{Chunker, StallWatch, downmix_resample, level};
pub use playback::{PcmRing, PcmSink, Player};
pub use speaker::{EngineChoice, Generation, Speaker, SpeechEngine, choose_engine};
pub use speech_models::{Progress, SpeechInstall, parse_progress, speech_model_args};
pub use stt_fallback::{Recognizer, SapiRecognizer, transcribe_on_device};
pub use talk::{TalkAction, TalkController, TalkInput};
pub use tts::SystemTts;

use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, Mutex};

use crate::contracts::{Clock, HostApi, HostCommand, HostEvent, VoiceControl};
use speaker::Sink;
use stt_fallback::{FallbackOutcome, SpeechFallback};

/// What voice tells the shell and the overlay.
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceEvent {
    /// The microphone is recording (push to talk or Live).
    Listening(bool),
    /// Meter level 0..1 of the last chunk.
    Level(f32),
    /// No audio for 2 s while recording (once per stall).
    Stalled,
    /// Audio came back after a stall.
    Recovered,
    /// A one-line notice for the companion.
    Notice(String),
    /// What the user said (the fallback's transcript, Live user lines).
    Transcript(String),
    /// A problem: short words and the full reason.
    Error { short: String, full: String },
    /// Live's capture rate (None: idle cadence).
    Fps(Option<f64>),
}

pub type Events = Arc<dyn Fn(VoiceEvent) + Send + Sync>;

/// A stall this long stops the microphone (the 2 s warning plus 10 s).
pub const MIC_STOP_AFTER_MS: u64 = StallWatch::DEFAULT_MS + 10_000;
pub const LIVE_MIC_STOPPED: &str = "Microphone stopped: Live is off";
pub const TALK_MIC_STOPPED: &str = "Microphone stopped: no sound";
/// The speech fallback heard nothing it could write down.
pub const DIDNT_CATCH: &str = "Didn't catch that. Try again, or type it.";
pub type SharedHost = Arc<Mutex<Box<dyn HostApi>>>;

/// What [`Voice`] is built from (fakes in tests; real ones in P0 wiring:
/// `WasapiMic`, `Player`, `Speaker` with `SystemTts`/`OpenAiTts`,
/// `SapiRecognizer`, `mic_access`).
pub struct VoiceDeps {
    pub host: SharedHost,
    pub mic: Box<dyn MicSource>,
    pub sink: Sink,
    pub speaker: Speaker,
    pub recognizer: Option<Arc<dyn Recognizer + Sync>>,
    pub access: Box<dyn Fn() -> MicAccess + Send>,
    pub clock: Arc<dyn Clock + Sync>,
    pub events: Events,
}

/// The voice package as the app uses it.
pub struct Voice {
    host: SharedHost,
    mic: Box<dyn MicSource>,
    stream: Option<Box<dyn MicStream>>,
    sink: Sink,
    speaker: Speaker,
    recognizer: Option<Arc<dyn Recognizer + Sync>>,
    access: Box<dyn Fn() -> MicAccess + Send>,
    clock: Arc<dyn Clock + Sync>,
    events: Events,
    talk: TalkController,
    chord: talk::ChordTracker,
    voice_kept_local: bool,
    live: LiveController,
    kept: Arc<Mutex<KeptAudio>>,
    stall: Arc<Mutex<StallWatch>>,
    fallback: Arc<Mutex<SpeechFallback>>,
    /// Counts the stops (Esc twice, Stop, a takeover): a speech-fallback
    /// transcript begun before one is never sent after it.
    stops: Arc<AtomicU64>,
    device: Option<String>,
    language: String,
    busy: bool,
}

fn send(host: &SharedHost, c: HostCommand) {
    if let Ok(h) = host.lock() {
        h.send(c);
    }
}

impl Voice {
    pub fn new(d: VoiceDeps) -> Self {
        Voice {
            host: d.host,
            mic: d.mic,
            stream: None,
            sink: d.sink,
            speaker: d.speaker,
            recognizer: d.recognizer,
            access: d.access,
            clock: d.clock,
            events: d.events,
            talk: TalkController::new(),
            chord: talk::ChordTracker::new(None),
            voice_kept_local: false,
            live: LiveController::new(),
            kept: Arc::new(Mutex::new(KeptAudio::new())),
            stall: Arc::new(Mutex::new(StallWatch::new(StallWatch::DEFAULT_MS))),
            fallback: Arc::new(Mutex::new(SpeechFallback::new())),
            stops: Arc::new(AtomicU64::new(0)),
            device: None,
            language: String::new(),
            busy: false,
        }
    }

    /// The saved microphone (companion.microphoneId); a vanished one opens
    /// the default.
    pub fn set_device(&mut self, id: Option<String>) {
        self.device = id;
    }

    /// The Settings > Voice language for the fallback recognizer.
    pub fn set_language(&mut self, code: &str) {
        self.language = code.to_string();
    }

    /// The voice stays on this computer (voiceLocal or a speech model):
    /// Live is refused, and ended on the next session.
    pub fn set_voice_kept_local(&mut self, on: bool) {
        self.voice_kept_local = on;
    }

    /// The talk chord from settings (companion.talk).
    pub fn set_talk_chord(&mut self, chord: Option<crate::contracts::Chord>) {
        if let Some(i) = self.chord.set_chord(chord) {
            let _ = self.on_talk(i);
        }
    }

    /// A key edge from the hook (`Monitor::start_with_keys`). `pointer`:
    /// the cursor now, sent with input.audio.end.
    pub fn on_key_edge(
        &mut self,
        e: freefall_windows::hooks::KeyEdge,
        pointer: Option<(f64, f64)>,
    ) -> Result<(), String> {
        match self.chord.on_edge(e, pointer) {
            Some(i) => self.on_talk(i),
            None => Ok(()),
        }
    }

    /// A task is running (the talk chord then stops it).
    pub fn set_busy(&mut self, busy: bool) {
        self.busy = busy;
    }

    /// Settings changed the spoken-replies engine.
    pub fn set_speech_engine(&mut self, engine: Option<Box<dyn SpeechEngine>>) {
        self.speaker.set_engine(engine);
        self.cut_playback();
    }

    pub fn listening(&self) -> bool {
        self.talk.listening()
    }

    /// The playback sink, for a new speech engine.
    pub fn sink(&self) -> Sink {
        self.sink.clone()
    }

    /// The speech generation, for a new speech engine.
    pub fn generation(&self) -> Generation {
        self.speaker.generation()
    }

    pub fn live_on(&self) -> bool {
        self.live.is_on()
    }

    /// The provider Live streams to while on (see
    /// [`LiveController::current_provider`]).
    pub fn live_provider(&self) -> Option<String> {
        self.live.current_provider().map(str::to_string)
    }

    /// A talk-chord edge, Esc, or a tick.
    pub fn on_talk(&mut self, i: TalkInput) -> Result<(), String> {
        let now = self.clock.now_ms();
        let actions = self.talk.on(i, self.busy, now);
        self.run_talk(actions)
    }

    /// The command box's mic button (a whole press per click, never
    /// latched; see [`TalkController::toggle`]). `pointer`: the cursor now.
    pub fn toggle_talk(&mut self, pointer: Option<(f64, f64)>) -> Result<(), String> {
        let now = self.clock.now_ms();
        let actions = self.talk.toggle(self.busy, now, pointer);
        self.run_talk(actions)
    }

    /// Call about every 100 ms: the 120 s cap and the stall watch.
    pub fn tick(&mut self) {
        let now = self.clock.now_ms();
        if self.talk.listening() {
            let a = self.talk.on(TalkInput::Tick, self.busy, now);
            let _ = self.run_talk(a);
        }
        let (stalled, stalled_for) = self
            .stall
            .lock()
            .map(|mut s| (s.check(now), s.stalled_for(now)))
            .unwrap_or((false, None));
        if stalled {
            (self.events)(VoiceEvent::Stalled);
        }
        // No sound for 12 s: the microphone is stopped (as on the Mac).
        if stalled_for.is_some_and(|ms| ms >= MIC_STOP_AFTER_MS) {
            if self.live.is_on() {
                self.stop_live();
                (self.events)(VoiceEvent::Error {
                    short: LIVE_MIC_STOPPED.into(),
                    full: LIVE_MIC_STOPPED.into(),
                });
            } else {
                let a = self.talk.cut_off();
                let _ = self.run_talk(a);
                (self.events)(VoiceEvent::Error {
                    short: TALK_MIC_STOPPED.into(),
                    full: TALK_MIC_STOPPED.into(),
                });
            }
        }
    }

    fn run_talk(&mut self, actions: Vec<TalkAction>) -> Result<(), String> {
        for a in actions {
            match a {
                TalkAction::StopSpeech => self.hush(),
                TalkAction::StartMic => {
                    if let Err(e) = self.open_mic(false) {
                        self.talk.mic_failed();
                        return Err(e);
                    }
                }
                TalkAction::StopMic => self.close_mic(),
                TalkAction::Send(c) => send(&self.host, c),
            }
        }
        Ok(())
    }

    fn open_mic(&mut self, live: bool) -> Result<(), String> {
        if self.stream.is_some() {
            return Ok(());
        }
        if let Some((short, full)) = (self.access)().problem() {
            (self.events)(VoiceEvent::Error {
                short: short.into(),
                full: full.into(),
            });
            return Err(full.to_string());
        }
        if !live {
            // A press is a new request (Mac `startListening` resumes after
            // its readiness check): the host clears a stop before the
            // first chunk. AudioEnd never does.
            send(&self.host, HostCommand::AudioBegin);
        }
        if let Ok(mut k) = self.kept.lock() {
            k.begin(!live && self.recognizer.is_some());
        }
        let now = self.clock.now_ms();
        if let Ok(mut s) = self.stall.lock() {
            s.start(now);
        }
        let (host, kept, stall, clock, events) = (
            self.host.clone(),
            self.kept.clone(),
            self.stall.clone(),
            self.clock.clone(),
            self.events.clone(),
        );
        // Push to talk never sends past the brain's 120 s: one byte over
        // and the brain drops the whole recording (session.py audio_overflow).
        let mut sent = 0usize;
        let cap = if live { usize::MAX } else { kept_audio::MAX_BYTES };
        let on_chunk = Box::new(move |chunk: Vec<u8>, lv: f32| {
            if sent + chunk.len() > cap {
                return;
            }
            sent += chunk.len();
            if let Ok(mut k) = kept.lock() {
                k.push(&chunk);
            }
            let recovered = stall.lock().map(|mut s| s.on_chunk(clock.now_ms())).unwrap_or(false);
            if recovered {
                events(VoiceEvent::Recovered);
            }
            events(VoiceEvent::Level(lv));
            send(&host, HostCommand::AudioChunk(chunk));
        });
        match self.mic.start(self.device.as_deref(), on_chunk) {
            Ok(s) => {
                self.stream = Some(s);
                (self.events)(VoiceEvent::Listening(true));
                Ok(())
            }
            Err(e) => {
                if let Ok(mut s) = self.stall.lock() {
                    s.stop();
                }
                if let Ok(mut k) = self.kept.lock() {
                    k.clear();
                }
                (self.events)(VoiceEvent::Error {
                    short: "Microphone unavailable".into(),
                    full: e.clone(),
                });
                Err(e)
            }
        }
    }

    /// Closes the microphone; the tail chunk reaches the host before this returns.
    fn close_mic(&mut self) {
        if let Some(s) = self.stream.take() {
            s.stop();
        }
        if let Ok(mut k) = self.kept.lock() {
            k.end();
        }
        if let Ok(mut s) = self.stall.lock() {
            s.stop();
        }
        (self.events)(VoiceEvent::Level(0.0));
        (self.events)(VoiceEvent::Listening(false));
    }

    fn cut_playback(&mut self) {
        let g = self.speaker.current();
        if let Ok(mut s) = self.sink.lock() {
            s.cut(g);
        }
    }

    /// Live on. `provider`: settings liveProvider; `speak`: voiceOn;
    /// `voice_kept_local`: `speech_models::voice_kept_local(settings)`.
    pub fn start_live(&mut self, provider: &str, speak: bool, voice_kept_local: bool) -> Result<(), String> {
        if self.talk.listening() {
            let a = self
                .talk
                .on(TalkInput::ChordUp { pointer: None }, self.busy, self.clock.now_ms());
            self.run_talk(a)?;
        }
        let actions = self.live.start(provider, speak, voice_kept_local).inspect_err(|e| {
            (self.events)(VoiceEvent::Error {
                short: "Live is off".into(),
                full: e.clone(),
            });
        })?;
        self.run_live(actions);
        self.talk.set_live(self.live.is_on());
        if self.live.is_on() {
            Ok(())
        } else {
            Err("Microphone unavailable".into())
        }
    }

    pub fn stop_live(&mut self) {
        let a = self.live.stop();
        self.run_live(a);
        self.talk.set_live(false);
    }

    fn run_live(&mut self, actions: Vec<LiveAction>) {
        let mut queue: std::collections::VecDeque<LiveAction> = actions.into();
        while let Some(a) = queue.pop_front() {
            match a {
                LiveAction::StartMic => {
                    if self.open_mic(true).is_err() {
                        // Nothing was sent yet: drop the live.start that follows.
                        queue.clear();
                        queue.extend(self.live.mic_failed());
                    }
                }
                LiveAction::StopMic => self.close_mic(),
                LiveAction::Send(c) => send(&self.host, c),
                LiveAction::FlushPlayback => {
                    if let Ok(mut s) = self.sink.lock() {
                        s.flush();
                    }
                }
                LiveAction::Fps(f) => (self.events)(VoiceEvent::Fps(f)),
                LiveAction::Listening(on) => (self.events)(VoiceEvent::Listening(on)),
                LiveAction::Error(e) => (self.events)(VoiceEvent::Error {
                    short: e.clone(),
                    full: e,
                }),
            }
        }
        self.talk.set_live(self.live.is_on());
    }

    /// Whether voice handles this brain error itself (the speech fallback),
    /// so the shell does not show it.
    pub fn takes_error(&self, code: &str, speech_fallback: bool) -> bool {
        self.kept
            .lock()
            .map(|k| SpeechFallback::applies(code, speech_fallback, &k))
            .unwrap_or(false)
            && self.recognizer.is_some()
    }

    /// Host events voice reacts to. True when voice took a brain error
    /// itself (the speech fallback now transcribes on this PC), so the
    /// shell neither shows it nor counts it as a failure.
    pub fn on_host_event(&mut self, e: &HostEvent) -> bool {
        match e {
            HostEvent::Created(info) => {
                if let Ok(mut f) = self.fallback.lock() {
                    f.reset();
                }
                let a = self.live.on_session(info.voice_local || self.voice_kept_local);
                self.run_live(a);
            }
            HostEvent::Say(text) => {
                self.say(text);
            }
            HostEvent::VoicePcm(pcm) => self.play_pcm(pcm.clone()),
            HostEvent::Live(s) => {
                let a = self.live.on_state(s);
                self.run_live(a);
            }
            HostEvent::Activity(a) => {
                let a = self.live.on_activity(a, self.busy);
                self.run_live(a);
            }
            HostEvent::Stopped { .. } | HostEvent::TookOver => {
                self.hush();
                // A push to talk in progress ends with nothing sent: the
                // cap, a stall or the release must not plan from it.
                let a = self.talk.abort();
                let _ = self.run_talk(a);
                // Nor may the on-device fallback: the kept recording goes,
                // and a transcript under way is dropped when it is done.
                self.stops.fetch_add(1, AtomicOrdering::SeqCst);
                if let Ok(mut k) = self.kept.lock() {
                    k.clear();
                }
            }
            // Disconnected on purpose: Live ends. A drop (Unreachable,
            // Connecting) keeps it; the next Created starts it again.
            HostEvent::Status(crate::contracts::ConnStatus::Off) => {
                if self.live.is_on() {
                    // The session is gone: no live.stop to send.
                    self.close_mic();
                    self.live = LiveController::new();
                    self.talk.set_live(false);
                    if let Ok(mut s) = self.sink.lock() {
                        s.flush();
                    }
                }
            }
            HostEvent::Error {
                code,
                message,
                speech_fallback,
            } if self.takes_error(code, *speech_fallback) => {
                self.run_fallback(code.clone(), message.clone(), *speech_fallback);
                return true;
            }
            _ => {}
        }
        false
    }

    /// Transcribes the kept recording off the UI thread and sends the text.
    fn run_fallback(&mut self, code: String, message: String, flag: bool) {
        let Some(rec) = self.recognizer.clone() else { return };
        let pcm = match self.kept.lock() {
            Ok(mut k) => k.take(),
            Err(_) => return,
        };
        let (host, fallback, events, lang) = (
            self.host.clone(),
            self.fallback.clone(),
            self.events.clone(),
            self.language.clone(),
        );
        let (stops, at) = (self.stops.clone(), self.stops.load(AtomicOrdering::SeqCst));
        let _ = std::thread::Builder::new()
            .name("freefall-stt-fallback".into())
            .spawn(move || {
                let mut kept = KeptAudio::new();
                kept.begin(true);
                kept.push(&pcm);
                kept.end();
                let outcome = match fallback.lock() {
                    Ok(mut f) => f.handle(&code, &message, flag, &mut kept, Some(&*rec), &lang),
                    Err(_) => return,
                };
                match outcome {
                    // The user stopped while it was transcribed: a stop is
                    // never undone by what was said before it.
                    FallbackOutcome::Send { .. } if stops.load(AtomicOrdering::SeqCst) != at => {}
                    FallbackOutcome::Send {
                        command,
                        notice,
                        transcript,
                    } => {
                        // What was heard always shows; the first time, also
                        // why this PC transcribed it.
                        if let Some(n) = notice {
                            events(VoiceEvent::Notice(n));
                        }
                        events(VoiceEvent::Transcript(transcript));
                        send(&host, command);
                    }
                    FallbackOutcome::ShowError { message, .. } => events(VoiceEvent::Error {
                        short: DIDNT_CATCH.into(),
                        full: message,
                    }),
                    FallbackOutcome::NotFallback => {}
                }
            });
    }
}

impl VoiceControl for Voice {
    fn begin_talk(&mut self) -> Result<(), String> {
        self.on_talk(TalkInput::ChordDown)
    }

    fn end_talk(&mut self, pointer: Option<(f64, f64)>) {
        let _ = self.on_talk(TalkInput::ChordUp { pointer });
    }

    fn say(&mut self, text: &str) {
        self.speaker.say(text);
    }

    fn play_pcm(&mut self, pcm: Vec<u8>) {
        let g = self.speaker.current();
        if let Ok(mut s) = self.sink.lock() {
            s.push_pcm(g, &pcm);
        }
    }

    fn hush(&mut self) {
        self.speaker.stop();
        self.cut_playback();
    }
}

impl Drop for Voice {
    fn drop(&mut self) {
        if let Some(s) = self.stream.take() {
            s.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ConnStatus, LiveActivity, LiveState};
    use std::sync::atomic::{AtomicU64, Ordering};

    #[derive(Clone, Default)]
    struct Log(Arc<Mutex<Vec<String>>>);
    impl Log {
        fn push(&self, s: String) {
            self.0.lock().unwrap().push(s);
        }
        fn take(&self) -> Vec<String> {
            std::mem::take(&mut *self.0.lock().unwrap())
        }
    }

    struct FakeHost(Log);
    impl HostApi for FakeHost {
        fn send(&self, c: HostCommand) {
            let s = match c {
                HostCommand::AudioBegin => "begin".into(),
                HostCommand::AudioChunk(b) => format!("chunk {}", b.len()),
                HostCommand::AudioEnd { pointer } => format!("end {pointer:?}"),
                HostCommand::Stop => "stop".into(),
                HostCommand::SendText { text, spoken, .. } => format!("text {text} spoken={spoken}"),
                HostCommand::LiveStart { provider, speak } => format!("live.start {provider:?} {speak}"),
                HostCommand::LiveStop => "live.stop".into(),
                other => format!("{other:?}"),
            };
            self.0.push(s);
        }
        fn status(&self) -> ConnStatus {
            ConnStatus::Ready
        }
    }

    /// Sends one full chunk when started and the short tail when stopped.
    struct FakeMic {
        log: Log,
        fail: bool,
    }
    struct FakeStream(Option<mic::OnChunk>, Log);
    impl MicStream for FakeStream {
        fn stop(mut self: Box<Self>) {
            if let Some(f) = &mut self.0 {
                f(vec![0; 100], 0.0);
            }
            self.1.push("mic stopped".into());
        }
    }
    impl MicSource for FakeMic {
        fn start(&mut self, device: Option<&str>, mut on_chunk: mic::OnChunk) -> Result<Box<dyn MicStream>, String> {
            if self.fail {
                return Err("no microphone".into());
            }
            self.log.push(format!("mic started {device:?}"));
            on_chunk(vec![1; 1920], 0.5);
            Ok(Box::new(FakeStream(Some(on_chunk), self.log.clone())))
        }
    }

    struct FakeClock(Arc<AtomicU64>);
    impl Clock for FakeClock {
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    struct FakeEngine(Log);
    impl SpeechEngine for FakeEngine {
        fn name(&self) -> &'static str {
            "fake"
        }
        fn speak(&mut self, text: &str, gid: u64) {
            self.0.push(format!("speak {gid} {text}"));
        }
        fn stop(&mut self) {
            self.0.push("speech stopped".into());
        }
    }

    struct FakeRec;
    impl Recognizer for FakeRec {
        fn transcribe(&self, pcm: &[u8], lang: &str) -> Result<String, String> {
            Ok(format!("heard {} {lang}", pcm.len()))
        }
    }

    struct Rig {
        voice: Voice,
        host: Log,
        mic: Log,
        speech: Log,
        events: Arc<Mutex<Vec<VoiceEvent>>>,
        ring: Arc<Mutex<PcmRing>>,
        now: Arc<AtomicU64>,
    }

    fn rig(mic_fails: bool, access: MicAccess) -> Rig {
        let (host, mic, speech) = (Log::default(), Log::default(), Log::default());
        let events = Arc::new(Mutex::new(Vec::new()));
        let ev = events.clone();
        let ring = Arc::new(Mutex::new(PcmRing::default()));
        let sink: Sink = ring.clone();
        let now = Arc::new(AtomicU64::new(1_000));
        let voice = Voice::new(VoiceDeps {
            host: Arc::new(Mutex::new(Box::new(FakeHost(host.clone())))),
            mic: Box::new(FakeMic {
                log: mic.clone(),
                fail: mic_fails,
            }),
            sink,
            speaker: Speaker::new(Generation::new(), Some(Box::new(FakeEngine(speech.clone())))),
            recognizer: Some(Arc::new(FakeRec)),
            access: Box::new(move || access),
            clock: Arc::new(FakeClock(now.clone())),
            events: Arc::new(move |e| ev.lock().unwrap().push(e)),
        });
        Rig {
            voice,
            host,
            mic,
            speech,
            events,
            ring,
            now,
        }
    }

    #[test]
    fn push_to_talk_sends_chunks_then_the_tail_then_audio_end() {
        let mut r = rig(false, MicAccess::Allowed);
        r.voice.set_device(Some("{mic}".into()));
        r.voice.begin_talk().unwrap();
        assert!(r.voice.listening());
        assert_eq!(r.mic.take(), vec!["mic started Some(\"{mic}\")"]);
        assert_eq!(r.speech.take(), vec!["speech stopped"], "talk silences first");
        r.voice.end_talk(Some((3.0, 4.0)));
        assert_eq!(
            r.host.take(),
            vec!["begin", "chunk 1920", "chunk 100", "end Some((3.0, 4.0))"],
            "the press resumes first"
        );
        let ev = r.events.lock().unwrap().clone();
        assert!(ev.contains(&VoiceEvent::Listening(true)) && ev.contains(&VoiceEvent::Level(0.5)));
        assert_eq!(ev.last(), Some(&VoiceEvent::Listening(false)));
    }

    #[test]
    fn talk_while_busy_stops_the_task_and_the_cap_ends_recording() {
        let mut r = rig(false, MicAccess::Allowed);
        r.voice.set_busy(true);
        r.voice.begin_talk().unwrap();
        assert!(!r.voice.listening());
        assert_eq!(r.host.take(), vec!["stop"]);
        r.voice.end_talk(None);
        assert!(r.host.take().is_empty(), "nothing was recorded");
        r.voice.set_busy(false);
        r.voice.begin_talk().unwrap();
        r.now.fetch_add(talk::MAX_TALK_MS, Ordering::SeqCst);
        r.voice.tick();
        assert!(!r.voice.listening());
        assert_eq!(r.host.take(), vec!["begin", "chunk 1920", "chunk 100", "end None"]);
    }

    #[test]
    fn key_edges_drive_push_to_talk() {
        use freefall_windows::hooks::{KeyEdge, MOD_CTRL};
        let mut r = rig(false, MicAccess::Allowed);
        let chord = crate::contracts::Chord {
            ctrl: true,
            alt: false,
            shift: false,
            win: false,
            vk: 0x20,
        };
        r.voice.set_talk_chord(Some(chord));
        let down = KeyEdge::Down {
            vk: 0x20,
            mods: MOD_CTRL,
            injected: false,
        };
        r.voice.on_key_edge(down, None).unwrap();
        r.voice.on_key_edge(down, None).unwrap();
        assert_eq!(r.mic.take(), vec!["mic started None"], "auto-repeat opens nothing more");
        r.voice
            .on_key_edge(
                KeyEdge::Up {
                    vk: 0xA2,
                    mods: 0,
                    injected: false,
                },
                Some((1.0, 2.0)),
            )
            .unwrap();
        assert_eq!(
            r.host.take(),
            vec!["begin", "chunk 1920", "chunk 100", "end Some((1.0, 2.0))"]
        );
        // Changing the chord mid-press ends the recording.
        r.voice.on_key_edge(down, None).unwrap();
        r.voice.set_talk_chord(None);
        assert!(!r.voice.listening());
        assert_eq!(r.host.take().last().map(String::as_str), Some("end None"));
    }

    #[test]
    fn a_silent_microphone_is_stopped_after_12_seconds() {
        let mut r = rig(false, MicAccess::Allowed);
        r.voice.begin_talk().unwrap();
        r.now.fetch_add(3_000, Ordering::SeqCst);
        r.voice.tick();
        assert!(r.voice.listening());
        r.now.fetch_add(MIC_STOP_AFTER_MS, Ordering::SeqCst);
        r.voice.tick();
        assert!(!r.voice.listening());
        assert_eq!(r.host.take().last().map(String::as_str), Some("end None"));
        assert!(
            r.events
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, VoiceEvent::Error { short, .. } if short == TALK_MIC_STOPPED))
        );
        // Live: Live ends.
        let mut r = rig(false, MicAccess::Allowed);
        r.voice.start_live("", false, false).unwrap();
        r.now.fetch_add(3_000, Ordering::SeqCst);
        r.voice.tick();
        r.now.fetch_add(MIC_STOP_AFTER_MS, Ordering::SeqCst);
        r.voice.tick();
        assert!(!r.voice.live_on());
        assert_eq!(r.host.take().last().map(String::as_str), Some("live.stop"));
    }

    #[test]
    fn a_stop_during_push_to_talk_closes_the_mic_and_sends_no_end() {
        for stop in [HostEvent::Stopped { by_user: true }, HostEvent::TookOver] {
            let mut r = rig(false, MicAccess::Allowed);
            // The box's mic button: a toggle, not held.
            r.voice.toggle_talk(None).unwrap();
            assert!(r.voice.listening());
            r.host.take();
            r.voice.on_host_event(&stop);
            assert!(!r.voice.listening(), "{stop:?} ends the recording");
            assert_eq!(r.mic.take().last().map(String::as_str), Some("mic stopped"));
            // Neither the cap, a stall nor a release sends input.audio.end.
            r.now.fetch_add(talk::MAX_TALK_MS + MIC_STOP_AFTER_MS, Ordering::SeqCst);
            r.voice.tick();
            r.voice.end_talk(Some((1.0, 1.0)));
            let sent = r.host.take();
            assert!(!sent.iter().any(|c| c.starts_with("end")), "{stop:?}: {sent:?}");
            // The next press is a new request: it resumes and records again.
            r.voice.toggle_talk(None).unwrap();
            assert_eq!(r.host.take().first().map(String::as_str), Some("begin"));
        }
    }

    #[test]
    fn push_to_talk_never_sends_past_the_brain_cap() {
        struct Flood;
        struct Done;
        impl MicStream for Done {
            fn stop(self: Box<Self>) {}
        }
        impl MicSource for Flood {
            fn start(&mut self, _: Option<&str>, mut on_chunk: mic::OnChunk) -> Result<Box<dyn MicStream>, String> {
                for _ in 0..(kept_audio::MAX_BYTES / 1920 + 5) {
                    on_chunk(vec![0; 1920], 0.0);
                }
                Ok(Box::new(Done))
            }
        }
        let mut r = rig(false, MicAccess::Allowed);
        r.voice.mic = Box::new(Flood);
        r.voice.begin_talk().unwrap();
        r.voice.end_talk(None);
        let sent = r.host.take();
        assert_eq!(
            sent.len(),
            kept_audio::MAX_BYTES / 1920 + 2,
            "the begin, every chunk up to the cap, then AudioEnd"
        );
        assert_eq!(sent.last().map(String::as_str), Some("end None"));
    }

    #[test]
    fn stalls_warn_once_and_recover() {
        let mut r = rig(false, MicAccess::Allowed);
        r.voice.begin_talk().unwrap();
        r.now.fetch_add(2_500, Ordering::SeqCst);
        r.voice.tick();
        r.voice.tick();
        let stalls = r
            .events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| **e == VoiceEvent::Stalled)
            .count();
        assert_eq!(stalls, 1);
        r.voice.end_talk(None);
        assert!(
            r.events.lock().unwrap().contains(&VoiceEvent::Recovered),
            "the tail chunk ended the stall"
        );
    }

    #[test]
    fn a_denied_or_missing_microphone_says_so() {
        let mut r = rig(false, MicAccess::DeniedForDesktopApps);
        assert!(r.voice.begin_talk().is_err());
        assert!(!r.voice.listening());
        assert!(r.mic.take().is_empty(), "never opened");
        assert!(
            matches!(&r.events.lock().unwrap()[0], VoiceEvent::Error { short, .. } if short.contains("Microphone"))
        );
        r.voice.end_talk(None);
        assert!(r.host.take().is_empty());
        let mut r = rig(true, MicAccess::Allowed);
        assert!(r.voice.begin_talk().is_err());
        assert!(!r.voice.listening());
        assert!(
            r.events
                .lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, VoiceEvent::Error { short, .. } if short == "Microphone unavailable"))
        );
    }

    #[test]
    fn speech_and_playback_follow_generations() {
        let mut r = rig(false, MicAccess::Allowed);
        r.voice.on_host_event(&HostEvent::Say("hello".into()));
        r.voice.play_pcm(vec![1, 0, 2, 0]);
        assert_eq!(r.ring.lock().unwrap().len(), 2);
        r.voice.on_talk(TalkInput::Esc).unwrap();
        assert!(r.ring.lock().unwrap().is_empty());
        r.voice.on_host_event(&HostEvent::Say("again".into()));
        assert_eq!(
            r.speech.take(),
            vec!["speak 0 hello", "speech stopped", "speak 1 again"]
        );
        r.voice.on_host_event(&HostEvent::VoicePcm(vec![5, 0]));
        assert_eq!(r.ring.lock().unwrap().generation(), 1);
        r.voice.on_host_event(&HostEvent::Stopped { by_user: true });
        assert!(r.ring.lock().unwrap().is_empty());
        r.voice.set_speech_engine(None);
        r.voice.say("quiet");
        assert!(!r.speech.take().iter().any(|s| s.contains("quiet")));
    }

    #[test]
    fn live_streams_and_barge_in_flushes() {
        let mut r = rig(false, MicAccess::Allowed);
        assert!(r.voice.start_live("", true, true).is_err(), "voice kept local");
        assert!(r.mic.take().is_empty());
        r.voice.start_live("gemini", true, false).unwrap();
        assert!(r.voice.live_on());
        assert_eq!(r.host.take(), vec!["chunk 1920", "live.start Some(\"gemini\") true"]);
        // The talk chord only silences in Live.
        r.voice.begin_talk().unwrap();
        assert!(r.host.take().is_empty());
        r.voice.on_host_event(&HostEvent::Live(LiveState {
            on: true,
            provider: None,
            fps: Some(2.0),
            audio_rate: None,
            error: None,
        }));
        assert!(r.events.lock().unwrap().contains(&VoiceEvent::Fps(Some(2.0))));
        r.voice.play_pcm(vec![1, 0]);
        use freefall_client_core::protocol::brain::Speaker as Who;
        r.voice.on_host_event(&HostEvent::Activity(LiveActivity {
            who: Who::User,
            active: true,
            interrupted: Some(true),
        }));
        assert!(r.ring.lock().unwrap().is_empty());
        // Live audio is never kept for the fallback.
        assert!(!r.voice.takes_error("audio", true));
        r.voice.stop_live();
        assert_eq!(r.host.take(), vec!["chunk 100", "live.stop"]);
        assert!(!r.voice.live_on());
        // The brain ending Live closes the mic; a lost session too.
        r.voice.start_live("", false, false).unwrap();
        r.voice.on_host_event(&HostEvent::Live(LiveState {
            on: false,
            provider: None,
            fps: None,
            audio_rate: None,
            error: None,
        }));
        assert!(!r.voice.live_on());
        assert_eq!(r.mic.take().last().map(String::as_str), Some("mic stopped"));
        r.voice.start_live("", false, false).unwrap();
        r.host.take();
        // A drop keeps Live; the new session gets live.start again.
        r.voice
            .on_host_event(&HostEvent::Status(ConnStatus::Unreachable("refused".into())));
        assert!(r.voice.live_on());
        r.voice.on_host_event(&HostEvent::Created(Default::default()));
        assert_eq!(r.host.take(), vec!["live.start None false"]);
        // A session whose voice stays local ends it.
        let info = crate::contracts::SessionInfo {
            voice_local: true,
            ..Default::default()
        };
        r.voice.on_host_event(&HostEvent::Created(info));
        assert!(!r.voice.live_on());
        assert!(!r.host.take().contains(&"live.stop".to_string()));
        r.voice.start_live("", false, false).unwrap();
        r.voice.on_host_event(&HostEvent::Status(ConnStatus::Off));
        assert!(!r.voice.live_on());
        // A microphone that fails sends no live.start.
        let mut r = rig(true, MicAccess::Allowed);
        r.host.take();
        assert!(r.voice.start_live("", false, false).is_err());
        assert!(r.host.take().is_empty());
        assert!(!r.voice.live_on());
    }

    /// A recognizer that says when it started and waits to be let go.
    struct GateRec {
        started: Mutex<std::sync::mpsc::Sender<()>>,
        go: Mutex<std::sync::mpsc::Receiver<()>>,
    }
    impl Recognizer for GateRec {
        fn transcribe(&self, _pcm: &[u8], _lang: &str) -> Result<String, String> {
            let _ = self.started.lock().unwrap().send(());
            let _ = self.go.lock().unwrap().recv_timeout(std::time::Duration::from_secs(5));
            Ok("delete everything".into())
        }
    }

    #[test]
    fn a_stop_is_never_undone_by_the_speech_fallback() {
        let fallback_error = HostEvent::Error {
            code: "audio".into(),
            message: "no key".into(),
            speech_fallback: true,
        };
        // A stop while the kept recording is transcribed: nothing is sent.
        let mut r = rig(false, MicAccess::Allowed);
        let (started_tx, started) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel();
        r.voice.recognizer = Some(Arc::new(GateRec {
            started: Mutex::new(started_tx),
            go: Mutex::new(go_rx),
        }));
        r.voice.begin_talk().unwrap();
        r.voice.end_talk(None);
        r.host.take();
        r.voice.on_host_event(&fallback_error);
        started
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("transcribing");
        r.voice.on_host_event(&HostEvent::Stopped { by_user: true });
        go.send(()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let sent = r.host.take();
        assert!(!sent.iter().any(|c| c.starts_with("text")), "{sent:?}");
        // A stop after the recording ended: the kept audio goes with it, so
        // a late fallback error has nothing to transcribe.
        let mut r = rig(false, MicAccess::Allowed);
        r.voice.begin_talk().unwrap();
        r.voice.end_talk(None);
        assert!(r.voice.takes_error("audio", true));
        r.voice.on_host_event(&HostEvent::TookOver);
        assert!(!r.voice.takes_error("audio", true), "the kept recording is gone");
    }

    #[test]
    fn the_speech_fallback_transcribes_the_kept_recording() {
        let mut r = rig(false, MicAccess::Allowed);
        r.voice.set_language("fr");
        r.voice.begin_talk().unwrap();
        r.voice.end_talk(None);
        r.host.take();
        assert!(r.voice.takes_error("audio", true));
        assert!(!r.voice.takes_error("audio", false));
        assert!(!r.voice.on_host_event(&HostEvent::Created(Default::default())));
        assert!(
            r.voice.on_host_event(&HostEvent::Error {
                code: "audio".into(),
                message: "no key".into(),
                speech_fallback: true,
            }),
            "taken: the shell shows Transcribing on this PC, not the error"
        );
        let t0 = std::time::Instant::now();
        while r.host.0.lock().unwrap().is_empty() && t0.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(r.host.take(), vec!["text heard 2020 fr spoken=true"]);
        assert!(
            r.events
                .lock()
                .unwrap()
                .contains(&VoiceEvent::Notice(stt_fallback::NOTICE.into()))
        );
        // What was heard shows the first time too.
        assert!(
            r.events
                .lock()
                .unwrap()
                .contains(&VoiceEvent::Transcript("heard 2020 fr".into()))
        );
        assert!(!r.voice.takes_error("audio", true), "used once");
        // Used: the same error again is the shell's to show.
        assert!(!r.voice.on_host_event(&HostEvent::Error {
            code: "audio".into(),
            message: "no key".into(),
            speech_fallback: true,
        }));
    }
}
