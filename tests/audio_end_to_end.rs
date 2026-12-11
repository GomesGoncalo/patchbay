//! Needs a running PulseAudio or PipeWire server:
//! `cargo test -- --ignored`

use std::time::{Duration, Instant};

use lanaudio::buffer::bytes_for_ms;
use lanaudio::pulse::{PulsePlayer, PulseRecorder};
use lanaudio::relay::{Player, Recorder, Relay, Status, Timing};
use lanaudio::server::{self, AudioServer, Label, SessionId};

/// A square wave, loud enough to tell apart from silence.
fn tone() -> Vec<u8> {
    (0..bytes_for_ms(10) / 4)
        .flat_map(|frame| {
            let sample: i16 = if (frame / 48) % 2 == 0 { 8000 } else { -8000 };
            let [a, b] = sample.to_le_bytes();
            [a, b, a, b]
        })
        .collect()
}

#[test]
#[ignore = "needs an audio server"]
fn tone_travels_from_a_virtual_speaker_to_a_virtual_mic() {
    let server = AudioServer::Local;
    let session = SessionId(std::process::id());
    let speaker = server::create_speaker(&server, session, 0, &Label::new("test out")).unwrap();
    let mic = server::create_mic(&server, session, 1, &Label::new("test in")).unwrap();
    let mic_name = format!("{}1_mic", session.tag()).parse().unwrap();
    let speaker_name = speaker
        .monitor
        .as_str()
        .trim_end_matches(".monitor")
        .parse()
        .unwrap();

    let (from, record_server) = (speaker.monitor.clone(), server.clone());
    let (into, play_server) = (mic.feed.clone(), server.clone());
    let relay = Relay::start(
        Timing::default(),
        move || PulseRecorder::open(&record_server, &from),
        move || PulsePlayer::open(&play_server, &into),
    );

    let mut app = PulsePlayer::open(&server, &speaker_name).unwrap();
    let mut listener = PulseRecorder::open(&server, &mic_name).unwrap();
    let tone = tone();
    let mut heard = vec![0; tone.len()];
    let mut peak = 0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while peak < 4000 && Instant::now() < deadline {
        app.write(&tone).unwrap();
        listener.read(&mut heard).unwrap();
        peak = heard
            .as_chunks::<2>()
            .0
            .iter()
            .map(|s| i16::from_le_bytes(*s).unsigned_abs())
            .max()
            .unwrap_or(0);
    }
    let status = relay.status();

    drop((relay, app, listener));
    mic.remove(&server).unwrap();
    speaker.remove(&server).unwrap();

    assert_eq!(status, Status::Running);
    assert!(peak >= 4000, "only heard peak {peak}");
}
