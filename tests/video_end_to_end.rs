//! Needs ffmpeg with libx264: `cargo test -- --ignored`
//!
//! A test pattern stands in for the camera and a file for the virtual camera, so no video hardware or kernel module is needed.

#![allow(clippy::unwrap_used)]

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use lanaudio::server::SessionId;
use lanaudio::video::pipeline::{Quality, VideoPipe, decode_args, encode_args};

/// The arguments from `-an` on, which do the encoding, without the camera input.
fn encoder() -> Command {
    let args = encode_args(
        lanaudio::domain::VideoNode(0),
        false,
        Quality::Low,
        SessionId(1),
    );
    let output_options = args.iter().position(|a| a == "-an").unwrap();
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-loglevel", "error", "-f", "lavfi"]);
    command.args(["-i", "testsrc=size=640x480:rate=30:duration=2"]);
    command.args(&args[output_options..]);
    command
}

/// The real decoder, with its virtual camera swapped for a list of frames.
fn decoder(frames: &Path) -> Command {
    let mut args = decode_args(lanaudio::domain::VideoNode(0), SessionId(1));
    args.truncate(args.len() - 3);
    let mut command = Command::new("ffmpeg");
    command.args(args).args(["-f", "framemd5"]).arg(frames);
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
    let frames = std::env::temp_dir().join(format!("lanaudio-frames-{}", std::process::id()));
    let _pipe = VideoPipe::start(encoder(), decoder(&frames)).unwrap();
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
