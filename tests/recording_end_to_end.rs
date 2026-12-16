//! Needs `ffmpeg`, and no devices: the camera and microphone are made up.
//! `cargo test --test recording_end_to_end -- --ignored`

#![allow(clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::process::Command;
use std::thread;
use std::time::Duration;

use patchbay::recording::{Input, Session};
use patchbay::relay::Recorder;
use patchbay::video::pipeline::VideoPipe;

/// Audio at its real speed.
struct Microphone;

impl Recorder for Microphone {
    fn read(&mut self, buf: &mut [u8]) -> Result<(), String> {
        thread::sleep(Duration::from_millis(10));
        buf.fill(7);
        Ok(())
    }
}

/// A camera that takes two seconds to produce its first frame.
fn slow_camera() -> Command {
    let mut command = Command::new("sh");
    command.args([
        "-c",
        "sleep 2; exec ffmpeg -hide_banner -loglevel error -nostdin -re \
         -f lavfi -i testsrc=size=320x240:rate=30 \
         -c:v libx264 -preset ultrafast -tune zerolatency -pix_fmt yuv420p -g 30 -f mpegts -",
    ]);
    command
}

fn probe(path: &Path, entry: &str) -> f64 {
    let output = Command::new("ffprobe")
        .args(["-v", "error", "-of", "csv=p=0", "-show_entries", entry])
        .arg(path)
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    text.trim().trim_end_matches(',').parse().unwrap()
}

fn stream_start(path: &Path, stream: &str) -> f64 {
    let output = Command::new("ffprobe")
        .args(["-v", "error", "-of", "csv=p=0", "-select_streams", stream])
        .args(["-show_entries", "stream=start_time"])
        .arg(path)
        .output()
        .unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    text.trim().trim_end_matches(',').parse().unwrap()
}

#[test]
#[ignore = "needs ffmpeg"]
fn devices_that_start_at_different_times_share_a_clock() {
    let parent = std::env::temp_dir().join(format!("patchbay-recording-{}", std::process::id()));
    let inputs = vec![
        ("Camera".to_owned(), Input::encoder(|| Ok(slow_camera()))),
        ("Microphone".to_owned(), Input::audio(|| Ok(Microphone))),
    ];
    let session = Session::start_in(&parent, inputs).unwrap();
    thread::sleep(Duration::from_secs(7));
    assert_eq!(session.problems(), []);
    let outcome = session.finish();
    assert_eq!(outcome.failed, []);

    let video = outcome.directory.join("Camera.mkv");
    let audio = outcome.directory.join("Microphone.flac");
    let merged = outcome.directory.join("merged.mkv");
    assert_eq!(
        outcome.saved,
        [video.clone(), audio.clone(), merged.clone()]
    );
    assert_eq!(fs::read_dir(&outcome.directory).unwrap().count(), 3);

    let video_starts = probe(&video, "format=start_time");
    let audio_length = probe(&audio, "format=duration");
    let merged_video_starts = stream_start(&merged, "v:0");
    let merged_audio_starts = stream_start(&merged, "a:0");
    fs::remove_dir_all(parent).unwrap();
    assert!(
        (merged_video_starts - video_starts).abs() < 0.1,
        "video at {video_starts} alone but {merged_video_starts} merged"
    );
    assert!(
        merged_audio_starts.abs() < 0.1,
        "audio at {merged_audio_starts}"
    );
    assert!(
        (1.8..3.5).contains(&video_starts),
        "video at {video_starts}"
    );
    assert!(
        (6.3..8.0).contains(&audio_length),
        "audio for {audio_length}"
    );
}

#[test]
#[ignore = "needs ffmpeg"]
fn a_camera_on_a_wire_is_recorded_without_disturbing_the_wire() {
    let mut camera = Command::new("ffmpeg");
    camera.args([
        "-hide_banner",
        "-loglevel",
        "error",
        "-nostdin",
        "-re",
        "-f",
        "lavfi",
        "-i",
        "testsrc=size=320x240:rate=30",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-tune",
        "zerolatency",
        "-pix_fmt",
        "yuv420p",
        "-g",
        "30",
        "-f",
        "mpegts",
        "-",
    ]);
    let mut far_side = Command::new("sh");
    far_side.args(["-c", "exec cat >/dev/null"]);
    let wire = VideoPipe::start(camera, far_side).unwrap();
    // Join well after the stream began, between two keyframes.
    thread::sleep(Duration::from_millis(2500));

    let parent = std::env::temp_dir().join(format!("patchbay-wire-{}", std::process::id()));
    let input = Input::Wire(wire.tap().clone());
    let session = Session::start_in(&parent, vec![("Camera".to_owned(), input)]).unwrap();
    thread::sleep(Duration::from_secs(5));
    let outcome = session.finish();
    assert_eq!(outcome.failed, []);

    let length = probe(&outcome.directory.join("Camera.mkv"), "format=duration");
    let before = wire.tap().total();
    thread::sleep(Duration::from_secs(2));
    let after = wire.tap().total();
    fs::remove_dir_all(parent).unwrap();
    assert!(length > 2.5, "only {length} s were recorded");
    assert!(after > before, "the wire stopped carrying video");
}
