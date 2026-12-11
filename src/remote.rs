//! The shell snippets run on the other computer. Nothing is written to its disk.

use std::path::PathBuf;
use std::time::Duration;

use thiserror::Error;

use crate::domain::SessionId;

/// A shell script with the arguments to run it with, on this computer or the
/// other.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub body: String,
    pub args: Vec<String>,
}

/// Reports what the other computer has, one `key=value` per line.
pub const PROBE_SCRIPT: &str = r#"
runtime="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
echo "runtime=$runtime"
command -v pactl >/dev/null && echo pactl=yes
command -v ffmpeg >/dev/null && echo ffmpeg=yes
command -v python3 >/dev/null && echo python3=yes
test -S "$runtime/pulse/native" && echo pulse=yes
true
"#;

/// Waits for heartbeats on stdin. When they stop, or the connection closes,
/// removes every audio module and kills every ffmpeg belonging to the session.
///
/// `$1` is the session tag and `$2` the seconds of silence tolerated.
pub const WATCHDOG_SCRIPT: &str = r#"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
tag=$1
cleanup() {
  pactl list short modules | grep -F -- "$tag" | cut -f1 | sort -rn |
    while read -r id; do pactl unload-module "$id"; done
  pkill -f -- "comment=$tag" || true
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
trap '' PIPE
echo ready
while read -r -t "$2" _; do :; done
"#;

/// Quotes a word for a POSIX shell.
pub fn quote(word: &str) -> String {
    format!("'{}'", word.replace('\'', r"'\''"))
}

/// The remote command line that runs `script` in bash with `args`.
pub fn bash_command(script: &str, args: &[&str]) -> String {
    let mut command = format!("exec bash -c {} patchbay", quote(script));
    for arg in args {
        command.push(' ');
        command.push_str(&quote(arg));
    }
    command
}

pub fn watchdog_command(session: SessionId, timeout: Duration) -> String {
    bash_command(
        WATCHDOG_SCRIPT,
        &[&session.tag(), &timeout.as_secs().max(1).to_string()],
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capabilities {
    /// The other computer's PulseAudio socket.
    pub pulse_socket: PathBuf,
    /// Needed only for video.
    pub has_ffmpeg: bool,
    /// Needed only to create a virtual serial port there.
    pub has_python3: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ProbeError {
    #[error("the other computer has no `pactl` command")]
    NoPactl,
    #[error("no PulseAudio socket there; is pipewire-pulse running and are you logged in?")]
    NoPulseSocket,
    #[error("unexpected answer from the other computer")]
    Garbled,
}

pub fn parse_probe(output: &str) -> Result<Capabilities, ProbeError> {
    let has = |wanted: &str| output.lines().any(|line| line.trim() == wanted);
    let runtime = output
        .lines()
        .find_map(|line| line.strip_prefix("runtime="))
        .map(str::trim)
        // A colon would confuse the forwarding syntax of ssh.
        .filter(|dir| dir.starts_with('/') && !dir.contains(':'))
        .ok_or(ProbeError::Garbled)?;
    if !has("pactl=yes") {
        return Err(ProbeError::NoPactl);
    }
    if !has("pulse=yes") {
        return Err(ProbeError::NoPulseSocket);
    }
    Ok(Capabilities {
        pulse_socket: PathBuf::from(runtime).join("pulse/native"),
        has_ffmpeg: has("ffmpeg=yes"),
        has_python3: has("python3=yes"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_capable_machine() {
        let output = "runtime=/run/user/1000\npactl=yes\nffmpeg=yes\npython3=yes\npulse=yes\n";
        assert_eq!(
            parse_probe(output),
            Ok(Capabilities {
                pulse_socket: "/run/user/1000/pulse/native".into(),
                has_ffmpeg: true,
                has_python3: true,
            })
        );
    }

    #[test]
    fn ffmpeg_is_optional() {
        let output = "runtime=/run/user/1000\npactl=yes\npulse=yes\n";
        assert!(!parse_probe(output).unwrap().has_ffmpeg);
    }

    #[test]
    fn says_what_is_missing() {
        assert_eq!(
            parse_probe("runtime=/r\npulse=yes"),
            Err(ProbeError::NoPactl)
        );
        assert_eq!(
            parse_probe("runtime=/r\npactl=yes"),
            Err(ProbeError::NoPulseSocket)
        );
        assert_eq!(parse_probe("Welcome!"), Err(ProbeError::Garbled));
        assert_eq!(parse_probe("runtime=a:b"), Err(ProbeError::Garbled));
    }

    #[test]
    fn quoting_survives_a_shell() {
        let nasty = "it's $HOME; `id` \"x\"\n*";
        let output = std::process::Command::new("sh")
            .arg("-c")
            .arg(bash_command(r#"printf %s "$1""#, &[nasty]))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout), nasty);
    }
}
