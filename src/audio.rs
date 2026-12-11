//! Brings audio wires to life: creates the virtual device a wire needs on the
//! other computer and relays sound through it.

use crate::domain::{SinkName, SourceName};
use crate::engine::Running;
use crate::pipeline::{Route, Settings, Volume};
use crate::pulse::{PulsePlayer, PulseRecorder};
use crate::relay::{Relay, Status, Timing};
use crate::server::{self, AudioServer, Label, SessionId, VirtualMic, VirtualSpeaker};
use crate::stats::Counters;

enum Created {
    Mic(VirtualMic),
    Speaker(VirtualSpeaker),
    Nothing,
}

pub struct AudioRoute {
    relay: Relay,
    remote: AudioServer,
    created: Created,
}

impl Running for AudioRoute {
    fn status(&self) -> Status {
        self.relay.status()
    }

    fn counters(&self) -> Counters {
        self.relay.counters()
    }

    fn set_muted(&self, muted: bool) -> bool {
        self.relay.set_muted(muted);
        true
    }

    fn set_volume(&self, volume: Volume) -> bool {
        self.relay.set_volume(volume);
        true
    }
}

impl Drop for AudioRoute {
    fn drop(&mut self) {
        self.relay.stop();
        // Best effort: if the connection is gone, the watchdog removes it.
        let _ = match std::mem::replace(&mut self.created, Created::Nothing) {
            Created::Mic(mic) => mic.remove(&self.remote),
            Created::Speaker(speaker) => speaker.remove(&self.remote),
            Created::Nothing => Ok(()),
        };
    }
}

#[derive(Debug, Clone)]
pub struct Audio {
    pub local: AudioServer,
    pub remote: AudioServer,
    pub session: SessionId,
    next_index: u32,
}

impl Audio {
    pub fn new(local: AudioServer, remote: AudioServer, session: SessionId) -> Self {
        Self {
            local,
            remote,
            session,
            next_index: 0,
        }
    }

    fn index(&mut self) -> u32 {
        self.next_index += 1;
        self.next_index
    }

    /// Records `source` on one server and plays it into `sink` on another.
    fn relay(
        from: (&AudioServer, SourceName),
        into: (&AudioServer, SinkName),
        settings: Settings,
    ) -> Relay {
        let (from_server, source) = (from.0.clone(), from.1);
        let (into_server, sink) = (into.0.clone(), into.1);
        Relay::start(
            Timing {
                delay_ms: settings.delay.ms(),
                ..Timing::default()
            },
            move || PulseRecorder::open(&from_server, &source),
            move || PulsePlayer::open(&into_server, &sink),
        )
    }

    /// Fails for video routes, which this does not handle.
    pub fn start(&mut self, route: &Route, settings: Settings) -> Result<AudioRoute, String> {
        let (relay, created) = match route {
            Route::Monitor { input, play_on } => {
                let relay = Self::relay(
                    (&self.local, input.clone()),
                    (&self.local, play_on.clone()),
                    settings,
                );
                (relay, Created::Nothing)
            }
            Route::SendInput { input } => {
                let label = server::list_inputs(&self.local)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|device| device.name == *input)
                    .ok_or_else(|| format!("{input} is not plugged in"))?
                    .label;
                let index = self.index();
                let mic =
                    server::create_mic(&self.remote, self.session, index, &Label::new(&label))
                        .map_err(|e| e.to_string())?;
                let relay = Self::relay(
                    (&self.local, input.clone()),
                    (&self.remote, mic.feed.clone()),
                    settings,
                );
                (relay, Created::Mic(mic))
            }
            Route::ReceiveNewSpeaker { play_on } => {
                let label = server::list_outputs(&self.local)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|device| device.name == *play_on)
                    .ok_or_else(|| format!("{play_on} is not plugged in"))?
                    .label;
                let index = self.index();
                let speaker =
                    server::create_speaker(&self.remote, self.session, index, &Label::new(&label))
                        .map_err(|e| e.to_string())?;
                let relay = Self::relay(
                    (&self.remote, speaker.monitor.clone()),
                    (&self.local, play_on.clone()),
                    settings,
                );
                (relay, Created::Speaker(speaker))
            }
            Route::MirrorOutput { remote, play_on } => {
                let monitor = server::list_outputs(&self.remote)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|device| device.name == *remote)
                    .ok_or_else(|| format!("{remote} is not there any more"))?
                    .monitor;
                let relay = Self::relay(
                    (&self.remote, monitor),
                    (&self.local, play_on.clone()),
                    settings,
                );
                (relay, Created::Nothing)
            }
            Route::SendVideo { .. }
            | Route::ReceiveVideo { .. }
            | Route::SendSerial { .. }
            | Route::ReceiveSerial { .. }
            | Route::ShareClipboard => {
                return Err("not an audio route".into());
            }
        };
        relay.set_muted(settings.muted);
        relay.set_volume(settings.volume);
        Ok(AudioRoute {
            relay,
            remote: self.remote.clone(),
            created,
        })
    }
}
