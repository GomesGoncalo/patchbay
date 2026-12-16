//! Recording several devices at once, each into a file of its own, on a shared
//! clock.
//!
//! While recording, what each device delivers is written as it comes: raw
//! samples for audio, MPEG-TS for video. Devices take different times to start,
//! so stopping turns these into files whose timelines all begin at the moment
//! the recording did: audio is padded with silence up to its first sample, and
//! video is stamped with when its first data arrived. If there is both video
//! and audio, they are also put together in one file.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::buffer::{CHANNELS, FRAME_BYTES, SAMPLE_RATE, bytes_for_ms};
use crate::capture::{self, Attached, Tap};
use crate::platform::{Current, SystemHost};
use crate::process::Process;
use crate::relay::Recorder;

/// How long a device may deliver nothing before that is worth saying.
const SILENCE_LIMIT: Duration = Duration::from_secs(10);

const CHUNK_MS: u32 = 10;

type OpenAudio = Box<dyn FnOnce() -> Result<Box<dyn Recorder>, String> + Send>;
type OpenEncoder = Box<dyn FnOnce() -> Result<Command, String> + Send>;

/// Where one device's data comes from. Opening happens on the track's own
/// thread, so a slow device holds up neither the caller nor the others.
pub enum Input {
    /// Signed 16 bit stereo samples.
    Audio(OpenAudio),
    /// A command that writes MPEG-TS to standard output until killed.
    Encoder(OpenEncoder),
    /// The MPEG-TS already going through a running video wire.
    Wire(Arc<Tap>),
}

impl Input {
    pub fn audio<R: Recorder + 'static>(
        open: impl FnOnce() -> Result<R, String> + Send + 'static,
    ) -> Self {
        Self::Audio(Box::new(|| {
            open().map(|recorder| Box::new(recorder) as Box<dyn Recorder>)
        }))
    }

    pub fn encoder(open: impl FnOnce() -> Result<Command, String> + Send + 'static) -> Self {
        Self::Encoder(Box::new(open))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Audio,
    Video,
}

struct State {
    /// Taken away when the recording stops, after which nothing is written.
    file: Option<File>,
    /// When data first and last arrived.
    arrived: Option<(Instant, Instant)>,
    failure: Option<String>,
    /// The program encoding this track, if it has one, to be killed on stop.
    encoder: Option<Process>,
}

/// One track's file and what has happened to it, shared with whatever is
/// filling it.
#[derive(Clone)]
struct Shared(Arc<Mutex<State>>);

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn fail(&self, why: String) {
        let mut state = self.lock();
        // Things breaking because the recording stopped are not failures.
        if state.file.is_some() {
            state.failure.get_or_insert(why);
        }
    }
}

impl Write for Shared {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let mut state = self.lock();
        let Some(file) = &mut state.file else {
            return Err(io::Error::other("the recording has stopped"));
        };
        if let Err(e) = file.write_all(data) {
            state
                .failure
                .get_or_insert_with(|| format!("cannot save: {e}"));
            return Err(e);
        }
        let now = Instant::now();
        let first = state.arrived.map_or(now, |(first, _)| first);
        state.arrived = Some((first, now));
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Track {
    name: String,
    kind: Kind,
    raw: PathBuf,
    shared: Shared,
    _attached: Option<Attached>,
}

/// A recording under way.
pub struct Session {
    directory: PathBuf,
    started: Instant,
    tracks: Vec<Track>,
}

/// What came of a recording.
#[derive(Debug)]
pub struct Outcome {
    pub directory: PathBuf,
    pub saved: Vec<PathBuf>,
    /// Devices with no usable file, and why.
    pub failed: Vec<(String, String)>,
}

/// A device's name as a file name, without anything a path gives meaning to.
fn file_stem(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c == '/' || c.is_control() { ' ' } else { c })
        .collect();
    let words: Vec<&str> = cleaned.split_whitespace().collect();
    let stem = words.join(" ");
    let stem = stem.trim_start_matches(['.', ' ']);
    if stem.is_empty() {
        "device".to_owned()
    } else {
        stem.chars().take(80).collect()
    }
}

/// Makes a directory named `name` in `parent` that did not exist before.
fn new_directory(parent: &Path, name: &str) -> Result<PathBuf, String> {
    let cannot = |e: io::Error| format!("cannot save in {}: {e}", parent.display());
    fs::create_dir_all(parent).map_err(cannot)?;
    let mut path = parent.join(name);
    let mut number = 2;
    loop {
        match fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                path = parent.join(format!("{name}-{number}"));
                number += 1;
            }
            Err(e) => return Err(cannot(e)),
        }
    }
}

impl Session {
    /// Starts recording every input, named as given, into a new directory
    /// where captures are kept.
    pub fn start(inputs: Vec<(String, Input)>) -> Result<Self, String> {
        let captures =
            Current::captures_directory().ok_or("there is no home directory to save in")?;
        Self::start_in(&captures, inputs)
    }

    pub fn start_in(parent: &Path, inputs: Vec<(String, Input)>) -> Result<Self, String> {
        let directory = new_directory(parent, &capture::now("%Y-%m-%d_%H-%M-%S"))?;
        let mut session = Self {
            directory,
            started: Instant::now(),
            tracks: Vec::new(),
        };
        for (name, input) in inputs {
            session.add(&name, input)?;
        }
        Ok(session)
    }

    fn add(&mut self, name: &str, input: Input) -> Result<(), String> {
        let (kind, extension) = match input {
            Input::Audio(_) => (Kind::Audio, "pcm"),
            Input::Encoder(_) | Input::Wire(_) => (Kind::Video, "ts"),
        };
        // Two devices may share a name.
        let stem = file_stem(name);
        let taken = |stem: &str| {
            let used = |t: &Track| t.raw.file_stem().is_some_and(|s| s == stem);
            self.tracks.iter().any(used)
        };
        let mut unique = stem.clone();
        let mut number = 2;
        while taken(&unique) {
            unique = format!("{stem} {number}");
            number += 1;
        }
        let raw = self.directory.join(format!("{unique}.{extension}"));
        let file =
            File::create(&raw).map_err(|e| format!("cannot create {}: {e}", raw.display()))?;
        let shared = Shared(Arc::new(Mutex::new(State {
            file: Some(file),
            arrived: None,
            failure: None,
            encoder: None,
        })));
        let attached = match input {
            Input::Wire(tap) => Some(tap.attach(shared.clone())),
            Input::Audio(open) => {
                let (shared, started) = (shared.clone(), self.started);
                thread::spawn(move || {
                    if let Err(e) = open().and_then(|r| record_audio(r, &shared, started)) {
                        shared.fail(e);
                    }
                });
                None
            }
            Input::Encoder(open) => {
                let shared = shared.clone();
                thread::spawn(move || {
                    if let Err(e) = open().and_then(|c| record_video(c, &shared)) {
                        shared.fail(e);
                    }
                });
                None
            }
        };
        self.tracks.push(Track {
            name: name.to_owned(),
            kind,
            raw,
            shared,
            _attached: attached,
        });
        Ok(())
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// The devices that are not being recorded as they should be, and why.
    pub fn problems(&self) -> Vec<(String, String)> {
        let now = Instant::now();
        self.tracks
            .iter()
            .filter_map(|track| {
                let state = track.shared.lock();
                let why = match (&state.failure, state.arrived) {
                    (Some(why), _) => why.clone(),
                    (None, None) if now - self.started >= SILENCE_LIMIT => {
                        "nothing has arrived from it".to_owned()
                    }
                    (None, Some((_, last))) if now - last >= SILENCE_LIMIT => {
                        "it stopped delivering anything".to_owned()
                    }
                    _ => return None,
                };
                Some((track.name.clone(), why))
            })
            .collect()
    }

    /// Stops recording and writes the files. Takes a moment.
    pub fn finish(self) -> Outcome {
        // Stop them all before the slower work, so they end together.
        for track in &self.tracks {
            let mut state = track.shared.lock();
            state.file = None;
            state.encoder = None;
        }
        let mut outcome = Outcome {
            directory: self.directory,
            saved: Vec::new(),
            failed: Vec::new(),
        };
        let mut packaged = Vec::new();
        for track in self.tracks {
            let (arrived, failure) = {
                let state = track.shared.lock();
                (state.arrived, state.failure.clone())
            };
            let Some((first, _)) = arrived else {
                // An empty file would only be clutter.
                let _ = fs::remove_file(&track.raw);
                let why = failure.unwrap_or_else(|| "nothing arrived from it".to_owned());
                outcome.failed.push((track.name, why));
                continue;
            };
            let offset = first.saturating_duration_since(self.started);
            match package(track.kind, &track.raw, offset) {
                Ok(path) => packaged.push((track.kind, path)),
                Err(e) => outcome.failed.push((track.name, e)),
            }
        }
        outcome
            .saved
            .extend(packaged.iter().map(|(_, path)| path.clone()));
        let has = |kind| packaged.iter().any(|(k, _)| *k == kind);
        if has(Kind::Video) && has(Kind::Audio) {
            match merge(&outcome.directory, packaged) {
                Ok(path) => outcome.saved.push(path),
                Err(e) => outcome.failed.push(("The merged file".to_owned(), e)),
            }
        }
        outcome
    }
}

fn record_audio(
    mut recorder: Box<dyn Recorder>,
    shared: &Shared,
    started: Instant,
) -> Result<(), String> {
    let mut chunk = vec![0; bytes_for_ms(CHUNK_MS)];
    let mut sink = shared.clone();
    let mut first = true;
    loop {
        recorder.read(&mut chunk)?;
        if first {
            // This chunk ended now, so it began a chunk ago.
            let before = started
                .elapsed()
                .saturating_sub(Duration::from_millis(CHUNK_MS.into()));
            let frames = before.as_micros() * u128::from(SAMPLE_RATE) / 1_000_000;
            let mut silence = io::repeat(0).take(frames as u64 * FRAME_BYTES as u64);
            if io::copy(&mut silence, &mut sink).is_err() {
                return Ok(());
            }
            first = false;
        }
        // Fails when the recording has stopped, or has said why it cannot save.
        if sink.write_all(&chunk).is_err() {
            return Ok(());
        }
    }
}

fn record_video(mut command: Command, shared: &Shared) -> Result<(), String> {
    let encoder = Process::spawn_watching(
        command.stdin(Stdio::null()).stdout(Stdio::piped()),
        // Progress reports, which are not error messages.
        |line| {
            line.split_once('=')
                .is_some_and(|(key, _)| !key.contains(' '))
        },
    )?;
    let mut video = encoder
        .take_stdout()
        .ok_or("cannot read from the video encoder")?;
    {
        let mut state = shared.lock();
        if state.file.is_none() {
            // Stopped while the encoder was starting; dropping it kills it.
            return Ok(());
        }
        state.encoder = Some(encoder);
    }
    let copied = io::copy(&mut video, &mut shared.clone());
    // The last thing it said may arrive a moment after its output closes.
    thread::sleep(Duration::from_millis(200));
    let why = shared.lock().encoder.as_ref().and_then(Process::failure);
    match (copied, why) {
        (_, Some(why)) => Err(why),
        (Err(e), None) => Err(e.to_string()),
        (Ok(_), None) => Err("the video ended".to_owned()),
    }
}

/// Turns what was written while recording into the file to keep. If that
/// fails, the raw data is left where it is.
fn package(kind: Kind, raw: &Path, offset: Duration) -> Result<PathBuf, String> {
    let mut ffmpeg = Command::new("ffmpeg");
    ffmpeg.args(["-hide_banner", "-loglevel", "error", "-nostdin"]);
    let path = match kind {
        Kind::Audio => {
            ffmpeg
                .args(["-f", "s16le", "-ar", &SAMPLE_RATE.to_string()])
                .args(["-ac", &CHANNELS.to_string(), "-i"])
                .arg(raw)
                .args(["-c:a", "flac"]);
            raw.with_extension("flac")
        }
        Kind::Video => {
            ffmpeg
                .arg("-itsoffset")
                .arg(format!("{:.3}", offset.as_secs_f64()))
                .args(["-f", "mpegts", "-i"])
                .arg(raw)
                .args(["-c", "copy"]);
            raw.with_extension("mkv")
        }
    };
    let kept = |why: &str| format!("{why} (the raw recording is at {})", raw.display());
    let output = ffmpeg
        .arg(&path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| kept(&format!("cannot start ffmpeg: {e}")))?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        return Err(kept(said.trim().lines().last().unwrap_or("ffmpeg failed")));
    }
    // Leaving both behind would only be clutter.
    let _ = fs::remove_file(raw);
    Ok(path)
}

/// Puts the files of a recording together in one, as separate tracks with the
/// video first, without re-encoding anything.
fn merge(directory: &Path, mut files: Vec<(Kind, PathBuf)>) -> Result<PathBuf, String> {
    // A stable sort, so devices otherwise stay in the order they were chosen.
    files.sort_by_key(|(kind, _)| *kind != Kind::Video);
    // A device may itself be called "merged".
    let mut path = directory.join("merged.mkv");
    let mut number = 2;
    while path.exists() {
        path = directory.join(format!("merged-{number}.mkv"));
        number += 1;
    }
    let mut ffmpeg = Command::new("ffmpeg");
    // Without -copyts every input is moved to start at zero, which would undo
    // the offsets that line the devices up.
    ffmpeg.args(["-hide_banner", "-loglevel", "error", "-nostdin", "-copyts"]);
    for (_, file) in &files {
        ffmpeg.arg("-i").arg(file);
    }
    for (index, (_, file)) in files.iter().enumerate() {
        ffmpeg.arg("-map").arg(index.to_string());
        if let Some(device) = file.file_stem() {
            let mut title = std::ffi::OsString::from("title=");
            title.push(device);
            ffmpeg.arg(format!("-metadata:s:{index}")).arg(title);
        }
    }
    let output = ffmpeg
        .args(["-c", "copy"])
        .arg(&path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot start ffmpeg: {e}"))?;
    if output.status.success() {
        return Ok(path);
    }
    // Half a file is worse than none; the separate ones are all there.
    let _ = fs::remove_file(&path);
    let said = String::from_utf8_lossy(&output.stderr);
    Err(said
        .trim()
        .lines()
        .last()
        .unwrap_or("ffmpeg failed")
        .to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("patchbay-{name}-{}", std::process::id()));
            Self(path)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn wait_for(what: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !what() {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn device_names_become_safe_file_names() {
        assert_eq!(file_stem("Shure MV5C Mono"), "Shure MV5C Mono");
        assert_eq!(
            file_stem("Screen DP-1: Dell / left"),
            "Screen DP-1: Dell left"
        );
        assert_eq!(file_stem("../../etc"), "etc");
        assert_eq!(file_stem(" \n "), "device");
    }

    #[test]
    fn every_recording_gets_a_directory_of_its_own() {
        let scratch = Scratch::new("directories");
        let first = new_directory(&scratch.0, "now").unwrap();
        let second = new_directory(&scratch.0, "now").unwrap();
        assert_eq!(first, scratch.0.join("now"));
        assert_eq!(second, scratch.0.join("now-2"));
    }

    #[test]
    fn devices_with_the_same_name_get_files_of_their_own() {
        let scratch = Scratch::new("same-name");
        let wire = || Input::Wire(Arc::new(Tap::default()));
        let inputs = vec![("Camera".into(), wire()), ("Camera".into(), wire())];
        let session = Session::start_in(&scratch.0, inputs).unwrap();
        assert_ne!(session.tracks[0].raw, session.tracks[1].raw);
    }

    #[test]
    fn a_device_that_cannot_be_opened_is_reported_and_leaves_no_file() {
        let scratch = Scratch::new("unopenable");
        let input = Input::audio(|| Err::<Silent, _>("it is not plugged in".into()));
        let session = Session::start_in(&scratch.0, vec![("Mic".into(), input)]).unwrap();
        wait_for(|| !session.problems().is_empty());
        let outcome = session.finish();
        assert_eq!(
            outcome.failed,
            [("Mic".to_owned(), "it is not plugged in".to_owned())]
        );
        assert_eq!(fs::read_dir(outcome.directory).unwrap().count(), 0);
    }

    #[test]
    fn a_failing_encoder_is_reported_with_what_it_said() {
        let scratch = Scratch::new("encoder");
        let input = Input::encoder(|| {
            let mut command = Command::new("sh");
            command.args(["-c", "echo device busy >&2; exit 1"]);
            Ok(command)
        });
        let session = Session::start_in(&scratch.0, vec![("Cam".into(), input)]).unwrap();
        wait_for(|| session.problems() == [("Cam".to_owned(), "device busy".to_owned())]);
    }

    struct Silent;

    impl Recorder for Silent {
        fn read(&mut self, buf: &mut [u8]) -> Result<(), String> {
            thread::sleep(Duration::from_millis(10));
            buf.fill(0);
            Ok(())
        }
    }

    /// A microphone that takes a while to wake up.
    struct Loud;

    impl Recorder for Loud {
        fn read(&mut self, buf: &mut [u8]) -> Result<(), String> {
            thread::sleep(Duration::from_millis(10));
            buf.fill(1);
            Ok(())
        }
    }

    #[test]
    fn audio_that_starts_late_is_padded_back_to_the_start() {
        let scratch = Scratch::new("late-audio");
        let input = Input::audio(|| {
            thread::sleep(Duration::from_millis(400));
            Ok(Loud)
        });
        let session = Session::start_in(&scratch.0, vec![("Mic".into(), input)]).unwrap();
        let raw = session.tracks[0].raw.clone();
        wait_for(|| fs::read(&raw).is_ok_and(|audio| audio.contains(&1)));
        let audio = fs::read(&raw).unwrap();
        let silence = audio.iter().take_while(|&&byte| byte == 0).count();
        assert!(silence >= bytes_for_ms(350), "{silence}");
        assert_eq!(silence % FRAME_BYTES, 0);
    }

    #[test]
    fn a_wire_is_recorded_only_until_the_recording_stops() {
        let scratch = Scratch::new("wire");
        let tap = Arc::new(Tap::default());
        let input = Input::Wire(Arc::clone(&tap));
        let session = Session::start_in(&scratch.0, vec![("Cam".into(), input)]).unwrap();
        let mut sink = session.tracks[0].shared.clone();
        session.tracks[0].shared.lock().file = None;
        assert!(sink.write_all(b"late").is_err());
    }
}
