//! Saving what goes through a wire: screenshots and clips of video, and a
//! timestamped log of a serial port. Video and serial data pass through a
//! [`Tap`] on their way across, whichever direction they travel.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::{fs, thread};

use libadwaita::glib;

use crate::pipeline::Route;
use crate::platform::{Current, SystemHost};

/// How much of the past is kept for a screenshot: a few seconds of video, which
/// is sure to include a whole frame to start decoding from.
const KEPT_BYTES: usize = 8 * 1024 * 1024;

#[derive(Default)]
struct State {
    recent: VecDeque<u8>,
    total: u64,
    recording: Option<(Box<dyn Write + Send>, PathBuf)>,
    /// Others that are being shown what passes, by the number they were given.
    attached: Vec<(u64, Box<dyn Write + Send>)>,
    next_attached: u64,
}

/// Something being shown what passes through a tap. Dropping it stops that.
pub struct Attached {
    tap: Weak<Tap>,
    number: u64,
}

impl Drop for Attached {
    fn drop(&mut self) {
        if let Some(tap) = self.tap.upgrade() {
            tap.lock().attached.retain(|(n, _)| *n != self.number);
        }
    }
}

/// Watches the data of one running wire.
#[derive(Default)]
pub struct Tap(Mutex<State>);

impl Tap {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn feed(&self, data: &[u8]) {
        let mut state = self.lock();
        state.total += data.len() as u64;
        state.recent.extend(data);
        let excess = state.recent.len().saturating_sub(KEPT_BYTES);
        state.recent.drain(..excess);
        if let Some((file, _)) = &mut state.recording
            && file.write_all(data).is_err()
        {
            // Probably a full disk. The wire matters more than the recording.
            state.recording = None;
        }
        state
            .attached
            .retain_mut(|(_, sink)| sink.write_all(data).is_ok());
    }

    /// Also writes everything from now on into `sink`, until what is returned
    /// is dropped. Independent of [`Tap::record`] and of other sinks.
    pub fn attach(self: &Arc<Self>, sink: impl Write + Send + 'static) -> Attached {
        let mut state = self.lock();
        let number = state.next_attached;
        state.next_attached += 1;
        state.attached.push((number, Box::new(sink)));
        Attached {
            tap: Arc::downgrade(self),
            number,
        }
    }

    /// Writes everything from now on into `sink`, which saves to `path`.
    pub fn record(&self, sink: impl Write + Send + 'static, path: PathBuf) {
        self.lock().recording = Some((Box::new(sink), path));
    }

    /// Ends a recording and says where it went.
    pub fn stop(&self) -> Option<PathBuf> {
        let (mut sink, path) = self.lock().recording.take()?;
        // Everything is written as it arrives, so there is little to lose.
        let _ = sink.flush();
        Some(path)
    }

    pub fn recording(&self) -> Option<PathBuf> {
        self.lock().recording.as_ref().map(|(_, path)| path.clone())
    }

    /// How many bytes have gone through.
    pub fn total(&self) -> u64 {
        self.lock().total
    }

    /// The last few seconds that went through.
    pub fn recent(&self) -> Vec<u8> {
        self.lock().recent.iter().copied().collect()
    }
}

/// Copies `from` to `to` on a new thread, showing the tap what passes. Both are
/// closed when either ends, so the processes on each side notice.
pub fn forward(
    mut from: impl Read + Send + 'static,
    mut to: impl Write + Send + 'static,
    tap: Arc<Tap>,
) {
    thread::spawn(move || {
        let mut buffer = vec![0; 64 * 1024];
        loop {
            let n = match from.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            tap.feed(&buffer[..n]);
            if to.write_all(&buffer[..n]).is_err() {
                break;
            }
        }
    });
}

/// The taps of the running wires, shared between whoever starts them and the
/// window.
#[derive(Clone, Default)]
pub struct Taps(Arc<Mutex<Listed>>);

type Listed = Vec<(Route, Weak<Tap>)>;

impl Taps {
    pub fn add(&self, route: &Route, tap: &Arc<Tap>) {
        let mut taps = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        taps.retain(|(r, t)| r != route && t.strong_count() > 0);
        taps.push((route.clone(), Arc::downgrade(tap)));
    }

    pub fn get(&self, route: &Route) -> Option<Arc<Tap>> {
        let taps = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        taps.iter().find(|(r, _)| r == route)?.1.upgrade()
    }
}

/// Puts the time at the start of every line.
pub struct Timestamped<W> {
    inner: W,
    clock: fn() -> String,
    at_line_start: bool,
}

impl<W: Write> Timestamped<W> {
    pub fn new(inner: W, clock: fn() -> String) -> Self {
        Self {
            inner,
            clock,
            at_line_start: true,
        }
    }
}

impl<W: Write> Write for Timestamped<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        for piece in data.split_inclusive(|&byte| byte == b'\n') {
            if self.at_line_start {
                write!(self.inner, "[{}] ", (self.clock)())?;
            }
            self.inner.write_all(piece)?;
            self.at_line_start = piece.ends_with(b"\n");
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

pub(crate) fn now(format: &str) -> String {
    glib::DateTime::now_local()
        .and_then(|time| time.format(format))
        .map(|text| text.to_string())
        .unwrap_or_default()
}

/// The time of day, to the second, for log lines.
pub fn log_clock() -> String {
    now("%H:%M:%S")
}

/// A path in `directory` named after the time that nothing uses yet.
fn unused(directory: &Path, stem: &str, extension: &str) -> PathBuf {
    let mut path = directory.join(format!("{stem}.{extension}"));
    let mut number = 2;
    while path.exists() {
        path = directory.join(format!("{stem}-{number}.{extension}"));
        number += 1;
    }
    path
}

fn new_path(extension: &str) -> Result<PathBuf, String> {
    let directory = Current::captures_directory().ok_or("there is no home directory to save in")?;
    fs::create_dir_all(&directory).map_err(|e| format!("cannot save there: {e}"))?;
    Ok(unused(&directory, &now("%Y-%m-%d_%H-%M-%S"), extension))
}

fn create(path: &Path) -> Result<File, String> {
    File::create(path).map_err(|e| format!("cannot create {}: {e}", path.display()))
}

/// Starts saving the video of a wire.
pub fn record_video(tap: &Tap) -> Result<(), String> {
    let path = new_path("ts")?;
    tap.record(create(&path)?, path);
    Ok(())
}

/// Starts logging a serial wire.
pub fn record_log(tap: &Tap) -> Result<(), String> {
    let path = new_path("log")?;
    tap.record(Timestamped::new(create(&path)?, log_clock), path);
    Ok(())
}

/// Saves the latest frame of some recent video as a PNG. Takes a moment.
pub fn screenshot(video: Vec<u8>) -> Result<PathBuf, String> {
    let path = new_path("png")?;
    save_last_frame(video, &path)?;
    Ok(path)
}

pub fn save_last_frame(video: Vec<u8>, path: &Path) -> Result<(), String> {
    let mut ffmpeg = Command::new("ffmpeg")
        // Each frame overwrites the one before, leaving the last.
        .args(["-loglevel", "quiet", "-f", "mpegts", "-i", "-"])
        .args(["-update", "1", "-y"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start ffmpeg: {e}"))?;
    if let Some(mut input) = ffmpeg.stdin.take() {
        // A failure shows up as no picture below.
        let _ = input.write_all(&video);
    }
    let _ = ffmpeg.wait();
    if fs::metadata(path).is_ok_and(|m| m.len() > 0) {
        Ok(())
    } else {
        Err("no picture has arrived yet".into())
    }
}

/// Repackages a finished recording as MP4, which more things can play. Keeps
/// the original if that fails.
pub fn to_mp4(recording: PathBuf) -> PathBuf {
    let mp4 = recording.with_extension("mp4");
    let converted = Command::new("ffmpeg")
        .args(["-loglevel", "quiet", "-i"])
        .arg(&recording)
        .args(["-c", "copy", "-n"])
        .arg(&mp4)
        .status()
        .is_ok_and(|status| status.success());
    if converted {
        // Leaving both behind would only be clutter.
        let _ = fs::remove_file(&recording);
        mp4
    } else {
        recording
    }
}

#[cfg(test)]
mod tests {
    use std::env;
    use std::time::{Duration, Instant};

    use super::*;

    /// A sink that can be read back.
    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Shared {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
        }
    }

    impl Write for Shared {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend(data);
            Ok(data.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn records_only_between_start_and_stop() {
        let tap = Tap::default();
        let file = Shared::default();
        tap.feed(b"before ");
        tap.record(file.clone(), "x".into());
        tap.feed(b"during");
        assert_eq!(tap.stop(), Some("x".into()));
        tap.feed(b" after");
        assert_eq!(file.text(), "during");
        assert_eq!(tap.recent(), b"before during after");
        assert_eq!(tap.total(), 19);
        assert_eq!(tap.stop(), None);
    }

    #[test]
    fn attached_sinks_are_independent_of_each_other_and_of_recording() {
        let tap = Arc::new(Tap::default());
        let (file, first, second) = (Shared::default(), Shared::default(), Shared::default());
        tap.record(file.clone(), "x".into());
        let one = tap.attach(first.clone());
        tap.feed(b"a");
        let _two = tap.attach(second.clone());
        tap.feed(b"b");
        drop(one);
        tap.stop();
        tap.feed(b"c");
        assert_eq!(file.text(), "ab");
        assert_eq!(first.text(), "ab");
        assert_eq!(second.text(), "bc");
    }

    #[test]
    fn only_the_recent_past_is_kept() {
        let tap = Tap::default();
        tap.feed(&vec![1; KEPT_BYTES]);
        tap.feed(&[2, 3]);
        let recent = tap.recent();
        assert_eq!(recent.len(), KEPT_BYTES);
        assert!(recent.ends_with(&[1, 2, 3]));
    }

    #[test]
    fn lines_get_a_timestamp_even_when_they_arrive_in_pieces() {
        let file = Shared::default();
        let mut log = Timestamped::new(file.clone(), || "T".into());
        for piece in ["boot", "ing\r\nker", "nel\n", "\n"] {
            log.write_all(piece.as_bytes()).unwrap();
        }
        assert_eq!(file.text(), "[T] booting\r\n[T] kernel\n[T] \n");
    }

    #[test]
    fn forwarding_passes_everything_on() {
        let tap = Arc::new(Tap::default());
        let out = Shared::default();
        forward(&b"payload"[..], out.clone(), Arc::clone(&tap));
        let deadline = Instant::now() + Duration::from_secs(5);
        while out.text() != "payload" {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(tap.recent(), b"payload");
    }

    #[test]
    fn a_tap_is_forgotten_with_its_wire() {
        let taps = Taps::default();
        let route = Route::SendSerial {
            port: "ttyUSB0".parse().unwrap(),
        };
        let tap = Arc::new(Tap::default());
        taps.add(&route, &tap);
        assert!(taps.get(&route).is_some());
        drop(tap);
        assert!(taps.get(&route).is_none());
    }

    #[test]
    fn files_are_never_overwritten() {
        let dir = env::temp_dir().join(format!("patchbay-names-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let first = unused(&dir, "now", "png");
        fs::write(&first, "").unwrap();
        assert_eq!(unused(&dir, "now", "png"), dir.join("now-2.png"));
        fs::remove_dir_all(dir).unwrap();
    }
}
