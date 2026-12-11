//! Supervising the external programs that carry video and serial data.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

/// The last thing a process said on standard error.
type LastLine = Arc<Mutex<String>>;

fn follow(stderr: Option<impl Read + Send + 'static>) -> LastLine {
    let last = LastLine::default();
    if let Some(stderr) = stderr {
        let last = Arc::clone(&last);
        thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                *last.lock().unwrap_or_else(PoisonError::into_inner) = line;
            }
        });
    }
    last
}

/// A running child process. Dropping it kills it.
pub struct Process {
    child: RefCell<Child>,
    said: LastLine,
}

impl Process {
    pub fn spawn(command: &mut Command) -> Result<Self, String> {
        let program = command.get_program().to_string_lossy().into_owned();
        let mut child = command
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start {program}: {e}"))?;
        Ok(Self {
            said: follow(child.stderr.take()),
            child: RefCell::new(child),
        })
    }

    pub fn take_stdout(&self) -> Option<ChildStdout> {
        self.child.borrow_mut().stdout.take()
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
    use std::time::{Duration, Instant};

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
    fn a_missing_program_is_named() {
        let error = Process::spawn(&mut Command::new("lanaudio-no-such-program"))
            .err()
            .unwrap();
        assert!(error.contains("lanaudio-no-such-program"), "{error}");
    }
}
