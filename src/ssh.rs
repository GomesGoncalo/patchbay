//! The SSH connection to the other computer.
//!
//! One authenticated master connection is shared by everything: the probe, the
//! forwarded audio socket, the cleanup watchdog and video streams. It uses the
//! system `ssh`, so the user's SSH configuration applies.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};
use std::{env, fs, io, thread};

use thiserror::Error;

use crate::domain::SessionId;
use crate::domain::SshHost;
use crate::linux::pactl::AudioServer;
use crate::process::output_within;
use crate::remote::{self, Capabilities, PROBE_SCRIPT, ProbeError};

/// Longest any single step of setting up may take.
const COMMAND_LIMIT: Duration = Duration::from_secs(20);
const HEARTBEAT: Duration = Duration::from_secs(2);
const SILENCE_LIMIT: Duration = Duration::from_secs(10);
/// Long enough to type a password.
const LOGIN_LIMIT: Duration = Duration::from_secs(120);
const CLEANUP_LIMIT: Duration = Duration::from_secs(5);

/// Set on the askpass program's environment so it knows its role.
pub const ASKPASS_MARKER: &str = "PATCHBAY_ASKPASS";

/// What to do if logging in needs something from the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Login {
    /// Run this program to ask for it.
    Ask(PathBuf),
    /// Leave it to `ssh`, which can use a terminal if there is one.
    Default,
    /// Fail rather than ask, for attempts the user did not start.
    Silent,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub host: SshHost,
    pub session: SessionId,
    pub login: Login,
    /// Alternative to `~/.ssh/config`.
    pub config_file: Option<PathBuf>,
}

#[derive(Debug, Error)]
pub enum ConnectError {
    #[error("cannot run ssh: {0}")]
    Io(#[from] io::Error),
    #[error("could not log in: {0}")]
    Login(String),
    #[error("timed out waiting to log in")]
    Timeout,
    #[error(transparent)]
    Probe(#[from] ProbeError),
    #[error("could not forward the audio socket: {0}")]
    Forward(String),
    #[error("the cleanup watchdog did not start")]
    Watchdog,
}

#[derive(Debug, Clone)]
struct Ssh {
    host: SshHost,
    control: PathBuf,
    config_file: Option<PathBuf>,
}

impl Ssh {
    /// `ssh <config> -S <control> <options> <host>`; a remote command may follow.
    fn command(&self, options: &[&str]) -> Command {
        let mut command = Command::new("ssh");
        if let Some(config) = &self.config_file {
            command.arg("-F").arg(config);
        }
        command.arg("-S").arg(&self.control).args(options);
        command.arg(self.host.as_str());
        command
    }
}

/// Runs commands over an existing connection.
#[derive(Debug, Clone)]
pub struct RemoteShell(Ssh);

impl RemoteShell {
    /// A command that runs `remote_command` on the other computer.
    pub fn command(&self, remote_command: &str) -> Command {
        let mut command = self.0.command(&["-o", "BatchMode=yes"]);
        command.arg(remote_command);
        command
    }
}

/// A live connection. Dropping it cleans up the other computer and logs out.
pub struct Session {
    ssh: Ssh,
    dir: PathBuf,
    socket: PathBuf,
    id: SessionId,
    capabilities: Capabilities,
    master: Child,
    watchdog: Option<Child>,
    /// Dropping this ends the heartbeat, which makes the watchdog clean up.
    heartbeat: Option<mpsc::Sender<()>>,
}

/// A private directory for the control and audio sockets.
fn socket_dir(session: SessionId) -> io::Result<PathBuf> {
    let base = env::var_os("XDG_RUNTIME_DIR").map_or_else(env::temp_dir, PathBuf::from);
    let dir = base.join(format!("patchbay-{:08x}", session.0));
    fs::DirBuilder::new().mode(0o700).create(&dir)?;
    Ok(dir)
}

impl Session {
    /// Blocks while the user authenticates.
    pub fn open(options: &Options) -> Result<Self, ConnectError> {
        let dir = socket_dir(options.session)?;
        let ssh = Ssh {
            host: options.host.clone(),
            control: dir.join("control"),
            config_file: options.config_file.clone(),
        };
        let master =
            start_master(&ssh, &options.login).inspect_err(|_| drop(fs::remove_dir_all(&dir)))?;
        // From here on, dropping `session` undoes whatever has been done.
        let mut session = Self {
            socket: dir.join("audio"),
            ssh,
            dir,
            id: options.session,
            capabilities: Capabilities {
                pulse_socket: PathBuf::new(),
                has_ffmpeg: false,
                has_python3: false,
            },
            master,
            watchdog: None,
            heartbeat: None,
        };
        session.wait_for_login()?;
        session.capabilities = session.probe()?;
        session.start_watchdog()?;
        session.forward_audio()?;
        Ok(session)
    }

    pub fn id(&self) -> SessionId {
        self.id
    }

    pub fn capabilities(&self) -> &Capabilities {
        &self.capabilities
    }

    /// The other computer's audio server, as seen from here.
    pub fn audio_server(&self) -> AudioServer {
        AudioServer::Socket(self.socket.clone())
    }

    pub fn shell(&self) -> RemoteShell {
        RemoteShell(self.ssh.clone())
    }

    /// Fails once the connection or the watchdog has gone away.
    pub fn check(&mut self) -> Result<(), String> {
        if !matches!(self.master.try_wait(), Ok(None)) {
            return Err("the SSH connection closed".into());
        }
        match self.watchdog.as_mut().map(Child::try_wait) {
            Some(Ok(None)) => Ok(()),
            _ => Err("the cleanup watchdog stopped".into()),
        }
    }

    fn wait_for_login(&mut self) -> Result<(), ConnectError> {
        let deadline = Instant::now() + LOGIN_LIMIT;
        loop {
            if self.master.try_wait()?.is_some() {
                let mut message = String::new();
                if let Some(mut stderr) = self.master.stderr.take() {
                    stderr.read_to_string(&mut message)?;
                }
                return Err(ConnectError::Login(message.trim().to_owned()));
            }
            let check = output_within(&mut self.ssh.command(&["-O", "check"]), COMMAND_LIMIT)?;
            if check.status.success() {
                return Ok(());
            }
            if Instant::now() > deadline {
                return Err(ConnectError::Timeout);
            }
            thread::sleep(Duration::from_millis(200));
        }
    }

    fn probe(&self) -> Result<Capabilities, ConnectError> {
        let mut probe = self
            .shell()
            .command(&remote::bash_command(PROBE_SCRIPT, &[]));
        let output = output_within(&mut probe, COMMAND_LIMIT)?;
        Ok(remote::parse_probe(&String::from_utf8_lossy(
            &output.stdout,
        ))?)
    }

    fn start_watchdog(&mut self) -> Result<(), ConnectError> {
        let mut child = self
            .shell()
            .command(&remote::watchdog_command(self.id, SILENCE_LIMIT))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        self.watchdog = Some(child);
        let (Some(mut stdin), Some(stdout)) = (stdin, stdout) else {
            return Err(ConnectError::Watchdog);
        };

        let (said, hear) = mpsc::channel();
        thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(stdout).read_line(&mut line);
            let _ = said.send(line);
        });
        let ready = hear.recv_timeout(COMMAND_LIMIT).unwrap_or_default();
        if ready.trim() != "ready" {
            return Err(ConnectError::Watchdog);
        }

        let (stop, stopped) = mpsc::channel::<()>();
        thread::spawn(move || {
            while stopped.recv_timeout(HEARTBEAT) == Err(RecvTimeoutError::Timeout) {
                if writeln!(stdin).is_err() {
                    break;
                }
            }
        });
        self.heartbeat = Some(stop);
        Ok(())
    }

    fn forward_audio(&self) -> Result<(), ConnectError> {
        let forward = format!(
            "{}:{}",
            self.socket.display(),
            self.capabilities.pulse_socket.display()
        );
        let mut command = self.ssh.command(&["-O", "forward", "-L", &forward]);
        let output = output_within(&mut command, COMMAND_LIMIT)?;
        if output.status.success() {
            Ok(())
        } else {
            let message = String::from_utf8_lossy(&output.stderr);
            Err(ConnectError::Forward(message.trim().to_owned()))
        }
    }
}

fn start_master(ssh: &Ssh, login: &Login) -> io::Result<Child> {
    let silent: &[&str] = if *login == Login::Silent {
        &["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"]
    } else {
        &[]
    };
    let mut options = vec![
        "-M",
        "-o",
        "ControlPersist=no",
        "-o",
        "ServerAliveInterval=5",
        "-o",
        "ServerAliveCountMax=3",
        "-o",
        "StreamLocalBindUnlink=yes",
    ];
    options.extend(silent);
    let mut command = ssh.command(&options);
    if let Login::Ask(program) = login {
        command
            .env("SSH_ASKPASS", program)
            .env("SSH_ASKPASS_REQUIRE", "force")
            .env(ASKPASS_MARKER, "1");
    }
    // The master runs `cat` on a pipe we hold and never write to. If we die,
    // even by SIGKILL, the pipe closes, `cat` ends and ssh exits with it.
    command
        .arg("exec cat >/dev/null")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
}

fn wait_with_limit(child: &mut Child, limit: Duration) {
    let deadline = Instant::now() + limit;
    while matches!(child.try_wait(), Ok(None)) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(50));
    }
}

impl Drop for Session {
    // Everything here is best effort: there is nobody left to report to, and
    // the watchdog's own timeout covers a connection that is already dead.
    fn drop(&mut self) {
        self.heartbeat = None;
        if let Some(mut watchdog) = self.watchdog.take() {
            wait_with_limit(&mut watchdog, CLEANUP_LIMIT);
            let _ = watchdog.kill();
            let _ = watchdog.wait();
        }
        let _ = output_within(&mut self.ssh.command(&["-O", "exit"]), CLEANUP_LIMIT);
        let _ = self.master.kill();
        let _ = self.master.wait();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_comes_after_every_option() {
        let ssh = Ssh {
            host: "work-laptop".parse().unwrap(),
            control: "/run/c".into(),
            config_file: Some("/cfg".into()),
        };
        let command = ssh.command(&["-O", "check"]);
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(
            args,
            ["-F", "/cfg", "-S", "/run/c", "-O", "check", "work-laptop"]
        );
    }
}
