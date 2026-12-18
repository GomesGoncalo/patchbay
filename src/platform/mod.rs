//! What differs between the operating systems this computer can run.
//!
//! Everything that asks the operating system a question, or starts a program
//! to do something for it, goes through one of the traits here, and [`Current`]
//! implements all of them for the system being built for. The other computer is
//! not covered by this: it is always reached as Linux through a shell, with the
//! code in [`crate::linux`].
//!
//! Supporting another system means implementing each trait for it and
//! selecting it below. [`Host`] is what a system must be. See
//! `docs/decisions/0002-platform-seam.md` for what stays Linux-specific.

use std::path::PathBuf;
use std::process::Command;

use crate::devices::{AudioInput, AudioOutput, Virtual};
use crate::domain::{CapturePath, SessionId, SinkName, SourceName, VideoSource, VideoTarget};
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

/// Everything a system must provide. Code that needs only some of it names the
/// smaller trait.
pub trait Host: AudioHost + VideoHost + SerialHost + ClipboardHost + LockHost + SystemHost {}

impl<T: AudioHost + VideoHost + SerialHost + ClipboardHost + LockHost + SystemHost> Host for T {}

/// The sound devices here.
pub trait AudioHost {
    /// What records from an input.
    type Recorder: Recorder;
    /// What plays on an output.
    type Player: Player;
    /// A virtual device made here, removed when dropped.
    type Virtual: Send + 'static;

    /// The inputs, such as microphones.
    fn audio_inputs() -> Result<Vec<AudioInput>, String>;

    /// The outputs, such as speakers.
    fn audio_outputs() -> Result<Vec<AudioOutput>, String>;

    /// Starts recording from an input. It fails, rather than recording from
    /// something else, if the input goes away.
    fn record_audio(source: &SourceName) -> Result<Self::Recorder, String>;

    /// Starts playing on an output, with the same promise.
    fn play_audio(sink: &SinkName) -> Result<Self::Player, String>;

    /// Makes a virtual speaker or microphone, listed with the real ones under
    /// the names in [`Virtual`].
    fn create_virtual(which: Virtual) -> Result<Self::Virtual, String>;
}

/// The cameras and screens here.
pub trait VideoHost {
    /// The cameras and screens. A computer whose devices cannot be listed is
    /// shown as having none.
    fn video_devices() -> VideoDevices;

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
    fn camera_preview(path: &CapturePath) -> Command;
}

/// The serial ports here.
pub trait SerialHost {
    /// The ports, listed like video devices.
    fn serial_devices() -> Vec<SerialDevice>;

    /// The command that bridges the port `port` to standard input and output.
    fn serial_device(port: &str, baud: Baud, session: SessionId) -> Command;

    /// The command that makes a virtual port called `name` and bridges it to
    /// standard input and output.
    fn serial_virtual_port(name: &str, session: SessionId) -> Command;
}

/// The clipboard here.
pub trait ClipboardHost {
    /// The command that reports the clipboard's changes and sets it, as lines
    /// on standard output and input.
    fn clipboard(session: SessionId) -> Command;
}

/// The screen lock here.
pub trait LockHost {
    /// The command that reports the screen locking and unlocking, and locks
    /// and unlocks it, as lines on standard output and input.
    fn screen_lock(session: SessionId) -> Command;
}

/// Running programs and keeping files.
pub trait SystemHost {
    /// The command that runs `script` here.
    fn script(script: &Script) -> Command;

    /// Where screenshots and recordings are saved, if the user has a place for
    /// them.
    fn captures_directory() -> Option<PathBuf>;

    /// A directory for sockets that only this user's programs may reach.
    fn runtime_directory() -> PathBuf;
}
