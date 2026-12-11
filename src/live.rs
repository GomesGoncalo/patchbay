//! The real [`Connector`]: SSH to the other computer, audio through PulseAudio
//! and video through ffmpeg.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::audio::{Audio, AudioRoute};
use crate::controller::{Connector, Inventory, Link};
use crate::domain::SshHost;
use crate::engine::{Backend, Engine, Running};
use crate::pipeline::{Pipeline, Route, Settings};
use crate::relay::Status;
use crate::server::{self, AudioServer, SessionId};
use crate::ssh::{Options, Session};
use crate::video::backend::{self, Video};
use crate::video::devices::VideoDevices;
use crate::video::pipeline::VideoPipe;

pub struct SshConnector {
    /// Program `ssh` runs when it needs a password.
    pub askpass: Option<PathBuf>,
    /// Alternative to `~/.ssh/config`.
    pub config_file: Option<PathBuf>,
}

pub struct SshLink {
    // Order matters: routes are torn down while the connection still exists.
    engine: Engine<Media>,
    session: Session,
}

/// Hands each wire to whatever can carry it.
struct Media {
    audio: Audio,
    video: Video,
}

enum Carrier {
    Audio(AudioRoute),
    Video(VideoPipe),
}

impl Running for Carrier {
    fn status(&self) -> Status {
        match self {
            Self::Audio(route) => route.status(),
            Self::Video(pipe) => pipe.status(),
        }
    }
}

impl Backend for Media {
    type Running = Carrier;

    fn start(&mut self, route: &Route, settings: Settings) -> Result<Carrier, String> {
        match route {
            Route::SendInput { .. }
            | Route::ReceiveNewSpeaker { .. }
            | Route::MirrorOutput { .. } => self.audio.start(route, settings).map(Carrier::Audio),
            Route::SendVideo { .. } | Route::ReceiveVideo { .. } => self
                .video
                .start(route, settings.quality)
                .map(Carrier::Video),
        }
    }
}

fn new_session_id() -> SessionId {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.subsec_nanos());
    SessionId(nanos ^ std::process::id().rotate_left(16))
}

/// A server that cannot be queried is shown as having no devices.
fn inventory(server: &AudioServer, video: VideoDevices) -> Inventory {
    Inventory {
        inputs: server::list_inputs(server).unwrap_or_default(),
        outputs: server::list_outputs(server).unwrap_or_default(),
        video,
    }
}

impl Connector for SshConnector {
    type Link = SshLink;

    fn connect(&mut self, host: &SshHost) -> Result<SshLink, String> {
        let session = Session::open(&Options {
            host: host.clone(),
            session: new_session_id(),
            askpass: self.askpass.clone(),
            config_file: self.config_file.clone(),
        })
        .map_err(|e| e.to_string())?;
        let remote = session.audio_server();
        server::remove_stale(&remote).map_err(|e| e.to_string())?;
        let media = Media {
            audio: Audio::new(AudioServer::Local, remote, session.id()),
            video: Video {
                shell: session.shell(),
                session: session.id(),
                remote_has_ffmpeg: session.capabilities().has_ffmpeg,
            },
        };
        Ok(SshLink {
            engine: Engine::new(media),
            session,
        })
    }

    fn local_inventory(&mut self) -> Inventory {
        inventory(&AudioServer::Local, backend::local_devices())
    }
}

impl Link for SshLink {
    fn check(&mut self) -> Result<(), String> {
        self.session.check()
    }

    fn remote_inventory(&mut self) -> Inventory {
        let video = self.engine.backend().video.remote_devices();
        inventory(&self.session.audio_server(), video)
    }

    fn apply(&mut self, pipeline: &Pipeline) {
        self.engine.apply(pipeline);
    }

    fn routes(&self) -> Vec<(Route, Status)> {
        self.engine.statuses()
    }
}
