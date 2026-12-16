//! A look at a device before wiring it: a level meter and a spectrogram for
//! audio, a window for a camera. Nothing is opened until asked for.

use std::collections::VecDeque;
use std::process::Stdio;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::domain::{CapturePath, SourceName};
use crate::linux::pactl::AudioServer;
use crate::platform::{AudioHost, Current, VideoHost};
use crate::process::Process;
use crate::pulse::PulseRecorder;
use crate::relay::{Player, Relay, Status, Timing};
use crate::spectrogram::{Column, Spectrogram};

/// The loudest sample in a stretch of signed 16 bit audio.
fn peak(audio: &[u8]) -> u16 {
    audio
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&sample| i16::from_le_bytes(sample).unsigned_abs())
        .max()
        .unwrap_or(0)
}

/// Where a sample peak falls on a meter from 0 to 1. Loudness is logarithmic,
/// so the meter shows decibels, from -60 (silence) to 0 (full scale).
fn meter_position(peak: u16) -> f64 {
    const FLOOR_DB: f64 = -60.0;
    let decibels = 20.0 * (f64::from(peak) / f64::from(i16::MAX)).log10();
    ((decibels - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0)
}

/// Some audio that can be listened to, on either computer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    Here(SourceName),
    There(AudioServer, SourceName),
}

/// What has been made of the audio so far.
#[derive(Default)]
struct Heard {
    /// The loudest sample since the meter was last read.
    loudest: u16,
    spectrogram: Spectrogram,
}

fn lock(heard: &Mutex<Heard>) -> MutexGuard<'_, Heard> {
    // Both fields are usable whatever a panicking thread left in them.
    heard.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A "player" that only measures what it is given.
struct Analyser(Arc<Mutex<Heard>>);

impl Player for Analyser {
    fn write(&mut self, audio: &[u8]) -> Result<(), String> {
        let mut heard = lock(&self.0);
        heard.loudest = heard.loudest.max(peak(audio));
        heard.spectrogram.push(audio);
        Ok(())
    }
}

/// Listening to some audio. Dropping it stops.
pub struct Listening {
    relay: Relay,
    heard: Arc<Mutex<Heard>>,
}

impl Listening {
    pub fn start(source: Source) -> Self {
        let heard = Arc::new(Mutex::new(Heard::default()));
        let analyser = Analyser(Arc::clone(&heard));
        let player = move || Ok(analyser);
        let relay = match source {
            Source::Here(name) => Relay::start(
                Timing::default(),
                move || Current::record_audio(&name),
                player,
            ),
            Source::There(server, name) => Relay::start(
                Timing::default(),
                move || PulseRecorder::open(&server, &name),
                player,
            ),
        };
        Self { relay, heard }
    }

    /// Calls `look` with the spectrogram so far, oldest column first.
    pub fn spectrogram<T>(&self, look: impl FnOnce(&VecDeque<Column>) -> T) -> T {
        look(lock(&self.heard).spectrogram.columns())
    }

    /// The level since the last call, from 0 to 1, or why there is none.
    pub fn level(&self) -> Result<f64, String> {
        match self.relay.status() {
            Status::Failed(why) => Err(why),
            _ => Ok(meter_position(std::mem::take(
                &mut lock(&self.heard).loudest,
            ))),
        }
    }
}

/// A window showing a camera. Dropping it closes the window.
pub struct Watching(Process);

impl Watching {
    pub fn start(capture: &CapturePath) -> Result<Self, String> {
        let mut command = Current::camera_preview(capture);
        command.stdin(Stdio::null()).stdout(Stdio::null());
        Process::spawn(&mut command).map(Self)
    }

    /// Whether the window is gone: `Ok` if it was simply closed, otherwise
    /// what went wrong.
    pub fn ended(&self) -> Option<Result<(), String>> {
        let said = self.0.failure()?;
        Some(if self.0.succeeded() {
            Ok(())
        } else {
            Err(said)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peak_is_the_largest_magnitude() {
        let audio: Vec<u8> = [10i16, -3000, 200]
            .iter()
            .flat_map(|s| s.to_le_bytes())
            .collect();
        assert_eq!(peak(&audio), 3000);
        assert_eq!(peak(&[]), 0);
    }

    #[test]
    fn the_meter_is_logarithmic() {
        assert_eq!(meter_position(0), 0.0);
        assert_eq!(meter_position(i16::MAX as u16), 1.0);
        // A tenth of full scale is -20 dB, two thirds of the way up.
        let tenth = meter_position(i16::MAX as u16 / 10);
        assert!((tenth - 2.0 / 3.0).abs() < 0.01, "{tenth}");
    }
}
