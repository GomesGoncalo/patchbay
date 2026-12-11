//! Two `ffmpeg` processes joined by a pipe: one encodes a capture device, the
//! other decodes into a virtual camera. Whichever is on the other computer runs
//! there over SSH.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;

use crate::domain::VideoNode;
use crate::relay::Status;
use crate::remote::quote;
use crate::server::SessionId;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Quality {
    Low,
    #[default]
    Medium,
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub kbit_per_second: u32,
}

impl Quality {
    pub const ALL: [Self; 3] = [Self::Low, Self::Medium, Self::High];

    pub fn name(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|q| q.name() == name)
    }

    pub fn format(self) -> Format {
        let (width, height, kbit_per_second) = match self {
            Self::Low => (640, 480, 1_000),
            Self::Medium => (1280, 720, 4_000),
            Self::High => (1920, 1080, 8_000),
        };
        Format {
            width,
            height,
            fps: 30,
            kbit_per_second,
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

/// `ffmpeg` arguments that encode a capture device to standard output.
pub fn encode_args(
    node: VideoNode,
    mjpeg: bool,
    quality: Quality,
    session: SessionId,
) -> Vec<String> {
    let f = quality.format();
    let mut args = strings(&["-hide_banner", "-loglevel", "error", "-nostdin"]);
    args.extend(strings(&["-f", "v4l2"]));
    if mjpeg {
        args.extend(strings(&["-input_format", "mjpeg"]));
    }
    args.extend([
        "-framerate".into(),
        f.fps.to_string(),
        "-video_size".into(),
        format!("{}x{}", f.width, f.height),
        "-i".into(),
        node.to_string(),
    ]);
    args.extend(strings(&[
        "-an",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-tune",
        "zerolatency",
        "-pix_fmt",
        "yuv420p",
    ]));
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

/// `ffmpeg` arguments that decode standard input into a virtual camera.
pub fn decode_args(node: VideoNode, session: SessionId) -> Vec<String> {
    let mut args = strings(&[
        "-hide_banner",
        "-loglevel",
        "error",
        "-fflags",
        "nobuffer",
        "-flags",
        "low_delay",
        "-probesize",
        "65536",
        "-analyzeduration",
        "0",
        "-f",
        "mpegts",
        "-i",
        "-",
        "-pix_fmt",
        "yuv420p",
    ]);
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

struct Process {
    child: RefCell<Child>,
    said: LastLine,
}

impl Process {
    fn spawn(command: &mut Command) -> Result<Self, String> {
        let mut child = command
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("cannot start video: {e}"))?;
        Ok(Self {
            said: follow(child.stderr.take()),
            child: RefCell::new(child),
        })
    }

    /// Why it stopped, if it has.
    fn failure(&self) -> Option<String> {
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

/// A running video wire. Dropping it stops both processes.
pub struct VideoPipe {
    encoder: Process,
    decoder: Process,
}

impl VideoPipe {
    pub fn start(mut encoder: Command, mut decoder: Command) -> Result<Self, String> {
        let encoder = Process::spawn(encoder.stdin(Stdio::null()).stdout(Stdio::piped()))?;
        let encoded = encoder
            .child
            .borrow_mut()
            .stdout
            .take()
            .ok_or("cannot read from the video encoder")?;
        let decoder = Process::spawn(decoder.stdin(Stdio::from(encoded)).stdout(Stdio::null()))?;
        Ok(Self { encoder, decoder })
    }

    pub fn status(&self) -> Status {
        explain(self.encoder.failure(), self.decoder.failure())
    }
}

/// When one side stops, the other soon fails too; name the likely cause.
fn explain(encoder: Option<String>, decoder: Option<String>) -> Status {
    match (encoder, decoder) {
        (None, None) => Status::Running,
        // A broken pipe means the decoder went away first.
        (Some(e), Some(d)) if e.contains("Broken pipe") => {
            Status::Failed(format!("virtual camera: {d}"))
        }
        (Some(e), _) => Status::Failed(format!("capture: {e}")),
        (None, Some(d)) => Status::Failed(format!("virtual camera: {d}")),
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;

    const SESSION: SessionId = SessionId(7);

    #[test]
    fn encoder_reads_the_device_and_writes_to_stdout() {
        let args = encode_args(VideoNode(2), true, Quality::Medium, SESSION).join(" ");
        assert!(args.contains("-input_format mjpeg -framerate 30 -video_size 1280x720"));
        assert!(args.contains("-i /dev/video2"));
        assert!(args.ends_with("-metadata comment=lanaudio_00000007_ -f mpegts -"));
    }

    #[test]
    fn mjpeg_is_only_requested_when_supported() {
        let args = encode_args(VideoNode(0), false, Quality::Low, SESSION);
        assert!(!args.contains(&"-input_format".to_owned()));
    }

    #[test]
    fn decoder_writes_into_the_loopback() {
        let args = decode_args(VideoNode(9), SESSION).join(" ");
        assert!(args.ends_with("-f v4l2 /dev/video9"));
        assert!(args.contains("comment=lanaudio_00000007_"));
    }

    #[test]
    fn remote_command_quotes_every_argument() {
        let line = remote_ffmpeg(&["-i".into(), "a b".into()]);
        assert_eq!(line, "exec ffmpeg '-i' 'a b'");
    }

    #[test]
    fn blames_the_side_that_failed_first() {
        let some = |s: &str| Some(s.to_owned());
        assert_eq!(explain(None, None), Status::Running);
        assert_eq!(
            explain(some("Device busy"), some("Invalid data")),
            Status::Failed("capture: Device busy".into())
        );
        assert_eq!(
            explain(some("Broken pipe"), some("Not a loopback")),
            Status::Failed("virtual camera: Not a loopback".into())
        );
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
