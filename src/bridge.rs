//! Two scripts, one on each computer, that report what happens there as lines
//! and act on lines they are given. A [`Protocol`] decides which of the lines
//! one reports are passed on to the other. The clipboard and the screen lock
//! are shared this way.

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
    pub fn other(self) -> Self {
        match self {
            Self::Here => Self::There,
            Self::There => Self::Here,
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::Here => 0,
            Self::There => 1,
        }
    }
}

/// What is shared. Each script prints `now <state>` once it is watching, which
/// is what was there before sharing started, and then a line for each change.
pub trait Protocol: Default + Send + 'static {
    /// The line to give the other side, if a line from `side` is news.
    fn pass_on(&mut self, side: Side, line: &str) -> Option<String>;

    /// How much a line given to the other side counts for in the statistics.
    fn size(message: &str) -> u64;

    /// Whether a line given to the other side counts as one of the things
    /// passed across, which the statistics show as a number.
    fn counted(_message: &str) -> bool {
        true
    }
}

struct Shared<P> {
    protocol: P,
    /// The scripts' inputs. Emptied to tell them to finish.
    inputs: [Option<PipeWriter>; 2],
    ready: [bool; 2],
    counters: Counters,
}

fn lock<P>(shared: &Mutex<Shared<P>>) -> MutexGuard<'_, Shared<P>> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

fn listen<P: Protocol>(
    shared: Arc<Mutex<Shared<P>>>,
    side: Side,
    from: impl io::Read + Send + 'static,
) {
    thread::spawn(move || {
        for line in BufReader::new(from).lines().map_while(Result::ok) {
            let mut shared = lock(&shared);
            if line.starts_with("now ") {
                shared.ready[side.index()] = true;
            }
            let Some(text) = shared.protocol.pass_on(side, &line) else {
                continue;
            };
            let message = format!("{text}\n");
            if let Some(input) = &mut shared.inputs[side.other().index()]
                // A failure shows up as that script having ended.
                && input.write_all(message.as_bytes()).is_ok()
            {
                if P::counted(&text) {
                    shared.counters.frames += 1;
                }
                shared.counters.bytes += P::size(&text);
            }
        }
    });
}

/// Two scripts passing on what one reports to the other. Dropping it stops
/// both.
pub struct Bridge<P: Protocol> {
    processes: [Process; 2],
    shared: Arc<Mutex<Shared<P>>>,
}

impl<P: Protocol> Bridge<P> {
    pub fn start(here: Command, there: Command) -> Result<Self, String> {
        let shared = Arc::new(Mutex::new(Shared {
            protocol: P::default(),
            inputs: [None, None],
            ready: [false; 2],
            counters: Counters::default(),
        }));
        let run = |mut command: Command, side: Side| {
            let (reader, writer) = io::pipe().map_err(|e| format!("cannot make a pipe: {e}"))?;
            let process = Process::spawn(command.stdin(reader).stdout(Stdio::piped()))?;
            lock(&shared).inputs[side.index()] = Some(writer);
            Ok::<_, String>(process)
        };
        let processes = [run(here, Side::Here)?, run(there, Side::There)?];
        // Only once both can be written to.
        for (process, side) in processes.iter().zip([Side::Here, Side::There]) {
            let output = process.take_stdout().ok_or("cannot read the script")?;
            listen(Arc::clone(&shared), side, output);
        }
        Ok(Self { processes, shared })
    }

    /// `what` names the thing shared, for saying which script failed.
    pub fn status(&self, what: &str) -> Status {
        for (process, place) in self.processes.iter().zip(["here", "there"]) {
            if let Some(why) = process.failure() {
                return Status::Failed(format!("{what} {place}: {why}"));
            }
        }
        if lock(&self.shared).ready == [true, true] {
            Status::Running
        } else {
            Status::Starting
        }
    }

    /// `frames` counts the lines passed across.
    pub fn counters(&self) -> Counters {
        lock(&self.shared).counters
    }
}

impl<P: Protocol> Drop for Bridge<P> {
    fn drop(&mut self) {
        // Closing their input lets the scripts stop what they started, which
        // killing them outright would leave running.
        lock(&self.shared).inputs = [None, None];
        let deadline = Instant::now() + Duration::from_secs(1);
        while self.processes.iter().any(|p| p.failure().is_none()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }
}
