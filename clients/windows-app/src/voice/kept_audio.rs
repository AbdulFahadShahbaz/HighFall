//! The copy of a push-to-talk recording the app keeps in memory for the
//! speech fallback (F13): when the brain cannot transcribe it
//! (`error{code:"audio", speech_fallback:true}`), the app transcribes this
//! copy on the device. Memory only, never written to disk (F37). Port of
//! TalkAudio in app/Sources/FreefallClient/ClientSession.swift.

/// The brain's own cap: 120 s of 24 kHz mono s16.
pub const MAX_BYTES: usize = 24_000 * 2 * 120;

#[derive(Debug, Default, Clone)]
pub struct KeptAudio {
    pcm: Vec<u8>,
    keeping: bool,
}

impl KeptAudio {
    pub fn new() -> Self {
        Self::default()
    }

    /// A recording starts; the last one is dropped. `keep` is false when
    /// nothing on this computer could transcribe it.
    pub fn begin(&mut self, keep: bool) {
        self.pcm.clear();
        self.keeping = keep;
    }

    /// The recording ended; what is kept stays until `take`.
    pub fn end(&mut self) {
        self.keeping = false;
    }

    /// One chunk. A chunk that would pass the cap is dropped whole.
    pub fn push(&mut self, b: &[u8]) {
        if self.keeping && self.pcm.len() + b.len() <= MAX_BYTES {
            self.pcm.extend_from_slice(b);
        }
    }

    /// The recording, emptied: used once.
    pub fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.pcm)
    }

    pub fn len(&self) -> usize {
        self.pcm.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pcm.is_empty()
    }

    pub fn clear(&mut self) {
        self.pcm.clear();
        self.keeping = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_up_to_120_seconds_and_is_taken_once() {
        let mut k = KeptAudio::new();
        k.push(&[1; 10]);
        assert!(k.is_empty(), "nothing is kept before a recording starts");
        k.begin(true);
        let chunk = vec![7u8; 1920];
        for _ in 0..(MAX_BYTES / 1920) {
            k.push(&chunk);
        }
        assert_eq!(k.len(), MAX_BYTES);
        k.push(&chunk);
        k.push(&[1, 2]);
        assert_eq!(k.len(), MAX_BYTES, "past the cap, chunks are dropped whole");
        k.end();
        let all = k.take();
        assert_eq!(all.len(), MAX_BYTES);
        assert!(k.take().is_empty(), "used once");
        // A new recording drops what was left; off keeps nothing.
        k.begin(true);
        k.push(&[1, 2, 3, 4]);
        k.begin(false);
        k.push(&[5, 6]);
        assert!(k.is_empty());
        // Ended: later chunks are not kept.
        k.begin(true);
        k.push(&[1, 2]);
        k.end();
        k.push(&[3, 4]);
        assert_eq!(k.take(), vec![1, 2]);
        k.begin(true);
        k.push(&[9, 9]);
        k.clear();
        assert!(k.is_empty());
    }
}
