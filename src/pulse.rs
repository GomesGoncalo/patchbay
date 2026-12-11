//! [`Recorder`] and [`Player`] backed by a PulseAudio server.
//!
//! Each stream is pinned to its device. Left alone, the server moves a stream
//! whose device disappears to another one, so a wire from an unplugged capture
//! card would quietly carry the microphone instead. A pinned stream fails, and
//! the wire is retried until the device is back. Opening checks that the server
//! used the device asked for, for the same reason.

use libpulse_binding::context::{self, Context};
use libpulse_binding::def::BufferAttr;
use libpulse_binding::mainloop::standard::{IterateResult, Mainloop};
use libpulse_binding::sample::{Format, Spec};
use libpulse_binding::stream::{self, FlagSet, PeekResult, SeekMode, Stream};

use crate::buffer::{CHANNELS, SAMPLE_RATE, bytes_for_ms};
use crate::domain::{SinkName, SourceName};
use crate::linux::pactl::AudioServer;
use crate::relay::{Player, Recorder};

/// How much the server may hold for playback.
const PLAYBACK_MS: u32 = 40;
/// How often the server hands over recorded audio.
const FRAGMENT_MS: u32 = 10;

#[derive(Clone, Copy)]
enum Direction<'a> {
    Record(&'a SourceName),
    Playback(&'a SinkName),
}

/// A stream with its own connection, driven by whichever thread is using it.
struct Connection {
    // Dropped in this order: the stream before its context, and that before
    // the loop they run on.
    stream: Stream,
    context: Context,
    mainloop: Mainloop,
}

impl Connection {
    fn open(server: &AudioServer, direction: Direction) -> Result<Self, String> {
        let mut mainloop = Mainloop::new().ok_or("cannot create an audio loop")?;
        let mut context =
            Context::new(&mainloop, "patchbay").ok_or("cannot create an audio client")?;
        context
            .connect(server.address().as_deref(), context::FlagSet::NOFLAGS, None)
            .map_err(|e| format!("cannot reach the audio server: {e}"))?;
        loop {
            match context.get_state() {
                context::State::Ready => break,
                context::State::Failed | context::State::Terminated => {
                    return Err(format!(
                        "cannot reach the audio server: {}",
                        context.errno()
                    ));
                }
                _ => iterate(&mut mainloop)?,
            }
        }

        let spec = Spec {
            format: Format::S16le,
            channels: CHANNELS,
            rate: SAMPLE_RATE,
        };
        let stream = Stream::new(&mut context, "patchbay route", &spec, None)
            .ok_or("cannot create an audio stream")?;
        let mut connection = Self {
            stream,
            context,
            mainloop,
        };
        connection.attach(direction)?;
        Ok(connection)
    }

    fn attach(&mut self, direction: Direction) -> Result<(), String> {
        // `u32::MAX` asks the server for its default.
        let attributes = BufferAttr {
            maxlength: u32::MAX,
            tlength: bytes_for_ms(PLAYBACK_MS) as u32,
            prebuf: u32::MAX,
            minreq: u32::MAX,
            fragsize: bytes_for_ms(FRAGMENT_MS) as u32,
        };
        let flags = FlagSet::DONT_MOVE | FlagSet::ADJUST_LATENCY;
        let (device, requested) = match direction {
            Direction::Record(source) => (
                source.as_str(),
                self.stream
                    .connect_record(Some(source.as_str()), Some(&attributes), flags),
            ),
            Direction::Playback(sink) => (
                sink.as_str(),
                self.stream.connect_playback(
                    Some(sink.as_str()),
                    Some(&attributes),
                    flags,
                    None,
                    None,
                ),
            ),
        };
        requested.map_err(|e| format!("cannot open {device}: {e}"))?;
        while self.stream.get_state() != stream::State::Ready {
            self.wait()
                .map_err(|e| format!("cannot open {device}: {e}"))?;
        }
        // PipeWire hands out the default device when the one asked for is
        // missing, instead of refusing.
        match self.stream.get_device_name() {
            Some(actual) if actual == device => Ok(()),
            _ => Err(format!("{device} is not plugged in")),
        }
    }

    /// Fails once the stream or its connection is gone.
    fn check(&self) -> Result<(), String> {
        let stream_gone = matches!(
            self.stream.get_state(),
            stream::State::Failed | stream::State::Terminated
        );
        let context_gone = matches!(
            self.context.get_state(),
            context::State::Failed | context::State::Terminated
        );
        if stream_gone || context_gone {
            Err(self
                .context
                .errno()
                .to_string()
                .unwrap_or_else(|| "stream ended".into()))
        } else {
            Ok(())
        }
    }

    /// Blocks until the server has something to say.
    fn wait(&mut self) -> Result<(), String> {
        self.check()?;
        iterate(&mut self.mainloop)?;
        self.check()
    }
}

fn iterate(mainloop: &mut Mainloop) -> Result<(), String> {
    match mainloop.iterate(true) {
        IterateResult::Success(_) => Ok(()),
        IterateResult::Quit(_) => Err("the audio loop stopped".into()),
        IterateResult::Err(e) => Err(format!("the audio loop failed: {e}")),
    }
}

pub struct PulseRecorder {
    connection: Connection,
    /// Received from the server but not yet asked for.
    pending: Vec<u8>,
}

impl PulseRecorder {
    pub fn open(server: &AudioServer, source: &SourceName) -> Result<Self, String> {
        Ok(Self {
            connection: Connection::open(server, Direction::Record(source))?,
            pending: Vec::new(),
        })
    }
}

impl Recorder for PulseRecorder {
    fn read(&mut self, buf: &mut [u8]) -> Result<(), String> {
        while self.pending.len() < buf.len() {
            self.connection.check()?;
            let stream = &mut self.connection.stream;
            match stream.peek().map_err(|e| format!("{e}"))? {
                PeekResult::Empty => {
                    self.connection.wait()?;
                    continue;
                }
                // Audio the server lost. Silence keeps the timing right.
                PeekResult::Hole(length) => {
                    self.pending.resize(self.pending.len() + length, 0);
                }
                PeekResult::Data(audio) => self.pending.extend_from_slice(audio),
            }
            stream.discard().map_err(|e| format!("{e}"))?;
        }
        let wanted = buf.len();
        for (slot, byte) in buf.iter_mut().zip(self.pending.drain(..wanted)) {
            *slot = byte;
        }
        Ok(())
    }
}

pub struct PulsePlayer(Connection);

impl PulsePlayer {
    pub fn open(server: &AudioServer, sink: &SinkName) -> Result<Self, String> {
        Connection::open(server, Direction::Playback(sink)).map(Self)
    }
}

impl Player for PulsePlayer {
    fn write(&mut self, mut audio: &[u8]) -> Result<(), String> {
        while !audio.is_empty() {
            self.0.check()?;
            let room = self.0.stream.writable_size().ok_or("stream ended")?;
            let length = room.min(audio.len());
            if length == 0 {
                self.0.wait()?;
                continue;
            }
            let (now, later) = audio.split_at(length);
            self.0
                .stream
                .write(now, None, 0, SeekMode::Relative)
                .map_err(|e| format!("{e}"))?;
            audio = later;
        }
        // Send it now rather than when the loop next runs.
        match self.0.mainloop.iterate(false) {
            IterateResult::Success(_) => Ok(()),
            _ => Err("the audio loop stopped".into()),
        }
    }
}
