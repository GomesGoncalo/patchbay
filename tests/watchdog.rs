//! Runs the real watchdog script against a fake `pactl`.

// Test helpers may panic just like tests.
#![allow(clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use patchbay::domain::SessionId;
use patchbay::remote::watchdog_command;

const SESSION: SessionId = SessionId(0x1234);

/// Lists two modules of ours and one of someone else's, and logs unloads.
const FAKE_PACTL: &str = r#"#!/bin/sh
if [ "$1" = list ]; then
  printf '5\tmodule-null-sink\tsink_name=patchbay_00001234_0_feed\n'
  printf '6\tmodule-null-sink\tsink_name=patchbay_99999999_0_feed\n'
  printf '7\tmodule-remap-source\tmaster=patchbay_00001234_0_feed.monitor\n'
else
  echo "$2" >> "$FAKE_LOG"
fi
"#;

struct Watchdog {
    child: Child,
    dir: PathBuf,
}

impl Watchdog {
    fn start(name: &str) -> Self {
        let dir = env::temp_dir().join(format!("patchbay-wd-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let pactl = dir.join("pactl");
        fs::write(&pactl, FAKE_PACTL).unwrap();
        fs::set_permissions(&pactl, fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", dir.display(), env::var("PATH").unwrap());
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(watchdog_command(SESSION, Duration::from_secs(1)))
            .env("PATH", path)
            .env("FAKE_LOG", dir.join("log"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut ready = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut ready)
            .unwrap();
        assert_eq!(ready, "ready\n");
        Self { child, dir }
    }

    fn unloaded(&self) -> String {
        fs::read_to_string(self.dir.join("log")).unwrap_or_default()
    }

    fn wait(&mut self) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "watchdog did not exit");
            thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn closing_the_connection_removes_only_this_sessions_modules() {
    let mut watchdog = Watchdog::start("eof");
    drop(watchdog.child.stdin.take());
    watchdog.wait();
    assert_eq!(watchdog.unloaded(), "7\n5\n");
}

#[test]
fn heartbeats_keep_it_alive_and_silence_cleans_up() {
    let mut watchdog = Watchdog::start("timeout");
    let mut stdin = watchdog.child.stdin.take().unwrap();
    for _ in 0..5 {
        thread::sleep(Duration::from_millis(400));
        writeln!(stdin).unwrap();
    }
    assert_eq!(watchdog.unloaded(), "", "cleaned up despite heartbeats");
    watchdog.wait();
    assert_eq!(watchdog.unloaded(), "7\n5\n");
}
