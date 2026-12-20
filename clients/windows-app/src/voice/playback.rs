//! Playback of 24 kHz mono s16 PCM (F14): the brain's kind-3 voice_out
//! frames, and the PCM our TTS engines make. A generation-aware ring buffer
//! (pure) feeds a WASAPI render stream (Windows). Stop, Esc, talk and
//! barge-in drop what is queued at once. Memory only (F37).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

/// Where speech PCM goes. `gid` is the speaker generation the audio
/// belongs to (see `speaker::Generation`).
pub trait PcmSink: Send {
    /// Queue 24 kHz mono s16le bytes. Audio of an older generation than
    /// the newest seen is dropped; a newer one replaces what is queued.
    fn push_pcm(&mut self, gid: u64, pcm: &[u8]);
    /// Drop everything queued (barge-in), keeping the generation.
    fn flush(&mut self);
    /// Drop everything older than `gid` (stop).
    fn cut(&mut self, gid: u64);
    /// Milliseconds of audio queued (TTS waits while this is long).
    fn queued_ms(&self) -> u64 {
        0
    }
    /// The audio reaches a speaker (voice.out may be advertised).
    fn works(&self) -> bool {
        true
    }
}

pub type SharedSink = Arc<Mutex<dyn PcmSink>>;

/// The queue behind the player, as samples.
#[derive(Debug, Clone)]
pub struct PcmRing {
    floor: u64,
    buf: VecDeque<i16>,
    cap: usize,
    odd: Option<u8>,
}

impl PcmRing {
    /// At most 60 s queued: a runaway producer never grows memory without bound.
    pub const CAP_SAMPLES: usize = 24_000 * 60;

    pub fn new(cap: usize) -> Self {
        PcmRing {
            floor: 0,
            buf: VecDeque::new(),
            cap: cap.max(1),
            odd: None,
        }
    }

    pub fn generation(&self) -> u64 {
        self.floor
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    /// Fills `out`; returns how many real samples were written (the rest
    /// is silence).
    pub fn take(&mut self, out: &mut [i16]) -> usize {
        let n = out.len().min(self.buf.len());
        for (o, s) in out.iter_mut().zip(self.buf.drain(..n)) {
            *o = s;
        }
        for o in &mut out[n..] {
            *o = 0;
        }
        n
    }
}

impl Default for PcmRing {
    fn default() -> Self {
        Self::new(Self::CAP_SAMPLES)
    }
}

impl PcmSink for PcmRing {
    /// A ring alone (no output device) plays nothing.
    fn works(&self) -> bool {
        false
    }

    fn queued_ms(&self) -> u64 {
        self.buf.len() as u64 * 1000 / 24_000
    }

    fn push_pcm(&mut self, gid: u64, pcm: &[u8]) {
        if gid < self.floor {
            return;
        }
        if gid > self.floor {
            self.floor = gid;
            self.buf.clear();
            self.odd = None;
        }
        // Frames may split a sample across pushes: carry the odd byte.
        let mut bytes = pcm;
        if let Some(lo) = self.odd.take()
            && let Some((&hi, rest)) = bytes.split_first()
        {
            self.buf.push_back(i16::from_le_bytes([lo, hi]));
            bytes = rest;
        }
        let mut chunks = bytes.chunks_exact(2);
        for c in &mut chunks {
            self.buf.push_back(i16::from_le_bytes([c[0], c[1]]));
        }
        if let [b] = chunks.remainder() {
            self.odd = Some(*b);
        }
        while self.buf.len() > self.cap {
            self.buf.pop_front();
        }
    }

    fn flush(&mut self) {
        self.buf.clear();
        self.odd = None;
    }

    fn cut(&mut self, gid: u64) {
        if gid > self.floor {
            self.floor = gid;
        }
        self.flush();
    }
}

/// The real player: a WASAPI shared-mode render stream on the default
/// output, fed from a [`PcmRing`]. The stream runs only while there is
/// audio (it stops after a second of silence).
pub struct Player {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// State the render thread shares with the player.
pub struct Shared {
    pub ring: Mutex<PcmRing>,
    pub wake: std::sync::Condvar,
    pub quit: std::sync::atomic::AtomicBool,
    pub broken: std::sync::atomic::AtomicBool,
}

impl Shared {
    fn new() -> Arc<Shared> {
        Arc::new(Shared {
            ring: Mutex::new(PcmRing::default()),
            wake: std::sync::Condvar::new(),
            quit: std::sync::atomic::AtomicBool::new(false),
            broken: std::sync::atomic::AtomicBool::new(false),
        })
    }

    fn with_ring(&self, f: impl FnOnce(&mut PcmRing)) {
        if let Ok(mut r) = self.ring.lock() {
            f(&mut r);
        }
        self.wake.notify_all();
    }
}

impl Player {
    /// Opens the default output (no sound until PCM is pushed). Err when
    /// there is no output device: voice.out is then not advertised.
    pub fn new() -> Result<Self, String> {
        let shared = Shared::new();
        let thread = start_render(shared.clone())?;
        Ok(Player {
            shared,
            thread: Some(thread),
        })
    }

    /// The output still works (voice.out may be advertised).
    pub fn works(&self) -> bool {
        !self.shared.broken.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn push_pcm(&mut self, gid: u64, pcm: &[u8]) {
        self.shared.with_ring(|r| r.push_pcm(gid, pcm));
    }

    pub fn flush(&mut self) {
        self.shared.with_ring(|r| r.flush());
    }

    pub fn cut(&mut self, gid: u64) {
        self.shared.with_ring(|r| r.cut(gid));
    }
}

impl PcmSink for Player {
    fn push_pcm(&mut self, gid: u64, pcm: &[u8]) {
        Player::push_pcm(self, gid, pcm)
    }
    fn flush(&mut self) {
        Player::flush(self)
    }
    fn cut(&mut self, gid: u64) {
        Player::cut(self, gid)
    }
    fn queued_ms(&self) -> u64 {
        self.shared.ring.lock().map(|r| r.queued_ms()).unwrap_or(0)
    }
    fn works(&self) -> bool {
        Player::works(self)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.shared.quit.store(true, std::sync::atomic::Ordering::SeqCst);
        self.shared.wake.notify_all();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(not(windows))] // VOICE-WIN-GATE
fn start_render(_shared: Arc<Shared>) -> Result<std::thread::JoinHandle<()>, String> {
    Err("audio output is not available in this build".into())
}

#[cfg(windows)] // VOICE-WIN-GATE
fn start_render(shared: Arc<Shared>) -> Result<std::thread::JoinHandle<()>, String> {
    win::start(shared)
}

#[cfg(windows)] // VOICE-WIN-GATE: cfg(windows) once windows-app enables the audio features.
mod win {
    use super::{PcmSink, Shared};
    use crate::voice::devices::win::{ComThread, Event, enumerator, init_brain_format, open_device};
    use std::sync::Arc;
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::WAIT_OBJECT_0;
    use windows::Win32::Media::Audio::{IAudioClient, IAudioRenderClient, eConsole, eRender};
    use windows::Win32::System::Threading::{
        AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, WaitForSingleObject,
    };
    use windows::core::w;

    struct Stream {
        client: IAudioClient,
        render: IAudioRenderClient,
        frames: u32,
        _event: Event,
        event_handle: windows::Win32::Foundation::HANDLE,
    }

    fn open() -> Result<Stream, String> {
        let e = enumerator()?;
        let d = open_device(&e, None, eRender, eConsole)?;
        let event = Event::new()?;
        let client = init_brain_format(&d, event.0)?;
        let frames = unsafe { client.GetBufferSize() }.map_err(|e| e.to_string())?;
        let render: IAudioRenderClient = unsafe { client.GetService() }.map_err(|e| e.to_string())?;
        let event_handle = event.0;
        Ok(Stream {
            client,
            render,
            frames,
            _event: event,
            event_handle,
        })
    }

    pub fn start(shared: Arc<Shared>) -> Result<std::thread::JoinHandle<()>, String> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
        let t = std::thread::Builder::new()
            .name("freefall-voice-out".into())
            .spawn(move || {
                let _com = ComThread::init();
                let mut stream = match open() {
                    Ok(s) => {
                        let _ = tx.send(Ok(()));
                        s
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        return;
                    }
                };
                run(&shared, &mut stream);
            })
            .map_err(|e| e.to_string())?;
        match rx.recv() {
            Ok(Ok(())) => Ok(t),
            Ok(Err(e)) => {
                let _ = t.join();
                Err(e)
            }
            Err(_) => Err("audio output thread ended".into()),
        }
    }

    fn run(shared: &Shared, stream: &mut Stream) {
        let mut task = 0u32;
        let mm = unsafe { AvSetMmThreadCharacteristicsW(w!("Audio"), &mut task) }.ok();
        loop {
            // Idle: wait for audio without a running stream.
            {
                let Ok(mut ring) = shared.ring.lock() else { break };
                while ring.is_empty() && !shared.quit.load(Ordering::SeqCst) {
                    ring = match shared.wake.wait(ring) {
                        Ok(r) => r,
                        Err(_) => return,
                    };
                }
            }
            if shared.quit.load(Ordering::SeqCst) {
                break;
            }
            if let Err(_e) = play(shared, stream) {
                // The device went away (headphones unplugged): reopen the
                // new default once; if that fails, voice out stops working.
                match open() {
                    Ok(s) => *stream = s,
                    Err(_) => {
                        shared.broken.store(true, Ordering::SeqCst);
                        if let Ok(mut r) = shared.ring.lock() {
                            r.flush();
                        }
                        // Keep draining so pushes never pile up.
                        while !shared.quit.load(Ordering::SeqCst) {
                            if let Ok(r) = shared.ring.lock() {
                                let r = shared.wake.wait_timeout(r, Duration::from_millis(500));
                                if let Ok((mut r, _)) = r {
                                    r.flush();
                                }
                            }
                        }
                        break;
                    }
                }
            }
        }
        if let Some(h) = mm {
            let _ = unsafe { AvRevertMmThreadCharacteristics(h) };
        }
    }

    /// Plays until a second of silence (or quit), then stops the stream.
    fn play(shared: &Shared, s: &Stream) -> Result<(), String> {
        unsafe { s.client.Start() }.map_err(|e| e.to_string())?;
        let mut quiet_since: Option<Instant> = None;
        let mut scratch = vec![0i16; s.frames as usize];
        let result = loop {
            if shared.quit.load(Ordering::SeqCst) {
                break Ok(());
            }
            let w = unsafe { WaitForSingleObject(s.event_handle, 200) };
            if w != WAIT_OBJECT_0 {
                continue;
            }
            let padding = match unsafe { s.client.GetCurrentPadding() } {
                Ok(p) => p,
                Err(e) => break Err(e.to_string()),
            };
            let avail = s.frames.saturating_sub(padding) as usize;
            if avail == 0 {
                continue;
            }
            let real = match shared.ring.lock() {
                Ok(mut r) => r.take(&mut scratch[..avail]),
                Err(_) => 0,
            };
            let p = match unsafe { s.render.GetBuffer(avail as u32) } {
                Ok(p) => p,
                Err(e) => break Err(e.to_string()),
            };
            unsafe { std::ptr::copy_nonoverlapping(scratch.as_ptr() as *const u8, p, avail * 2) };
            if let Err(e) = unsafe { s.render.ReleaseBuffer(avail as u32, 0) } {
                break Err(e.to_string());
            }
            if real > 0 {
                quiet_since = None;
            } else if quiet_since.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(1) {
                break Ok(());
            }
        };
        unsafe {
            let _ = s.client.Stop();
            let _ = s.client.Reset();
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pcm(s: &[i16]) -> Vec<u8> {
        crate::voice::pcm::le_bytes(s)
    }

    #[test]
    fn ring_plays_in_order_and_pads_with_silence() {
        let mut r = PcmRing::default();
        r.push_pcm(0, &pcm(&[1, 2, 3]));
        r.push_pcm(0, &pcm(&[4]));
        let mut out = [9i16; 6];
        assert_eq!(r.take(&mut out), 4);
        assert_eq!(out, [1, 2, 3, 4, 0, 0]);
        assert!(r.is_empty());
    }

    #[test]
    fn generations_drop_stale_audio() {
        let mut r = PcmRing::default();
        r.push_pcm(1, &pcm(&[1, 1]));
        // Stop: generation 2. Audio still arriving for 1 is dropped.
        r.cut(2);
        assert!(r.is_empty());
        r.push_pcm(1, &pcm(&[5, 5]));
        assert!(r.is_empty());
        r.push_pcm(2, &pcm(&[7]));
        assert_eq!(r.len(), 1);
        // A newer generation replaces what is queued.
        r.push_pcm(3, &pcm(&[8, 8]));
        assert_eq!(r.generation(), 3);
        let mut out = [0i16; 2];
        r.take(&mut out);
        assert_eq!(out, [8, 8]);
        // A cut to an older generation still flushes, keeping the floor.
        r.push_pcm(3, &pcm(&[1]));
        r.cut(1);
        assert!(r.is_empty());
        assert_eq!(r.generation(), 3);
    }

    #[test]
    fn barge_in_flush_keeps_the_generation() {
        let mut r = PcmRing::default();
        r.push_pcm(4, &pcm(&[1, 2]));
        r.flush();
        assert!(r.is_empty());
        r.push_pcm(4, &pcm(&[3]));
        assert_eq!(r.len(), 1, "later voice of the same generation plays");
    }

    #[test]
    fn split_samples_and_the_cap() {
        let mut r = PcmRing::new(3);
        let b = pcm(&[0x0102, 0x0304]);
        r.push_pcm(0, &b[..3]);
        assert_eq!(r.len(), 1);
        r.push_pcm(0, &b[3..]);
        let mut out = [0i16; 2];
        r.take(&mut out);
        assert_eq!(out, [0x0102, 0x0304]);
        r.push_pcm(0, &pcm(&[1, 2, 3, 4, 5]));
        assert_eq!(r.len(), 3, "oldest dropped past the cap");
        let mut out = [0i16; 3];
        r.take(&mut out);
        assert_eq!(out, [3, 4, 5]);
    }

    #[test]
    fn a_player_without_audio_output_reports_it() {
        // Off Windows (and while gated) no device is opened.
        if cfg!(not(windows)) {
            assert!(Player::new().is_err());
        }
    }
}
