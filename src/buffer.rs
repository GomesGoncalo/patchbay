//! A bounded queue between recording and playback. When playback falls behind,
//! the oldest audio is dropped so delay never accumulates.

use std::collections::VecDeque;
use std::num::NonZeroUsize;

pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: u8 = 2;
/// Bytes in one frame of signed 16 bit stereo.
pub const FRAME_BYTES: usize = 4;

/// Size in bytes of `ms` milliseconds of audio.
pub const fn bytes_for_ms(ms: u32) -> usize {
    (SAMPLE_RATE / 1000) as usize * ms as usize * FRAME_BYTES
}

#[derive(Debug)]
pub struct LatencyBuffer {
    data: VecDeque<u8>,
    capacity: usize,
    dropped_frames: u64,
}

impl LatencyBuffer {
    pub fn new(capacity_frames: NonZeroUsize) -> Self {
        let capacity = capacity_frames.get() * FRAME_BYTES;
        Self {
            data: VecDeque::with_capacity(capacity),
            capacity,
            dropped_frames: 0,
        }
    }

    /// Appends whole frames. A trailing partial frame is ignored, so the
    /// channels can never get swapped or sample bytes misaligned.
    pub fn push(&mut self, audio: &[u8]) {
        let whole = audio.len() - audio.len() % FRAME_BYTES;
        self.data.extend(&audio[..whole]);
        let excess = self.data.len().saturating_sub(self.capacity);
        if excess > 0 {
            self.data.drain(..excess);
            self.dropped_frames += (excess / FRAME_BYTES) as u64;
        }
    }

    /// Changes how much may queue. Shrinking discards the oldest audio that no
    /// longer fits, without counting it as dropped: that was the user's choice,
    /// not the network falling behind.
    pub fn set_capacity(&mut self, capacity_frames: NonZeroUsize) {
        self.capacity = capacity_frames.get() * FRAME_BYTES;
        let excess = self.data.len().saturating_sub(self.capacity);
        self.data.drain(..excess);
    }

    /// Fills `out` with the oldest whole frames and returns the bytes written.
    pub fn pop(&mut self, out: &mut [u8]) -> usize {
        let n = out.len().min(self.data.len());
        let n = n - n % FRAME_BYTES;
        for (slot, byte) in out.iter_mut().zip(self.data.drain(..n)) {
            *slot = byte;
        }
        n
    }

    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub fn dropped_frames(&self) -> u64 {
        self.dropped_frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn buffer(frames: usize) -> LatencyBuffer {
        LatencyBuffer::new(NonZeroUsize::new(frames).unwrap())
    }

    fn frames(ids: &[u8]) -> Vec<u8> {
        ids.iter().flat_map(|&i| [i; FRAME_BYTES]).collect()
    }

    fn drain(b: &mut LatencyBuffer) -> Vec<u8> {
        let mut out = vec![0; b.len()];
        let n = b.pop(&mut out);
        out.truncate(n);
        out
    }

    #[test]
    fn returns_audio_in_order() {
        let mut b = buffer(4);
        b.push(&frames(&[1, 2]));
        b.push(&frames(&[3]));
        assert_eq!(drain(&mut b), frames(&[1, 2, 3]));
        assert!(b.is_empty());
    }

    #[test]
    fn overflow_drops_the_oldest_whole_frames() {
        let mut b = buffer(2);
        b.push(&frames(&[1, 2, 3, 4, 5]));
        assert_eq!(b.dropped_frames(), 3);
        assert_eq!(drain(&mut b), frames(&[4, 5]));
    }

    #[test]
    fn partial_frames_are_never_stored_or_returned() {
        let mut b = buffer(4);
        let mut input = frames(&[1]);
        input.extend([9, 9]);
        b.push(&input);
        assert_eq!(b.len(), FRAME_BYTES);
        let mut too_small = [0; FRAME_BYTES - 1];
        assert_eq!(b.pop(&mut too_small), 0);
        assert_eq!(b.len(), FRAME_BYTES);
    }

    #[test]
    fn resizing_keeps_the_newest_audio_and_is_not_a_drop() {
        let mut b = buffer(4);
        b.push(&frames(&[1, 2, 3, 4]));
        b.set_capacity(NonZeroUsize::new(2).unwrap());
        assert_eq!(b.dropped_frames(), 0);
        b.set_capacity(NonZeroUsize::new(3).unwrap());
        b.push(&frames(&[5, 6]));
        assert_eq!(drain(&mut b), frames(&[4, 5, 6]));
        assert_eq!(b.dropped_frames(), 1);
    }

    #[test]
    fn millisecond_sizes() {
        assert_eq!(bytes_for_ms(10), 1920);
    }
}
