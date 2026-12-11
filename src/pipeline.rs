//! The pipeline the user assembles: wires from an [`Outlet`] to an [`Inlet`],
//! usually on the other computer.

use std::collections::HashMap;

use thiserror::Error;

use crate::domain::{CapturePath, SinkName, SourceName, VideoNode};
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

/// Adjustments to one wire. Each kind of wire uses the fields that apply to it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Settings {
    pub delay: Delay,
    pub quality: Quality,
    pub baud: Baud,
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
    LocalCapture(CapturePath),
    RemoteCapture(CapturePath),
    LocalSerial(SerialPort),
    RemoteSerial(SerialPort),
}

/// Where a wire can end.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Inlet {
    /// A new microphone to be created on the other computer.
    RemoteNewMic,
    /// Speakers or headphones on this computer.
    LocalOutput(SinkName),
    /// A v4l2loopback camera on the other computer.
    RemoteLoopback(VideoNode),
    /// A v4l2loopback camera on this computer.
    LocalLoopback(VideoNode),
    /// A new virtual serial port to be created on the other computer.
    RemoteNewSerial,
    /// A new virtual serial port to be created on this computer.
    LocalNewSerial,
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
    ReceiveNewSpeaker {
        play_on: SinkName,
    },
    MirrorOutput {
        remote: SinkName,
        play_on: SinkName,
    },
    SendVideo {
        capture: CapturePath,
        loopback: VideoNode,
    },
    ReceiveVideo {
        capture: CapturePath,
        loopback: VideoNode,
    },
    SendSerial {
        port: SerialPort,
    },
    ReceiveSerial {
        port: SerialPort,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("those two ends cannot be connected")]
pub struct Incompatible;

impl Route {
    pub fn connect(from: &Outlet, to: &Inlet) -> Result<Self, Incompatible> {
        match (from, to) {
            (Outlet::LocalInput(input), Inlet::LocalOutput(play_on)) => Ok(Self::Monitor {
                input: input.clone(),
                play_on: play_on.clone(),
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
            (Outlet::LocalCapture(capture), Inlet::RemoteLoopback(loopback)) => {
                Ok(Self::SendVideo {
                    capture: capture.clone(),
                    loopback: *loopback,
                })
            }
            (Outlet::RemoteCapture(capture), Inlet::LocalLoopback(loopback)) => {
                Ok(Self::ReceiveVideo {
                    capture: capture.clone(),
                    loopback: *loopback,
                })
            }
            (Outlet::LocalSerial(port), Inlet::RemoteNewSerial) => {
                Ok(Self::SendSerial { port: port.clone() })
            }
            (Outlet::RemoteSerial(port), Inlet::LocalNewSerial) => {
                Ok(Self::ReceiveSerial { port: port.clone() })
            }
            _ => Err(Incompatible),
        }
    }

    pub fn outlet(&self) -> Outlet {
        match self {
            Self::Monitor { input, .. } | Self::SendInput { input } => {
                Outlet::LocalInput(input.clone())
            }
            Self::ReceiveNewSpeaker { .. } => Outlet::RemoteNewSpeaker,
            Self::MirrorOutput { remote, .. } => Outlet::RemoteOutput(remote.clone()),
            Self::SendVideo { capture, .. } => Outlet::LocalCapture(capture.clone()),
            Self::ReceiveVideo { capture, .. } => Outlet::RemoteCapture(capture.clone()),
            Self::SendSerial { port } => Outlet::LocalSerial(port.clone()),
            Self::ReceiveSerial { port } => Outlet::RemoteSerial(port.clone()),
        }
    }

    pub fn inlet(&self) -> Inlet {
        match self {
            Self::SendInput { .. } => Inlet::RemoteNewMic,
            Self::Monitor { play_on, .. }
            | Self::ReceiveNewSpeaker { play_on }
            | Self::MirrorOutput { play_on, .. } => Inlet::LocalOutput(play_on.clone()),
            Self::SendVideo { loopback, .. } => Inlet::RemoteLoopback(*loopback),
            Self::ReceiveVideo { loopback, .. } => Inlet::LocalLoopback(*loopback),
            Self::SendSerial { .. } => Inlet::RemoteNewSerial,
            Self::ReceiveSerial { .. } => Inlet::LocalNewSerial,
        }
    }

    pub fn direction(&self) -> Direction {
        match self {
            Self::Monitor { .. } => Direction::WithinLocal,
            Self::SendInput { .. } | Self::SendVideo { .. } | Self::SendSerial { .. } => {
                Direction::ToRemote
            }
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

/// The set of wires. Audio inlets mix, so they accept any number of wires; a
/// video inlet accepts one.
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
        let is_camera = matches!(inlet, Inlet::RemoteLoopback(_) | Inlet::LocalLoopback(_));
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

    fn source(name: &str) -> SourceName {
        name.parse().unwrap()
    }

    fn sink(name: &str) -> SinkName {
        name.parse().unwrap()
    }

    fn capture(number: u32) -> CapturePath {
        VideoNode(number).to_string().parse().unwrap()
    }

    fn outlets() -> Vec<Outlet> {
        vec![
            Outlet::LocalInput(source("mic")),
            Outlet::RemoteNewSpeaker,
            Outlet::RemoteOutput(sink("remote-speakers")),
            Outlet::LocalCapture(capture(0)),
            Outlet::RemoteCapture(capture(1)),
            Outlet::LocalSerial("ttyUSB0".parse().unwrap()),
            Outlet::RemoteSerial("ttyUSB1".parse().unwrap()),
        ]
    }

    fn inlets() -> Vec<Inlet> {
        vec![
            Inlet::RemoteNewMic,
            Inlet::LocalOutput(sink("headphones")),
            Inlet::RemoteLoopback(VideoNode(2)),
            Inlet::LocalLoopback(VideoNode(3)),
            Inlet::RemoteNewSerial,
            Inlet::LocalNewSerial,
        ]
    }

    #[test]
    fn only_the_eight_sensible_pairs_connect() {
        let connected = outlets()
            .iter()
            .flat_map(|o| inlets().into_iter().map(move |i| Route::connect(o, &i)))
            .filter(Result::is_ok)
            .count();
        assert_eq!(connected, 8);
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
            capture: capture(number),
            loopback: VideoNode(9),
        };
        assert_eq!(pipeline.add(video(0)), Ok(()));
        assert_eq!(pipeline.add(video(2)), Err(AddError::CameraBusy));
        pipeline.remove(&video(0));
        assert_eq!(pipeline.add(video(2)), Ok(()));
    }
}
