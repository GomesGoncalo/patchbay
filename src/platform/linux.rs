//! This computer, when it runs Linux.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{AudioHost, ClipboardHost, LockHost, SerialHost, SystemHost, VideoHost};
use crate::devices::{AudioInput, AudioOutput, Virtual};
use crate::domain::{CapturePath, SessionId, SinkName, SourceName, VideoSource, VideoTarget};
use crate::linux::pactl::{self, AudioServer};
use crate::linux::serial;
use crate::linux::video::{self, Invocation};
use crate::linux::{clipboard, lock};
use crate::pulse::{PulsePlayer, PulseRecorder};
use crate::remote::Script;
use crate::serial::{Baud, SerialDevice};
use crate::video::backend;
use crate::video::devices::VideoDevices;
use crate::video::pipeline::Quality;

/// The command that runs `invocation` here.
fn run(invocation: Invocation) -> Command {
    match invocation {
        Invocation::Ffmpeg(args) => {
            let mut command = Command::new("ffmpeg");
            command.args(args);
            command
        }
        Invocation::Script(script) => Linux::script(&script),
    }
}

pub struct Linux;

impl AudioHost for Linux {
    type Recorder = PulseRecorder;
    type Player = PulsePlayer;
    type Virtual = pactl::OnServer;

    fn audio_inputs() -> Result<Vec<AudioInput>, String> {
        pactl::list_inputs(&AudioServer::Local).map_err(|e| e.to_string())
    }

    fn audio_outputs() -> Result<Vec<AudioOutput>, String> {
        pactl::list_outputs(&AudioServer::Local).map_err(|e| e.to_string())
    }

    fn record_audio(source: &SourceName) -> Result<PulseRecorder, String> {
        PulseRecorder::open(&AudioServer::Local, source)
    }

    fn play_audio(sink: &SinkName) -> Result<PulsePlayer, String> {
        PulsePlayer::open(&AudioServer::Local, sink)
    }

    fn create_virtual(which: Virtual) -> Result<pactl::OnServer, String> {
        pactl::create_local(which).map_err(|e| e.to_string())
    }
}

impl VideoHost for Linux {
    fn video_devices() -> VideoDevices {
        backend::list(Self::script(&video::list_script()))
    }

    fn video_encoder(
        source: &VideoSource,
        quality: Quality,
        session: SessionId,
    ) -> Result<Command, String> {
        let devices = Self::video_devices();
        video::encoder(&devices, source, quality, session).map(run)
    }

    fn video_decoder(target: VideoTarget, mirror: bool, session: SessionId) -> Command {
        run(video::decoder(target, mirror, session))
    }

    fn camera_preview(path: &CapturePath) -> Command {
        let mut command = Command::new("ffplay");
        command.args(video::preview_args(path));
        command
    }
}

impl SerialHost for Linux {
    fn serial_devices() -> Vec<SerialDevice> {
        crate::serial::list(Self::script(&serial::list_script()))
    }

    fn serial_device(port: &str, baud: Baud, session: SessionId) -> Command {
        serial::device_command(port, baud, session)
    }

    fn serial_virtual_port(name: &str, session: SessionId) -> Command {
        serial::virtual_port_command(name, session)
    }
}

impl ClipboardHost for Linux {
    fn clipboard(session: SessionId) -> Command {
        Self::script(&clipboard::script(session))
    }
}

impl LockHost for Linux {
    fn screen_lock(session: SessionId) -> Command {
        Self::script(&lock::script(session))
    }
}

impl SystemHost for Linux {
    fn script(script: &Script) -> Command {
        let mut bash = Command::new("bash");
        bash.args(["-c", &script.body, "patchbay"])
            .args(&script.args);
        bash
    }

    /// `~/Videos/patchbay`
    fn captures_directory() -> Option<PathBuf> {
        env::var_os("HOME").map(|home| Path::new(&home).join("Videos/patchbay"))
    }

    fn runtime_directory() -> PathBuf {
        env::var_os("XDG_RUNTIME_DIR").map_or_else(env::temp_dir, PathBuf::from)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_script_runs_in_bash_with_its_arguments() {
        let script = Script {
            body: "printf '%s,%s' \"$0\" \"$1\"".into(),
            args: vec!["one".into()],
        };
        let output = Linux::script(&script).output().unwrap();
        assert_eq!(output.stdout, b"patchbay,one");
    }

    #[test]
    fn captures_are_saved_under_videos() {
        let directory = Linux::captures_directory().unwrap();
        assert!(directory.ends_with("Videos/patchbay"));
    }
}
