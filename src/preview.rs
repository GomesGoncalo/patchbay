//! A look at one of this computer's devices before wiring it: a level meter for
//! an input, a window for a camera. Nothing is opened until asked for.

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU16, Ordering};

use crate::domain::{CapturePath, SourceName};
use crate::linux::pactl::AudioServer;
use crate::process::Process;
use crate::pulse::PulseRecorder;
use crate::relay::{Player, Relay, Status, Timing};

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

/// A "player" that only remembers how loud what it was given is.
struct Meter(Arc<AtomicU16>);

impl Player for Meter {
    fn write(&mut self, audio: &[u8]) -> Result<(), String> {
        // Keep the loudest until the meter is read.
        self.0.fetch_max(peak(audio), Ordering::Relaxed);
        Ok(())
    }
}

/// Listening to an input. Dropping it stops.
pub struct Listening {
    relay: Relay,
    loudest: Arc<AtomicU16>,
}

impl Listening {
    pub fn start(input: SourceName) -> Self {
        let loudest = Arc::new(AtomicU16::new(0));
        let meter = Meter(Arc::clone(&loudest));
        let relay = Relay::start(
            Timing::default(),
            move || PulseRecorder::open(&AudioServer::Local, &input),
            move || Ok(meter),
        );
        Self { relay, loudest }
    }

    /// The level since the last call, from 0 to 1, or why there is none.
    pub fn level(&self) -> Result<f64, String> {
        match self.relay.status() {
            Status::Failed(why) => Err(why),
            _ => Ok(meter_position(self.loudest.swap(0, Ordering::Relaxed))),
        }
    }
}

fn player_args(capture: &CapturePath) -> Vec<String> {
    let path = capture.to_string();
    let title = "patchbay preview";
    [
        "-hide_banner",
        "-loglevel",
        "error",
        "-window_title",
        title,
        "-fflags",
        "nobuffer",
        "-f",
        "v4l2",
        "-i",
        &path,
    ]
    .map(str::to_owned)
    .to_vec()
}

/// A window showing a camera. Dropping it closes the window.
pub struct Watching(Process);

impl Watching {
    pub fn start(capture: &CapturePath) -> Result<Self, String> {
        let mut command = Command::new("ffplay");
        command
            .args(player_args(capture))
            .stdin(Stdio::null())
            .stdout(Stdio::null());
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

    #[test]
    fn the_preview_window_reads_the_chosen_device() {
        let args = player_args(&"/dev/video2".parse().unwrap());
        assert_eq!(args.last().map(String::as_str), Some("/dev/video2"));
    }
}
