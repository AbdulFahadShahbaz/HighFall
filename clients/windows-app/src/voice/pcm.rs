//! PCM helpers for the voice package: the brain's audio format is 24 kHz
//! mono signed 16-bit little-endian (core::media kinds 2 and 3). Pure and
//! OS-neutral (ports of the Mac app's PCMChunker, AudioLevel and
//! MicrophoneAudioWatch in app/Sources/FreefallClient/Audio.swift).

/// The brain's sample rate for push to talk, Live and voice out.
pub const RATE: u32 = 24_000;
/// Push-to-talk chunk length (the Mac app's default, 20-40 ms allowed).
pub const CHUNK_MS: u32 = 40;
/// Bytes in one 40 ms chunk at 24 kHz mono s16.
pub const CHUNK_BYTES: usize = (RATE * CHUNK_MS / 1000) as usize * 2;

/// Samples to little-endian bytes.
pub fn le_bytes(s: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len() * 2);
    for v in s {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Little-endian bytes to samples (an odd last byte is dropped).
pub fn from_le_bytes(b: &[u8]) -> Vec<i16> {
    b.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect()
}

/// Collects samples and emits fixed-size little-endian chunks.
#[derive(Debug, Clone)]
pub struct Chunker {
    per_chunk: usize,
    pending: Vec<i16>,
}

impl Chunker {
    /// `ms` is clamped to the brain's 20-40 ms.
    pub fn new(rate: u32, ms: u32) -> Self {
        let ms = ms.clamp(20, 40);
        Chunker {
            per_chunk: (rate as usize * ms as usize / 1000).max(1),
            pending: Vec::new(),
        }
    }

    /// The 24 kHz, 40 ms chunker push to talk uses (1920-byte chunks).
    pub fn brain() -> Self {
        Self::new(RATE, CHUNK_MS)
    }

    pub fn samples_per_chunk(&self) -> usize {
        self.per_chunk
    }

    /// Every full chunk now available.
    pub fn push(&mut self, s: &[i16]) -> Vec<Vec<u8>> {
        self.pending.extend_from_slice(s);
        let full = self.pending.len() / self.per_chunk;
        let mut out = Vec::with_capacity(full);
        for c in self.pending[..full * self.per_chunk].chunks_exact(self.per_chunk) {
            out.push(le_bytes(c));
        }
        self.pending.drain(..full * self.per_chunk);
        out
    }

    /// The short tail, once (recording ended).
    pub fn flush(&mut self) -> Option<Vec<u8>> {
        if self.pending.is_empty() {
            return None;
        }
        let out = le_bytes(&self.pending);
        self.pending.clear();
        Some(out)
    }
}

/// RMS of the samples in 0..1.
pub fn rms(samples: &[i16]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples
        .iter()
        .map(|&v| {
            let f = v as f64 / 32768.0;
            f * f
        })
        .sum();
    (sum / samples.len() as f64).sqrt() as f32
}

/// Meter level in 0..1: dBFS -50..0 mapped linearly (the listening rings).
pub fn level(samples: &[i16]) -> f32 {
    let r = rms(samples);
    if r <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * r.log10();
    ((db + 50.0) / 50.0).clamp(0.0, 1.0)
}

/// Watches that PCM keeps arriving while the microphone is open. Any PCM
/// counts, silence included: only missing callbacks are a stall. Warns
/// once per stall and says when it recovers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StallWatch {
    timeout_ms: u64,
    started: Option<u64>,
    last: Option<u64>,
    warned: bool,
}

impl StallWatch {
    /// The 2 s the Mac app waits.
    pub const DEFAULT_MS: u64 = 2_000;

    pub fn new(timeout_ms: u64) -> Self {
        StallWatch {
            timeout_ms,
            ..Default::default()
        }
    }

    pub fn is_active(&self) -> bool {
        self.started.is_some()
    }

    pub fn start(&mut self, now_ms: u64) {
        self.started = Some(now_ms);
        self.last = None;
        self.warned = false;
    }

    pub fn stop(&mut self) {
        self.started = None;
        self.last = None;
        self.warned = false;
    }

    /// A chunk arrived. True when this ends a stall that was warned about.
    pub fn on_chunk(&mut self, now_ms: u64) -> bool {
        if self.started.is_none() {
            return false;
        }
        self.last = Some(now_ms);
        std::mem::replace(&mut self.warned, false)
    }

    /// True once per stall: no PCM for the timeout since start or the last chunk.
    pub fn check(&mut self, now_ms: u64) -> bool {
        let Some(start) = self.started else { return false };
        if self.warned {
            return false;
        }
        if now_ms.saturating_sub(self.last.unwrap_or(start)) >= self.timeout_ms {
            self.warned = true;
            return true;
        }
        false
    }

    /// Whether no PCM came for the timeout (warned or not).
    pub fn stalled(&self, now_ms: u64) -> bool {
        match self.started {
            Some(start) => now_ms.saturating_sub(self.last.unwrap_or(start)) >= self.timeout_ms,
            None => false,
        }
    }

    /// Milliseconds of a warned stall, None when there is none.
    pub fn stalled_for(&self, now_ms: u64) -> Option<u64> {
        let start = self.started?;
        if !self.warned {
            return None;
        }
        Some(now_ms.saturating_sub(self.last.unwrap_or(start)))
    }
}

impl Default for Chunker {
    fn default() -> Self {
        Self::brain()
    }
}

/// Streaming linear-interpolation resampler for one channel. It keeps the
/// last sample and the fractional position across calls, so chunk
/// boundaries do not click.
#[derive(Debug, Clone)]
pub struct Resampler {
    from: u32,
    to: u32,
    pos: f64,
    prev: f32,
}

impl Resampler {
    pub fn new(from: u32, to: u32) -> Self {
        Resampler {
            from: from.max(1),
            to: to.max(1),
            pos: 1.0,
            prev: 0.0,
        }
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if input.is_empty() {
            return Vec::new();
        }
        if self.from == self.to {
            self.prev = *input.last().unwrap();
            return input.to_vec();
        }
        let step = self.from as f64 / self.to as f64;
        // ext[0] is the previous call's last sample.
        let at = |i: usize| if i == 0 { self.prev } else { input[i - 1] };
        let len = input.len() + 1;
        let mut out = Vec::with_capacity((input.len() as f64 / step) as usize + 2);
        while self.pos <= (len - 1) as f64 {
            let i = self.pos.floor() as usize;
            let frac = (self.pos - i as f64) as f32;
            let a = at(i);
            let b = if i + 1 < len { at(i + 1) } else { a };
            out.push(a + (b - a) * frac);
            self.pos += step;
        }
        self.pos -= (len - 1) as f64;
        self.prev = input[input.len() - 1];
        out
    }
}

/// f32 in -1..1 to s16, clamped.
pub fn to_i16(v: f32) -> i16 {
    (v.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

/// Interleaved frames to mono: the average of the channels.
pub fn downmix(src: &[f32], channels: u16) -> Vec<f32> {
    let ch = channels.max(1) as usize;
    src.chunks_exact(ch)
        .map(|f| f.iter().sum::<f32>() / ch as f32)
        .collect()
}

/// Interleaved float audio at any rate to the brain's 24 kHz mono s16.
/// The fallback when the shared-mode stream cannot convert itself
/// (AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM refused).
pub fn downmix_resample(src: &[f32], ch: u16, rate: u32) -> Vec<i16> {
    let mono = downmix(src, ch);
    Resampler::new(rate, RATE)
        .process(&mono)
        .into_iter()
        .map(to_i16)
        .collect()
}

/// s16 at one rate to another (24 kHz recordings to the 16 kHz SAPI takes).
pub fn resample_i16(src: &[i16], from: u32, to: u32) -> Vec<i16> {
    let f: Vec<f32> = src.iter().map(|&v| v as f32 / 32768.0).collect();
    Resampler::new(from, to).process(&f).into_iter().map(to_i16).collect()
}

/// How a capture or WAV buffer stores its samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleKind {
    I16,
    I24,
    I32,
    F32,
}

/// One buffer's layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    pub kind: SampleKind,
    pub channels: u16,
    pub rate: u32,
}

impl Layout {
    pub fn bytes_per_frame(&self) -> usize {
        let b = match self.kind {
            SampleKind::I16 => 2,
            SampleKind::I24 => 3,
            SampleKind::I32 | SampleKind::F32 => 4,
        };
        b * self.channels.max(1) as usize
    }

    /// From WAVEFORMATEX fields; `sub_tag` is the first 2 bytes of the
    /// WAVEFORMATEXTENSIBLE SubFormat GUID (1 PCM, 3 float) for tag 0xFFFE.
    pub fn from_wave(tag: u16, channels: u16, rate: u32, bits: u16, sub_tag: Option<u16>) -> Option<Layout> {
        let tag = if tag == 0xFFFE { sub_tag? } else { tag };
        let kind = match (tag, bits) {
            (1, 16) => SampleKind::I16,
            (1, 24) => SampleKind::I24,
            (1, 32) => SampleKind::I32,
            (3, 32) => SampleKind::F32,
            _ => return None,
        };
        if channels == 0 || rate == 0 {
            return None;
        }
        Some(Layout { kind, channels, rate })
    }
}

/// Raw interleaved bytes to f32 samples.
pub fn decode_samples(raw: &[u8], kind: SampleKind) -> Vec<f32> {
    match kind {
        SampleKind::I16 => raw
            .chunks_exact(2)
            .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
            .collect(),
        SampleKind::I24 => raw
            .chunks_exact(3)
            .map(|c| (i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8) as f32 / 8_388_608.0)
            .collect(),
        SampleKind::I32 => raw
            .chunks_exact(4)
            .map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32 / 2_147_483_648.0)
            .collect(),
        SampleKind::F32 => raw
            .chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
    }
}

/// A capture stream in any layout to 24 kHz mono s16, across packets.
#[derive(Debug, Clone)]
pub struct Converter {
    layout: Layout,
    resampler: Resampler,
}

impl Converter {
    pub fn new(layout: Layout) -> Self {
        Converter {
            layout,
            resampler: Resampler::new(layout.rate, RATE),
        }
    }

    pub fn convert(&mut self, raw: &[u8]) -> Vec<i16> {
        if self.layout
            == (Layout {
                kind: SampleKind::I16,
                channels: 1,
                rate: RATE,
            })
        {
            return from_le_bytes(raw);
        }
        let f = decode_samples(raw, self.layout.kind);
        let mono = downmix(&f, self.layout.channels);
        self.resampler.process(&mono).into_iter().map(to_i16).collect()
    }
}

/// A RIFF/WAVE file (what WinRT SpeechSynthesizer returns) to 24 kHz mono
/// s16le bytes.
pub fn wav_to_pcm24k(wav: &[u8]) -> Result<Vec<u8>, String> {
    if wav.len() < 12 || &wav[0..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return Err("not a WAVE file".into());
    }
    let mut at = 12;
    let mut layout = None;
    while at + 8 <= wav.len() {
        let id = &wav[at..at + 4];
        let size = u32::from_le_bytes(wav[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = at + 8;
        let end = body.saturating_add(size).min(wav.len());
        if id == b"fmt " {
            let f = &wav[body..end];
            if f.len() < 16 {
                return Err("short fmt chunk".into());
            }
            let u16_at = |o: usize| u16::from_le_bytes([f[o], f[o + 1]]);
            let rate = u32::from_le_bytes(f[4..8].try_into().unwrap());
            let sub = if f.len() >= 26 { Some(u16_at(24)) } else { None };
            layout = Layout::from_wave(u16_at(0), u16_at(2), rate, u16_at(14), sub);
            if layout.is_none() {
                return Err("unsupported WAVE format".into());
            }
        } else if id == b"data" {
            let l = layout.ok_or("data before fmt")?;
            let data = &wav[body..end];
            let usable = data.len() - data.len() % l.bytes_per_frame();
            return Ok(le_bytes(&Converter::new(l).convert(&data[..usable])));
        }
        at = body.saturating_add(size + size % 2);
    }
    Err("no data chunk".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_are_1920_bytes_and_the_tail_flushes() {
        let mut c = Chunker::brain();
        assert_eq!(c.samples_per_chunk(), 960);
        assert!(c.push(&[1; 500]).is_empty());
        let out = c.push(&vec![2; 1500]);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|b| b.len() == CHUNK_BYTES && b.len() == 1920));
        assert_eq!(&out[0][..2], &1i16.to_le_bytes());
        assert_eq!(&out[0][1000..1002], &2i16.to_le_bytes());
        let tail = c.flush().unwrap();
        assert_eq!(tail.len(), (2000 - 1920) * 2);
        assert!(c.flush().is_none());
        // The chunk length stays in the brain's 20-40 ms.
        assert_eq!(Chunker::new(24_000, 100).samples_per_chunk(), 960);
        assert_eq!(Chunker::new(24_000, 5).samples_per_chunk(), 480);
    }

    #[test]
    fn little_endian_round_trip() {
        let s = [0i16, 1, -1, i16::MAX, i16::MIN];
        let b = le_bytes(&s);
        assert_eq!(&b[2..4], &[1, 0]);
        assert_eq!(&b[4..6], &[0xff, 0xff]);
        assert_eq!(from_le_bytes(&b), s);
    }

    #[test]
    fn level_maps_minus_50_to_0_dbfs() {
        assert_eq!(level(&[]), 0.0);
        assert_eq!(level(&[0; 100]), 0.0);
        let full = level(&[i16::MAX, i16::MIN, i16::MAX, i16::MIN]);
        assert!(full > 0.99, "{full}");
        // -20 dBFS square wave is 0.6.
        let a = (32768.0 * 0.1) as i16;
        let l = level(&[a, -a, a, -a]);
        assert!((l - 0.6).abs() < 0.01, "{l}");
        // Below -50 dBFS is silence on the meter.
        assert_eq!(level(&[3, -3, 3, -3]), 0.0);
    }

    #[test]
    fn stall_watch_warns_once_and_reports_recovery() {
        let mut w = StallWatch::new(StallWatch::DEFAULT_MS);
        assert!(!w.check(10_000));
        assert!(!w.on_chunk(0));
        w.start(1_000);
        assert!(w.is_active());
        assert!(!w.check(2_999));
        assert!(w.check(3_000));
        assert!(!w.check(4_000), "once per stall");
        assert_eq!(w.stalled_for(4_000), Some(3_000));
        assert!(w.on_chunk(4_100), "recovered");
        assert!(!w.on_chunk(4_200));
        assert_eq!(w.stalled_for(4_200), None);
        assert!(!w.stalled(6_199));
        assert!(w.stalled(6_200));
        assert!(w.check(6_200), "a second stall warns again");
        w.stop();
        assert!(!w.check(100_000) && !w.stalled(100_000));
    }

    #[test]
    fn resampler_keeps_length_and_tone_across_chunks() {
        // 48 kHz to 24 kHz halves the count, chunked or not.
        let src: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.01).sin() * 0.5).collect();
        let whole = Resampler::new(48_000, 24_000).process(&src);
        let mut r = Resampler::new(48_000, 24_000);
        let mut parts = Vec::new();
        for c in src.chunks(333) {
            parts.extend(r.process(c));
        }
        assert!((whole.len() as i64 - 2400).abs() <= 1, "{}", whole.len());
        assert_eq!(parts.len(), whole.len());
        for (a, b) in parts.iter().zip(&whole) {
            assert!((a - b).abs() < 1e-5);
        }
        // Upsampling 16 kHz to 24 kHz gives 1.5x.
        let up = Resampler::new(16_000, 24_000).process(&vec![0.25; 1600]);
        assert!((up.len() as i64 - 2400).abs() <= 2, "{}", up.len());
        assert!(up[10..].iter().all(|v| (v - 0.25).abs() < 1e-6));
        // Same rate passes through.
        assert_eq!(Resampler::new(24_000, 24_000).process(&[0.5, -0.5]), vec![0.5, -0.5]);
        assert!(Resampler::new(48_000, 24_000).process(&[]).is_empty());
    }

    #[test]
    fn downmix_resample_gives_brain_audio() {
        // Stereo 48 kHz, left 0.5 and right -0.1: mono 0.2.
        let src: Vec<f32> = (0..9600).flat_map(|_| [0.5f32, -0.1]).collect();
        let out = downmix_resample(&src, 2, 48_000);
        assert!((out.len() as i64 - 4800).abs() <= 1);
        let want = to_i16(0.2);
        assert!(out[5..].iter().all(|&v| (v - want).abs() <= 1), "{}", out[100]);
        assert_eq!(to_i16(2.0), 32767);
        assert_eq!(to_i16(-2.0), -32767);
        let down = resample_i16(&vec![1000; 2400], 24_000, 16_000);
        assert!((down.len() as i64 - 1600).abs() <= 1);
    }

    #[test]
    fn converter_handles_capture_layouts() {
        let native = Layout {
            kind: SampleKind::I16,
            channels: 1,
            rate: RATE,
        };
        let raw = le_bytes(&[5, -5, 7]);
        assert_eq!(Converter::new(native).convert(&raw), vec![5, -5, 7]);
        // 24-bit stereo at 24 kHz: averaged.
        let l24 = Layout {
            kind: SampleKind::I24,
            channels: 2,
            rate: RATE,
        };
        let half = 0x40_0000i32; // 0.5 in 24 bits
        let mut raw = Vec::new();
        for _ in 0..10 {
            raw.extend_from_slice(&half.to_le_bytes()[..3]);
            raw.extend_from_slice(&0i32.to_le_bytes()[..3]);
        }
        let out = Converter::new(l24).convert(&raw);
        assert_eq!(out.len(), 10);
        assert!((out[5] - to_i16(0.25)).abs() <= 1);
        assert_eq!(l24.bytes_per_frame(), 6);
        // Wave tags: PCM, float, extensible, unsupported.
        assert_eq!(Layout::from_wave(1, 1, 16_000, 16, None).unwrap().kind, SampleKind::I16);
        assert_eq!(Layout::from_wave(3, 2, 48_000, 32, None).unwrap().kind, SampleKind::F32);
        assert_eq!(
            Layout::from_wave(0xFFFE, 2, 48_000, 32, Some(3)).unwrap().kind,
            SampleKind::F32
        );
        assert!(Layout::from_wave(0xFFFE, 2, 48_000, 32, None).is_none());
        assert!(Layout::from_wave(2, 1, 8_000, 4, None).is_none());
        assert!(Layout::from_wave(1, 0, 8_000, 16, None).is_none());
        assert_eq!(decode_samples(&i32::MIN.to_le_bytes(), SampleKind::I32), vec![-1.0]);
        assert_eq!(decode_samples(&0.25f32.to_le_bytes(), SampleKind::F32), vec![0.25]);
    }

    fn wav(tag: u16, ch: u16, rate: u32, bits: u16, data: &[u8], extra: &[u8]) -> Vec<u8> {
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&tag.to_le_bytes());
        fmt.extend_from_slice(&ch.to_le_bytes());
        fmt.extend_from_slice(&rate.to_le_bytes());
        fmt.extend_from_slice(&(rate * ch as u32 * bits as u32 / 8).to_le_bytes());
        fmt.extend_from_slice(&(ch * bits / 8).to_le_bytes());
        fmt.extend_from_slice(&bits.to_le_bytes());
        fmt.extend_from_slice(extra);
        let mut w = b"RIFF\0\0\0\0WAVE".to_vec();
        // An odd-sized chunk before fmt is skipped with its pad byte.
        w.extend_from_slice(b"LIST\x03\0\0\0abc\0");
        w.extend_from_slice(b"fmt ");
        w.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
        w.extend_from_slice(&fmt);
        w.extend_from_slice(b"data");
        w.extend_from_slice(&(data.len() as u32).to_le_bytes());
        w.extend_from_slice(data);
        w
    }

    #[test]
    fn wave_files_become_24k_mono() {
        // Already in the brain format: unchanged.
        let pcm = le_bytes(&[1, 2, 3, 4]);
        assert_eq!(wav_to_pcm24k(&wav(1, 1, 24_000, 16, &pcm, &[])).unwrap(), pcm);
        // 16 kHz (what SAPI and WinRT voices often give) is resampled.
        let pcm16 = le_bytes(&vec![1000i16; 1600]);
        let out = wav_to_pcm24k(&wav(1, 1, 16_000, 16, &pcm16, &[])).unwrap();
        assert!((out.len() as i64 / 2 - 2400).abs() <= 2);
        // Extensible float stereo.
        let mut ext = vec![22, 0, 32, 0, 3, 0, 0, 0];
        ext.extend_from_slice(&[3, 0, 0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]);
        let f: Vec<u8> = (0..48).flat_map(|_| 0.5f32.to_le_bytes()).collect();
        let out = wav_to_pcm24k(&wav(0xFFFE, 2, 24_000, 32, &f, &ext)).unwrap();
        assert_eq!(from_le_bytes(&out)[3], to_i16(0.5));
        // Bad input.
        assert!(wav_to_pcm24k(b"nope").is_err());
        assert!(wav_to_pcm24k(&wav(2, 1, 8_000, 4, &[0; 4], &[])).is_err());
        let mut no_data = wav(1, 1, 24_000, 16, &[], &[]);
        no_data.truncate(no_data.len() - 8);
        assert!(wav_to_pcm24k(&no_data).is_err());
    }
}
