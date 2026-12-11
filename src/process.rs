//! Supervising the external programs that carry video and serial data.

use std::cell::RefCell;
use std::io::{self, BufRead, BufReader, Read};
use std::process::{Child, ChildStdout, Command, Output, Stdio};
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use crate::log;

/// The last thing a process said on standard error.
type LastLine = Arc<Mutex<String>>;

/// Remembers the last line that `consume` does not claim for itself, and logs
/// each of them under `name`.
fn follow(
    name: String,
    stderr: Option<impl Read + Send + 'static>,
    mut consume: impl FnMut(&str) -> bool + Send + 'static,
) -> LastLine {
    let last = LastLine::default();
    if let Some(stderr) = stderr {
        let last = Arc::clone(&last);
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                if !consume(&line) {
                    log::line(&format!("{name}: {line}"));
                    *last.lock().unwrap_or_else(PoisonError::into_inner) = line;
                }
            }
        });
    }
    last
}

/// Like [`Command::output`], but gives up and kills the command after `limit`,
/// so that a stalled network cannot hang the caller.
pub fn output_within(command: &mut Command, limit: Duration) -> io::Result<Output> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    // Read while waiting, or a command with much to say would never finish.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        let (send, receive) = mpsc::channel();
        thread::spawn(move || {
            let mut all = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut all);
            }
            let _ = send.send(all);
        });
        receive
    };
    let stdout = drain(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = drain(child.stderr.take().map(|p| Box::new(p) as _));

    let deadline = Instant::now() + limit;
    let timed_out = || io::Error::new(io::ErrorKind::TimedOut, "timed out");
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(timed_out());
        }
        thread::sleep(Duration::from_millis(5));
    };
    // Something the command started may still hold the pipes open.
    let collect = |from: mpsc::Receiver<Vec<u8>>| {
        let left = deadline.saturating_duration_since(Instant::now());
        from.recv_timeout(left.max(Duration::from_millis(100)))
            .map_err(|_| timed_out())
    };
    Ok(Output {
        status,
        stdout: collect(stdout)?,
        stderr: collect(stderr)?,
    })
}

/// A running child process. Dropping it kills it.
pub struct Process {
    child: RefCell<Child>,
    said: LastLine,
}

impl Process {
    pub fn spawn(command: &mut Command) -> Result<Self, String> {
        Self::spawn_watching(command, |_| false)
    }

    /// Like [`Process::spawn`], showing each line of standard error to
    /// `consume`. Lines it returns true for are not treated as error messages.
    pub fn spawn_watching(
        command: &mut Command,
        consume: impl FnMut(&str) -> bool + Send + 'static,
    ) -> Result<Self, String> {
        let program = command.get_program().to_string_lossy().into_owned();
        let mut child = command
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start {program}: {e}"))?;
        let name = format!("{program}[{}]", child.id());
        Ok(Self {
            said: follow(name, child.stderr.take(), consume),
            child: RefCell::new(child),
        })
    }

    pub fn take_stdout(&self) -> Option<ChildStdout> {
        self.child.borrow_mut().stdout.take()
    }

    /// Whether it has finished and reported success.
    pub fn succeeded(&self) -> bool {
        matches!(self.child.borrow_mut().try_wait(), Ok(Some(status)) if status.success())
    }

    /// Why it stopped, if it has.
    pub fn failure(&self) -> Option<String> {
        let status = match self.child.borrow_mut().try_wait() {
            Ok(None) => return None,
            Ok(Some(status)) => status.to_string(),
            Err(e) => e.to_string(),
        };
        let said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        Some(if said.is_empty() {
            status
        } else {
            said.clone()
        })
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let child = self.child.get_mut();
        // Fails only if it has already exited.
        let _ = child.kill();
        let _ = child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(process: &Process) -> String {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            // The last line may arrive a moment after the process exits.
            if let Some(why) = process.failure()
                && !why.starts_with("exit")
            {
                return why;
            }
            assert!(Instant::now() < deadline, "{:?}", process.failure());
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn reports_the_last_thing_said() {
        let mut command = Command::new("sh");
        command.args(["-c", "echo first >&2; echo last >&2; exit 1"]);
        let process = Process::spawn(&mut command).unwrap();
        thread::sleep(Duration::from_millis(200));
        assert_eq!(wait(&process), "last");
    }

    #[test]
    fn consumed_lines_are_not_error_messages() {
        let mut command = Command::new("sh");
        command.args(["-c", "echo broken >&2; echo tick >&2; exit 1"]);
        let process = Process::spawn_watching(&mut command, |line| line == "tick").unwrap();
        thread::sleep(Duration::from_millis(200));
        assert_eq!(wait(&process), "broken");
    }

    #[test]
    fn success_is_judged_by_exit_status_not_by_what_was_said() {
        let run = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            let process = Process::spawn(&mut command).unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while process.failure().is_none() {
                assert!(Instant::now() < deadline);
                thread::sleep(Duration::from_millis(10));
            }
            process.succeeded()
        };
        assert!(run("echo warning >&2; exit 0"));
        assert!(!run("exit 1"));
    }

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn output_within_returns_everything_a_quick_command_says() {
        // More than a pipe holds, so it must be read while the command runs.
        let script = "head -c 1000000 /dev/zero; echo oops >&2; exit 3";
        let output = output_within(&mut sh(script), Duration::from_secs(10)).unwrap();
        assert_eq!(output.stdout.len(), 1_000_000);
        assert_eq!(output.stderr, b"oops\n");
        assert_eq!(output.status.code(), Some(3));
    }

    #[test]
    fn output_within_gives_up_on_a_stalled_command() {
        for script in ["exec sleep 30", "sleep 30 & exit 0"] {
            let started = Instant::now();
            let result = output_within(&mut sh(script), Duration::from_millis(300));
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
            assert!(started.elapsed() < Duration::from_secs(5), "{script}");
        }
    }

    #[test]
    fn a_missing_program_is_named() {
        let error = Process::spawn(&mut Command::new("patchbay-no-such-program"))
            .err()
            .unwrap();
        assert!(error.contains("patchbay-no-such-program"), "{error}");
    }
}
