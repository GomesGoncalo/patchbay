//! Brings video wires to life.

use std::process::Command;

use super::devices::{self, LIST_SCRIPT, VideoDevices};
use super::pipeline::{self, Quality, VideoPipe};
use crate::domain::VideoNode;
use crate::pipeline::Route;
use crate::remote::bash_command;
use crate::server::SessionId;
use crate::ssh::RemoteShell;

pub struct Video {
    pub shell: RemoteShell,
    pub session: SessionId,
    pub remote_has_ffmpeg: bool,
}

/// A computer whose devices cannot be listed is shown as having none.
fn list(mut command: Command) -> VideoDevices {
    command
        .output()
        .map(|output| devices::parse(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or_default()
}

pub fn local_devices() -> VideoDevices {
    let mut bash = Command::new("bash");
    bash.args(["-c", LIST_SCRIPT]);
    list(bash)
}

fn local_ffmpeg(args: Vec<String>) -> Command {
    let mut command = Command::new("ffmpeg");
    command.args(args);
    command
}

fn uses_mjpeg(devices: &VideoDevices, node: VideoNode) -> Result<bool, String> {
    devices
        .captures
        .iter()
        .find(|d| d.node == node)
        .map(|d| d.mjpeg)
        .ok_or_else(|| format!("{node} is not plugged in"))
}

impl Video {
    pub fn remote_devices(&self) -> VideoDevices {
        list(self.shell.command(&bash_command(LIST_SCRIPT, &[])))
    }

    fn remote_ffmpeg(&self, args: &[String]) -> Command {
        self.shell.command(&pipeline::remote_ffmpeg(args))
    }

    /// Fails for audio routes, which this does not handle.
    pub fn start(&self, route: &Route, quality: Quality) -> Result<VideoPipe, String> {
        if !self.remote_has_ffmpeg {
            return Err("the other computer has no ffmpeg, which video needs".into());
        }
        let (encoder, decoder) = match *route {
            Route::SendVideo { capture, loopback } => {
                let mjpeg = uses_mjpeg(&local_devices(), capture)?;
                (
                    local_ffmpeg(pipeline::encode_args(capture, mjpeg, quality, self.session)),
                    self.remote_ffmpeg(&pipeline::decode_args(loopback, self.session)),
                )
            }
            Route::ReceiveVideo { capture, loopback } => {
                let mjpeg = uses_mjpeg(&self.remote_devices(), capture)?;
                let encode = pipeline::encode_args(capture, mjpeg, quality, self.session);
                (
                    self.remote_ffmpeg(&encode),
                    local_ffmpeg(pipeline::decode_args(loopback, self.session)),
                )
            }
            _ => return Err("not a video route".into()),
        };
        VideoPipe::start(encoder, decoder)
    }
}
