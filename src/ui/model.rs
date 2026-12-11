//! What the pipeline editor shows, worked out without any widgets.

use crate::controller::{Connection, Inventory, Snapshot};
use crate::domain::{CapturePath, SinkName, SourceName, VideoNode};
use crate::pipeline::{Direction, Incompatible, Inlet, Outlet, Pipeline, Route};
use crate::serial::SerialPort;

/// Which column something is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Here,
    There,
}

/// One end of a potential wire.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum End {
    From(Outlet),
    To(Inlet),
}

impl End {
    pub fn side(&self) -> Side {
        match self {
            Self::From(
                Outlet::LocalInput(_) | Outlet::LocalCapture(_) | Outlet::LocalSerial(_),
            )
            | Self::To(Inlet::LocalOutput(_) | Inlet::LocalLoopback(_) | Inlet::LocalNewSerial) => {
                Side::Here
            }
            Self::From(
                Outlet::RemoteNewSpeaker
                | Outlet::RemoteOutput(_)
                | Outlet::RemoteCapture(_)
                | Outlet::RemoteSerial(_),
            )
            | Self::To(Inlet::RemoteNewMic | Inlet::RemoteLoopback(_) | Inlet::RemoteNewSerial) => {
                Side::There
            }
        }
    }
}

/// Joins two ends, in whichever order the user picked them.
pub fn join(a: &End, b: &End) -> Result<Route, Incompatible> {
    match (a, b) {
        (End::From(from), End::To(to)) | (End::To(to), End::From(from)) => Route::connect(from, to),
        _ => Err(Incompatible),
    }
}

/// A card in one of the columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Port {
    pub end: End,
    pub title: String,
    pub detail: &'static str,
}

fn port(end: End, title: impl Into<String>, detail: &'static str) -> Port {
    Port {
        end,
        title: title.into(),
        detail,
    }
}

fn input_label(inventory: &Inventory, name: &SourceName) -> String {
    inventory
        .inputs
        .iter()
        .find(|d| d.name == *name)
        .map_or_else(|| name.to_string(), |d| d.label.clone())
}

fn output_label(inventory: &Inventory, name: &SinkName) -> String {
    inventory
        .outputs
        .iter()
        .find(|d| d.name == *name)
        .map_or_else(|| name.to_string(), |d| d.label.clone())
}

fn capture_label(inventory: &Inventory, path: &CapturePath) -> String {
    inventory
        .video
        .captures
        .iter()
        .find(|d| d.path == *path)
        .map_or_else(|| path.to_string(), |d| d.label.clone())
}

fn loopback_label(inventory: &Inventory, node: VideoNode) -> String {
    inventory
        .video
        .loopbacks
        .iter()
        .find(|d| d.node == node)
        .map_or_else(|| node.to_string(), |d| format!("{} ({node})", d.label))
}

fn serial_label(inventory: &Inventory, port: &SerialPort) -> String {
    inventory
        .serial
        .iter()
        .find(|d| d.port == *port)
        .map_or_else(|| port.to_string(), |d| d.label.clone())
}

const NEW_SERIAL: &str = "New virtual serial port";

pub fn title(end: &End, snapshot: &Snapshot) -> String {
    match end {
        End::From(Outlet::LocalInput(name)) => input_label(&snapshot.local, name),
        End::From(Outlet::RemoteNewSpeaker) => "New virtual speaker".into(),
        End::From(Outlet::RemoteOutput(name)) => output_label(&snapshot.remote, name),
        End::From(Outlet::LocalCapture(path)) => capture_label(&snapshot.local, path),
        End::From(Outlet::RemoteCapture(path)) => capture_label(&snapshot.remote, path),
        End::To(Inlet::RemoteNewMic) => "New virtual microphone".into(),
        End::To(Inlet::LocalOutput(name)) => output_label(&snapshot.local, name),
        End::To(Inlet::LocalLoopback(node)) => loopback_label(&snapshot.local, *node),
        End::To(Inlet::RemoteLoopback(node)) => loopback_label(&snapshot.remote, *node),
        End::From(Outlet::LocalSerial(port)) => serial_label(&snapshot.local, port),
        End::From(Outlet::RemoteSerial(port)) => serial_label(&snapshot.remote, port),
        End::To(Inlet::LocalNewSerial | Inlet::RemoteNewSerial) => NEW_SERIAL.into(),
    }
}

fn serial_ports(inventory: &Inventory, outlet: fn(SerialPort) -> Outlet) -> Vec<Port> {
    inventory
        .serial
        .iter()
        .map(|d| {
            let detail = if d.accessible {
                "serial port · share"
            } else {
                "serial port · no permission (join dialout or uucp)"
            };
            port(End::From(outlet(d.port.clone())), &d.label, detail)
        })
        .collect()
}

/// The cards of one column. Ends used by a wire are always included, so a wire
/// to an unplugged device can still be seen and removed.
pub fn ports(side: Side, snapshot: &Snapshot, pipeline: &Pipeline) -> Vec<Port> {
    let mut ports: Vec<Port> = match side {
        Side::Here => {
            let inputs = snapshot.local.inputs.iter().map(|d| {
                let end = End::From(Outlet::LocalInput(d.name.clone()));
                port(end, &d.label, "input · send")
            });
            let outputs = snapshot.local.outputs.iter().map(|d| {
                let end = End::To(Inlet::LocalOutput(d.name.clone()));
                port(end, &d.label, "output · play here")
            });
            let captures = snapshot.local.video.captures.iter().map(|d| {
                let end = End::From(Outlet::LocalCapture(d.path.clone()));
                port(end, &d.label, "video · send")
            });
            let loopbacks = snapshot.local.video.loopbacks.iter().map(|d| {
                let end = End::To(Inlet::LocalLoopback(d.node));
                port(
                    end,
                    loopback_label(&snapshot.local, d.node),
                    "virtual camera · show here",
                )
            });
            // Only worth offering if there is a port there to connect to it.
            let new_serial = (!snapshot.remote.serial.is_empty()).then(|| {
                let end = End::To(Inlet::LocalNewSerial);
                port(end, NEW_SERIAL, "appears here as a serial port")
            });
            inputs
                .chain(outputs)
                .chain(captures)
                .chain(loopbacks)
                .chain(serial_ports(&snapshot.local, Outlet::LocalSerial))
                .chain(new_serial)
                .collect()
        }
        Side::There => {
            let new = [
                (
                    End::To(Inlet::RemoteNewMic),
                    "appears there as a microphone",
                ),
                (
                    End::From(Outlet::RemoteNewSpeaker),
                    "appears there as a speaker",
                ),
            ];
            let new = new
                .into_iter()
                .map(|(end, detail)| port(end.clone(), title(&end, snapshot), detail));
            let outputs = snapshot.remote.outputs.iter().map(|d| {
                let end = End::From(Outlet::RemoteOutput(d.name.clone()));
                port(end, &d.label, "output · listen in")
            });
            let loopbacks = snapshot.remote.video.loopbacks.iter().map(|d| {
                let end = End::To(Inlet::RemoteLoopback(d.node));
                port(
                    end,
                    loopback_label(&snapshot.remote, d.node),
                    "virtual camera · show there",
                )
            });
            let captures = snapshot.remote.video.captures.iter().map(|d| {
                let end = End::From(Outlet::RemoteCapture(d.path.clone()));
                port(end, &d.label, "video · watch")
            });
            let new_serial = (!snapshot.local.serial.is_empty()).then(|| {
                let end = End::To(Inlet::RemoteNewSerial);
                port(end, NEW_SERIAL, "appears there as a serial port")
            });
            new.chain(outputs)
                .chain(loopbacks)
                .chain(captures)
                .chain(new_serial)
                .chain(serial_ports(&snapshot.remote, Outlet::RemoteSerial))
                .collect()
        }
    };
    let used = pipeline
        .routes()
        .iter()
        .flat_map(|r| [End::From(r.outlet()), End::To(r.inlet())]);
    for end in used {
        if end.side() == side && !ports.iter().any(|p| p.end == end) {
            ports.push(port(end.clone(), title(&end, snapshot), "not available"));
        }
    }
    ports
}

/// How to add a virtual camera. It needs root, which is left to the user.
fn add_camera_command(number: usize) -> String {
    format!("sudo v4l2loopback-ctl add -x 1 -n \"lanaudio {number}\"")
}

/// The same when the kernel module is not loaded yet.
pub const LOAD_LOOPBACK: &str = "sudo modprobe v4l2loopback exclusive_caps=1 card_label=lanaudio";

/// Advice for a column that has no virtual camera free to receive video. Each
/// one takes a single wire, so two sources need two cameras.
pub fn hint(side: Side, snapshot: &Snapshot, pipeline: &Pipeline) -> Option<String> {
    let (inventory, place) = match side {
        Side::Here => (&snapshot.local, "here"),
        Side::There if snapshot.connection == Connection::Connected => (&snapshot.remote, "there"),
        Side::There => return None,
    };
    let cameras = &inventory.video.loopbacks;
    if cameras.is_empty() {
        return Some(format!(
            "To receive video {place}, load a virtual camera {place}:\n{LOAD_LOOPBACK}"
        ));
    }
    let fed = |node| {
        let inlet = match side {
            Side::Here => Inlet::LocalLoopback(node),
            Side::There => Inlet::RemoteLoopback(node),
        };
        pipeline.routes().iter().any(|r| r.inlet() == inlet)
    };
    cameras.iter().all(|camera| fed(camera.node)).then(|| {
        format!(
            "Every virtual camera {place} is in use. For another video source, add one {place}:\n{}",
            add_camera_command(cameras.len() + 1)
        )
    })
}

/// One line saying where a wire goes.
pub fn describe(route: &Route, snapshot: &Snapshot) -> String {
    format!(
        "{} → {}",
        title(&End::From(route.outlet()), snapshot),
        title(&End::To(route.inlet()), snapshot)
    )
}

/// A wire that names a device by its number, renamed to the stable path of the
/// device that has that number now. Setups saved by earlier versions, or edited
/// by hand, are moved over this way.
pub fn pinned(route: &Route, snapshot: &Snapshot) -> Option<Route> {
    let capture = |inventory: &Inventory, old: &CapturePath| {
        inventory
            .video
            .captures
            .iter()
            .find(|d| d.node.to_string() == old.as_str() && d.path != *old)
            .map(|d| d.path.clone())
    };
    let serial = |inventory: &Inventory, old: &SerialPort| {
        inventory
            .serial
            .iter()
            .find(|d| d.node == *old && d.port != *old)
            .map(|d| d.port.clone())
    };
    let (local, remote) = (&snapshot.local, &snapshot.remote);
    Some(match route {
        Route::SendVideo {
            capture: old,
            loopback,
        } => Route::SendVideo {
            capture: capture(local, old)?,
            loopback: *loopback,
        },
        Route::ReceiveVideo {
            capture: old,
            loopback,
        } => Route::ReceiveVideo {
            capture: capture(remote, old)?,
            loopback: *loopback,
        },
        Route::SendSerial { port } => Route::SendSerial {
            port: serial(local, port)?,
        },
        Route::ReceiveSerial { port } => Route::ReceiveSerial {
            port: serial(remote, port)?,
        },
        _ => return None,
    })
}

/// For a wire sending video from a device that also has sound, such as an HDMI
/// grabber: the wire that would send the sound too, if there is not one yet.
/// It is only ever offered; video and audio stay separate wires.
pub fn companion_audio(route: &Route, snapshot: &Snapshot, pipeline: &Pipeline) -> Option<Route> {
    let Route::SendVideo { capture, .. } = route else {
        return None;
    };
    let usb = snapshot
        .local
        .video
        .captures
        .iter()
        .find(|d| d.path == *capture)?
        .usb
        .as_ref()?;
    let input = snapshot
        .local
        .inputs
        .iter()
        .find(|d| d.usb.as_ref() == Some(usb))?;
    let audio = Route::SendInput {
        input: input.name.clone(),
    };
    (!pipeline.routes().contains(&audio)).then_some(audio)
}

/// Where the virtual port made by a serial wire can be opened.
pub fn virtual_port_path(route: &Route) -> Option<String> {
    match route {
        Route::SendSerial { port } | Route::ReceiveSerial { port } => {
            Some(format!("$XDG_RUNTIME_DIR/{}", port.virtual_name()))
        }
        _ => None,
    }
}

/// Whether a wire does something on the other computer, and so needs
/// permission.
pub fn touches_other_computer(route: &Route) -> bool {
    route.direction() != Direction::WithinLocal
}

/// What allowing a wire will do to the other computer, in plain words.
pub fn consequence(route: &Route, snapshot: &Snapshot) -> String {
    match route {
        Route::Monitor { input, play_on } => format!(
            "Play “{}” on “{}” on this computer.",
            input_label(&snapshot.local, input),
            output_label(&snapshot.local, play_on)
        ),
        Route::SendInput { input } => format!(
            "Create a microphone there that carries “{}” from this computer.",
            input_label(&snapshot.local, input)
        ),
        Route::ReceiveNewSpeaker { play_on } => format!(
            "Create a speaker there; what plays on it is heard on “{}” here.",
            output_label(&snapshot.local, play_on)
        ),
        Route::MirrorOutput { remote, play_on } => format!(
            "Listen to everything played there on “{}”, and play it on “{}” here.",
            output_label(&snapshot.remote, remote),
            output_label(&snapshot.local, play_on)
        ),
        Route::SendVideo { capture, loopback } => format!(
            "Show “{}” from this computer on the virtual camera {loopback} there.",
            capture_label(&snapshot.local, capture)
        ),
        Route::ReceiveVideo { capture, loopback } => format!(
            "Record “{}” there and show it on the virtual camera {loopback} here.",
            capture_label(&snapshot.remote, capture)
        ),
        Route::SendSerial { port } => format!(
            "Create a serial port there, at $XDG_RUNTIME_DIR/{}, connected to “{}” here.",
            port.virtual_name(),
            serial_label(&snapshot.local, port)
        ),
        Route::ReceiveSerial { port } => format!(
            "Open “{}” there and connect it to a new serial port here, at $XDG_RUNTIME_DIR/{}.",
            serial_label(&snapshot.remote, port),
            port.virtual_name()
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::devices::AudioInput;

    fn mic() -> End {
        End::From(Outlet::LocalInput("mic".parse().unwrap()))
    }

    fn snapshot() -> Snapshot {
        Snapshot {
            local: Inventory {
                inputs: vec![AudioInput {
                    name: "mic".parse().unwrap(),
                    label: "Shure".into(),
                    usb: None,
                }],
                ..Inventory::default()
            },
            ..Snapshot::default()
        }
    }

    #[test]
    fn ends_join_in_either_order() {
        let to = End::To(Inlet::RemoteNewMic);
        assert_eq!(join(&mic(), &to), join(&to, &mic()));
        assert!(join(&mic(), &to).is_ok());
    }

    #[test]
    fn two_starts_or_two_ends_do_not_join() {
        assert_eq!(join(&mic(), &mic()), Err(Incompatible));
        let to = End::To(Inlet::RemoteNewMic);
        assert_eq!(join(&to, &to), Err(Incompatible));
    }

    #[test]
    fn the_other_column_always_offers_new_virtual_devices() {
        let ports = ports(Side::There, &Snapshot::default(), &Pipeline::default());
        assert_eq!(ports.len(), 2);
        assert!(ports.iter().all(|p| p.end.side() == Side::There));
    }

    #[test]
    fn an_unplugged_device_with_a_wire_is_still_shown() {
        let mut pipeline = Pipeline::default();
        pipeline
            .add(Route::SendInput {
                input: "gone".parse().unwrap(),
            })
            .unwrap();
        let ports = ports(Side::Here, &snapshot(), &pipeline);
        assert_eq!(ports.len(), 2);
        assert_eq!(ports[1].detail, "not available");
    }

    #[test]
    fn video_wires_join_a_capture_to_a_virtual_camera() {
        let capture = End::From(Outlet::LocalCapture("/dev/video0".parse().unwrap()));
        let there = End::To(Inlet::RemoteLoopback(VideoNode(4)));
        let here = End::To(Inlet::LocalLoopback(VideoNode(4)));
        assert!(join(&capture, &there).is_ok());
        assert!(join(&capture, &here).is_err());
    }

    #[test]
    fn missing_virtual_camera_comes_with_the_command_to_load_one() {
        let here = hint(Side::Here, &Snapshot::default(), &Pipeline::default()).unwrap();
        assert!(here.contains(LOAD_LOOPBACK));
        // Nothing is known about the other computer until connected.
        let there = hint(Side::There, &Snapshot::default(), &Pipeline::default());
        assert_eq!(there, None);
    }

    #[test]
    fn two_sources_go_to_two_virtual_cameras() {
        let mut snapshot = Snapshot {
            connection: Connection::Connected,
            ..Snapshot::default()
        };
        snapshot.remote.video = crate::video::devices::parse(
            "video4\t0\tloopback\tno\t/dev/video4\t\tcamera\n\
             video5\t0\tloopback\tno\t/dev/video5\t\tstb\n",
        );
        let wire = |capture: u32, loopback| Route::SendVideo {
            capture: VideoNode(capture).to_string().parse().unwrap(),
            loopback: VideoNode(loopback),
        };
        let mut pipeline = Pipeline::default();
        pipeline.add(wire(0, 4)).unwrap();
        // One camera is still free, so there is nothing to advise.
        assert_eq!(hint(Side::There, &snapshot, &pipeline), None);
        pipeline.add(wire(2, 5)).unwrap();
        let full = hint(Side::There, &snapshot, &pipeline).unwrap();
        assert!(full.contains("v4l2loopback-ctl add -x 1 -n \"lanaudio 3\""));
    }

    #[test]
    fn an_input_can_be_wired_to_an_output_on_this_computer() {
        let speakers = End::To(Inlet::LocalOutput("hp".parse().unwrap()));
        let route = join(&mic(), &speakers).unwrap();
        assert!(!touches_other_computer(&route));
    }

    #[test]
    fn a_virtual_serial_port_is_offered_only_when_there_is_one_to_mirror() {
        let offered = |snapshot: &Snapshot| {
            ports(Side::Here, snapshot, &Pipeline::default())
                .iter()
                .any(|p| p.end == End::To(Inlet::LocalNewSerial))
        };
        let mut snapshot = Snapshot::default();
        assert!(!offered(&snapshot));
        snapshot.remote.serial = crate::serial::parse("ttyUSB0\tyes\t/dev/ttyUSB0\tBoard\n");
        assert!(offered(&snapshot));
    }

    #[test]
    fn numbered_devices_are_pinned_to_their_stable_paths() {
        let mut snapshot = snapshot();
        snapshot.local.serial =
            crate::serial::parse("ttyUSB0\tyes\t/dev/serial/by-id/usb-board\tBoard\n");
        let numbered = Route::SendSerial {
            port: "ttyUSB0".parse().unwrap(),
        };
        let stable = Route::SendSerial {
            port: "/dev/serial/by-id/usb-board".parse().unwrap(),
        };
        assert_eq!(pinned(&numbered, &snapshot), Some(stable.clone()));
        assert_eq!(pinned(&stable, &snapshot), None);
        // Nothing is known about a port that is not plugged in.
        assert_eq!(pinned(&numbered, &Snapshot::default()), None);
    }

    #[test]
    fn a_grabbers_sound_is_offered_with_its_picture_until_wired() {
        let mut snapshot = snapshot();
        snapshot.local.inputs[0].usb = crate::domain::UsbDevice::from_port("8-1");
        snapshot.local.video = crate::video::devices::parse(
            "video0\t0\tcapture\tyes\t/dev/video0\t8-1\tGrabber\n\
             video2\t0\tcapture\tyes\t/dev/video2\t3-4\tWebcam\n",
        );
        let video = |path: &str| Route::SendVideo {
            capture: path.parse().unwrap(),
            loopback: VideoNode(4),
        };
        let audio = Route::SendInput {
            input: "mic".parse().unwrap(),
        };
        let mut pipeline = Pipeline::default();
        let grabber = video("/dev/video0");
        assert_eq!(
            companion_audio(&grabber, &snapshot, &pipeline),
            Some(audio.clone())
        );
        // A different device has nothing to offer.
        let webcam = video("/dev/video2");
        assert_eq!(companion_audio(&webcam, &snapshot, &pipeline), None);
        pipeline.add(audio).unwrap();
        assert_eq!(companion_audio(&grabber, &snapshot, &pipeline), None);
    }

    #[test]
    fn descriptions_use_friendly_names() {
        let route = join(&mic(), &End::To(Inlet::RemoteNewMic)).unwrap();
        assert_eq!(
            describe(&route, &snapshot()),
            "Shure → New virtual microphone"
        );
        assert!(consequence(&route, &snapshot()).contains("Shure"));
    }
}
