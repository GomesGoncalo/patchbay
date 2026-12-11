//! What differs between the operating systems this computer can run.
//!
//! Everything that asks the operating system a question, or starts a program
//! to do something for it, goes through [`Host`], and [`Current`] is the
//! implementation for the system being built for. The other computer is not
//! covered by this: it is always reached as Linux through a shell, with the
//! code in [`crate::linux`].
//!
//! Supporting another system means implementing [`Host`] for it and selecting
//! it below. See `docs/decisions/0002-platform-seam.md` for what stays
//! Linux-specific.

use std::path::PathBuf;
use std::process::Command;

use crate::devices::{AudioInput, AudioOutput};
use crate::domain::{SessionId, SinkName, SourceName, VideoSource, VideoTarget};
use crate::relay::{Player, Recorder};
use crate::remote::Script;
use crate::serial::{Baud, SerialDevice};
use crate::video::devices::VideoDevices;
use crate::video::pipeline::Quality;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub use linux::Linux as Current;

#[cfg(not(target_os = "linux"))]
compile_error!("only Linux is supported so far; see docs/decisions/0002-platform-seam.md");

/// This computer's operating system.
pub trait Host {
    /// The cameras and screens here. A computer whose devices cannot be listed
    /// is shown as having none.
    fn video_devices() -> VideoDevices;

    /// The serial ports here, listed the same way.
    fn serial_devices() -> Vec<SerialDevice>;

    /// The audio inputs here, such as microphones.
    fn audio_inputs() -> Result<Vec<AudioInput>, String>;

    /// The audio outputs here, such as speakers.
    fn audio_outputs() -> Result<Vec<AudioOutput>, String>;

    /// Starts recording from an input here. It fails, rather than recording
    /// from something else, if the input goes away.
    fn record_audio(source: &SourceName) -> Result<Box<dyn Recorder>, String>;

    /// Starts playing on an output here, with the same promise.
    fn play_audio(sink: &SinkName) -> Result<Box<dyn Player>, String>;

    /// The command that encodes `source`, a camera or screen here, to MPEG-TS
    /// on standard output.
    fn video_encoder(
        source: &VideoSource,
        quality: Quality,
        session: SessionId,
    ) -> Result<Command, String>;

    /// The command that decodes MPEG-TS from standard input into `target`.
    fn video_decoder(target: VideoTarget, mirror: bool, session: SessionId) -> Command;

    /// A window showing the camera at `path`, for checking it before use.
    fn camera_preview(path: &crate::domain::CapturePath) -> Command;

    /// The command that bridges the serial port `port` to standard input and
    /// output.
    fn serial_device(port: &str, baud: Baud, session: SessionId) -> Command;

    /// The command that makes a virtual serial port called `name` and bridges
    /// it to standard input and output.
    fn serial_virtual_port(name: &str, session: SessionId) -> Command;

    /// The command that reports this clipboard's changes and sets it, as
    /// lines on standard output and input.
    fn clipboard(session: SessionId) -> Command;

    /// A directory for sockets that only this user's programs may reach.
    fn runtime_directory() -> PathBuf;

    /// The command that runs `script` here.
    fn script(script: &Script) -> Command;

    /// Where screenshots and recordings are saved, if the user has a place for
    /// them.
    fn captures_directory() -> Option<PathBuf>;
}
