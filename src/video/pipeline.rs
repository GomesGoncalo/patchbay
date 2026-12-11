//! Two `ffmpeg` processes joined by a pipe: one encodes a capture device, the
//! other decodes into a virtual camera. Whichever is on the other computer runs
//! there over SSH.

use std::io;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::capture::{self, Tap};
use crate::domain::{CapturePath, VideoNode};
use crate::process::Process;
use crate::relay::Status;
use crate::remote::quote;
use crate::server::SessionId;
use crate::stats::Counters;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Quality {
    Low,
    #[default]
    Medium,
    High,
    /// The source's own resolution, which keeps text on a screen sharp.
    Native,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    /// Width and height to scale to; `None` leaves the source's.
    pub size: Option<(u32, u32)>,
    pub fps: u32,
    pub kbit_per_second: u32,
}

impl Quality {
    pub const ALL: [Self; 4] = [Self::Low, Self::Medium, Self::High, Self::Native];

    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Native => "native",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|q| q.name() == name)
    }

    pub fn format(self) -> Format {
        let (size, kbit_per_second) = match self {
            Self::Low => (Some((640, 480)), 1_000),
            Self::Medium => (Some((1280, 720)), 4_000),
            Self::High => (Some((1920, 1080)), 8_000),
            Self::Native => (None, 20_000),
        };
        Format {
            size,
            fps: 30,
            kbit_per_second,
        }
    }
}

/// Makes `ffmpeg` report how far it has got on standard error.
pub const PROGRESS_ARGS: [&str; 3] = ["-nostats", "-progress", "pipe:2"];

/// How long a capture device may go without producing a frame.
const SILENCE_LIMIT: Duration = Duration::from_secs(10);

/// Frames encoded so far, and when that number last went up.
#[derive(Debug, Clone, Copy)]
struct Frames {
    count: u64,
    advanced: Instant,
}

impl Frames {
    fn none() -> Self {
        Self {
            count: 0,
            advanced: Instant::now(),
        }
    }

    /// Takes in a line of standard error. True if it was a progress report.
    fn read(&mut self, line: &str) -> bool {
        const KEYS: [&str; 11] = [
            "frame",
            "fps",
            "bitrate",
            "total_size",
            "out_time_us",
            "out_time_ms",
            "out_time",
            "dup_frames",
            "drop_frames",
            "speed",
            "progress",
        ];
        let Some((key, value)) = line.split_once('=') else {
            return false;
        };
        if key == "frame"
            && let Ok(count) = value.trim().parse()
            && count > self.count
        {
            *self = Self {
                count,
                advanced: Instant::now(),
            };
        }
        KEYS.contains(&key) || key.starts_with("stream_")
    }

    /// Whether video is flowing, as of `now`.
    fn status(self, now: Instant) -> Status {
        let quiet = now.saturating_duration_since(self.advanced) >= SILENCE_LIMIT;
        match (self.count, quiet) {
            (0, false) => Status::Starting,
            (0, true) => Status::Failed(
                "no video from the capture device; check its input, \
                 or remove the wire and add it again"
                    .into(),
            ),
            (_, false) => Status::Running,
            (_, true) => Status::Failed("video stopped arriving from the capture device".into()),
        }
    }
}

/// Marks a process as ours, so the cleanup watchdog can find it.
fn marker(session: SessionId) -> [String; 2] {
    ["-metadata".into(), format!("comment={}", session.tag())]
}

fn strings(words: &[&str]) -> Vec<String> {
    words.iter().map(|w| (*w).to_owned()).collect()
}

/// How every encoder compresses and labels its output.
fn output_args(quality: Quality, session: SessionId) -> Vec<String> {
    let f = quality.format();
    let mut args = strings(&[
        "-an",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-tune",
        "zerolatency",
        "-pix_fmt",
        "yuv420p",
    ]);
    let rate = format!("{}k", f.kbit_per_second);
    args.extend([
        "-b:v".into(),
        rate.clone(),
        "-maxrate".into(),
        rate,
        // A small buffer keeps the bitrate steady, and so the delay low.
        "-bufsize".into(),
        format!("{}k", f.kbit_per_second / 4),
        "-g".into(),
        f.fps.to_string(),
    ]);
    args.extend(marker(session));
    args.extend(strings(&["-f", "mpegts", "-"]));
    args
}

/// `ffmpeg` arguments that send a black picture, standing in for a muted source.
pub fn blank_args(quality: Quality, session: SessionId) -> Vec<String> {
    let f = quality.format();
    let (width, height) = f.size.unwrap_or((1280, 720));
    let mut args = strings(&["-hide_banner", "-loglevel", "error", "-nostdin"]);
    args.extend(strings(&PROGRESS_ARGS));
    args.extend([
        // Produce frames at their real rate, not as fast as possible.
        "-re".into(),
        "-f".into(),
        "lavfi".into(),
        "-i".into(),
        format!("color=black:size={width}x{height}:rate={}", f.fps),
    ]);
    args.extend(output_args(quality, session));
    args
}

/// `ffmpeg` arguments that encode a capture device to standard output.
pub fn encode_args(
    capture: &CapturePath,
    mjpeg: bool,
    quality: Quality,
    session: SessionId,
) -> Vec<String> {
    let f = quality.format();
    let mut args = strings(&["-hide_banner", "-loglevel", "error", "-nostdin"]);
    args.extend(strings(&PROGRESS_ARGS));
    args.extend(strings(&["-f", "v4l2"]));
    if mjpeg {
        args.extend(strings(&["-input_format", "mjpeg"]));
    }
    args.extend(["-framerate".into(), f.fps.to_string()]);
    // Without a size the device picks its default.
    if let Some((width, height)) = f.size {
        args.extend(["-video_size".into(), format!("{width}x{height}")]);
    }
    args.extend(["-i".into(), capture.to_string()]);
    args.extend(output_args(quality, session));
    args
}

/// The `ffmpeg` filter that flips a picture left to right.
pub const MIRROR_FILTER: &str = "hflip";

/// `ffmpeg` arguments that decode standard input into a virtual camera.
pub fn decode_args(node: VideoNode, mirror: bool, session: SessionId) -> Vec<String> {
    let mut args = strings(&[
        "-hide_banner",
        "-loglevel",
        "error",
        "-fflags",
        "nobuffer",
        "-flags",
        "low_delay",
        // Small, because a still screen produces very little to probe.
        "-probesize",
        "4096",
        "-analyzeduration",
        "0",
        "-f",
        "mpegts",
        "-i",
        "-",
        "-pix_fmt",
        "yuv420p",
    ]);
    if mirror {
        args.extend(strings(&["-vf", MIRROR_FILTER]));
    }
    args.extend(marker(session));
    args.extend(["-f".into(), "v4l2".into(), node.to_string()]);
    args
}

/// The remote command line running `ffmpeg` with `args`.
pub fn remote_ffmpeg(args: &[String]) -> String {
    args.iter().fold("exec ffmpeg".to_owned(), |line, arg| {
        format!("{line} {}", quote(arg))
    })
}

/// A running video wire. Dropping it stops both processes.
pub struct VideoPipe {
    encoder: Process,
    decoder: Process,
    frames: Arc<Mutex<Frames>>,
    /// The decoder is a window, which the user may close.
    window: bool,
    tap: Arc<Tap>,
}

impl VideoPipe {
    pub fn start(mut encoder: Command, mut decoder: Command) -> Result<Self, String> {
        let frames = Arc::new(Mutex::new(Frames::none()));
        let progress = Arc::clone(&frames);
        let encoder = Process::spawn_watching(
            encoder.stdin(Stdio::null()).stdout(Stdio::piped()),
            move |line| {
                progress
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .read(line)
            },
        )?;
        let encoded = encoder
            .take_stdout()
            .ok_or("cannot read from the video encoder")?;
        let (from_tap, to_decoder) = io::pipe().map_err(|e| format!("cannot make a pipe: {e}"))?;
        // The command is dropped by the end of this function, closing its copy
        // of the reading end.
        let decoder = Process::spawn(decoder.stdin(from_tap).stdout(Stdio::null()))?;
        let tap = Arc::new(Tap::default());
        capture::forward(encoded, to_decoder, Arc::clone(&tap));
        Ok(Self {
            encoder,
            decoder,
            frames,
            window: false,
            tap,
        })
    }

    pub fn counters(&self) -> Counters {
        Counters {
            bytes: self.tap.total(),
            frames: self
                .frames
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .count,
            ..Counters::default()
        }
    }

    /// Where the video passing through can be saved from.
    pub fn tap(&self) -> &Arc<Tap> {
        &self.tap
    }

    /// Says that the decoder is a window, so closing it is not a failure.
    pub fn into_window(mut self) -> Self {
        self.window = true;
        self
    }

    pub fn status(&self) -> Status {
        let frames = *self.frames.lock().unwrap_or_else(PoisonError::into_inner);
        let (encoder, decoder) = (self.encoder.failure(), self.decoder.failure());
        if self.window && self.decoder.succeeded() && closed_by_user(encoder.as_deref()) {
            return Status::Stopped;
        }
        explain(encoder, decoder).unwrap_or_else(|| frames.status(Instant::now()))
    }
}

/// A window also ends successfully when the video stops, so look at why the
/// encoder stopped, if it has: closing the window only breaks its pipe.
fn closed_by_user(encoder: Option<&str>) -> bool {
    encoder.is_none_or(|why| why.contains("Broken pipe"))
}

/// When one side stops, the other soon fails too; name the likely cause.
/// `None` while both are still running.
fn explain(encoder: Option<String>, decoder: Option<String>) -> Option<Status> {
    let why = match (encoder, decoder) {
        (None, None) => return None,
        // A broken pipe means the decoder went away first.
        (Some(e), Some(d)) if e.contains("Broken pipe") => format!("virtual camera: {d}"),
        (Some(e), _) => format!("capture: {e}"),
        (None, Some(d)) => format!("virtual camera: {d}"),
    };
    Some(Status::Failed(why))
}

#[cfg(test)]
mod tests {
    use std::thread;
    use std::time::{Duration, Instant};

    use super::*;

    const SESSION: SessionId = SessionId(7);

    fn capture(number: u32) -> CapturePath {
        VideoNode(number).to_string().parse().unwrap()
    }

    #[test]
    fn encoder_reads_the_device_and_writes_to_stdout() {
        let args = encode_args(&capture(2), true, Quality::Medium, SESSION).join(" ");
        assert!(args.contains("-input_format mjpeg -framerate 30 -video_size 1280x720"));
        assert!(args.contains("-i /dev/video2"));
        assert!(args.ends_with("-metadata comment=patchbay_00000007_ -f mpegts -"));
    }

    #[test]
    fn mjpeg_is_only_requested_when_supported() {
        let args = encode_args(&capture(0), false, Quality::Low, SESSION);
        assert!(!args.contains(&"-input_format".to_owned()));
    }

    #[test]
    fn native_quality_leaves_the_size_to_the_device() {
        let args = encode_args(&capture(0), false, Quality::Native, SESSION);
        assert!(!args.contains(&"-video_size".to_owned()));
    }

    #[test]
    fn a_blank_source_touches_no_device() {
        let args = blank_args(Quality::Low, SESSION).join(" ");
        assert!(args.contains("-re -f lavfi -i color=black:size=640x480:rate=30"));
        assert!(!args.contains("v4l2"));
        assert!(args.ends_with("-f mpegts -"));
    }

    #[test]
    fn decoder_writes_into_the_loopback() {
        let args = decode_args(VideoNode(9), false, SESSION).join(" ");
        assert!(args.ends_with("-f v4l2 /dev/video9"));
        assert!(args.contains("comment=patchbay_00000007_"));
        assert!(!args.contains("hflip"));
    }

    #[test]
    fn mirroring_flips_while_decoding() {
        let args = decode_args(VideoNode(9), true, SESSION).join(" ");
        assert!(args.contains("-vf hflip"));
    }

    #[test]
    fn remote_command_quotes_every_argument() {
        let line = remote_ffmpeg(&["-i".into(), "a b".into()]);
        assert_eq!(line, "exec ffmpeg '-i' 'a b'");
    }

    #[test]
    fn blames_the_side_that_failed_first() {
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(explain(None, None), None);
        assert_eq!(
            explain(some("Device busy"), some("Invalid data")),
            Some(Status::Failed("capture: Device busy".into()))
        );
        assert_eq!(
            explain(some("Broken pipe"), some("Not a loopback")),
            Some(Status::Failed("virtual camera: Not a loopback".into()))
        );
    }

    #[test]
    fn closing_a_window_is_told_apart_from_the_video_ending() {
        assert!(closed_by_user(None));
        assert!(closed_by_user(Some(
            "av_interleaved_write_frame(): Broken pipe"
        )));
        assert!(!closed_by_user(Some("No such output")));
    }

    #[test]
    fn a_wire_is_only_running_once_frames_arrive() {
        let mut frames = Frames::none();
        let start = frames.advanced;
        assert_eq!(frames.status(start), Status::Starting);
        assert!(frames.read("frame=0"));
        assert_eq!(frames.status(start), Status::Starting);
        assert!(matches!(
            frames.status(start + SILENCE_LIMIT),
            Status::Failed(why) if why.starts_with("no video")
        ));
        assert!(frames.read("frame=12"));
        assert_eq!(frames.status(frames.advanced), Status::Running);
    }

    #[test]
    fn frames_that_stop_arriving_are_noticed() {
        let mut frames = Frames::none();
        frames.read("frame=5");
        let last = frames.advanced;
        // Repeating the same count is not progress.
        frames.read("frame=5");
        assert_eq!(frames.advanced, last);
        assert!(matches!(
            frames.status(last + SILENCE_LIMIT),
            Status::Failed(why) if why.starts_with("video stopped")
        ));
    }

    #[test]
    fn progress_reports_are_told_apart_from_errors() {
        let mut frames = Frames::none();
        for line in ["fps=30.0", "stream_0_0_q=23.0", "progress=continue"] {
            assert!(frames.read(line), "{line}");
        }
        for line in ["Device or resource busy", "option x=1 not found"] {
            assert!(!frames.read(line), "{line}");
        }
    }

    #[test]
    fn a_failing_encoder_is_reported() {
        let mut encoder = Command::new("sh");
        encoder.args(["-c", "echo no camera >&2; exit 1"]);
        let mut decoder = Command::new("sleep");
        decoder.arg("5");
        let pipe = VideoPipe::start(encoder, decoder).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while pipe.status() != Status::Failed("capture: no camera".into()) {
            assert!(Instant::now() < deadline, "{:?}", pipe.status());
            thread::sleep(Duration::from_millis(10));
        }
    }
}
