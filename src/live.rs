//! The real [`Connector`]: SSH to the other computer, audio through PulseAudio,
//! video through ffmpeg and serial ports through pseudo-terminals.

use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use crate::audio::{Audio, AudioRoute, LocalVirtuals};
use crate::capture::Taps;
use crate::clipboard::ClipboardPipe;
use crate::controller::{Connector, Inventory, Link, Scan};
use crate::devices::{AudioInput, AudioOutput};
use crate::domain::SessionId;
use crate::domain::SshHost;
use crate::engine::{Backend, Engine, Running};
use crate::linux;
use crate::linux::pactl::{self, AudioServer};
use crate::lock::LockPipe;
use crate::pipeline::{Buffering, Pipeline, Route, Settings, Volume};
use crate::platform::{AudioHost, ClipboardHost, Current, LockHost, SerialHost, VideoHost};
use crate::relay::Status;
use crate::serial::{Serial, SerialDevice, SerialPipe};
use crate::ssh::{Login, Options, Session};
use crate::stats::Counters;
use crate::video::backend::Video;
use crate::video::devices::VideoDevices;
use crate::video::pipeline::VideoPipe;
use crate::virtuals::Shared;

pub struct SshConnector {
    /// Program `ssh` runs when it needs a password.
    askpass: Option<PathBuf>,
    /// Alternative to `~/.ssh/config`.
    config_file: Option<PathBuf>,
    /// Wires that stay on this computer, which run with or without a link.
    local: Engine<Audio>,
    /// This computer's virtual devices, which wires through the link share with
    /// the ones above.
    virtuals: LocalVirtuals,
    /// Where each new video or serial wire is made available for saving.
    taps: Taps,
}

impl SshConnector {
    pub fn new(askpass: Option<PathBuf>, config_file: Option<PathBuf>, taps: Taps) -> Self {
        // Local wires never use the "remote" server or create anything on it.
        let virtuals = Shared::new(Current::create_virtual);
        let audio = Audio::new(None, new_session_id(), virtuals.clone());
        Self {
            askpass,
            config_file,
            local: Engine::new(audio),
            virtuals,
            taps,
        }
    }
}

pub struct SshLink {
    // Order matters: routes are torn down while the connection still exists.
    engine: Engine<Media>,
    session: Session,
}

/// Hands each wire to whatever can carry it.
struct Media {
    taps: Taps,
    audio: Audio,
    video: Video,
    serial: Serial,
}

enum Carrier {
    Audio(AudioRoute),
    Video(VideoPipe),
    Serial(SerialPipe),
    Clipboard(ClipboardPipe),
    Lock(LockPipe),
}

impl Running for Carrier {
    fn status(&self) -> Status {
        match self {
            Self::Audio(route) => route.status(),
            Self::Video(pipe) => pipe.status(),
            Self::Serial(pipe) => pipe.status(),
            Self::Clipboard(pipe) => pipe.status(),
            Self::Lock(pipe) => pipe.status(),
        }
    }

    fn counters(&self) -> Counters {
        match self {
            Self::Audio(route) => route.counters(),
            Self::Video(pipe) => pipe.counters(),
            Self::Serial(pipe) => pipe.counters(),
            Self::Clipboard(pipe) => pipe.counters(),
            Self::Lock(pipe) => pipe.counters(),
        }
    }

    fn set_muted(&self, muted: bool) -> bool {
        // Video has to be restarted, to swap the camera for a black picture.
        match self {
            Self::Audio(route) => route.set_muted(muted),
            Self::Video(_) | Self::Serial(_) | Self::Clipboard(_) | Self::Lock(_) => false,
        }
    }

    fn set_volume(&self, volume: Volume) -> bool {
        match self {
            Self::Audio(route) => route.set_volume(volume),
            Self::Video(_) | Self::Serial(_) | Self::Clipboard(_) | Self::Lock(_) => false,
        }
    }

    fn set_buffering(&self, buffering: Buffering) -> bool {
        match self {
            Self::Audio(route) => route.set_buffering(buffering),
            Self::Video(_) | Self::Serial(_) | Self::Clipboard(_) | Self::Lock(_) => false,
        }
    }

    fn retry(&mut self, settings: Settings) -> bool {
        match self {
            Self::Audio(route) => route.retry(settings),
            Self::Video(_) | Self::Serial(_) | Self::Clipboard(_) | Self::Lock(_) => false,
        }
    }
}

impl Backend for Media {
    type Running = Carrier;

    fn start(&mut self, route: &Route, settings: Settings) -> Result<Carrier, String> {
        match route {
            Route::Monitor { .. }
            | Route::SendInput { .. }
            | Route::FeedMic { .. }
            | Route::ReceiveNewSpeaker { .. }
            | Route::MirrorOutput { .. } => self.audio.start(route, settings).map(Carrier::Audio),
            Route::SendVideo { .. } | Route::ReceiveVideo { .. } => {
                let pipe = self.video.start(route, settings)?;
                self.taps.add(route, pipe.tap());
                Ok(Carrier::Video(pipe))
            }
            Route::SendSerial { .. } | Route::ReceiveSerial { .. } => {
                let pipe = self.serial.start(route, settings.baud)?;
                self.taps.add(route, pipe.tap());
                Ok(Carrier::Serial(pipe))
            }
            Route::ShareClipboard => {
                let there = self
                    .video
                    .script_there(&linux::clipboard::script(self.video.session));
                let here = Current::clipboard(self.video.session);
                ClipboardPipe::start(here, there).map(Carrier::Clipboard)
            }
            Route::ShareLock => {
                let there = self
                    .video
                    .script_there(&linux::lock::script(self.video.session));
                let here = Current::screen_lock(self.video.session);
                LockPipe::start(here, there).map(Carrier::Lock)
            }
        }
    }
}

fn new_session_id() -> SessionId {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.subsec_nanos());
    SessionId(nanos ^ std::process::id().rotate_left(16))
}

/// A computer whose audio cannot be queried is shown as having no devices.
fn inventory(
    audio: (
        Result<Vec<AudioInput>, String>,
        Result<Vec<AudioOutput>, String>,
    ),
    video: VideoDevices,
    serial: Vec<SerialDevice>,
) -> Inventory {
    Inventory {
        inputs: audio.0.unwrap_or_default(),
        outputs: audio.1.unwrap_or_default(),
        microphones: Vec::new(),
        video,
        serial,
    }
}

fn remote_audio(
    server: &AudioServer,
) -> (
    Result<Vec<AudioInput>, String>,
    Result<Vec<AudioOutput>, String>,
) {
    (
        pactl::list_inputs(server).map_err(|e| e.to_string()),
        pactl::list_outputs(server).map_err(|e| e.to_string()),
    )
}

impl Connector for SshConnector {
    type Link = SshLink;

    fn connect(&mut self, host: &SshHost, may_ask: bool) -> Result<SshLink, String> {
        let login = match &self.askpass {
            _ if !may_ask => Login::Silent,
            Some(program) => Login::Ask(program.clone()),
            None => Login::Default,
        };
        let session = Session::open(&Options {
            host: host.clone(),
            session: new_session_id(),
            login,
            config_file: self.config_file.clone(),
        })
        .map_err(|e| e.to_string())?;
        let remote = session.audio_server();
        pactl::remove_stale(&remote).map_err(|e| e.to_string())?;
        let media = Media {
            taps: self.taps.clone(),
            audio: Audio::new(Some(remote.clone()), session.id(), self.virtuals.clone()),
            video: Video {
                shell: session.shell(),
                session: session.id(),
                remote_has_ffmpeg: session.capabilities().has_ffmpeg,
            },
            serial: Serial {
                shell: session.shell(),
                session: session.id(),
                remote_has_python3: session.capabilities().has_python3,
            },
        };
        Ok(SshLink {
            engine: Engine::new(media),
            session,
        })
    }

    fn apply_local(&mut self, pipeline: &Pipeline) {
        self.local.apply(pipeline);
    }

    fn retry_local(&mut self, now: Instant) {
        self.local.retry_failed(now);
    }

    fn local_counters(&self) -> Vec<(Route, Counters)> {
        self.local.counters()
    }

    fn local_routes(&self) -> Vec<(Route, Status)> {
        self.local.statuses()
    }

    fn local_scan(&mut self) -> Scan {
        Box::new(|| {
            let mut here = inventory(
                (Current::audio_inputs(), Current::audio_outputs()),
                Current::video_devices(),
                Current::serial_devices(),
            );
            // What this computer's speakers play can be wired on to another.
            let sounds: Vec<_> = here.outputs.iter().map(AudioOutput::sound).collect();
            here.inputs.extend(sounds);
            here
        })
    }
}

impl Link for SshLink {
    fn check(&mut self) -> Result<(), String> {
        self.session.check()
    }

    fn audio_server(&self) -> Option<AudioServer> {
        Some(self.session.audio_server())
    }

    fn scan(&self) -> Scan {
        let video = self.engine.backend().video.clone();
        let serial = self.engine.backend().serial.clone();
        let audio = self.session.audio_server();
        Box::new(move || {
            inventory(
                remote_audio(&audio),
                video.remote_devices(),
                serial.remote_devices(),
            )
        })
    }

    fn apply(&mut self, pipeline: &Pipeline) {
        self.engine.apply(pipeline);
    }

    fn retry_failed(&mut self, now: Instant) {
        self.engine.retry_failed(now);
    }

    fn counters(&self) -> Vec<(Route, Counters)> {
        self.engine.counters()
    }

    fn routes(&self) -> Vec<(Route, Status)> {
        self.engine.statuses()
    }
}
