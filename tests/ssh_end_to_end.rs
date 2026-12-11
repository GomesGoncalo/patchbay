//! Needs an SSH server whose host has a running audio server. Point
//! `LANAUDIO_TEST_SSH_CONFIG` at an ssh config defining the host `lanaudio-test`.

#![allow(clippy::unwrap_used)]

use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use lanaudio::server::{self, Label, SessionId};
use lanaudio::ssh::{Options, Session};

fn options() -> Options {
    let config = std::env::var_os("LANAUDIO_TEST_SSH_CONFIG").unwrap();
    Options {
        host: "lanaudio-test".parse().unwrap(),
        session: SessionId(std::process::id()),
        askpass: None,
        config_file: Some(PathBuf::from(config)),
    }
}

#[test]
#[ignore = "needs an SSH server"]
fn devices_created_over_ssh_vanish_on_disconnect() {
    let options = options();
    let mut session = Session::open(&options).unwrap();
    let remote = session.audio_server();
    assert!(!server::list_outputs(&remote).unwrap().is_empty());
    let _mic = server::create_mic(&remote, session.id(), 0, &Label::new("ssh test")).unwrap();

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
