//! The real [`Connector`]: SSH to the other computer, audio through PulseAudio.

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::audio::Audio;
use crate::controller::{Connector, Inventory, Link};
use crate::domain::SshHost;
use crate::engine::Engine;
use crate::pipeline::{Pipeline, Route};
use crate::relay::Status;
use crate::server::{self, AudioServer, SessionId};
use crate::ssh::{Options, Session};

pub struct SshConnector {
    /// Program `ssh` runs when it needs a password.
    pub askpass: Option<PathBuf>,
    /// Alternative to `~/.ssh/config`.
    pub config_file: Option<PathBuf>,
}

pub struct SshLink {
    // Order matters: routes are torn down while the connection still exists.
    engine: Engine<Audio>,
    session: Session,
}

fn new_session_id() -> SessionId {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.subsec_nanos());
    SessionId(nanos ^ std::process::id().rotate_left(16))
}

/// A server that cannot be queried is shown as having no devices.
fn inventory(server: &AudioServer) -> Inventory {
    Inventory {
        inputs: server::list_inputs(server).unwrap_or_default(),
        outputs: server::list_outputs(server).unwrap_or_default(),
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
        let audio = Audio::new(AudioServer::Local, remote, session.id());
        Ok(SshLink {
            engine: Engine::new(audio),
            session,
        })
    }

    fn local_inventory(&mut self) -> Inventory {
        inventory(&AudioServer::Local)
    }
}

impl Link for SshLink {
    fn check(&mut self) -> Result<(), String> {
        self.session.check()
    }

    fn remote_inventory(&mut self) -> Inventory {
        inventory(&self.session.audio_server())
    }

    fn apply(&mut self, pipeline: &Pipeline) {
        self.engine.apply(pipeline);
    }

    fn routes(&self) -> Vec<(Route, Status)> {
        self.engine.statuses()
    }
}
