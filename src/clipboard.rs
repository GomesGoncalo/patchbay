//! One clipboard shared between the two computers. On each, a script (see
//! [`crate::linux::clipboard`]) watches the clipboard and sets it; this passes
//! what one sees to the other.

use std::io::{self, BufRead, BufReader, PipeWriter, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::process::Process;
use crate::relay::Status;
use crate::stats::Counters;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Here,
    There,
}

impl Side {
    fn other(self) -> Self {
        match self {
            Self::Here => Self::There,
            Self::There => Self::Here,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Here => 0,
            Self::There => 1,
        }
    }
}

/// Setting a clipboard makes it report a change. Remembering what each side was
/// just given keeps that from being sent back, forever.
#[derive(Default)]
struct Echoes([Vec<String>; 2]);

/// More than could be on its way at once.
const REMEMBERED: usize = 8;

impl Echoes {
    fn expect(&mut self, side: Side, text: &str) {
        let expected = &mut self.0[side.index()];
        expected.push(text.to_owned());
        if expected.len() > REMEMBERED {
            expected.remove(0);
        }
    }

    /// What to give the other side, if a line from `side` is news.
    fn heard<'a>(&mut self, side: Side, line: &'a str) -> Option<&'a str> {
        let (kind, text) = line.split_once(' ')?;
        match kind {
            // What was there before sharing started stays where it is.
            "now" => {
                self.expect(side, text);
                None
            }
            "copy" => {
                let expected = &mut self.0[side.index()];
                if let Some(position) = expected.iter().position(|e| e == text) {
                    expected.remove(position);
                    None
                } else {
                    self.expect(side.other(), text);
                    Some(text)
                }
            }
            _ => None,
        }
    }
}

#[derive(Default)]
struct Shared {
    echoes: Echoes,
    /// The scripts' inputs. Emptied to tell them to finish.
    inputs: [Option<PipeWriter>; 2],
    ready: [bool; 2],
    counters: Counters,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

fn listen(shared: Arc<Mutex<Shared>>, side: Side, from: impl io::Read + Send + 'static) {
    thread::spawn(move || {
        for line in BufReader::new(from).lines().map_while(Result::ok) {
            let mut shared = lock(&shared);
            if line.starts_with("now ") {
                shared.ready[side.index()] = true;
            }
            let Some(text) = shared.echoes.heard(side, &line) else {
                continue;
            };
            let message = format!("{text}\n");
            if let Some(input) = &mut shared.inputs[side.other().index()]
                // A failure shows up as that script having ended.
                && input.write_all(message.as_bytes()).is_ok()
            {
                shared.counters.frames += 1;
                shared.counters.bytes += (text.len() / 4 * 3) as u64;
            }
        }
    });
}

/// A shared clipboard. Dropping it stops sharing.
pub struct ClipboardPipe {
    processes: [Process; 2],
    shared: Arc<Mutex<Shared>>,
}

impl ClipboardPipe {
    pub fn start(here: Command, there: Command) -> Result<Self, String> {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let run = |mut command: Command, side: Side| {
            let (reader, writer) = io::pipe().map_err(|e| format!("cannot make a pipe: {e}"))?;
            let process = Process::spawn(command.stdin(reader).stdout(Stdio::piped()))?;
            lock(&shared).inputs[side.index()] = Some(writer);
            Ok::<_, String>(process)
        };
        let processes = [run(here, Side::Here)?, run(there, Side::There)?];
        // Only once both can be written to.
        for (process, side) in processes.iter().zip([Side::Here, Side::There]) {
            let output = process.take_stdout().ok_or("cannot read the clipboard")?;
            listen(Arc::clone(&shared), side, output);
        }
        Ok(Self { processes, shared })
    }

    pub fn status(&self) -> Status {
        for (process, place) in self.processes.iter().zip(["here", "there"]) {
            if let Some(why) = process.failure() {
                return Status::Failed(format!("clipboard {place}: {why}"));
            }
        }
        if lock(&self.shared).ready == [true, true] {
            Status::Running
        } else {
            Status::Starting
        }
    }

    /// `frames` counts the things copied across.
    pub fn counters(&self) -> Counters {
        lock(&self.shared).counters
    }
}

impl Drop for ClipboardPipe {
    fn drop(&mut self) {
        // Closing their input lets the scripts stop their watchers, which
        // killing them outright would leave running.
        lock(&self.shared).inputs = [None, None];
        let deadline = Instant::now() + Duration::from_secs(1);
        while self.processes.iter().any(|p| p.failure().is_none()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_crosses_once_and_its_echo_stops() {
        let mut echoes = Echoes::default();
        assert_eq!(echoes.heard(Side::Here, "copy aGk="), Some("aGk="));
        // The other side reports what it was just given.
        assert_eq!(echoes.heard(Side::There, "copy aGk="), None);
        // Copying the same thing there later is news again.
        assert_eq!(echoes.heard(Side::There, "copy aGk="), Some("aGk="));
    }

    #[test]
    fn what_was_already_there_is_not_sent() {
        let mut echoes = Echoes::default();
        assert_eq!(echoes.heard(Side::Here, "now b2xk"), None);
        // The watcher reports the current contents as soon as it starts.
        assert_eq!(echoes.heard(Side::Here, "copy b2xk"), None);
    }

    #[test]
    fn copying_on_both_sides_at_once_settles() {
        let mut echoes = Echoes::default();
        assert!(echoes.heard(Side::Here, "copy YQ==").is_some());
        assert!(echoes.heard(Side::There, "copy Yg==").is_some());
        assert_eq!(echoes.heard(Side::There, "copy YQ=="), None);
        assert_eq!(echoes.heard(Side::Here, "copy Yg=="), None);
    }

    #[test]
    fn nonsense_is_ignored() {
        let mut echoes = Echoes::default();
        assert_eq!(echoes.heard(Side::Here, "hello"), None);
        assert_eq!(echoes.heard(Side::Here, "paste x"), None);
    }
}
