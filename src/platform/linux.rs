//! This computer, when it runs Linux.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

use super::Host;
use crate::remote::Script;
use crate::serial::{self, SerialDevice};
use crate::video::backend;
use crate::video::devices::VideoDevices;

pub struct Linux;

impl Host for Linux {
    fn video_devices() -> VideoDevices {
        backend::list(Self::script(&backend::list_script()))
    }

    fn serial_devices() -> Vec<SerialDevice> {
        serial::list(Self::script(&serial::list_script()))
    }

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
