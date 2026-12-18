//! The pipeline the user assembles: wires from an [`Outlet`] to an [`Inlet`],
//! usually on the other computer.

use std::collections::HashMap;

use thiserror::Error;

use crate::devices::{Virtual, VirtualKind, is_monitor_of};
use crate::domain::{SinkName, SourceName, VideoSource, VideoTarget};
use crate::serial::{Baud, SerialPort};
use crate::video::pipeline::Quality;

/// Deliberate delay on an audio wire, used to line it up with video.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Delay(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("delay can be at most {max} ms", max = Delay::MAX_MS)]
pub struct DelayTooLong;

impl Delay {
    pub const MAX_MS: u32 = 2_000;

    pub fn from_ms(ms: u32) -> Result<Self, DelayTooLong> {
        if ms <= Self::MAX_MS {
            Ok(Self(ms))
        } else {
            Err(DelayTooLong)
        }
    }

    pub fn ms(self) -> u32 {
        self.0
    }
}

/// How loud an audio wire is, as a percentage of what it receives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Volume(u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("volume can be at most {max}%", max = Volume::MAX_PERCENT)]
pub struct VolumeTooHigh;

impl Volume {
    /// Above 100 boosts a quiet source, at the risk of distorting a loud one.
    pub const MAX_PERCENT: u8 = 150;

    pub fn from_percent(percent: u8) -> Result<Self, VolumeTooHigh> {
        if percent <= Self::MAX_PERCENT {
            Ok(Self(percent))
        } else {
            Err(VolumeTooHigh)
        }
    }

    pub fn percent(self) -> u8 {
        self.0
    }
}

impl Default for Volume {
    /// Unchanged.
    fn default() -> Self {
        Self(100)
    }
}

/// Audio held back before playing starts, and again after playback ran dry, so
/// a stretch of late audio does not become a glitch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Margin(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("margin can be at most {max} ms", max = Margin::MAX_MS)]
pub struct MarginTooLong;

impl Margin {
    pub const MAX_MS: u32 = 500;

    pub fn from_ms(ms: u32) -> Result<Self, MarginTooLong> {
        if ms <= Self::MAX_MS {
            Ok(Self(ms))
        } else {
            Err(MarginTooLong)
        }
    }

    pub fn ms(self) -> u32 {
        self.0
    }
}

impl Default for Margin {
    /// Play as soon as there is audio.
    fn default() -> Self {
        Self(0)
    }
}

/// How much audio may queue behind the delay and margin before the oldest is
/// dropped, which is also the longest stall of the player that is absorbed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backlog(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("backlog must be between {min} and {max} ms", min = Backlog::MIN_MS, max = Backlog::MAX_MS)]
pub struct BacklogOutOfRange;

impl Backlog {
    pub const MIN_MS: u32 = 10;
    pub const MAX_MS: u32 = 1_000;

    pub fn from_ms(ms: u32) -> Result<Self, BacklogOutOfRange> {
        if (Self::MIN_MS..=Self::MAX_MS).contains(&ms) {
            Ok(Self(ms))
        } else {
            Err(BacklogOutOfRange)
        }
    }

    pub fn ms(self) -> u32 {
        self.0
    }
}

impl Default for Backlog {
    fn default() -> Self {
        Self(80)
    }
}

/// Who decides the margin of an audio wire.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BufferMode {
    /// The margin and backlog the user set.
    #[default]
    Fixed,
    /// The wire grows its margin when audio is late or dropped, and shrinks it
    /// again while the link behaves.
    Adaptive,
}

/// How an audio wire rides out an uneven link. The margin and backlog are kept
/// while the wire is adaptive, so going back to fixed finds them as they were.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Buffering {
    pub mode: BufferMode,
    pub margin: Margin,
    pub backlog: Backlog,
}

/// Adjustments to one wire. Each kind of wire uses the fields that apply to it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Settings {
    pub delay: Delay,
    pub quality: Quality,
    /// Flip video left to right, to cancel out a program that mirrors it.
    pub mirror: bool,
    /// Audio is silenced and video blanked, while the wire and the devices it
    /// created stay in place.
    pub muted: bool,
    pub volume: Volume,
    pub baud: Baud,
    pub buffering: Buffering,
}

/// Where a wire can start.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Outlet {
    /// A microphone or other input on this computer.
    LocalInput(SourceName),
    /// A new speaker to be created on the other computer.
    RemoteNewSpeaker,
    /// Whatever the other computer is playing on an existing output.
    RemoteOutput(SinkName),
    /// A camera, capture card or screen of this computer.
    LocalVideo(VideoSource),
    RemoteVideo(VideoSource),
    LocalSerial(SerialPort),
    RemoteSerial(SerialPort),
    LocalClipboard,
    /// This computer's screen lock.
    LocalLock,
}

/// Where a wire can end.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Inlet {
    /// A new microphone to be created on the other computer.
    RemoteNewMic,
    /// A virtual microphone the user made on the other computer.
    RemoteMic(SinkName),
    /// Speakers or headphones on this computer.
    LocalOutput(SinkName),
    /// A virtual camera or a window on the other computer.
    RemoteView(VideoTarget),
    /// A virtual camera or a window on this computer.
    LocalView(VideoTarget),
    /// A new virtual serial port to be created on the other computer.
    RemoteNewSerial,
    /// A new virtual serial port to be created on this computer.
    LocalNewSerial,
    RemoteClipboard,
    /// The other computer's screen lock.
    RemoteLock,
}

/// What a wire carries. The order is the one devices are listed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Audio,
    Video,
    Serial,
    /// The clipboard, and anything else that does not carry a stream.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    ToRemote,
    ToLocal,
    /// Stays on this computer, so needs no connection.
    WithinLocal,
}

/// A wire that makes sense. [`Route::connect`] is the only way to join an outlet
/// to an inlet, so a route between incompatible ends cannot exist.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Route {
    /// Hear an input of this computer on one of its own outputs.
    Monitor {
        input: SourceName,
        play_on: SinkName,
    },
    SendInput {
        input: SourceName,
    },
    /// Send an input of this computer into a virtual microphone the user made
    /// on the other one, which any number of wires can feed.
    FeedMic {
        input: SourceName,
        mic: SinkName,
    },
    ReceiveNewSpeaker {
        play_on: SinkName,
    },
    MirrorOutput {
        remote: SinkName,
        play_on: SinkName,
    },
    SendVideo {
        source: VideoSource,
        target: VideoTarget,
    },
    ReceiveVideo {
        source: VideoSource,
        target: VideoTarget,
    },
    SendSerial {
        port: SerialPort,
    },
    ReceiveSerial {
        port: SerialPort,
    },
    /// Copy on either computer, paste on the other.
    ShareClipboard,
    /// Lock or unlock either computer, and the other follows.
    ShareLock,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("those two ends cannot be connected")]
pub struct Incompatible;

impl Route {
    pub fn connect(from: &Outlet, to: &Inlet) -> Result<Self, Incompatible> {
        match (from, to) {
            (Outlet::LocalInput(input), Inlet::LocalOutput(play_on)) => {
                // A speaker heard through itself would feed back on itself.
                if is_monitor_of(input, play_on) {
                    return Err(Incompatible);
                }
                Ok(Self::Monitor {
                    input: input.clone(),
                    play_on: play_on.clone(),
                })
            }
            (Outlet::LocalInput(input), Inlet::RemoteMic(mic)) => Ok(Self::FeedMic {
                input: input.clone(),
                mic: mic.clone(),
            }),
            (Outlet::LocalInput(input), Inlet::RemoteNewMic) => Ok(Self::SendInput {
                input: input.clone(),
            }),
            (Outlet::RemoteNewSpeaker, Inlet::LocalOutput(play_on)) => {
                Ok(Self::ReceiveNewSpeaker {
                    play_on: play_on.clone(),
                })
            }
            (Outlet::RemoteOutput(remote), Inlet::LocalOutput(play_on)) => Ok(Self::MirrorOutput {
                remote: remote.clone(),
                play_on: play_on.clone(),
            }),
            (Outlet::LocalVideo(source), Inlet::RemoteView(target)) => Ok(Self::SendVideo {
                source: source.clone(),
                target: *target,
            }),
            (Outlet::RemoteVideo(source), Inlet::LocalView(target)) => Ok(Self::ReceiveVideo {
                source: source.clone(),
                target: *target,
            }),
            (Outlet::LocalSerial(port), Inlet::RemoteNewSerial) => {
                Ok(Self::SendSerial { port: port.clone() })
            }
            (Outlet::LocalClipboard, Inlet::RemoteClipboard) => Ok(Self::ShareClipboard),
            (Outlet::LocalLock, Inlet::RemoteLock) => Ok(Self::ShareLock),
            (Outlet::RemoteSerial(port), Inlet::LocalNewSerial) => {
                Ok(Self::ReceiveSerial { port: port.clone() })
            }
            _ => Err(Incompatible),
        }
    }

    /// The same two speakers wired the other way round: what plays on the
    /// second one is heard on the first. Only a speaker's sound wired to
    /// another output has one.
    pub fn reversed(&self) -> Option<Self> {
        let Self::Monitor { input, play_on } = self else {
            return None;
        };
        let speaker = input.as_str().strip_suffix(".monitor")?.parse().ok()?;
        // A virtual microphone is only played into; there is nothing to hear.
        if Virtual::of_sink(play_on).is_some_and(|v| v.kind == VirtualKind::Microphone) {
            return None;
        }
        Some(Self::Monitor {
            input: format!("{play_on}.monitor").parse().ok()?,
            play_on: speaker,
        })
    }

    pub fn outlet(&self) -> Outlet {
        match self {
            Self::Monitor { input, .. }
            | Self::SendInput { input }
            | Self::FeedMic { input, .. } => Outlet::LocalInput(input.clone()),
            Self::ReceiveNewSpeaker { .. } => Outlet::RemoteNewSpeaker,
            Self::MirrorOutput { remote, .. } => Outlet::RemoteOutput(remote.clone()),
            Self::SendVideo { source, .. } => Outlet::LocalVideo(source.clone()),
            Self::ReceiveVideo { source, .. } => Outlet::RemoteVideo(source.clone()),
            Self::SendSerial { port } => Outlet::LocalSerial(port.clone()),
            Self::ReceiveSerial { port } => Outlet::RemoteSerial(port.clone()),
            Self::ShareClipboard => Outlet::LocalClipboard,
            Self::ShareLock => Outlet::LocalLock,
        }
    }

    pub fn inlet(&self) -> Inlet {
        match self {
            Self::SendInput { .. } => Inlet::RemoteNewMic,
            Self::FeedMic { mic, .. } => Inlet::RemoteMic(mic.clone()),
            Self::Monitor { play_on, .. }
            | Self::ReceiveNewSpeaker { play_on }
            | Self::MirrorOutput { play_on, .. } => Inlet::LocalOutput(play_on.clone()),
            Self::SendVideo { target, .. } => Inlet::RemoteView(*target),
            Self::ReceiveVideo { target, .. } => Inlet::LocalView(*target),
            Self::SendSerial { .. } => Inlet::RemoteNewSerial,
            Self::ReceiveSerial { .. } => Inlet::LocalNewSerial,
            Self::ShareClipboard => Inlet::RemoteClipboard,
            Self::ShareLock => Inlet::RemoteLock,
        }
    }

    pub fn kind(&self) -> Kind {
        match self {
            Self::Monitor { .. }
            | Self::SendInput { .. }
            | Self::FeedMic { .. }
            | Self::ReceiveNewSpeaker { .. }
            | Self::MirrorOutput { .. } => Kind::Audio,
            Self::SendVideo { .. } | Self::ReceiveVideo { .. } => Kind::Video,
            Self::SendSerial { .. } | Self::ReceiveSerial { .. } => Kind::Serial,
            Self::ShareClipboard | Self::ShareLock => Kind::Other,
        }
    }

    /// Whether the far end is a window the user can close.
    pub fn shows_in_window(&self) -> bool {
        matches!(
            self,
            Self::SendVideo {
                target: VideoTarget::Window,
                ..
            } | Self::ReceiveVideo {
                target: VideoTarget::Window,
                ..
            }
        )
    }

    pub fn direction(&self) -> Direction {
        match self {
            Self::Monitor { .. } => Direction::WithinLocal,
            // Goes both ways, but is drawn from here.
            Self::SendInput { .. }
            | Self::FeedMic { .. }
            | Self::SendVideo { .. }
            | Self::SendSerial { .. }
            | Self::ShareClipboard
            | Self::ShareLock => Direction::ToRemote,
            Self::ReceiveNewSpeaker { .. }
            | Self::MirrorOutput { .. }
            | Self::ReceiveVideo { .. }
            | Self::ReceiveSerial { .. } => Direction::ToLocal,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AddError {
    #[error("that wire already exists")]
    Duplicate,
    #[error("that virtual camera is already being fed")]
    CameraBusy,
}

/// The set of wires. Audio inlets mix, so they accept any number of wires, and
/// each wire to a window opens its own; a virtual camera accepts one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pipeline {
    routes: Vec<Route>,
    /// Only wires that differ from the defaults.
    settings: HashMap<Route, Settings>,
}

impl Pipeline {
    pub fn routes(&self) -> &[Route] {
        &self.routes
    }

    pub fn add(&mut self, route: Route) -> Result<(), AddError> {
        if self.routes.contains(&route) {
            return Err(AddError::Duplicate);
        }
        let inlet = route.inlet();
        let is_camera = matches!(
            inlet,
            Inlet::RemoteView(VideoTarget::Camera(_)) | Inlet::LocalView(VideoTarget::Camera(_))
        );
        if is_camera && self.routes.iter().any(|r| r.inlet() == inlet) {
            return Err(AddError::CameraBusy);
        }
        self.routes.push(route);
        Ok(())
    }

    /// Swaps one wire for another in place, keeping its settings. Does nothing
    /// if `old` is not there or `new` already is.
    pub fn replace(&mut self, old: &Route, new: Route) -> bool {
        if self.routes.contains(&new) {
            return false;
        }
        let Some(slot) = self.routes.iter_mut().find(|r| *r == old) else {
            return false;
        };
        *slot = new.clone();
        if let Some(settings) = self.settings.remove(old) {
            self.settings.insert(new, settings);
        }
        true
    }

    pub fn remove(&mut self, route: &Route) {
        self.routes.retain(|r| r != route);
        self.settings.remove(route);
    }

    /// The wires for which `keep` is true, with their settings.
    pub fn only(&self, keep: impl Fn(&Route) -> bool) -> Self {
        let mut subset = self.clone();
        subset.routes.retain(&keep);
        subset.settings.retain(|route, _| keep(route));
        subset
    }

    pub fn settings(&self, route: &Route) -> Settings {
        self.settings.get(route).copied().unwrap_or_default()
    }

    /// Does nothing if there is no such wire.
    pub fn set_settings(&mut self, route: &Route, settings: Settings) {
        if !self.routes.contains(route) {
            return;
        }
        if settings == Settings::default() {
            self.settings.remove(route);
        } else {
            self.settings.insert(route.clone(), settings);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::VideoNode;

    fn source(name: &str) -> SourceName {
        name.parse().unwrap()
    }

    fn sink(name: &str) -> SinkName {
        name.parse().unwrap()
    }

    fn capture(number: u32) -> VideoSource {
        VideoSource::Camera(VideoNode(number).to_string().parse().unwrap())
    }

    fn outlets() -> Vec<Outlet> {
        vec![
            Outlet::LocalInput(source("mic")),
            Outlet::RemoteNewSpeaker,
            Outlet::RemoteOutput(sink("remote-speakers")),
            Outlet::LocalVideo(capture(0)),
            Outlet::RemoteVideo(capture(1)),
            Outlet::LocalSerial("ttyUSB0".parse().unwrap()),
            Outlet::RemoteSerial("ttyUSB1".parse().unwrap()),
            Outlet::LocalClipboard,
            Outlet::LocalLock,
        ]
    }

    fn inlets() -> Vec<Inlet> {
        vec![
            Inlet::RemoteNewMic,
            Inlet::RemoteMic(sink("patchbay_v2_feed")),
            Inlet::LocalOutput(sink("headphones")),
            Inlet::RemoteView(VideoTarget::Camera(VideoNode(2))),
            Inlet::LocalView(VideoTarget::Window),
            Inlet::RemoteNewSerial,
            Inlet::LocalNewSerial,
            Inlet::RemoteClipboard,
            Inlet::RemoteLock,
        ]
    }

    #[test]
    fn only_the_eleven_sensible_pairs_connect() {
        let connected = outlets()
            .iter()
            .flat_map(|o| inlets().into_iter().map(move |i| Route::connect(o, &i)))
            .filter(Result::is_ok)
            .count();
        assert_eq!(connected, 11);
    }

    #[test]
    fn a_virtual_speaker_cannot_be_heard_through_itself() {
        let speaker = |id| Virtual {
            id,
            kind: VirtualKind::Speaker,
        };
        let from = |v: Virtual| Outlet::LocalInput(v.source_name().parse().unwrap());
        let into = |v: Virtual| Inlet::LocalOutput(v.sink_name().parse().unwrap());
        assert_eq!(
            Route::connect(&from(speaker(1)), &into(speaker(1))),
            Err(Incompatible)
        );
        assert!(Route::connect(&from(speaker(1)), &into(speaker(2))).is_ok());
    }

    #[test]
    fn a_real_speaker_can_be_sent_to_another_but_not_to_itself() {
        let sound = Outlet::LocalInput(source("alsa_output.hp.monitor"));
        let into = |name: &str| Inlet::LocalOutput(sink(name));
        assert_eq!(
            Route::connect(&sound, &into("alsa_output.hp")),
            Err(Incompatible)
        );
        assert!(Route::connect(&sound, &into("alsa_output.tv")).is_ok());
    }

    #[test]
    fn two_speakers_can_be_wired_the_other_way_round() {
        let monitor = |input: &str, play_on: &str| Route::Monitor {
            input: source(input),
            play_on: sink(play_on),
        };
        let forward = monitor("patchbay_v1_speaker.monitor", "alsa_output.hp");
        let back = monitor("alsa_output.hp.monitor", "patchbay_v1_speaker");
        assert_eq!(forward.reversed(), Some(back.clone()));
        assert_eq!(back.reversed(), Some(forward));
    }

    #[test]
    fn only_a_speakers_sound_wired_to_a_speaker_can_be_reversed() {
        let monitor = |input: &str, play_on: &str| Route::Monitor {
            input: source(input),
            play_on: sink(play_on),
        };
        assert_eq!(monitor("alsa_input.mic", "alsa_output.hp").reversed(), None);
        assert_eq!(
            monitor("alsa_output.hp.monitor", "patchbay_v2_feed").reversed(),
            None
        );
        let send = Route::SendInput {
            input: source("alsa_output.hp.monitor"),
        };
        assert_eq!(send.reversed(), None);
    }

    #[test]
    fn route_remembers_its_ends() {
        for from in outlets() {
            for to in inlets() {
                if let Ok(route) = Route::connect(&from, &to) {
                    assert_eq!(route.outlet(), from);
                    assert_eq!(route.inlet(), to);
                }
            }
        }
    }

    #[test]
    fn direction_follows_the_inlet() {
        let send = Route::SendInput {
            input: source("mic"),
        };
        let receive = Route::ReceiveNewSpeaker {
            play_on: sink("headphones"),
        };
        let monitor = Route::Monitor {
            input: source("mic"),
            play_on: sink("headphones"),
        };
        assert_eq!(monitor.direction(), Direction::WithinLocal);
        assert_eq!(send.direction(), Direction::ToRemote);
        assert_eq!(receive.direction(), Direction::ToLocal);
    }

    #[test]
    fn pipeline_rejects_duplicates() {
        let mut pipeline = Pipeline::default();
        let route = Route::SendInput {
            input: source("mic"),
        };
        assert_eq!(pipeline.add(route.clone()), Ok(()));
        assert_eq!(pipeline.add(route), Err(AddError::Duplicate));
    }

    #[test]
    fn settings_belong_to_a_wire_and_leave_with_it() {
        let mut pipeline = Pipeline::default();
        let route = Route::SendInput {
            input: source("mic"),
        };
        let delayed = Settings {
            delay: Delay::from_ms(100).unwrap(),
            ..Settings::default()
        };
        pipeline.set_settings(&route, delayed);
        assert_eq!(pipeline.settings(&route), Settings::default());
        pipeline.add(route.clone()).unwrap();
        pipeline.set_settings(&route, delayed);
        assert_eq!(pipeline.settings(&route), delayed);
        pipeline.remove(&route);
        pipeline.add(route.clone()).unwrap();
        assert_eq!(pipeline.settings(&route), Settings::default());
    }

    #[test]
    fn replacing_a_wire_keeps_its_place_and_settings() {
        let send = |name| Route::SendInput {
            input: source(name),
        };
        let delayed = Settings {
            delay: Delay::from_ms(100).unwrap(),
            ..Settings::default()
        };
        let mut pipeline = Pipeline::default();
        pipeline.add(send("a")).unwrap();
        pipeline.add(send("b")).unwrap();
        pipeline.set_settings(&send("a"), delayed);
        assert!(!pipeline.replace(&send("a"), send("b")));
        assert!(pipeline.replace(&send("a"), send("c")));
        assert_eq!(pipeline.routes(), [send("c"), send("b")]);
        assert_eq!(pipeline.settings(&send("c")), delayed);
    }

    #[test]
    fn margin_and_backlog_are_bounded() {
        assert!(Margin::from_ms(Margin::MAX_MS).is_ok());
        assert_eq!(Margin::from_ms(Margin::MAX_MS + 1), Err(MarginTooLong));
        assert!(Backlog::from_ms(Backlog::MIN_MS).is_ok());
        assert!(Backlog::from_ms(Backlog::MAX_MS).is_ok());
        assert_eq!(
            Backlog::from_ms(Backlog::MIN_MS - 1),
            Err(BacklogOutOfRange)
        );
        assert_eq!(
            Backlog::from_ms(Backlog::MAX_MS + 1),
            Err(BacklogOutOfRange)
        );
    }

    #[test]
    fn delay_is_bounded() {
        assert!(Delay::from_ms(Delay::MAX_MS).is_ok());
        assert_eq!(Delay::from_ms(Delay::MAX_MS + 1), Err(DelayTooLong));
    }

    #[test]
    fn audio_inlets_mix_but_cameras_take_one_feed() {
        let mut pipeline = Pipeline::default();
        for input in ["a", "b"] {
            let route = Route::SendInput {
                input: source(input),
            };
            assert_eq!(pipeline.add(route), Ok(()));
        }
        let video = |number| Route::SendVideo {
            source: capture(number),
            target: VideoTarget::Camera(VideoNode(9)),
        };
        assert_eq!(pipeline.add(video(0)), Ok(()));
        assert_eq!(pipeline.add(video(2)), Err(AddError::CameraBusy));
        pipeline.remove(&video(0));
        assert_eq!(pipeline.add(video(2)), Ok(()));
        // Every wire to a window gets its own.
        for number in [0, 2] {
            let window = Route::SendVideo {
                source: capture(number),
                target: VideoTarget::Window,
            };
            assert_eq!(pipeline.add(window), Ok(()));
        }
    }
}
