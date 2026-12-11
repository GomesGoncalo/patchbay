//! Brings video wires to life.

use std::process::Command;
use std::time::Duration;

use super::devices::{self, VideoDevices};
use super::pipeline::{self, Quality, VideoPipe};
use crate::domain::SessionId;
use crate::domain::{VideoSource, VideoTarget};
use crate::linux::screen;
use crate::linux::video::{self, Invocation};
use crate::pipeline::{Route, Settings};
use crate::platform::{Current, VideoHost};
use crate::process::output_within;
use crate::remote::{Script, bash_command};
use crate::ssh::RemoteShell;

/// Longest a device listing may take before it is abandoned.
const LIST_LIMIT: Duration = Duration::from_secs(8);

#[derive(Clone)]
pub struct Video {
    pub shell: RemoteShell,
    pub session: SessionId,
    pub remote_has_ffmpeg: bool,
}

/// Cameras and screens, found by two scripts run as one.
pub(crate) fn list_script() -> Script {
    let screens = screen::list();
    Script {
        // A subshell keeps the two from sharing variables.
        body: format!("(\n{}\n)\n{}", devices::list_script(), screens.body),
        args: screens.args,
    }
}

/// A computer whose devices cannot be listed is shown as having none.
pub(crate) fn list(mut command: Command) -> VideoDevices {
    output_within(&mut command, LIST_LIMIT)
        .map(|output| devices::parse(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or_default()
}

fn local_ffmpeg(args: Vec<String>) -> Command {
    let mut command = Command::new("ffmpeg");
    command.args(args);
    command
}

/// Which computer something runs on.
#[derive(Clone, Copy)]
enum Place {
    Here,
    There,
}

impl Video {
    pub fn remote_devices(&self) -> VideoDevices {
        list(self.script_there(&list_script()))
    }

    /// The command that runs `script` on the other computer.
    pub fn script_there(&self, script: &Script) -> Command {
        let args: Vec<&str> = script.args.iter().map(String::as_str).collect();
        self.shell.command(&bash_command(&script.body, &args))
    }

    fn ffmpeg(&self, place: Place, args: Vec<String>) -> Command {
        match place {
            Place::Here => local_ffmpeg(args),
            Place::There => self.shell.command(&pipeline::remote_ffmpeg(&args)),
        }
    }

    /// The encoder command for `source`, on the computer `place`.
    fn encoder(
        &self,
        place: Place,
        source: &VideoSource,
        quality: Quality,
    ) -> Result<Command, String> {
        match place {
            Place::Here => Current::video_encoder(source, quality, self.session),
            Place::There => {
                let invocation =
                    video::encoder(&self.remote_devices(), source, quality, self.session)?;
                Ok(self.there(invocation))
            }
        }
    }

    fn decoder(&self, place: Place, target: VideoTarget, mirror: bool) -> Command {
        match place {
            Place::Here => Current::video_decoder(target, mirror, self.session),
            Place::There => self.there(video::decoder(target, mirror, self.session)),
        }
    }

    /// The command that runs `invocation` on the other computer.
    fn there(&self, invocation: Invocation) -> Command {
        match invocation {
            Invocation::Ffmpeg(args) => self.shell.command(&pipeline::remote_ffmpeg(&args)),
            Invocation::Script(script) => self.script_there(&script),
        }
    }

    /// Fails for audio routes, which this does not handle.
    pub fn start(&self, route: &Route, settings: Settings) -> Result<VideoPipe, String> {
        if !self.remote_has_ffmpeg {
            return Err("the other computer has no ffmpeg, which video needs".into());
        }
        let (from, source, to, target) = match route {
            Route::SendVideo { source, target } => (Place::Here, source, Place::There, *target),
            Route::ReceiveVideo { source, target } => (Place::There, source, Place::Here, *target),
            _ => return Err("not a video route".into()),
        };
        let encoder = if settings.muted {
            self.ffmpeg(from, pipeline::blank_args(settings.quality, self.session))
        } else {
            self.encoder(from, source, settings.quality)?
        };
        let decoder = self.decoder(to, target, settings.mirror);
        let pipe = VideoPipe::start(encoder, decoder)?;
        Ok(match target {
            VideoTarget::Window => pipe.into_window(),
            VideoTarget::Camera(_) => pipe,
        })
    }
}
