//! Needs a running PulseAudio or PipeWire server:
//! `cargo test -- --ignored --test-threads=1`

#![allow(clippy::unwrap_used)]

use std::time::{Duration, Instant};

use patchbay::audio::{Audio, LocalVirtuals};
use patchbay::buffer::bytes_for_ms;
use patchbay::devices::{Virtual, VirtualKind};
use patchbay::domain::SessionId;
use patchbay::engine::Engine;
use patchbay::linux::pactl::{self, AudioServer, Label, Pactl};
use patchbay::pipeline::{Pipeline, Route};
use patchbay::platform::{AudioHost, Current};
use patchbay::preview::{Listening, Source};
use patchbay::pulse::{PulsePlayer, PulseRecorder};
use patchbay::relay::{Player, Recorder, Relay, Status, Timing};
use patchbay::virtuals::Shared;

fn virtuals() -> LocalVirtuals {
    Shared::new(Current::create_virtual)
}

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
    let speaker = pactl::create_speaker(&server, session, 0, &Label::new("test out")).unwrap();
    let mic = pactl::create_mic(&server, session, 1, &Label::new("test in")).unwrap();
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

/// The local server stands in for the other computer too.
#[test]
#[ignore = "needs an audio server with an input and an output"]
fn every_kind_of_audio_wire_runs_and_cleans_up() {
    let local = AudioServer::Local;
    let session = SessionId(std::process::id().wrapping_add(1));
    let input = pactl::list_inputs(&local).unwrap().remove(0).name;
    let output = pactl::list_outputs(&local).unwrap().remove(0).name;
    let mut pipeline = Pipeline::default();
    for route in [
        Route::SendInput { input },
        Route::ReceiveNewSpeaker {
            play_on: output.clone(),
        },
        Route::MirrorOutput {
            remote: output.clone(),
            play_on: output,
        },
    ] {
        pipeline.add(route).unwrap();
    }

    let mut engine = Engine::new(Audio::new(Some(local.clone()), session, virtuals()));
    engine.apply(&pipeline);
    std::thread::sleep(Duration::from_secs(1));
    let statuses = engine.statuses();
    drop(engine);

    for (route, status) in statuses {
        assert_eq!(status, Status::Running, "{route:?}");
    }
    assert_eq!(pactl::remove_stale(&local).unwrap(), 0, "left modules");
}

#[test]
#[ignore = "needs an audio server"]
fn the_level_meter_hears_a_tone() {
    listening_hears_a_tone(Source::Here);
}

/// The other computer's sound arrives through a forwarded socket, which to
/// patchbay looks the same as this computer's own.
#[test]
#[ignore = "needs an audio server"]
fn a_tone_is_heard_through_a_server_socket() {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap();
    let socket = AudioServer::Socket(format!("{runtime}/pulse/native").into());
    listening_hears_a_tone(|name| Source::There(socket, name));
}

fn listening_hears_a_tone(source: impl FnOnce(patchbay::domain::SourceName) -> Source) {
    let server = AudioServer::Local;
    let session = SessionId(std::process::id().wrapping_add(2));
    let speaker = pactl::create_speaker(&server, session, 0, &Label::new("meter test")).unwrap();
    let sink = speaker
        .monitor
        .as_str()
        .trim_end_matches(".monitor")
        .parse()
        .unwrap();
    let listening = Listening::start(source(speaker.monitor.clone()));
    let mut app = PulsePlayer::open(&server, &sink).unwrap();

    let tone = tone();
    let mut loudest: f64 = 0.0;
    let mut brightest = 0;
    let deadline = Instant::now() + Duration::from_secs(5);
    while (loudest < 0.5 || brightest <= 128) && Instant::now() < deadline {
        app.write(&tone).unwrap();
        loudest = loudest.max(listening.level().unwrap());
        brightest = listening
            .spectrogram(|columns| columns.iter().flatten().copied().fold(brightest, u8::max));
    }

    drop((listening, app));
    speaker.remove(&server).unwrap();
    assert!(brightest > 128, "spectrogram only reached {brightest}");
    // The tone is at -12 dB, which is 0.8 of the way up the meter.
    assert!(loudest > 0.5, "meter only reached {loudest}");
}

/// Whether `step` starts failing within a few seconds.
fn fails_soon(mut step: impl FnMut() -> Result<(), String>) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if step().is_err() {
            return true;
        }
    }
    false
}

/// The server would otherwise carry on with another device, such as the
/// microphone, without saying so.
#[test]
#[ignore = "needs an audio server"]
fn a_stream_fails_when_its_device_goes_away() {
    let server = AudioServer::Local;
    let session = SessionId(std::process::id().wrapping_add(3));
    let speaker = pactl::create_speaker(&server, session, 0, &Label::new("unplug test")).unwrap();
    let sink = speaker
        .monitor
        .as_str()
        .trim_end_matches(".monitor")
        .parse()
        .unwrap();
    let speaker_monitor = speaker.monitor.clone();
    let mut recorder = PulseRecorder::open(&server, &speaker_monitor).unwrap();
    let mut player = PulsePlayer::open(&server, &sink).unwrap();
    let mut chunk = vec![0; bytes_for_ms(10)];
    recorder.read(&mut chunk).unwrap();
    player.write(&chunk).unwrap();

    speaker.remove(&server).unwrap();

    let silence = vec![0; chunk.len()];
    assert!(
        fails_soon(|| recorder.read(&mut chunk)),
        "kept recording from something else"
    );
    assert!(
        fails_soon(|| player.write(&silence)),
        "kept playing on something else"
    );
    assert!(
        PulseRecorder::open(&server, &speaker_monitor).is_err(),
        "opened a different input instead"
    );
    assert!(
        PulsePlayer::open(&server, &sink).is_err(),
        "opened a different output instead"
    );
}

/// An input that can be unplugged and plugged back in.
fn plug_in(server: &AudioServer, master: &str, name: &str) -> String {
    let module = server
        .run(&[
            "load-module",
            "module-remap-source",
            &format!("master={master}"),
            &format!("source_name={name}"),
        ])
        .unwrap();
    module.trim().to_owned()
}

fn modules_tagged(server: &AudioServer, tag: &str) -> Vec<String> {
    let listing = server.run(&["list", "short", "modules"]).unwrap();
    listing
        .lines()
        .filter(|line| line.contains(tag))
        .map(str::to_owned)
        .collect()
}

fn wait_for_status(engine: &Engine<Audio>, wanted: impl Fn(&Status) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !wanted(&engine.statuses()[0].1) {
        assert!(Instant::now() < deadline, "{:?}", engine.statuses());
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Programs on the other computer would otherwise switch to another microphone.
#[test]
#[ignore = "needs an audio server"]
fn a_virtual_mic_stays_while_its_input_is_unplugged() {
    let server = AudioServer::Local;
    let session = SessionId(std::process::id().wrapping_add(4));
    let upstream = SessionId(std::process::id().wrapping_add(5));
    let speaker = pactl::create_speaker(&server, upstream, 0, &Label::new("source")).unwrap();
    let name = format!("replug_test_{}", std::process::id());
    let module = plug_in(&server, speaker.monitor.as_str(), &name);
    let mut pipeline = Pipeline::default();
    pipeline
        .add(Route::SendInput {
            input: name.parse().unwrap(),
        })
        .unwrap();
    let mut engine = Engine::new(Audio::new(Some(server.clone()), session, virtuals()));
    engine.apply(&pipeline);
    wait_for_status(&engine, |s| *s == Status::Running);
    let created = modules_tagged(&server, &session.tag());
    let mut now = Instant::now();
    let mut retry = |engine: &mut Engine<Audio>| {
        engine.retry_failed(now);
        now += Duration::from_secs(120);
        engine.retry_failed(now);
    };

    server.run(&["unload-module", &module]).unwrap();
    wait_for_status(&engine, |s| matches!(s, Status::Failed(_)));
    retry(&mut engine);
    wait_for_status(&engine, |s| matches!(s, Status::Failed(_)));
    let while_unplugged = modules_tagged(&server, &session.tag());

    let module = plug_in(&server, speaker.monitor.as_str(), &name);
    retry(&mut engine);
    wait_for_status(&engine, |s| *s == Status::Running);
    let after = modules_tagged(&server, &session.tag());

    drop(engine);
    server.run(&["unload-module", &module]).unwrap();
    speaker.remove(&server).unwrap();

    assert_eq!(created.len(), 2);
    assert_eq!(while_unplugged, created);
    assert_eq!(after, created);
}

/// Wires share a virtual speaker, which exists only while one of them does.
#[test]
#[ignore = "needs an audio server with an output"]
fn a_virtual_speaker_is_shared_and_goes_with_its_last_wire() {
    let server = AudioServer::Local;
    let session = SessionId(std::process::id().wrapping_add(6));
    let speaker = Virtual {
        id: 9_000_000 + std::process::id() % 1000,
        kind: VirtualKind::Speaker,
    };
    let output = pactl::list_outputs(&server).unwrap().remove(0).name;
    let into = Route::ReceiveNewSpeaker {
        play_on: speaker.sink_name().parse().unwrap(),
    };
    let on = Route::Monitor {
        input: speaker.source_name().parse().unwrap(),
        play_on: output,
    };
    let count = || modules_tagged(&server, &speaker.sink_name()).len();
    assert_eq!(count(), 0);

    let mut engine = Engine::new(Audio::new(Some(server.clone()), session, virtuals()));
    let mut pipeline = Pipeline::default();
    pipeline.add(into.clone()).unwrap();
    pipeline.add(on.clone()).unwrap();
    engine.apply(&pipeline);
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(count(), 1, "made once for both wires");

    pipeline.remove(&into);
    engine.apply(&pipeline);
    assert_eq!(count(), 1, "still used by the other wire");

    drop(engine);
    assert_eq!(count(), 0, "gone with its last wire");
}
