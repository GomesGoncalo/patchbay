//! Needs an SSH server whose host has a running audio server. Point
//! `PATCHBAY_TEST_SSH_CONFIG` at an ssh config defining the host `patchbay-test`.

#![allow(clippy::unwrap_used)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use patchbay::domain::SessionId;
use patchbay::linux::pactl::{self, Label};
use patchbay::linux::serial;
use patchbay::platform::{Current, SerialHost};
use patchbay::serial::{Baud, SerialPipe};
use patchbay::ssh::{Login, Options, Session};

fn options() -> Options {
    let config = std::env::var_os("PATCHBAY_TEST_SSH_CONFIG").unwrap();
    Options {
        host: "patchbay-test".parse().unwrap(),
        session: SessionId(std::process::id()),
        login: Login::Default,
        config_file: Some(PathBuf::from(config)),
    }
}

fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !path.exists() {
        assert!(Instant::now() < deadline, "{path:?} never appeared");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
#[ignore = "needs an SSH server"]
fn devices_created_over_ssh_vanish_on_disconnect() {
    let options = options();
    let mut session = Session::open(&options).unwrap();
    let remote = session.audio_server();
    assert!(!pactl::list_outputs(&remote).unwrap().is_empty());
    let _mic = pactl::create_mic(&remote, session.id(), 0, &Label::new("ssh test")).unwrap();

    // Longer than the watchdog's patience: heartbeats must be keeping it alive.
    thread::sleep(Duration::from_secs(13));
    session.check().unwrap();
    drop(session);

    let listing = std::process::Command::new("pactl")
        .args(["list", "short", "modules"])
        .output()
        .unwrap();
    let listing = String::from_utf8_lossy(&listing.stdout);
    assert!(!listing.contains(&options.session.tag()), "{listing}");
}

/// The scripts must survive being quoted through SSH. A pseudo-terminal made
/// over SSH stands in for the serial hardware, then the real wire opens it.
#[test]
#[ignore = "needs an SSH server"]
fn serial_scripts_work_over_ssh() {
    let mut options = options();
    options.session = SessionId(std::process::id().wrapping_add(1));
    let session = Session::open(&options).unwrap();
    let dir = std::env::temp_dir().join(format!("patchbay-ssh-serial-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (there, here) = (dir.join("there"), dir.join("here"));

    let mut fake_hardware = session
        .shell()
        .command(&serial::remote_virtual_port(
            there.to_str().unwrap(),
            session.id(),
        ))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for(&there);
    let wire = SerialPipe::start(
        Current::serial_device(there.to_str().unwrap(), Baud::default(), session.id()),
        Current::serial_virtual_port(here.to_str().unwrap(), session.id()),
    )
    .unwrap();
    wait_for(&here);
    thread::sleep(Duration::from_millis(500));

    std::fs::OpenOptions::new()
        .write(true)
        .open(&here)
        .unwrap()
        .write_all(b"ping")
        .unwrap();
    let mut received = [0; 4];
    fake_hardware
        .stdout
        .take()
        .unwrap()
        .read_exact(&mut received)
        .unwrap();
    assert_eq!(&received, b"ping");

    drop(wire);
    // Disconnecting must kill what was started over there.
    drop(session);
    let deadline = Instant::now() + Duration::from_secs(10);
    while fake_hardware.try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "left a process running");
        thread::sleep(Duration::from_millis(50));
    }
    assert!(!there.exists(), "left the virtual port behind");
    let _ = std::fs::remove_dir_all(dir);
}
