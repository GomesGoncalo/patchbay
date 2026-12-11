//! Moves audio from a recorder to a player until told to stop.
//!
//! Recording and playback run on separate threads so that a stalled player (a
//! network hiccup) makes old audio get dropped instead of queued.

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::Duration;

use crate::buffer::{FRAME_BYTES, LatencyBuffer, SAMPLE_RATE, bytes_for_ms};
use crate::pipeline::Volume;
use crate::stats::Counters;

const CHUNK_MS: u32 = 10;

pub trait Recorder {
    /// Blocks until `buf` is full.
    fn read(&mut self, buf: &mut [u8]) -> Result<(), String>;
}

pub trait Player {
    /// Blocks until all of `audio` has been accepted.
    fn write(&mut self, audio: &[u8]) -> Result<(), String>;
}

impl Recorder for Box<dyn Recorder> {
    fn read(&mut self, buf: &mut [u8]) -> Result<(), String> {
        (**self).read(buf)
    }
}

impl Player for Box<dyn Player> {
    fn write(&mut self, audio: &[u8]) -> Result<(), String> {
        (**self).write(audio)
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Most audio allowed to queue beyond the delay before it is dropped.
    pub max_backlog_ms: u32,
    /// Deliberate delay, used to line audio up with video.
    pub delay_ms: u32,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            max_backlog_ms: 80,
            delay_ms: 0,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Starting,
    Running,
    Failed(String),
    Stopped,
}

/// One of the two streams a relay joins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Recording,
    Playback,
}

struct State {
    buffer: LatencyBuffer,
    status: Status,
    /// Which stream made it fail.
    failed_stage: Option<Stage>,
    played_bytes: u64,
}

impl State {
    fn finished(&self) -> bool {
        matches!(self.status, Status::Failed(_) | Status::Stopped)
    }
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    /// Play silence instead of what was recorded.
    muted: AtomicBool,
    volume_percent: AtomicU8,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // A panic elsewhere cannot leave the state half updated: every update is
        // a single assignment or buffer call.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The first outcome wins, so stopping does not hide an earlier failure.
    fn finish(&self, outcome: Status, failed_stage: Option<Stage>) {
        let mut state = self.lock();
        if !state.finished() {
            state.status = outcome;
            state.failed_stage = failed_stage;
        }
        self.changed.notify_all();
    }

    fn fail(&self, stage: Stage, why: String) {
        self.finish(Status::Failed(why), Some(stage));
    }
}

/// A running relay. Dropping it stops it.
pub struct Relay {
    shared: Arc<Shared>,
}

impl Relay {
    /// Streams are opened on their own threads, so neither needs to be `Send`
    /// and a slow server does not block the caller.
    pub fn start<R, P>(
        timing: Timing,
        open_recorder: impl FnOnce() -> Result<R, String> + Send + 'static,
        open_player: impl FnOnce() -> Result<P, String> + Send + 'static,
    ) -> Self
    where
        R: Recorder,
        P: Player,
    {
        let delay = bytes_for_ms(timing.delay_ms);
        let capacity = (delay + bytes_for_ms(timing.max_backlog_ms)) / FRAME_BYTES;
        let capacity = NonZeroUsize::new(capacity).unwrap_or(NonZeroUsize::MIN);
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                buffer: LatencyBuffer::new(capacity),
                status: Status::Starting,
                failed_stage: None,
                played_bytes: 0,
            }),
            changed: Condvar::new(),
            muted: AtomicBool::new(false),
            volume_percent: AtomicU8::new(Volume::default().percent()),
        });

        let recording = Arc::clone(&shared);
        thread::spawn(move || {
            if let Err(e) = open_recorder().and_then(|r| record(&recording, r)) {
                recording.fail(Stage::Recording, format!("recording: {e}"));
            }
        });
        let playing = Arc::clone(&shared);
        thread::spawn(move || {
            if let Err(e) = open_player().and_then(|p| play(&playing, p, delay)) {
                playing.fail(Stage::Playback, format!("playback: {e}"));
            }
        });

        Self { shared }
    }

    pub fn status(&self) -> Status {
        self.shared.lock().status.clone()
    }

    /// Which stream made it fail, if it has.
    pub fn failed_stage(&self) -> Option<Stage> {
        self.shared.lock().failed_stage
    }

    pub fn counters(&self) -> Counters {
        let state = self.shared.lock();
        let frames_ms = |frames: u64| frames * 1000 / u64::from(SAMPLE_RATE);
        Counters {
            bytes: state.played_bytes,
            frames: 0,
            queued_ms: frames_ms((state.buffer.len() / FRAME_BYTES) as u64),
            dropped_ms: frames_ms(state.buffer.dropped_frames()),
        }
    }

    /// Takes effect at once, without interrupting the stream.
    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Relaxed);
    }

    /// Takes effect at once, without interrupting the stream.
    pub fn set_volume(&self, volume: Volume) {
        self.shared
            .volume_percent
            .store(volume.percent(), Ordering::Relaxed);
    }

    /// Does not wait for the threads: one may be blocked on a dead connection.
    pub fn stop(&self) {
        self.shared.finish(Status::Stopped, None);
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stop();
    }
}

fn record(shared: &Shared, mut recorder: impl Recorder) -> Result<(), String> {
    let mut chunk = vec![0; bytes_for_ms(CHUNK_MS)];
    loop {
        recorder.read(&mut chunk)?;
        let mut state = shared.lock();
        if state.finished() {
            return Ok(());
        }
        state.buffer.push(&chunk);
        shared.changed.notify_all();
    }
}

fn play(shared: &Shared, mut player: impl Player, delay: usize) -> Result<(), String> {
    let mut chunk = vec![0; bytes_for_ms(CHUNK_MS)];
    loop {
        let n = {
            let mut state = shared.lock();
            while !state.finished() && state.buffer.len() <= delay {
                state = shared
                    .changed
                    .wait_timeout(state, Duration::from_millis(100))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            if state.finished() {
                return Ok(());
            }
            let ready = (state.buffer.len() - delay).min(chunk.len());
            state.buffer.pop(&mut chunk[..ready])
        };
        if shared.muted.load(Ordering::Relaxed) {
            chunk[..n].fill(0);
        } else if let Ok(volume) =
            Volume::from_percent(shared.volume_percent.load(Ordering::Relaxed))
        {
            apply_volume(&mut chunk[..n], volume);
        }
        player.write(&chunk[..n])?;
        let mut state = shared.lock();
        state.played_bytes += n as u64;
        if state.status == Status::Starting {
            state.status = Status::Running;
        }
    }
}

/// Scales signed 16 bit samples, clipping any that would not fit.
fn apply_volume(audio: &mut [u8], volume: Volume) {
    if volume == Volume::default() {
        return;
    }
    let percent = i32::from(volume.percent());
    for sample in audio.as_chunks_mut::<2>().0 {
        let scaled = i32::from(i16::from_le_bytes(*sample)) * percent / 100;
        let clipped = scaled.clamp(i16::MIN.into(), i16::MAX.into());
        *sample = (clipped as i16).to_le_bytes();
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Instant;

    use super::*;

    /// Produces chunks filled with 1, 2, 3, … then fails if `limit` is reached.
    struct Counter {
        next: u8,
        limit: u8,
    }

    impl Recorder for Counter {
        fn read(&mut self, buf: &mut [u8]) -> Result<(), String> {
            thread::sleep(Duration::from_millis(1));
            if self.next == self.limit {
                return Err("unplugged".into());
            }
            self.next = self.next.wrapping_add(1);
            buf.fill(self.next);
            Ok(())
        }
    }

    struct Sender(mpsc::Sender<u8>);

    impl Player for Sender {
        fn write(&mut self, audio: &[u8]) -> Result<(), String> {
            self.0.send(audio[0]).map_err(|e| e.to_string())
        }
    }

    fn endless() -> Result<Counter, String> {
        Ok(Counter { next: 1, limit: 0 })
    }

    fn wait_for(relay: &Relay, wanted: impl Fn(&Status) -> bool) -> Status {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let status = relay.status();
            if wanted(&status) || Instant::now() > deadline {
                return status;
            }
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn audio_reaches_the_player() {
        let (tx, rx) = mpsc::channel();
        let relay = Relay::start(Timing::default(), endless, move || Ok(Sender(tx)));
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_ok());
        assert_eq!(wait_for(&relay, |s| *s == Status::Running), Status::Running);
    }

    #[test]
    fn a_muted_relay_plays_silence_until_unmuted() {
        let (tx, rx) = mpsc::channel();
        let relay = Relay::start(Timing::default(), endless, move || Ok(Sender(tx)));
        relay.set_muted(true);
        let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while next() != 0 {
            assert!(Instant::now() < deadline, "never went silent");
        }
        relay.set_muted(false);
        while next() == 0 {
            assert!(Instant::now() < deadline, "never came back");
        }
    }

    #[test]
    fn volume_scales_samples_and_clips_instead_of_wrapping() {
        let scaled = |sample: i16, percent| {
            let mut audio = sample.to_le_bytes();
            apply_volume(&mut audio, Volume::from_percent(percent).unwrap());
            i16::from_le_bytes(audio)
        };
        assert_eq!(scaled(1000, 100), 1000);
        assert_eq!(scaled(1000, 50), 500);
        assert_eq!(scaled(-1000, 150), -1500);
        assert_eq!(scaled(1000, 0), 0);
        assert_eq!(scaled(30_000, 150), i16::MAX);
        assert_eq!(scaled(-30_000, 150), i16::MIN);
    }

    #[test]
    fn the_volume_can_be_changed_while_running() {
        let (tx, rx) = mpsc::channel();
        let relay = Relay::start(Timing::default(), endless, move || Ok(Sender(tx)));
        relay.set_volume(Volume::from_percent(0).unwrap());
        let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while next() != 0 {
            assert!(Instant::now() < deadline, "never went quiet");
        }
    }

    #[test]
    fn recorder_failure_is_reported() {
        let (tx, _rx) = mpsc::channel();
        let relay = Relay::start(
            Timing::default(),
            || Ok(Counter { next: 0, limit: 3 }),
            move || Ok(Sender(tx)),
        );
        let status = wait_for(&relay, |s| matches!(s, Status::Failed(_)));
        assert_eq!(status, Status::Failed("recording: unplugged".into()));
        assert_eq!(relay.failed_stage(), Some(Stage::Recording));
    }

    #[test]
    fn failure_to_open_the_player_is_reported() {
        let relay = Relay::start(Timing::default(), endless, || {
            Err::<Sender, _>("no such device".into())
        });
        let status = wait_for(&relay, |s| matches!(s, Status::Failed(_)));
        assert_eq!(status, Status::Failed("playback: no such device".into()));
        assert_eq!(relay.failed_stage(), Some(Stage::Playback));
    }

    #[test]
    fn stopping_ends_playback() {
        let (tx, rx) = mpsc::channel();
        let relay = Relay::start(Timing::default(), endless, move || Ok(Sender(tx)));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        relay.stop();
        assert_eq!(relay.status(), Status::Stopped);
        // The sender is dropped when the playback thread exits.
        while rx.recv_timeout(Duration::from_secs(5)).is_ok() {}
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(5)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        );
    }

    #[test]
    fn delay_holds_audio_back() {
        let (tx, rx) = mpsc::channel();
        let timing = Timing {
            delay_ms: 50,
            ..Timing::default()
        };
        // Only 30 ms is ever recorded, less than the delay.
        let _relay = Relay::start(
            timing,
            || Ok(Counter { next: 0, limit: 3 }),
            move || Ok(Sender(tx)),
        );
        assert!(rx.recv_timeout(Duration::from_millis(200)).is_err());
    }
}
