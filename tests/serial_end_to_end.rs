//! Bytes through the real scripts. A pseudo-terminal stands in for the serial
//! hardware, so none is needed.

#![allow(clippy::unwrap_used)]

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use patchbay::capture::Timestamped;
use patchbay::domain::SessionId;
use patchbay::platform::{Current, SerialHost};
use patchbay::relay::Status;
use patchbay::serial::{Baud, SerialPipe};

const SESSION: SessionId = SessionId(3);

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn open(path: &Path) -> File {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .unwrap()
}

fn read_exactly(mut from: impl Read + Send + 'static, length: usize) -> Vec<u8> {
    let (send, receive) = std::sync::mpsc::channel();
    thread::spawn(move || {
        let mut data = vec![0; length];
        from.read_exact(&mut data).unwrap();
        let _ = send.send(data);
    });
    receive.recv_timeout(Duration::from_secs(10)).unwrap()
}

#[test]
fn bytes_flow_both_ways_and_the_virtual_port_is_removed() {
    let dir = std::env::temp_dir().join(format!("patchbay-serial-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let hardware: PathBuf = dir.join("hardware");
    let mirrored: PathBuf = dir.join("mirrored");

    // The fake hardware is itself a virtual port that this test holds.
    let mut board = Current::serial_virtual_port(hardware.to_str().unwrap(), SESSION)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    wait_until("the fake hardware", || hardware.exists());

    let pipe = SerialPipe::start(
        Current::serial_device(hardware.to_str().unwrap(), Baud::default(), SESSION),
        Current::serial_virtual_port(mirrored.to_str().unwrap(), SESSION),
    )
    .unwrap();
    wait_until("the virtual port", || mirrored.exists());
    // Give `stty` and the two `cat`s a moment to start.
    thread::sleep(Duration::from_millis(500));

    // Includes bytes a terminal would normally mangle.
    let message = b"hello\r\n\x03\x04\x00world";
    let mut program = open(&mirrored);
    program.write_all(message).unwrap();
    let at_board = read_exactly(board.stdout.take().unwrap(), message.len());
    assert_eq!(at_board, message);

    let log = dir.join("board.log");
    pipe.tap().record(
        Timestamped::new(File::create(&log).unwrap(), || "now".into()),
        log.clone(),
    );
    board.stdin.as_mut().unwrap().write_all(message).unwrap();
    assert_eq!(read_exactly(open(&mirrored), message.len()), message);
    // Only what the device said is logged, not what was sent to it.
    assert_eq!(pipe.tap().stop(), Some(log.clone()));
    assert_eq!(
        std::fs::read(&log).unwrap(),
        b"[now] hello\r\n[now] \x03\x04\x00world"
    );
    assert_eq!(pipe.status(), Status::Running);

    // Unplugging the hardware ends the wire, which removes the virtual port.
    drop(board.stdin.take());
    board.wait().unwrap();
    wait_until("the wire to fail", || pipe.status() != Status::Running);
    drop(pipe);
    let _ = std::fs::remove_dir_all(dir);
}
