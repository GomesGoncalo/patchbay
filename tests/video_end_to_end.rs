//! Needs ffmpeg with libx264: `cargo test -- --ignored`
//!
//! A test pattern stands in for the camera and a file for the virtual camera, so no video hardware or kernel module is needed.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use patchbay::capture;
use patchbay::domain::SessionId;
use patchbay::domain::VideoNode;
use patchbay::linux::video::{decode_args, encode_args};
use patchbay::relay::Status;
use patchbay::video::pipeline::{PROGRESS_ARGS, Quality, VideoPipe, blank_args};

/// The real encoder's settings applied to `seconds` of a test pattern.
fn encoder(seconds: u32, pace: &[&str]) -> Command {
    let camera = "/dev/video0".parse().unwrap();
    let args = encode_args(&camera, false, Quality::Low, SessionId(1));
    let output_options = args.iter().position(|a| a == "-an").unwrap();
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-loglevel", "error"]);
    command.args(PROGRESS_ARGS);
    command.args(pace).args(["-f", "lavfi", "-i"]);
    command.arg(format!("testsrc=size=640x480:rate=30:duration={seconds}"));
    command.args(&args[output_options..]);
    command
}

/// The real decoder, with its virtual camera swapped for a list of frames.
fn decoder(frames: &Path) -> Command {
    let mut args = decode_args(VideoNode(0), false, SessionId(1));
    args.truncate(args.len() - 3);
    let mut command = Command::new("ffmpeg");
    // Write each frame at once, so an endless source can be counted too.
    command
        .args(args)
        .args(["-flush_packets", "1", "-f", "framemd5"])
        .arg(frames);
    command
}

fn count(frames: &Path) -> usize {
    std::fs::read_to_string(frames)
        .unwrap_or_default()
        .lines()
        .filter(|line| !line.starts_with('#'))
        .count()
}

#[test]
#[ignore = "needs ffmpeg"]
fn frames_from_the_encoder_come_out_of_the_decoder() {
    let frames = std::env::temp_dir().join(format!("patchbay-frames-{}", std::process::id()));
    let _pipe = VideoPipe::start(encoder(2, &[]), decoder(&frames)).unwrap();
    // Two seconds at 30 fps is 60 frames. Up to a second is deliberately thrown
    // away while probing, so that live video does not start out delayed.
    let deadline = Instant::now() + Duration::from_secs(20);
    while count(&frames) < 25 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    let decoded = count(&frames);
    let _ = std::fs::remove_file(&frames);
    assert!(decoded >= 25, "only {decoded} frames");
}

#[test]
#[ignore = "needs ffmpeg"]
fn a_hidden_source_still_sends_frames() {
    let frames = std::env::temp_dir().join(format!("patchbay-blank-{}", std::process::id()));
    let mut blank = Command::new("ffmpeg");
    blank.args(blank_args(Quality::Low, SessionId(1)));
    let pipe = VideoPipe::start(blank, decoder(&frames)).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while count(&frames) < 25 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(count(&frames) >= 25);
    assert_eq!(pipe.status(), Status::Running);
    let _ = std::fs::remove_file(&frames);
}

#[test]
#[ignore = "needs ffmpeg"]
fn a_running_wire_can_be_recorded_and_screenshotted() {
    let dir = std::env::temp_dir().join(format!("patchbay-capture-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (clip, picture) = (dir.join("clip.ts"), dir.join("shot.png"));
    let pipe = VideoPipe::start(encoder(30, &["-re"]), decoder(&dir.join("frames"))).unwrap();
    pipe.tap()
        .record(std::fs::File::create(&clip).unwrap(), clip.clone());
    std::thread::sleep(Duration::from_secs(4));
    capture::save_last_frame(pipe.tap().recent(), &picture).unwrap();
    assert_eq!(pipe.tap().stop(), Some(clip.clone()));
    drop(pipe);

    let size = |file: &Path| {
        let probe = Command::new("ffprobe")
            .args(["-v", "error", "-show_entries", "stream=width,height"])
            .args(["-of", "csv=p=0"])
            .arg(file)
            .output()
            .unwrap();
        String::from_utf8_lossy(&probe.stdout).into_owned()
    };
    assert!(size(&picture).starts_with("640,480"));
    let mp4 = capture::to_mp4(clip.clone());
    assert_eq!(mp4, dir.join("clip.mp4"));
    assert!(size(&mp4).starts_with("640,480"));
    assert!(!clip.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

/// Set `PATCHBAY_TEST_LOOPBACK=/dev/videoN` to an unused v4l2loopback device.
#[test]
#[ignore = "needs a v4l2loopback device"]
fn video_can_be_read_back_from_a_virtual_camera() {
    let node: VideoNode = std::env::var("PATCHBAY_TEST_LOOPBACK")
        .unwrap()
        .parse()
        .unwrap();
    // `-re` runs the pattern at real speed so there is time to look at it.
    let source = encoder(15, &["-re"]);
    let mut sink = Command::new("ffmpeg");
    sink.args(decode_args(node, true, SessionId(1)));
    let pipe = VideoPipe::start(source, sink).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    let status = pipe.status();

    let frame = Command::new("timeout")
        .args(["10", "ffmpeg", "-hide_banner", "-loglevel", "error"])
        .args(["-f", "v4l2", "-i", &node.to_string()])
        .args(["-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "gray", "-"])
        .output()
        .unwrap();

    assert_eq!(status, Status::Running);
    assert_eq!(frame.stdout.len(), 640 * 480, "{:?}", frame.stderr);
    assert!(frame.stdout.iter().any(|&p| p > 128), "frame is black");
}
