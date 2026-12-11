//! Moves audio from a recorder to a player until told to stop.
//!
//! Recording and playback run on separate threads so that a stalled player (a
//! network hiccup) makes old audio get dropped instead of queued.

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::adaptive::{self, Jitter};
use crate::buffer::{FRAME_BYTES, LatencyBuffer, SAMPLE_RATE, bytes_for_ms};
use crate::pipeline::{BufferMode, Buffering, Volume};
use crate::stats::Counters;

const CHUNK_MS: u32 = 10;

/// How late audio may be before the player is taken to have run dry. A little
/// more than a chunk, so scheduling noise is not mistaken for a glitch.
const LATE: Duration = Duration::from_millis(25);

pub trait Recorder {
    /// Blocks until `buf` is full.
    fn read(&mut self, buf: &mut [u8]) -> Result<(), String>;
}

pub trait Player {
    /// Blocks until all of `audio` has been accepted.
    fn write(&mut self, audio: &[u8]) -> Result<(), String>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Timing {
    /// Deliberate delay, used to line audio up with video.
    pub delay_ms: u32,
    /// How the wire rides out an uneven link.
    pub buffering: Buffering,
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
    delay_ms: u32,
    buffering: Buffering,
    jitter: Jitter,
    /// Times the player ran dry.
    underruns: u64,
}

impl State {
    fn finished(&self) -> bool {
        matches!(self.status, Status::Failed(_) | Status::Stopped)
    }

    /// Audio held back before playing starts or resumes.
    fn margin_ms(&self) -> u32 {
        match self.buffering.mode {
            BufferMode::Fixed => self.buffering.margin.ms(),
            BufferMode::Adaptive => self.jitter.margin_ms(),
        }
    }

    /// Audio that may queue behind the delay and margin.
    fn backlog_ms(&self) -> u32 {
        match self.buffering.mode {
            BufferMode::Fixed => self.buffering.backlog.ms(),
            BufferMode::Adaptive => adaptive::BACKLOG_MS,
        }
    }

    /// Makes the buffer as big as the delay, margin and backlog now call for.
    fn resize(&mut self) {
        let bytes = bytes_for_ms(self.delay_ms + self.margin_ms() + self.backlog_ms());
        let frames = NonZeroUsize::new(bytes / FRAME_BYTES).unwrap_or(NonZeroUsize::MIN);
        self.buffer.set_capacity(frames);
    }

    fn push(&mut self, audio: &[u8], now: Instant) {
        let dropped = self.buffer.dropped_frames();
        self.buffer.push(audio);
        if self.buffer.dropped_frames() > dropped {
            self.glitch(now);
        }
    }

    /// Audio was late or dropped.
    fn glitch(&mut self, now: Instant) {
        if self.buffering.mode == BufferMode::Adaptive {
            self.jitter.glitch(now);
            self.resize();
        }
    }

    /// The player ran dry: it was not given audio in time.
    fn underrun(&mut self, now: Instant) {
        self.underruns += 1;
        self.glitch(now);
    }

    /// Lets an adaptive wire give margin back while the link behaves.
    fn tick(&mut self, now: Instant) {
        if self.buffering.mode == BufferMode::Adaptive {
            self.jitter.calm(now);
            self.resize();
        }
    }

    fn set_buffering(&mut self, buffering: Buffering, now: Instant) {
        if buffering.mode == BufferMode::Adaptive && self.buffering.mode != BufferMode::Adaptive {
            self.jitter = Jitter::new(now);
        }
        self.buffering = buffering;
        self.resize();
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
        let mut state = State {
            buffer: LatencyBuffer::new(NonZeroUsize::MIN),
            status: Status::Starting,
            failed_stage: None,
            played_bytes: 0,
            delay_ms: timing.delay_ms,
            buffering: timing.buffering,
            jitter: Jitter::new(Instant::now()),
            underruns: 0,
        };
        state.resize();
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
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
            margin_ms: state.margin_ms(),
            backlog_ms: state.backlog_ms(),
            underruns: state.underruns,
            adaptive: state.buffering.mode == BufferMode::Adaptive,
        }
    }

    /// Takes effect at once, without interrupting the stream.
    pub fn set_buffering(&self, buffering: Buffering) {
        self.shared.lock().set_buffering(buffering, Instant::now());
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
        state.push(&chunk, Instant::now());
        shared.changed.notify_all();
    }
}

fn play(shared: &Shared, mut player: impl Player, delay: usize) -> Result<(), String> {
    let mut chunk = vec![0; bytes_for_ms(CHUNK_MS)];
    // When the player will have played everything it has been given.
    let mut runs_dry: Option<Instant> = None;
    // After running dry, wait for the margin to build up before resuming.
    let mut refilling = false;
    loop {
        let n = {
            let mut state = shared.lock();
            loop {
                let now = Instant::now();
                state.tick(now);
                if state.finished() {
                    return Ok(());
                }
                let margin = if refilling {
                    bytes_for_ms(state.margin_ms())
                } else {
                    0
                };
                if state.buffer.len() > delay + margin {
                    if !refilling && runs_dry.is_some_and(|then| now > then + LATE) {
                        state.underrun(now);
                        refilling = true;
                        runs_dry = None;
                        continue;
                    }
                    break;
                }
                state = shared
                    .changed
                    .wait_timeout(state, Duration::from_millis(100))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            refilling = false;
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
        let now = Instant::now();
        let played = Duration::from_micros(
            n as u64 / FRAME_BYTES as u64 * 1_000_000 / u64::from(SAMPLE_RATE),
        );
        runs_dry = Some(runs_dry.map_or(now, |then| then.max(now)) + played);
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
    use crate::pipeline::{Backlog, Margin};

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

    /// Delivers a few chunks, goes quiet for longer than they last, then
    /// carries on: a link that stalls.
    struct Stalls {
        sent: u32,
    }

    impl Recorder for Stalls {
        fn read(&mut self, buf: &mut [u8]) -> Result<(), String> {
            self.sent += 1;
            thread::sleep(Duration::from_millis(if self.sent == 6 { 400 } else { 10 }));
            buf.fill(1);
            Ok(())
        }
    }

    struct Sink;

    impl Player for Sink {
        fn write(&mut self, _: &[u8]) -> Result<(), String> {
            Ok(())
        }
    }

    fn after_a_stall(buffering: Buffering) -> Counters {
        let timing = Timing {
            buffering,
            ..Timing::default()
        };
        let relay = Relay::start(timing, || Ok(Stalls { sent: 0 }), || Ok(Sink));
        let deadline = Instant::now() + Duration::from_secs(5);
        while relay.counters().underruns == 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        relay.counters()
    }

    #[test]
    fn a_stalled_link_makes_an_adaptive_wire_grow_its_margin() {
        let adaptive = Buffering {
            mode: BufferMode::Adaptive,
            ..Buffering::default()
        };
        let counters = after_a_stall(adaptive);
        assert_eq!(counters.underruns, 1);
        assert!(counters.adaptive);
        assert!(counters.margin_ms > adaptive::START_MS, "{counters:?}");
        assert_eq!(counters.backlog_ms, adaptive::BACKLOG_MS);
    }

    #[test]
    fn a_fixed_wire_keeps_the_parameters_it_was_given() {
        let fixed = Buffering {
            mode: BufferMode::Fixed,
            margin: Margin::from_ms(30).unwrap(),
            backlog: Backlog::from_ms(120).unwrap(),
        };
        let counters = after_a_stall(fixed);
        assert_eq!(counters.underruns, 1, "still counted");
        assert!(!counters.adaptive);
        assert_eq!((counters.margin_ms, counters.backlog_ms), (30, 120));
    }

    #[test]
    fn buffering_can_change_while_running() {
        let relay = Relay::start(Timing::default(), endless, || Ok(Sink));
        assert_eq!(relay.counters().backlog_ms, 80);
        relay.set_buffering(Buffering {
            mode: BufferMode::Adaptive,
            ..Buffering::default()
        });
        let counters = relay.counters();
        assert!(counters.adaptive);
        assert_eq!(counters.margin_ms, adaptive::START_MS);
        relay.set_buffering(Buffering {
            backlog: Backlog::from_ms(200).unwrap(),
            ..Buffering::default()
        });
        let counters = relay.counters();
        assert_eq!((counters.margin_ms, counters.backlog_ms), (0, 200));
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
