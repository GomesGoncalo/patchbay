//! [`Recorder`] and [`Player`] backed by a PulseAudio server.

use libpulse_binding::def::BufferAttr;
use libpulse_binding::sample::{Format, Spec};
use libpulse_binding::stream::Direction;
use libpulse_simple_binding::Simple;

use crate::buffer::{CHANNELS, SAMPLE_RATE, bytes_for_ms};
use crate::domain::{SinkName, SourceName};
use crate::relay::{Player, Recorder};
use crate::server::AudioServer;

/// How much the server may hold for playback.
const PLAYBACK_MS: u32 = 40;
/// How often the server hands over recorded audio.
const FRAGMENT_MS: u32 = 10;

fn open(server: &AudioServer, device: &str, direction: Direction) -> Result<Simple, String> {
    let spec = Spec {
        format: Format::S16le,
        channels: CHANNELS,
        rate: SAMPLE_RATE,
    };
    // `u32::MAX` asks the server for its default.
    let attributes = BufferAttr {
        maxlength: u32::MAX,
        tlength: bytes_for_ms(PLAYBACK_MS) as u32,
        prebuf: u32::MAX,
        minreq: u32::MAX,
        fragsize: bytes_for_ms(FRAGMENT_MS) as u32,
    };
    Simple::new(
        server.address().as_deref(),
        "lanaudio",
        direction,
        Some(device),
        "lanaudio route",
        &spec,
        None,
        Some(&attributes),
    )
    .map_err(|e| format!("cannot open {device}: {e}"))
}

pub struct PulseRecorder(Simple);

impl PulseRecorder {
    pub fn open(server: &AudioServer, source: &SourceName) -> Result<Self, String> {
        open(server, source.as_str(), Direction::Record).map(Self)
    }
}

impl Recorder for PulseRecorder {
    fn read(&mut self, buf: &mut [u8]) -> Result<(), String> {
        self.0.read(buf).map_err(|e| format!("{e}"))
    }
}

pub struct PulsePlayer(Simple);

impl PulsePlayer {
    pub fn open(server: &AudioServer, sink: &SinkName) -> Result<Self, String> {
        open(server, sink.as_str(), Direction::Playback).map(Self)
    }
}

impl Player for PulsePlayer {
    fn write(&mut self, audio: &[u8]) -> Result<(), String> {
        self.0.write(audio).map_err(|e| format!("{e}"))
    }
}
