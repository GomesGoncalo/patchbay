//! Two desktops stand in for the two computers. Set `PATCHBAY_TEST_DISPLAY_A`
//! and `PATCHBAY_TEST_DISPLAY_B` to the Wayland displays of two throwaway sway
//! sessions, since their clipboards get overwritten.
#![allow(clippy::unwrap_used)]

use std::io::Write;
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use patchbay::clipboard::{self, ClipboardPipe};
use patchbay::relay::Status;
use patchbay::server::SessionId;
use patchbay::video::backend::local_script;

fn copy(display: &str, text: &str) {
    let mut wl_copy = Command::new("wl-copy")
        .env("WAYLAND_DISPLAY", display)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    wl_copy
        .stdin
        .take()
        .unwrap()
        .write_all(text.as_bytes())
        .unwrap();
    assert!(wl_copy.wait().unwrap().success());
}

fn paste(display: &str) -> String {
    let output = Command::new("wl-paste")
        .env("WAYLAND_DISPLAY", display)
        .args(["--no-newline"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(50));
    }
}

#[test]
#[ignore = "needs two throwaway desktops"]
fn text_copied_on_either_side_can_be_pasted_on_the_other() {
    let a = std::env::var("PATCHBAY_TEST_DISPLAY_A").unwrap();
    let b = std::env::var("PATCHBAY_TEST_DISPLAY_B").unwrap();
    let session = SessionId(std::process::id());
    copy(&a, "already on a");
    copy(&b, "already on b");

    let side = |display: &str| {
        let mut command = local_script(&clipboard::script(session));
        command.env("WAYLAND_DISPLAY", display);
        command
    };
    let pipe = ClipboardPipe::start(side(&a), side(&b)).unwrap();
    wait_until("both sides", || pipe.status() == Status::Running);
    thread::sleep(Duration::from_secs(1));
    assert_eq!(paste(&a), "already on a");
    assert_eq!(paste(&b), "already on b");

    copy(&a, "from a");
    wait_until("a to b", || paste(&b) == "from a");
    // Several lines, trailing newline and non-ASCII all survive.
    let awkward = "line one\nlinha dois: ção\n\n";
    copy(&b, awkward);
    wait_until("b to a", || paste(&a) == awkward);

    // Nothing bounces back and forth.
    thread::sleep(Duration::from_secs(2));
    assert_eq!(pipe.counters().frames, 2);
    assert_eq!(pipe.status(), Status::Running);

    drop(pipe);
    wait_until("the watchers to stop", || {
        let found = Command::new("pgrep")
            .args(["-f", &format!("comment={}", session.tag())])
            .output()
            .unwrap();
        found.stdout.is_empty()
    });
}
