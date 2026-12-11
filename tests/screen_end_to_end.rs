//! Records a screen of the desktop this runs in, so run it in a throwaway one:
//!
//!     cargo test --test screen_end_to_end -- --ignored --test-threads=1
#![allow(clippy::unwrap_used)]

use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use patchbay::domain::SessionId;
use patchbay::linux::screen;
use patchbay::platform::{Current, VideoHost};
use patchbay::relay::Status;
use patchbay::remote::Script;
use patchbay::video::pipeline::{Quality, VideoPipe};

fn bash(script: &Script) -> Command {
    let mut command = Command::new("bash");
    command
        .args(["-c", &script.body, "patchbay"])
        .args(&script.args);
    command
}

fn session() -> SessionId {
    SessionId(std::process::id())
}

/// Processes carrying this test's cleanup tag.
fn running() -> String {
    let output = Command::new("pgrep")
        .args(["-af", &format!("comment={}", session().tag())])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(|line| line.chars().take(100).collect::<String>() + "\n")
        .collect()
}

fn recorder(quality: Quality) -> Command {
    let screen = Current::video_devices().screens.into_iter().next().unwrap();
    println!("recording {} ({:?})", screen.name, screen.desktop);
    bash(&screen::capture(
        screen.desktop,
        &screen.name,
        quality,
        session(),
    ))
}

fn wait_for(pipe: &VideoPipe, wanted: &Status) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while pipe.status() != *wanted {
        assert!(Instant::now() < deadline, "{:?}", pipe.status());
        thread::sleep(Duration::from_millis(100));
    }
}

fn assert_nothing_left() {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !running().is_empty() {
        assert!(Instant::now() < deadline, "still running:\n{}", running());
        thread::sleep(Duration::from_millis(100));
    }
}

#[test]
#[ignore = "records the screen"]
fn a_screen_can_be_recorded_and_nothing_stays_behind() {
    let mut decoder = Command::new("ffmpeg");
    decoder
        .args(["-loglevel", "error", "-probesize", "4096", "-f", "mpegts"])
        .args(["-i", "-", "-f", "null", "-"])
        .stderr(Stdio::null());
    let pipe = VideoPipe::start(recorder(Quality::Medium), decoder).unwrap();
    wait_for(&pipe, &Status::Running);
    // It keeps going even though nothing on the screen moves.
    thread::sleep(Duration::from_secs(12));
    assert_eq!(pipe.status(), Status::Running);
    drop(pipe);
    assert_nothing_left();
}

/// Both test desktops are 1920x1080.
#[test]
#[ignore = "records the screen"]
fn native_quality_keeps_the_screens_resolution() {
    let file = std::env::temp_dir().join(format!("patchbay-native-{}.ts", std::process::id()));
    let mut decoder = Command::new("ffmpeg");
    decoder
        .args(["-loglevel", "error", "-probesize", "4096", "-f", "mpegts"])
        .args(["-i", "-", "-c", "copy"])
        // The decoder is killed, so nothing may be left in its buffers.
        .args(["-flush_packets", "1", "-f", "mpegts", "-y"])
        .arg(&file);
    let pipe = VideoPipe::start(recorder(Quality::Native), decoder).unwrap();
    wait_for(&pipe, &Status::Running);
    thread::sleep(Duration::from_secs(4));
    drop(pipe);
    let probe = Command::new("ffprobe")
        .args(["-v", "error", "-show_entries", "stream=width,height"])
        .args(["-of", "csv=p=0"])
        .arg(&file)
        .output()
        .unwrap();
    std::fs::remove_file(file).unwrap();
    let size = String::from_utf8_lossy(&probe.stdout);
    assert!(size.starts_with("1920,1080"), "{size:?}");
    assert_nothing_left();
}

/// Needs sway, to close the window.
#[test]
#[ignore = "opens a window"]
fn closing_the_window_stops_the_wire_without_an_error() {
    let window = bash(&screen::window("patchbay test", true, session()));
    let pipe = VideoPipe::start(recorder(Quality::Medium), window)
        .unwrap()
        .into_window();
    wait_for(&pipe, &Status::Running);
    thread::sleep(Duration::from_secs(3));
    if let Ok(path) = std::env::var("PATCHBAY_TEST_SCREENSHOT") {
        assert!(Command::new("grim").arg(path).status().unwrap().success());
    }
    let closed = Command::new("swaymsg")
        .arg("[title=\"patchbay test\"] kill")
        .status()
        .unwrap();
    assert!(closed.success());
    wait_for(&pipe, &Status::Stopped);
    // Still stopped, not failed, once the recorder has noticed too.
    thread::sleep(Duration::from_secs(2));
    assert_eq!(pipe.status(), Status::Stopped);
    drop(pipe);
    assert_nothing_left();
}
