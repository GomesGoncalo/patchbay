//! Records a screen of the desktop this runs in, so run it in a throwaway one:
//!
//!     cargo test --test screen_end_to_end -- --ignored --test-threads=1
#![allow(clippy::unwrap_used)]

use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use lanaudio::relay::Status;
use lanaudio::screen::{self, Script};
use lanaudio::server::SessionId;
use lanaudio::video::backend::local_devices;
use lanaudio::video::pipeline::{Quality, VideoPipe};

fn bash(script: &Script) -> Command {
    let mut command = Command::new("bash");
    command
        .args(["-c", &script.body, "lanaudio"])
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

fn recorder() -> Command {
    let screen = local_devices()
        .screens
        .into_iter()
        .next()
        .expect("no screen was found");
    println!("recording {} ({:?})", screen.name, screen.desktop);
    bash(&screen::capture(
        screen.desktop,
        &screen.name,
        Quality::Medium,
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
    let pipe = VideoPipe::start(recorder(), decoder).unwrap();
    wait_for(&pipe, &Status::Running);
    // It keeps going even though nothing on the screen moves.
    thread::sleep(Duration::from_secs(12));
    assert_eq!(pipe.status(), Status::Running);
    drop(pipe);
    assert_nothing_left();
}

/// Needs sway, to close the window.
#[test]
#[ignore = "opens a window"]
fn closing_the_window_stops_the_wire_without_an_error() {
    let window = bash(&screen::window("lanaudio test", session()));
    let pipe = VideoPipe::start(recorder(), window)
        .unwrap()
        .into_window();
    wait_for(&pipe, &Status::Running);
    thread::sleep(Duration::from_secs(3));
    if let Ok(path) = std::env::var("LANAUDIO_TEST_SCREENSHOT") {
        assert!(Command::new("grim").arg(path).status().unwrap().success());
    }
    let closed = Command::new("swaymsg")
        .arg("[title=\"lanaudio test\"] kill")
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
