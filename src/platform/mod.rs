//! What differs between the operating systems this computer can run.
//!
//! Everything that asks the operating system a question, or starts a program
//! to do something for it, goes through [`Host`], and [`Current`] is the
//! implementation for the system being built for. The other computer is not
//! covered by this: it is always reached as Linux through a shell, with the
//! code in [`crate::linux`].
//!
//! Supporting another system means implementing [`Host`] for it and selecting
//! it below. See `docs/decisions/0002-platform-seam.md` for what is not behind
//! this yet.

use std::path::PathBuf;
use std::process::Command;

use crate::remote::Script;
use crate::serial::SerialDevice;
use crate::video::devices::VideoDevices;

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

    /// The command that runs `script` here.
    fn script(script: &Script) -> Command;

    /// Where screenshots and recordings are saved, if the user has a place for
    /// them.
    fn captures_directory() -> Option<PathBuf>;
}
