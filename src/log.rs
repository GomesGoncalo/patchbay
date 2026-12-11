//! A log file for working out afterwards why something went wrong. It records
//! connections, wires, and what the helper programs complain about, never what
//! travels through them.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock, PoisonError};
use std::{env, mem};

use crate::controller::{Connection, Snapshot};
use crate::relay::Status;

/// Past this the file is set aside, replacing the one set aside before.
const LIMIT: u64 = 2 * 1024 * 1024;

/// A file that stays within bounds however chatty things get.
struct Log {
    path: PathBuf,
    file: File,
    size: u64,
    limit: u64,
    last: String,
    repeats: u32,
}

impl Log {
    fn open(path: PathBuf, limit: u64) -> io::Result<Self> {
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory)?;
        }
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        Ok(Self {
            size: file.metadata()?.len(),
            path,
            file,
            limit,
            last: String::new(),
            repeats: 0,
        })
    }

    /// The same message over and over is counted rather than written.
    fn line(&mut self, time: &str, message: &str) -> io::Result<()> {
        if message == self.last {
            self.repeats += 1;
            return Ok(());
        }
        let repeats = mem::take(&mut self.repeats);
        if repeats > 0 {
            self.write(
                time,
                &format!("(previous line repeated {repeats} more times)"),
            )?;
        }
        message.clone_into(&mut self.last);
        self.write(time, message)
    }

    fn write(&mut self, time: &str, message: &str) -> io::Result<()> {
        if self.size >= self.limit {
            fs::rename(&self.path, self.path.with_extension("log.old"))?;
            self.file = File::create(&self.path)?;
            self.size = 0;
        }
        let line = format!("{time} {message}\n");
        self.file.write_all(line.as_bytes())?;
        self.size += line.len() as u64;
        Ok(())
    }
}

static LOG: OnceLock<(PathBuf, Mutex<Log>)> = OnceLock::new();

/// `$XDG_STATE_HOME/lanaudio/lanaudio.log`, falling back to `~/.local/state`.
fn default_path() -> Option<PathBuf> {
    let base = env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| Path::new(&home).join(".local/state")))?;
    Some(base.join("lanaudio/lanaudio.log"))
}

/// Starts logging. Until then, as in tests, [`line`] does nothing.
pub fn start() {
    // An app that cannot keep a log should still run.
    if let Some(path) = default_path()
        && let Ok(log) = Log::open(path.clone(), LIMIT)
    {
        let _ = LOG.set((path, Mutex::new(log)));
        line(concat!("lanaudio ", env!("CARGO_PKG_VERSION"), " started"));
    }
}

/// Where the log is, if one is being kept.
pub fn path() -> Option<&'static Path> {
    LOG.get().map(|(path, _)| path.as_path())
}

pub fn line(message: &str) {
    if let Some((_, log)) = LOG.get() {
        let mut log = log.lock().unwrap_or_else(PoisonError::into_inner);
        let _ = log.line(&crate::capture::now("%Y-%m-%d %H:%M:%S"), message);
    }
}

/// What is worth writing down about the difference between two snapshots.
pub fn changes(before: &Snapshot, after: &Snapshot) -> Vec<String> {
    let mut lines = Vec::new();
    if before.connection != after.connection {
        lines.push(match &after.connection {
            Connection::Disconnected => "disconnected".to_owned(),
            Connection::Connecting => "connecting".to_owned(),
            Connection::Connected => "connected".to_owned(),
            Connection::Reconnecting(why) => format!("connection lost, reconnecting: {why}"),
            Connection::Failed(why) => format!("connection failed: {why}"),
        });
    }
    for (route, status) in &after.routes {
        let was = before.routes.iter().find(|(r, _)| r == route);
        if was.is_some_and(|(_, s)| s == status) {
            continue;
        }
        let status = match status {
            Status::Starting => "starting".to_owned(),
            Status::Running => "running".to_owned(),
            Status::Failed(why) => format!("failed: {why}"),
            Status::Stopped => "stopped".to_owned(),
        };
        lines.push(format!("wire {route:?} {status}"));
    }
    for (route, _) in &before.routes {
        if !after.routes.iter().any(|(r, _)| r == route) {
            lines.push(format!("wire {route:?} ended"));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::Route;

    fn temporary(name: &str) -> PathBuf {
        env::temp_dir()
            .join(format!("lanaudio-log-{name}-{}", std::process::id()))
            .join("x.log")
    }

    #[test]
    fn repeated_messages_are_counted_not_written() {
        let path = temporary("repeat");
        let mut log = Log::open(path.clone(), LIMIT).unwrap();
        for message in ["a", "a", "a", "b"] {
            log.line("T", message).unwrap();
        }
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            "T a\nT (previous line repeated 2 more times)\nT b\n"
        );
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_full_log_is_set_aside() {
        let path = temporary("rotate");
        let mut log = Log::open(path.clone(), 10).unwrap();
        log.line("T", "first message").unwrap();
        log.line("T", "second").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "T second\n");
        let old = fs::read_to_string(path.with_extension("log.old")).unwrap();
        assert_eq!(old, "T first message\n");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn only_changes_are_reported() {
        let before = Snapshot::default();
        let mut after = Snapshot {
            connection: Connection::Connected,
            routes: vec![(Route::ShareClipboard, Status::Failed("no wl-copy".into()))],
            ..Snapshot::default()
        };
        assert_eq!(
            changes(&before, &after),
            ["connected", "wire ShareClipboard failed: no wl-copy"]
        );
        assert!(changes(&after, &after.clone()).is_empty());
        let gone = after.clone();
        after.routes.clear();
        assert_eq!(changes(&gone, &after), ["wire ShareClipboard ended"]);
    }
}
