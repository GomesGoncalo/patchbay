//! Brings audio wires to life: creates the virtual device a wire needs on the
//! other computer and relays sound through it.

use crate::domain::SessionId;
use crate::domain::{SinkName, SourceName};
use crate::engine::Running;
use crate::pipeline::{Route, Settings, Volume};
use crate::pulse::{PulsePlayer, PulseRecorder};
use crate::relay::{Relay, Stage, Status, Timing};
use crate::server::{self, AudioServer, Label, VirtualMic, VirtualSpeaker};
use crate::stats::Counters;

enum Created {
    Mic(VirtualMic),
    Speaker(VirtualSpeaker),
    Nothing,
}

impl Created {
    /// Whether the virtual device is worth keeping after the stream at `failed`
    /// broke: it is if the trouble is with the real device at the other end.
    fn survives(&self, failed: Stage) -> bool {
        match self {
            Self::Mic(_) => failed == Stage::Recording,
            Self::Speaker(_) => failed == Stage::Playback,
            Self::Nothing => false,
        }
    }
}

/// The two streams a wire joins.
#[derive(Debug, Clone)]
struct Ends {
    from: (AudioServer, SourceName),
    into: (AudioServer, SinkName),
}

impl Ends {
    fn new(from: (&AudioServer, SourceName), into: (&AudioServer, SinkName)) -> Self {
        Self {
            from: (from.0.clone(), from.1),
            into: (into.0.clone(), into.1),
        }
    }

    /// Records from one and plays into the other.
    fn relay(&self, settings: Settings) -> Relay {
        let (from_server, source) = self.from.clone();
        let (into_server, sink) = self.into.clone();
        let relay = Relay::start(
            Timing {
                delay_ms: settings.delay.ms(),
                ..Timing::default()
            },
            move || PulseRecorder::open(&from_server, &source),
            move || PulsePlayer::open(&into_server, &sink),
        );
        relay.set_muted(settings.muted);
        relay.set_volume(settings.volume);
        relay
    }
}

pub struct AudioRoute {
    ends: Ends,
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

    /// Reconnects the streams while the virtual device stays, so programs
    /// using it do not switch to another one.
    fn retry(&mut self, settings: Settings) -> bool {
        let keep = self
            .relay
            .failed_stage()
            .is_some_and(|stage| self.created.survives(stage));
        if keep {
            self.relay = self.ends.relay(settings);
        }
        keep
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

    /// Fails for video routes, which this does not handle.
    pub fn start(&mut self, route: &Route, settings: Settings) -> Result<AudioRoute, String> {
        let (ends, created) = match route {
            Route::Monitor { input, play_on } => {
                let ends = Ends::new((&self.local, input.clone()), (&self.local, play_on.clone()));
                (ends, Created::Nothing)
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
                let ends = Ends::new(
                    (&self.local, input.clone()),
                    (&self.remote, mic.feed.clone()),
                );
                (ends, Created::Mic(mic))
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
                let ends = Ends::new(
                    (&self.remote, speaker.monitor.clone()),
                    (&self.local, play_on.clone()),
                );
                (ends, Created::Speaker(speaker))
            }
            Route::MirrorOutput { remote, play_on } => {
                let monitor = server::list_outputs(&self.remote)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|device| device.name == *remote)
                    .ok_or_else(|| format!("{remote} is not there any more"))?
                    .monitor;
                let ends = Ends::new((&self.remote, monitor), (&self.local, play_on.clone()));
                (ends, Created::Nothing)
            }
            Route::SendVideo { .. }
            | Route::ReceiveVideo { .. }
            | Route::SendSerial { .. }
            | Route::ReceiveSerial { .. }
            | Route::ShareClipboard => {
                return Err("not an audio route".into());
            }
        };
        Ok(AudioRoute {
            relay: ends.relay(settings),
            ends,
            remote: self.remote.clone(),
            created,
        })
    }
}
