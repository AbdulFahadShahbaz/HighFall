//! The microphone (F12): WASAPI shared-mode capture converted to the
//! brain's 24 kHz mono s16 and cut into 40 ms (1920-byte) chunks with a
//! meter level each. It opens only while the user holds the talk keys or
//! Live is on. Memory only (F37). `stop` returns after the last (short)
//! chunk was delivered, so the caller can send input.audio.end after it.

use super::pcm::{Chunker, level};

/// Gets each chunk (24 kHz mono s16le) and its meter level (0..1).
pub type OnChunk = Box<dyn FnMut(Vec<u8>, f32) + Send>;

/// An open microphone.
pub trait MicStream: Send {
    /// Close it; returns once the tail chunk went to `on_chunk`.
    fn stop(self: Box<Self>);
}

/// Opens microphones (the real one, or a fake in tests).
pub trait MicSource: Send {
    fn start(&mut self, device: Option<&str>, on_chunk: OnChunk) -> Result<Box<dyn MicStream>, String>;
}

/// Samples to chunks with levels; the tail on finish.
pub struct ChunkPump {
    chunker: Chunker,
    on_chunk: OnChunk,
}

impl ChunkPump {
    pub fn new(on_chunk: OnChunk) -> Self {
        ChunkPump {
            chunker: Chunker::brain(),
            on_chunk,
        }
    }

    pub fn feed(&mut self, samples: &[i16]) {
        for c in self.chunker.push(samples) {
            let lv = level(&super::pcm::from_le_bytes(&c));
            (self.on_chunk)(c, lv);
        }
    }

    pub fn finish(&mut self) {
        if let Some(c) = self.chunker.flush() {
            let lv = level(&super::pcm::from_le_bytes(&c));
            (self.on_chunk)(c, lv);
        }
    }
}

/// The real microphone.
pub struct Mic {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Mic {
    /// Opens `device` (an endpoint id; None or a vanished one: the default
    /// communications microphone). Errs when no microphone opens.
    pub fn start(device: Option<&str>, on_chunk: OnChunk) -> Result<Mic, String> {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let thread = start_capture(device.map(String::from), on_chunk, stop.clone())?;
        Ok(Mic {
            stop,
            thread: Some(thread),
        })
    }

    pub fn stop(mut self) {
        self.close();
    }

    fn close(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.close();
    }
}

impl MicStream for Mic {
    fn stop(self: Box<Self>) {
        Mic::stop(*self)
    }
}

/// [`MicSource`] for the real microphone.
#[derive(Debug, Default, Clone, Copy)]
pub struct WasapiMic;

impl MicSource for WasapiMic {
    fn start(&mut self, device: Option<&str>, on_chunk: OnChunk) -> Result<Box<dyn MicStream>, String> {
        Ok(Box::new(Mic::start(device, on_chunk)?))
    }
}

#[cfg(not(windows))] // VOICE-WIN-GATE
fn start_capture(
    _device: Option<String>,
    _on_chunk: OnChunk,
    _stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<std::thread::JoinHandle<()>, String> {
    Err("the microphone is not available in this build".into())
}

#[cfg(windows)] // VOICE-WIN-GATE
fn start_capture(
    device: Option<String>,
    on_chunk: OnChunk,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
) -> Result<std::thread::JoinHandle<()>, String> {
    win::start(device, on_chunk, stop)
}

#[cfg(windows)] // VOICE-WIN-GATE: cfg(windows) once windows-app enables the audio features.
mod win {
    use super::{ChunkPump, OnChunk};
    use crate::voice::devices::win::{ComThread, Event, enumerator, init_brain_format, init_mix_format, open_device};
    use crate::voice::pcm::{Converter, Layout, RATE, SampleKind};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::Win32::Foundation::WAIT_OBJECT_0;
    use windows::Win32::Media::Audio::{
        AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_E_DEVICE_INVALIDATED, IAudioCaptureClient, IAudioClient, eCapture,
        eCommunications,
    };
    use windows::Win32::System::Threading::{
        AvRevertMmThreadCharacteristics, AvSetMmThreadCharacteristicsW, WaitForSingleObject,
    };
    use windows::core::w;

    struct Stream {
        client: IAudioClient,
        capture: IAudioCaptureClient,
        converter: Converter,
        frame_bytes: usize,
        event: Event,
    }

    fn open(device: Option<&str>) -> Result<Stream, String> {
        let e = enumerator()?;
        let d = open_device(&e, device, eCapture, eCommunications)?;
        let event = Event::new()?;
        let (client, layout) = match init_brain_format(&d, event.0) {
            Ok(c) => (
                c,
                Layout {
                    kind: SampleKind::I16,
                    channels: 1,
                    rate: RATE,
                },
            ),
            // No AUTOCONVERTPCM (older drivers): the device's own format,
            // converted here (pcm::downmix_resample).
            Err(_) => init_mix_format(&d, event.0)?,
        };
        let capture: IAudioCaptureClient = unsafe { client.GetService() }.map_err(|e| e.to_string())?;
        unsafe { client.Start() }.map_err(|e| format!("microphone: {e}"))?;
        Ok(Stream {
            client,
            capture,
            converter: Converter::new(layout),
            frame_bytes: layout.bytes_per_frame(),
            event,
        })
    }

    pub fn start(
        device: Option<String>,
        on_chunk: OnChunk,
        stop: Arc<AtomicBool>,
    ) -> Result<std::thread::JoinHandle<()>, String> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Result<(), String>>(1);
        let t = std::thread::Builder::new()
            .name("freefall-mic".into())
            .spawn(move || {
                let _com = ComThread::init();
                let mut s = match open(device.as_deref()) {
                    Ok(s) => {
                        let _ = tx.send(Ok(()));
                        s
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e));
                        return;
                    }
                };
                let mut task = 0u32;
                let mm = unsafe { AvSetMmThreadCharacteristicsW(w!("Audio"), &mut task) }.ok();
                let mut pump = ChunkPump::new(on_chunk);
                let mut reopened = false;
                while !stop.load(Ordering::SeqCst) {
                    match drain(&mut s, &mut pump) {
                        Ok(()) => {}
                        Err(e) if e.code() == AUDCLNT_E_DEVICE_INVALIDATED && !reopened => {
                            // Unplugged mid-recording: the default microphone, once.
                            reopened = true;
                            unsafe {
                                let _ = s.client.Stop();
                            }
                            match open(None) {
                                Ok(n) => s = n,
                                Err(_) => break,
                            }
                        }
                        Err(_) => break,
                    }
                    let _ = unsafe { WaitForSingleObject(s.event.0, 100) } == WAIT_OBJECT_0;
                }
                // The last packets, then the tail chunk, before stop returns.
                let _ = drain(&mut s, &mut pump);
                unsafe {
                    let _ = s.client.Stop();
                }
                pump.finish();
                if let Some(h) = mm {
                    let _ = unsafe { AvRevertMmThreadCharacteristics(h) };
                }
            })
            .map_err(|e| e.to_string())?;
        match rx.recv() {
            Ok(Ok(())) => Ok(t),
            Ok(Err(e)) => {
                let _ = t.join();
                Err(e)
            }
            Err(_) => Err("microphone thread ended".into()),
        }
    }

    fn drain(s: &mut Stream, pump: &mut ChunkPump) -> windows::core::Result<()> {
        loop {
            let n = unsafe { s.capture.GetNextPacketSize() }?;
            if n == 0 {
                return Ok(());
            }
            let mut data = std::ptr::null_mut();
            let mut frames = 0u32;
            let mut flags = 0u32;
            unsafe { s.capture.GetBuffer(&mut data, &mut frames, &mut flags, None, None) }?;
            let len = frames as usize * s.frame_bytes;
            let samples = if flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data.is_null() {
                s.converter.convert(&vec![0u8; len])
            } else {
                let raw = unsafe { std::slice::from_raw_parts(data, len) };
                s.converter.convert(raw)
            };
            unsafe { s.capture.ReleaseBuffer(frames) }?;
            pump.feed(&samples);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    #[test]
    fn the_pump_sends_chunks_with_levels_and_the_tail() {
        let got = Arc::new(Mutex::new(Vec::new()));
        let g = got.clone();
        let mut p = ChunkPump::new(Box::new(move |c, lv| g.lock().unwrap().push((c.len(), lv))));
        p.feed(&vec![i16::MAX; 1000]);
        p.feed(&vec![0; 1000]);
        p.finish();
        let got = got.lock().unwrap();
        assert_eq!(got.len(), 3);
        assert_eq!(got[0].0, 1920);
        assert!(got[0].1 > 0.99);
        assert_eq!(got[1].0, 1920);
        assert_eq!(got[2], (160, 0.0));
    }

    #[test]
    fn without_a_microphone_start_fails_cleanly() {
        // Off Windows (and while gated) nothing is opened.
        if cfg!(not(windows)) {
            assert!(Mic::start(None, Box::new(|_, _| {})).is_err());
        }
    }
}
