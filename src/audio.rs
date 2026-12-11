//! Brings audio wires to life: creates the virtual device a wire needs on the
//! other computer and relays sound through it.

use crate::domain::SessionId;
use crate::domain::{SinkName, SourceName};
use crate::engine::Running;
use crate::linux::pactl::{self, AudioServer, Label, VirtualMic, VirtualSpeaker};
use crate::pipeline::{Buffering, Route, Settings, Volume};
use crate::platform::{AudioHost, Current};
use crate::pulse::{PulsePlayer, PulseRecorder};
use crate::relay::{Player, Recorder, Relay, Stage, Status, Timing};
use crate::stats::Counters;

enum Created {
    Mic(VirtualMic),
    Speaker(VirtualSpeaker),
    Nothing,
}

impl Created {
    /// Removes the virtual device from `server`. A failure is ignored: if the
    /// connection is gone, the watchdog removes it.
    fn remove(self, server: &AudioServer) {
        let _ = match self {
            Self::Mic(mic) => mic.remove(server),
            Self::Speaker(speaker) => speaker.remove(server),
            Self::Nothing => return,
        };
    }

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

/// Where one end of a wire is: on this computer, whatever its platform uses
/// for audio, or on the other one, which is always a PulseAudio server.
#[derive(Debug, Clone)]
enum End<N> {
    Here(N),
    There(AudioServer, N),
}

/// The two streams a wire joins.
#[derive(Debug, Clone)]
struct Ends {
    from: End<SourceName>,
    into: End<SinkName>,
}

/// Records from one of the two places, which may be different kinds of thing.
enum Mic {
    Here(<Current as AudioHost>::Recorder),
    There(PulseRecorder),
}

impl Recorder for Mic {
    fn read(&mut self, buf: &mut [u8]) -> Result<(), String> {
        match self {
            Self::Here(recorder) => recorder.read(buf),
            Self::There(recorder) => recorder.read(buf),
        }
    }
}

/// Plays on one of the two places.
enum Speaker {
    Here(<Current as AudioHost>::Player),
    There(PulsePlayer),
}

impl Player for Speaker {
    fn write(&mut self, audio: &[u8]) -> Result<(), String> {
        match self {
            Self::Here(player) => player.write(audio),
            Self::There(player) => player.write(audio),
        }
    }
}

fn record(end: End<SourceName>) -> Result<Mic, String> {
    match end {
        End::Here(source) => Current::record_audio(&source).map(Mic::Here),
        End::There(server, source) => PulseRecorder::open(&server, &source).map(Mic::There),
    }
}

fn play(end: End<SinkName>) -> Result<Speaker, String> {
    match end {
        End::Here(sink) => Current::play_audio(&sink).map(Speaker::Here),
        End::There(server, sink) => PulsePlayer::open(&server, &sink).map(Speaker::There),
    }
}

impl Ends {
    /// Records from one and plays into the other.
    fn relay(&self, settings: Settings) -> Relay {
        let (from, into) = (self.from.clone(), self.into.clone());
        let relay = Relay::start(
            Timing {
                delay_ms: settings.delay.ms(),
                buffering: settings.buffering,
            },
            move || record(from),
            move || play(into),
        );
        relay.set_muted(settings.muted);
        relay.set_volume(settings.volume);
        relay
    }
}

pub struct AudioRoute {
    ends: Ends,
    relay: Relay,
    remote: Option<AudioServer>,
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

    fn set_buffering(&self, buffering: Buffering) -> bool {
        self.relay.set_buffering(buffering);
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
        let created = std::mem::replace(&mut self.created, Created::Nothing);
        if let Some(remote) = &self.remote {
            created.remove(remote);
        }
    }
}

#[derive(Debug, Clone)]
pub struct Audio {
    /// The other computer's audio server, when connected to one.
    remote: Option<AudioServer>,
    pub session: SessionId,
    next_index: u32,
}

impl Audio {
    pub fn new(remote: Option<AudioServer>, session: SessionId) -> Self {
        Self {
            remote,
            session,
            next_index: 0,
        }
    }

    fn index(&mut self) -> u32 {
        self.next_index += 1;
        self.next_index
    }

    fn remote(&self) -> Result<&AudioServer, String> {
        self.remote
            .as_ref()
            .ok_or_else(|| "not connected to the other computer".to_owned())
    }

    /// Fails for video routes, which this does not handle.
    pub fn start(&mut self, route: &Route, settings: Settings) -> Result<AudioRoute, String> {
        let (ends, created) = match route {
            Route::Monitor { input, play_on } => {
                let ends = Ends {
                    from: End::Here(input.clone()),
                    into: End::Here(play_on.clone()),
                };
                (ends, Created::Nothing)
            }
            Route::SendInput { input } => {
                let remote = self.remote()?.clone();
                let label = Current::audio_inputs()?
                    .into_iter()
                    .find(|device| device.name == *input)
                    .ok_or_else(|| format!("{input} is not plugged in"))?
                    .label;
                let index = self.index();
                let mic = pactl::create_mic(&remote, self.session, index, &Label::new(&label))
                    .map_err(|e| e.to_string())?;
                let ends = Ends {
                    from: End::Here(input.clone()),
                    into: End::There(remote, mic.feed.clone()),
                };
                (ends, Created::Mic(mic))
            }
            Route::ReceiveNewSpeaker { play_on } => {
                let remote = self.remote()?.clone();
                let label = Current::audio_outputs()?
                    .into_iter()
                    .find(|device| device.name == *play_on)
                    .ok_or_else(|| format!("{play_on} is not plugged in"))?
                    .label;
                let index = self.index();
                let speaker =
                    pactl::create_speaker(&remote, self.session, index, &Label::new(&label))
                        .map_err(|e| e.to_string())?;
                let ends = Ends {
                    from: End::There(remote, speaker.monitor.clone()),
                    into: End::Here(play_on.clone()),
                };
                (ends, Created::Speaker(speaker))
            }
            Route::MirrorOutput { remote, play_on } => {
                let server = self.remote()?.clone();
                let monitor = pactl::list_outputs(&server)
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|device| device.name == *remote)
                    .ok_or_else(|| format!("{remote} is not there any more"))?
                    .monitor;
                let ends = Ends {
                    from: End::There(server, monitor),
                    into: End::Here(play_on.clone()),
                };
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wire_to_the_other_computer_needs_a_connection() {
        let route = Route::ReceiveNewSpeaker {
            play_on: "speaker".parse().unwrap(),
        };
        let started = Audio::new(None, SessionId(1)).start(&route, Settings::default());
        assert_eq!(
            started.err().as_deref(),
            Some("not connected to the other computer")
        );
    }
}
