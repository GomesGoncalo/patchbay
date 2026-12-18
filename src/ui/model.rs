//! What the pipeline editor shows, worked out without any widgets.

use crate::controller::{Connection, Inventory, Snapshot};
use crate::devices::{Place, Virtual, VirtualKind, Virtuals};
use crate::domain::{SinkName, SourceName, VideoNode, VideoSource, VideoTarget};
use crate::pipeline::{Direction, Incompatible, Inlet, Kind, Outlet, Pipeline, Route};
use crate::prefs::{DeviceId, DevicePrefs, SectionId};
use crate::preview::Source;
use crate::relay::Status;
use crate::serial::SerialPort;

/// Which column something is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
                Outlet::LocalInput(_)
                | Outlet::LocalVideo(_)
                | Outlet::LocalSerial(_)
                | Outlet::LocalClipboard
                | Outlet::LocalLock,
            )
            | Self::To(Inlet::LocalOutput(_) | Inlet::LocalView(_) | Inlet::LocalNewSerial) => {
                Side::Here
            }
            Self::From(
                Outlet::RemoteNewSpeaker
                | Outlet::RemoteOutput(_)
                | Outlet::RemoteVideo(_)
                | Outlet::RemoteSerial(_),
            )
            | Self::To(
                Inlet::RemoteMic(_)
                | Inlet::RemoteNewMic
                | Inlet::RemoteView(_)
                | Inlet::RemoteNewSerial
                | Inlet::RemoteClipboard
                | Inlet::RemoteLock,
            ) => Side::There,
        }
    }
}

impl End {
    pub fn kind(&self) -> Kind {
        match self {
            Self::From(
                Outlet::LocalInput(_) | Outlet::RemoteNewSpeaker | Outlet::RemoteOutput(_),
            )
            | Self::To(Inlet::RemoteNewMic | Inlet::RemoteMic(_) | Inlet::LocalOutput(_)) => {
                Kind::Audio
            }
            Self::From(Outlet::LocalVideo(_) | Outlet::RemoteVideo(_))
            | Self::To(Inlet::LocalView(_) | Inlet::RemoteView(_)) => Kind::Video,
            Self::From(Outlet::LocalSerial(_) | Outlet::RemoteSerial(_))
            | Self::To(Inlet::LocalNewSerial | Inlet::RemoteNewSerial) => Kind::Serial,
            Self::From(Outlet::LocalClipboard | Outlet::LocalLock)
            | Self::To(Inlet::RemoteClipboard | Inlet::RemoteLock) => Kind::Other,
        }
    }

    /// What this end is remembered as.
    pub fn id(&self) -> DeviceId {
        let view = |target: &VideoTarget| match target {
            VideoTarget::Camera(node) => node.to_string(),
            VideoTarget::Window => "window".into(),
        };
        let what = match self {
            Self::From(Outlet::LocalInput(name)) => format!("input {name}"),
            Self::From(Outlet::RemoteNewSpeaker) => "new speaker".into(),
            Self::From(Outlet::RemoteOutput(name)) => format!("output {name}"),
            Self::From(Outlet::LocalVideo(source) | Outlet::RemoteVideo(source)) => {
                format!("video {source}")
            }
            Self::From(Outlet::LocalSerial(port) | Outlet::RemoteSerial(port)) => {
                format!("serial {port}")
            }
            Self::From(Outlet::LocalClipboard) | Self::To(Inlet::RemoteClipboard) => {
                "clipboard".into()
            }
            Self::From(Outlet::LocalLock) | Self::To(Inlet::RemoteLock) => "lock".into(),
            Self::To(Inlet::RemoteNewMic) => "new microphone".into(),
            Self::To(Inlet::RemoteMic(name)) => format!("microphone {name}"),
            Self::To(Inlet::LocalOutput(name)) => format!("output {name}"),
            Self::To(Inlet::LocalView(target) | Inlet::RemoteView(target)) => {
                format!("view {}", view(target))
            }
            Self::To(Inlet::LocalNewSerial | Inlet::RemoteNewSerial) => "new serial".into(),
        };
        let side = match self.side() {
            Side::Here => "here",
            Side::There => "there",
        };
        DeviceId(format!("{side} {what}"))
    }

    /// Whether this is an actual device, which the user may want to name,
    /// rather than something patchbay offers to create.
    pub fn can_be_renamed(&self) -> bool {
        match self {
            Self::From(
                Outlet::LocalInput(_)
                | Outlet::RemoteOutput(_)
                | Outlet::LocalVideo(_)
                | Outlet::RemoteVideo(_)
                | Outlet::LocalSerial(_)
                | Outlet::RemoteSerial(_),
            )
            | Self::To(
                Inlet::LocalOutput(_)
                | Inlet::RemoteMic(_)
                | Inlet::LocalView(VideoTarget::Camera(_))
                | Inlet::RemoteView(VideoTarget::Camera(_)),
            ) => true,
            Self::From(Outlet::RemoteNewSpeaker | Outlet::LocalClipboard | Outlet::LocalLock)
            | Self::To(
                Inlet::RemoteNewMic
                | Inlet::LocalView(VideoTarget::Window)
                | Inlet::RemoteView(VideoTarget::Window)
                | Inlet::LocalNewSerial
                | Inlet::RemoteNewSerial
                | Inlet::RemoteClipboard
                | Inlet::RemoteLock,
            ) => false,
        }
    }
}

/// The snapshot with the user's own names in place of the devices'.
pub fn with_names(mut snapshot: Snapshot, prefs: &DevicePrefs) -> Snapshot {
    let rename = |end: End, label: &mut String| {
        if let Some(name) = prefs.name(&end.id()) {
            name.as_str().clone_into(label);
        }
    };
    for d in &mut snapshot.local.inputs {
        rename(End::From(Outlet::LocalInput(d.name.clone())), &mut d.label);
    }
    for d in &mut snapshot.local.outputs {
        rename(End::To(Inlet::LocalOutput(d.name.clone())), &mut d.label);
    }
    for d in &mut snapshot.remote.outputs {
        rename(
            End::From(Outlet::RemoteOutput(d.name.clone())),
            &mut d.label,
        );
    }
    for d in &mut snapshot.remote.microphones {
        rename(End::To(Inlet::RemoteMic(d.name.clone())), &mut d.label);
    }
    type Video = fn(VideoSource) -> Outlet;
    type View = fn(VideoTarget) -> Inlet;
    type Serial = fn(SerialPort) -> Outlet;
    let sides: [(&mut Inventory, Video, View, Serial); 2] = [
        (
            &mut snapshot.local,
            Outlet::LocalVideo,
            Inlet::LocalView,
            Outlet::LocalSerial,
        ),
        (
            &mut snapshot.remote,
            Outlet::RemoteVideo,
            Inlet::RemoteView,
            Outlet::RemoteSerial,
        ),
    ];
    for (inventory, video, view, serial) in sides {
        for d in &mut inventory.video.captures {
            let source = VideoSource::Camera(d.path.clone());
            rename(End::From(video(source)), &mut d.label);
        }
        for s in &mut inventory.video.screens {
            let source = VideoSource::Screen(s.name.clone());
            rename(End::From(video(source)), &mut s.label);
        }
        for d in &mut inventory.video.loopbacks {
            rename(End::To(view(VideoTarget::Camera(d.node))), &mut d.label);
        }
        for d in &mut inventory.serial {
            rename(End::From(serial(d.port.clone())), &mut d.label);
        }
    }
    snapshot
}

/// The snapshot with the virtual devices the user made, which the sound
/// servers only list while a wire is using them.
pub fn with_virtuals(mut snapshot: Snapshot, virtuals: &Virtuals) -> Snapshot {
    let here = &mut snapshot.local;
    for device in virtuals.on(Place::Here) {
        here.outputs.extend(device.output());
        here.inputs.extend(device.input());
    }
    let there = &mut snapshot.remote;
    for device in virtuals.on(Place::There) {
        match device.kind {
            // Listened in on, like any other output there.
            VirtualKind::Speaker => there.outputs.extend(device.output()),
            VirtualKind::Microphone => there.microphones.extend(device.output()),
        }
    }
    snapshot
}

impl End {
    /// The virtual device this end belongs to, if it is one of the user's.
    pub fn virtual_device(&self) -> Option<Virtual> {
        match self {
            Self::From(Outlet::LocalInput(name)) => Virtual::of_source(name),
            Self::To(Inlet::LocalOutput(name) | Inlet::RemoteMic(name))
            | Self::From(Outlet::RemoteOutput(name)) => Virtual::of_sink(name),
            _ => None,
        }
    }
}

/// Every card that stands for `device`, which is two for a speaker here: one to
/// wire from and one to wire into.
pub fn ends_of(device: Virtual, place: Place) -> Vec<End> {
    let sink = device.sink_name().parse().ok();
    let source = device.source_name().parse().ok();
    match (place, device.kind) {
        (Place::Here, VirtualKind::Speaker) => [
            source.map(|n| End::From(Outlet::LocalInput(n))),
            sink.map(|n| End::To(Inlet::LocalOutput(n))),
        ]
        .into_iter()
        .flatten()
        .collect(),
        (Place::Here, VirtualKind::Microphone) => sink
            .map(|n| End::To(Inlet::LocalOutput(n)))
            .into_iter()
            .collect(),
        (Place::There, VirtualKind::Speaker) => sink
            .map(|n| End::From(Outlet::RemoteOutput(n)))
            .into_iter()
            .collect(),
        (Place::There, VirtualKind::Microphone) => sink
            .map(|n| End::To(Inlet::RemoteMic(n)))
            .into_iter()
            .collect(),
    }
}

/// Which computer a column is about.
pub fn place(side: Side) -> Place {
    match side {
        Side::Here => Place::Here,
        Side::There => Place::There,
    }
}

/// Whether a wire uses any card of this device, which then has to stay.
pub fn virtual_in_use(device: Virtual, side: Side, pipeline: &Pipeline) -> bool {
    ends_of(device, place(side))
        .iter()
        .any(|end| in_use(end, pipeline))
}

/// What one column shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Column {
    /// Cards grouped by what they carry, without empty groups.
    pub sections: Vec<(Kind, Vec<Port>)>,
    /// How many cards the user has hidden, shown or not.
    pub hidden: usize,
    /// Groups showing only their heading.
    pub collapsed: Vec<Kind>,
}

/// What a group is remembered as.
pub fn section_id(side: Side, kind: Kind) -> SectionId {
    let side = match side {
        Side::Here => "here",
        Side::There => "there",
    };
    SectionId(format!("{side}/{}", heading(kind).to_lowercase()))
}

pub fn heading(kind: Kind) -> &'static str {
    match kind {
        Kind::Audio => "Audio",
        Kind::Video => "Video",
        Kind::Serial => "Serial",
        Kind::Other => "Other",
    }
}

fn in_use(end: &End, pipeline: &Pipeline) -> bool {
    pipeline
        .routes()
        .iter()
        .any(|r| *end == End::From(r.outlet()) || *end == End::To(r.inlet()))
}

/// Whether the user may hide this card. One with a wire has to stay.
pub fn can_be_hidden(end: &End, pipeline: &Pipeline) -> bool {
    !in_use(end, pipeline)
}

pub fn column(
    side: Side,
    snapshot: &Snapshot,
    pipeline: &Pipeline,
    prefs: &DevicePrefs,
    show_hidden: bool,
) -> Column {
    let mut hidden = 0;
    let mut cards = Vec::new();
    for mut card in ports(side, snapshot, pipeline) {
        if prefs.is_hidden(&card.end.id()) && !in_use(&card.end, pipeline) {
            hidden += 1;
            if !show_hidden {
                continue;
            }
            card.detail = "hidden";
        }
        cards.push(card);
    }
    // A stable sort, so each group keeps its order.
    cards.sort_by_key(|card| card.end.kind());
    let mut sections: Vec<(Kind, Vec<Port>)> = Vec::new();
    for card in cards {
        let kind = card.end.kind();
        match sections.last_mut() {
            Some((last, group)) if *last == kind => group.push(card),
            _ => sections.push((kind, vec![card])),
        }
    }
    let collapsed = sections
        .iter()
        .map(|(kind, _)| *kind)
        .filter(|kind| prefs.is_collapsed(&section_id(side, *kind)))
        .collect();
    Column {
        sections,
        hidden,
        collapsed,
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

fn microphone_label(inventory: &Inventory, name: &SinkName) -> String {
    inventory
        .microphones
        .iter()
        .find(|d| d.name == *name)
        .map_or_else(|| name.to_string(), |d| d.label.clone())
}

fn screen_title(label: &str, name: &str) -> String {
    format!("Screen {name}: {label}")
}

fn source_label(inventory: &Inventory, source: &VideoSource) -> String {
    let found = match source {
        VideoSource::Camera(path) => inventory
            .video
            .captures
            .iter()
            .find(|d| d.path == *path)
            .map(|d| d.label.clone()),
        VideoSource::Screen(name) => inventory
            .video
            .screens
            .iter()
            .find(|s| s.name == *name)
            .map(|s| screen_title(&s.label, name.as_str())),
    };
    found.unwrap_or_else(|| source.to_string())
}

const NEW_WINDOW: &str = "New window";

fn target_label(inventory: &Inventory, target: VideoTarget) -> String {
    match target {
        VideoTarget::Camera(node) => loopback_label(inventory, node),
        VideoTarget::Window => NEW_WINDOW.into(),
    }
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
const LOCK: &str = "Screen lock";
const LOCK_DETAIL: &str = "lock, unlock and stay awake together";

pub fn title(end: &End, snapshot: &Snapshot) -> String {
    match end {
        End::From(Outlet::LocalInput(name)) => input_label(&snapshot.local, name),
        End::From(Outlet::RemoteNewSpeaker) => "New virtual speaker".into(),
        End::From(Outlet::RemoteOutput(name)) => output_label(&snapshot.remote, name),
        End::From(Outlet::LocalVideo(source)) => source_label(&snapshot.local, source),
        End::From(Outlet::RemoteVideo(source)) => source_label(&snapshot.remote, source),
        End::To(Inlet::RemoteNewMic) => "New virtual microphone".into(),
        End::To(Inlet::RemoteMic(name)) => microphone_label(&snapshot.remote, name),
        End::To(Inlet::LocalOutput(name)) => output_label(&snapshot.local, name),
        End::To(Inlet::LocalView(target)) => target_label(&snapshot.local, *target),
        End::To(Inlet::RemoteView(target)) => target_label(&snapshot.remote, *target),
        End::From(Outlet::LocalSerial(port)) => serial_label(&snapshot.local, port),
        End::From(Outlet::RemoteSerial(port)) => serial_label(&snapshot.remote, port),
        End::To(Inlet::LocalNewSerial | Inlet::RemoteNewSerial) => NEW_SERIAL.into(),
        End::From(Outlet::LocalClipboard) | End::To(Inlet::RemoteClipboard) => "Clipboard".into(),
        End::From(Outlet::LocalLock) | End::To(Inlet::RemoteLock) => LOCK.into(),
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

/// Cards for the cameras and screens of one computer.
fn video_sources(
    inventory: &Inventory,
    outlet: fn(VideoSource) -> Outlet,
    camera: &'static str,
    screen: &'static str,
) -> Vec<Port> {
    let cameras = inventory.video.captures.iter().map(|d| {
        let end = End::From(outlet(VideoSource::Camera(d.path.clone())));
        port(end, &d.label, camera)
    });
    let screens = inventory.video.screens.iter().map(|s| {
        let end = End::From(outlet(VideoSource::Screen(s.name.clone())));
        port(end, screen_title(&s.label, s.name.as_str()), screen)
    });
    cameras.chain(screens).collect()
}

fn has_video(inventory: &Inventory) -> bool {
    !inventory.video.captures.is_empty() || !inventory.video.screens.is_empty()
}

/// The cards of one column. Ends used by a wire are always included, so a wire
/// to an unplugged device can still be seen and removed.
pub fn ports(side: Side, snapshot: &Snapshot, pipeline: &Pipeline) -> Vec<Port> {
    let mut ports: Vec<Port> = match side {
        Side::Here => {
            let inputs = snapshot.local.inputs.iter().map(|d| {
                let end = End::From(Outlet::LocalInput(d.name.clone()));
                let detail = match end.virtual_device() {
                    Some(_) => "virtual speaker · send what plays",
                    None if d.name.as_str().ends_with(".monitor") => "speaker · send what plays",
                    None => "input · send",
                };
                port(end, &d.label, detail)
            });
            let outputs = snapshot.local.outputs.iter().map(|d| {
                let end = End::To(Inlet::LocalOutput(d.name.clone()));
                let detail = match end.virtual_device().map(|v| v.kind) {
                    Some(VirtualKind::Speaker) => "virtual speaker · play here",
                    Some(VirtualKind::Microphone) => "virtual microphone · apps here record it",
                    None => "output · play here",
                };
                port(end, &d.label, detail)
            });
            let sources = video_sources(
                &snapshot.local,
                Outlet::LocalVideo,
                "video · send",
                "screen · share",
            );
            // Only worth offering if there is something there to show in it.
            let window = has_video(&snapshot.remote).then(|| {
                let end = End::To(Inlet::LocalView(VideoTarget::Window));
                port(end, NEW_WINDOW, "opens here")
            });
            let loopbacks = snapshot.local.video.loopbacks.iter().map(|d| {
                let end = End::To(Inlet::LocalView(VideoTarget::Camera(d.node)));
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
            let clipboard = port(
                End::From(Outlet::LocalClipboard),
                "Clipboard",
                "share both ways",
            );
            let lock = port(End::From(Outlet::LocalLock), LOCK, LOCK_DETAIL);
            inputs
                .chain(outputs)
                .chain(sources)
                .chain(loopbacks)
                .chain(window)
                .chain(serial_ports(&snapshot.local, Outlet::LocalSerial))
                .chain(new_serial)
                .chain([clipboard, lock])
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
                let detail = match end.virtual_device() {
                    Some(_) => "virtual speaker · listen in",
                    None => "output · listen in",
                };
                port(end, &d.label, detail)
            });
            let microphones = snapshot.remote.microphones.iter().map(|d| {
                let end = End::To(Inlet::RemoteMic(d.name.clone()));
                port(end, &d.label, "virtual microphone · appears there")
            });
            let loopbacks = snapshot.remote.video.loopbacks.iter().map(|d| {
                let end = End::To(Inlet::RemoteView(VideoTarget::Camera(d.node)));
                port(
                    end,
                    loopback_label(&snapshot.remote, d.node),
                    "virtual camera · show there",
                )
            });
            let sources = video_sources(
                &snapshot.remote,
                Outlet::RemoteVideo,
                "video · watch",
                "screen · watch",
            );
            let connected = snapshot.connection == Connection::Connected;
            let window = (connected && has_video(&snapshot.local)).then(|| {
                let end = End::To(Inlet::RemoteView(VideoTarget::Window));
                port(end, NEW_WINDOW, "opens there")
            });
            let new_serial = (!snapshot.local.serial.is_empty()).then(|| {
                let end = End::To(Inlet::RemoteNewSerial);
                port(end, NEW_SERIAL, "appears there as a serial port")
            });
            new.chain(outputs)
                .chain(microphones)
                .chain(loopbacks)
                .chain(window)
                .chain(sources)
                .chain(new_serial)
                .chain(serial_ports(&snapshot.remote, Outlet::RemoteSerial))
                .chain([
                    port(
                        End::To(Inlet::RemoteClipboard),
                        "Clipboard",
                        "share both ways",
                    ),
                    port(End::To(Inlet::RemoteLock), LOCK, LOCK_DETAIL),
                ])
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
    format!("sudo v4l2loopback-ctl add -x 1 -n \"patchbay {number}\"")
}

/// The same when the kernel module is not loaded yet.
pub const LOAD_LOOPBACK: &str = "sudo modprobe v4l2loopback exclusive_caps=1 card_label=patchbay";

/// Advice for a column that has no virtual camera free to receive video. Each
/// one takes a single wire, so two sources need two cameras.
pub fn hint(side: Side, snapshot: &Snapshot, pipeline: &Pipeline) -> Option<String> {
    let (inventory, place) = match side {
        Side::Here => (&snapshot.local, "here"),
        Side::There if snapshot.connection == Connection::Connected => (&snapshot.remote, "there"),
        Side::There => return None,
    };
    if inventory.video.needs_wf_recorder {
        return Some(format!(
            "To share the screen {place}, install wf-recorder {place}."
        ));
    }
    let cameras = &inventory.video.loopbacks;
    if cameras.is_empty() {
        return Some(format!(
            "To receive video as a camera {place}, load a virtual camera {place}:\n{LOAD_LOOPBACK}"
        ));
    }
    let fed = |node| {
        let inlet = match side {
            Side::Here => Inlet::LocalView(VideoTarget::Camera(node)),
            Side::There => Inlet::RemoteView(VideoTarget::Camera(node)),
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
    let video = |inventory: &Inventory, old: &VideoSource| match old {
        VideoSource::Camera(old) => inventory
            .video
            .captures
            .iter()
            .find(|d| d.node.to_string() == old.as_str() && d.path != *old)
            .map(|d| VideoSource::Camera(d.path.clone())),
        // The same monitor may be named differently by another desktop.
        VideoSource::Screen(old) => {
            let screens = &inventory.video.screens;
            if screens.iter().any(|s| s.name == *old) {
                return None;
            }
            screens
                .iter()
                .find(|s| s.name.same_connector(old))
                .map(|s| VideoSource::Screen(s.name.clone()))
        }
    };
    let serial = |inventory: &Inventory, old: &SerialPort| {
        inventory
            .serial
            .iter()
            .find(|d| d.node == *old && d.port != *old)
            .map(|d| d.port.clone())
    };
    // A USB sound card that came back with another index or profile. Only when
    // exactly one present device fits, since another wire may use its twin.
    let input = |old: &SourceName| {
        let inputs = &snapshot.local.inputs;
        let mut same = inputs.iter().filter(|d| d.name.same_usb_device(old));
        let found = same.next()?;
        (same.next().is_none() && !inputs.iter().any(|d| d.name == *old))
            .then(|| found.name.clone())
    };
    let output = |old: &SinkName| {
        let outputs = &snapshot.local.outputs;
        let mut same = outputs.iter().filter(|d| d.name.same_usb_device(old));
        let found = same.next()?;
        (same.next().is_none() && !outputs.iter().any(|d| d.name == *old))
            .then(|| found.name.clone())
    };
    let (local, remote) = (&snapshot.local, &snapshot.remote);
    Some(match route {
        Route::SendInput { input: old } => Route::SendInput { input: input(old)? },
        Route::FeedMic { input: old, mic } => Route::FeedMic {
            input: input(old)?,
            mic: mic.clone(),
        },
        Route::Monitor { input: i, play_on } => {
            let (new_in, new_out) = (input(i), output(play_on));
            if new_in.is_none() && new_out.is_none() {
                return None;
            }
            Route::Monitor {
                input: new_in.unwrap_or_else(|| i.clone()),
                play_on: new_out.unwrap_or_else(|| play_on.clone()),
            }
        }
        Route::ReceiveNewSpeaker { play_on } => Route::ReceiveNewSpeaker {
            play_on: output(play_on)?,
        },
        Route::MirrorOutput { remote, play_on } => Route::MirrorOutput {
            remote: remote.clone(),
            play_on: output(play_on)?,
        },
        Route::SendVideo { source, target } => Route::SendVideo {
            source: video(local, source)?,
            target: *target,
        },
        Route::ReceiveVideo { source, target } => Route::ReceiveVideo {
            source: video(remote, source)?,
            target: *target,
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
    let Route::SendVideo {
        source: VideoSource::Camera(capture),
        ..
    } = route
    else {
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

/// What to record to hear what goes through an audio card, if it can be heard:
/// an input itself, or what an output is playing.
pub fn listenable(end: &End, snapshot: &Snapshot) -> Option<Source> {
    let monitor_of = |sink: &SinkName, on: &Inventory| {
        let output = on
            .outputs
            .iter()
            .chain(&on.microphones)
            .find(|device| device.name == *sink)?;
        Some(output.monitor.clone())
    };
    match end {
        End::From(Outlet::LocalInput(input)) => Some(Source::Here(input.clone())),
        End::To(Inlet::LocalOutput(sink)) => monitor_of(sink, &snapshot.local).map(Source::Here),
        End::From(Outlet::RemoteOutput(sink)) | End::To(Inlet::RemoteMic(sink)) => {
            let server = snapshot.remote_audio.clone()?;
            Some(Source::There(server, monitor_of(sink, &snapshot.remote)?))
        }
        _ => None,
    }
}

/// Something on this computer that can be recorded to a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Recordable {
    Audio(SourceName),
    Video(VideoSource),
}

/// What can be recorded here, with what each is called, in the order of the
/// cards. Hidden devices are left out, like their cards.
pub fn recordable(
    snapshot: &Snapshot,
    pipeline: &Pipeline,
    prefs: &DevicePrefs,
) -> Vec<(Recordable, String)> {
    let shown = column(Side::Here, snapshot, pipeline, prefs, false);
    let ports = shown.sections.into_iter().flat_map(|(_, ports)| ports);
    ports
        .filter_map(|port| match port.end {
            End::From(Outlet::LocalInput(input)) => Some((Recordable::Audio(input), port.title)),
            End::From(Outlet::LocalVideo(source)) => Some((Recordable::Video(source), port.title)),
            _ => None,
        })
        .collect()
}

/// The running wire that already has `source` open, if one does. A camera can
/// only be opened once, so it has to be recorded from there. A wire with its
/// picture hidden has let go of the camera.
pub fn wire_showing<'a>(
    source: &VideoSource,
    snapshot: &Snapshot,
    pipeline: &'a Pipeline,
) -> Option<&'a Route> {
    pipeline.routes().iter().find(|route| {
        matches!(route, Route::SendVideo { source: sent, .. } if sent == source)
            && !pipeline.settings(route).muted
            && snapshot
                .routes
                .iter()
                .any(|(r, status)| r == *route && *status == Status::Running)
    })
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

fn shown_on(target: VideoTarget) -> String {
    match target {
        VideoTarget::Camera(node) => format!("on the virtual camera {node}"),
        VideoTarget::Window => "in a new window".into(),
    }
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
        Route::FeedMic { input, mic } => format!(
            "Send “{}” from this computer into “{}” there.",
            input_label(&snapshot.local, input),
            microphone_label(&snapshot.remote, mic)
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
        Route::SendVideo { source, target } => format!(
            "Show “{}” from this computer {} there.",
            source_label(&snapshot.local, source),
            shown_on(*target)
        ),
        Route::ReceiveVideo { source, target } => format!(
            "Record “{}” there and show it {} here.",
            source_label(&snapshot.remote, source),
            shown_on(*target)
        ),
        Route::SendSerial { port } => format!(
            "Create a serial port there, at $XDG_RUNTIME_DIR/{}, connected to “{}” here.",
            port.virtual_name(),
            serial_label(&snapshot.local, port)
        ),
        Route::ShareClipboard => "Share the clipboard both ways: text copied on either \
                                  computer can be pasted on the other. Passwords marked as \
                                  sensitive are left out."
            .to_owned(),
        Route::ShareLock => "Lock or unlock either computer and the other follows. Unlocking \
                              one unlocks the other without asking for its password. On sway, \
                              using one computer keeps the other from going idle and locking."
            .to_owned(),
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
    use crate::devices::{AudioInput, AudioOutput};
    use crate::linux::pactl::AudioServer;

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
    fn inputs_can_be_recorded_unless_hidden() {
        let mut snapshot = Snapshot::default();
        for name in ["desk", "attic"] {
            snapshot.local.inputs.push(AudioInput {
                name: name.parse().unwrap(),
                label: name.to_owned(),
                usb: None,
            });
        }
        let mut prefs = DevicePrefs::default();
        let attic = End::From(Outlet::LocalInput("attic".parse().unwrap()));
        prefs.set_hidden(attic.id(), true);
        assert_eq!(
            recordable(&snapshot, &Pipeline::default(), &prefs),
            [(
                Recordable::Audio("desk".parse().unwrap()),
                "desk".to_owned()
            )]
        );
    }

    #[test]
    fn a_camera_is_taken_from_its_wire_only_while_the_wire_has_it() {
        let source: VideoSource = VideoSource::Camera("/dev/video0".parse().unwrap());
        let route = Route::SendVideo {
            source: source.clone(),
            target: VideoTarget::Window,
        };
        let mut pipeline = Pipeline::default();
        pipeline.add(route.clone()).unwrap();
        let mut snapshot = Snapshot::default();
        assert_eq!(wire_showing(&source, &snapshot, &pipeline), None);

        snapshot.routes.push((route.clone(), Status::Running));
        assert_eq!(wire_showing(&source, &snapshot, &pipeline), Some(&route));
        let other = VideoSource::Camera("/dev/video2".parse().unwrap());
        assert_eq!(wire_showing(&other, &snapshot, &pipeline), None);

        let mut hidden = pipeline.settings(&route);
        hidden.muted = true;
        pipeline.set_settings(&route, hidden);
        assert_eq!(wire_showing(&source, &snapshot, &pipeline), None);
    }

    #[test]
    fn an_input_is_listened_to_directly() {
        let input: SourceName = "mic".parse().unwrap();
        let end = End::From(Outlet::LocalInput(input.clone()));
        assert_eq!(
            listenable(&end, &Snapshot::default()),
            Some(Source::Here(input))
        );
    }

    #[test]
    fn an_output_is_listened_to_through_its_monitor() {
        let mut snapshot = Snapshot::default();
        snapshot.local.outputs.push(AudioOutput {
            name: "speakers".parse().unwrap(),
            label: "Speakers".into(),
            monitor: "speakers.monitor".parse().unwrap(),
        });
        let end = End::To(Inlet::LocalOutput("speakers".parse().unwrap()));
        assert_eq!(
            listenable(&end, &snapshot),
            Some(Source::Here("speakers.monitor".parse().unwrap()))
        );
    }

    #[test]
    fn a_virtual_microphone_is_listened_to_as_programs_hear_it() {
        let device = Virtual {
            id: 1,
            kind: VirtualKind::Microphone,
        };
        let mut snapshot = Snapshot::default();
        snapshot.local.microphones.extend(device.output());
        let end = End::To(Inlet::LocalOutput(device.sink_name().parse().unwrap()));
        assert_eq!(
            listenable(&end, &snapshot),
            Some(Source::Here(device.source_name().parse().unwrap()))
        );
    }

    #[test]
    fn an_output_over_there_is_listened_to_on_its_own_server() {
        let server = AudioServer::Socket("/run/forwarded".into());
        let mut snapshot = Snapshot {
            remote_audio: Some(server.clone()),
            ..Snapshot::default()
        };
        snapshot.remote.outputs.push(AudioOutput {
            name: "speakers".parse().unwrap(),
            label: "Speakers".into(),
            monitor: "speakers.monitor".parse().unwrap(),
        });
        let end = End::From(Outlet::RemoteOutput("speakers".parse().unwrap()));
        assert_eq!(
            listenable(&end, &snapshot),
            Some(Source::There(server, "speakers.monitor".parse().unwrap()))
        );
        snapshot.remote_audio = None;
        assert_eq!(listenable(&end, &snapshot), None);
    }

    #[test]
    fn there_is_nothing_to_listen_to_on_an_unknown_output_or_a_clipboard() {
        let gone = End::To(Inlet::LocalOutput("gone".parse().unwrap()));
        assert_eq!(listenable(&gone, &Snapshot::default()), None);
        let clipboard = End::From(Outlet::LocalClipboard);
        assert_eq!(listenable(&clipboard, &Snapshot::default()), None);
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
        // A microphone, a speaker, the clipboard and the screen lock.
        assert_eq!(ports.len(), 4);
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
        // The mic that is there, the clipboard, the screen lock, and the one
        // that is gone.
        assert_eq!(ports.len(), 4);
        assert_eq!(ports[3].detail, "not available");
    }

    #[test]
    fn video_wires_join_a_capture_to_a_virtual_camera() {
        let capture = End::From(Outlet::LocalVideo("/dev/video0".parse().unwrap()));
        let there = End::To(Inlet::RemoteView(VideoTarget::Camera(VideoNode(4))));
        let here = End::To(Inlet::LocalView(VideoTarget::Camera(VideoNode(4))));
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
            source: VideoNode(capture).to_string().parse().unwrap(),
            target: VideoTarget::Camera(VideoNode(loopback)),
        };
        let mut pipeline = Pipeline::default();
        pipeline.add(wire(0, 4)).unwrap();
        // One camera is still free, so there is nothing to advise.
        assert_eq!(hint(Side::There, &snapshot, &pipeline), None);
        pipeline.add(wire(2, 5)).unwrap();
        let full = hint(Side::There, &snapshot, &pipeline).unwrap();
        assert!(full.contains("v4l2loopback-ctl add -x 1 -n \"patchbay 3\""));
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

    fn made(here: &[VirtualKind], there: &[VirtualKind]) -> (Virtuals, Snapshot) {
        let mut virtuals = Virtuals::default();
        for kind in here {
            virtuals.add(Place::Here, *kind);
        }
        for kind in there {
            virtuals.add(Place::There, *kind);
        }
        (
            virtuals.clone(),
            with_virtuals(Snapshot::default(), &virtuals),
        )
    }

    #[test]
    fn a_virtual_speaker_here_can_be_wired_both_ways() {
        let (_, snapshot) = made(&[VirtualKind::Speaker], &[]);
        let titles: Vec<_> = ports(Side::Here, &snapshot, &Pipeline::default())
            .into_iter()
            .filter(|p| p.end.virtual_device().is_some())
            .map(|p| (p.end.clone(), p.detail))
            .collect();
        // One card to play into, one for what has been played.
        assert_eq!(titles.len(), 2);
        let into = titles
            .iter()
            .find_map(|(e, _)| matches!(e, End::To(_)).then_some(e));
        let from = titles
            .iter()
            .find_map(|(e, _)| matches!(e, End::From(_)).then_some(e));
        // So a wire to a real speaker can take over from what plays into it.
        let real = End::To(Inlet::LocalOutput("alsa_output.hp".parse().unwrap()));
        assert!(join(from.unwrap(), &real).is_ok());
        assert!(join(&End::From(Outlet::RemoteNewSpeaker), into.unwrap()).is_ok());
        // But not back into itself.
        assert_eq!(join(from.unwrap(), into.unwrap()), Err(Incompatible));
    }

    #[test]
    fn a_virtual_microphone_here_is_only_played_into() {
        let (_, snapshot) = made(&[VirtualKind::Microphone], &[]);
        let ends: Vec<_> = ports(Side::Here, &snapshot, &Pipeline::default())
            .into_iter()
            .filter(|p| p.end.virtual_device().is_some())
            .collect();
        assert_eq!(ends.len(), 1);
        assert!(matches!(ends[0].end, End::To(Inlet::LocalOutput(_))));
    }

    #[test]
    fn virtual_devices_there_are_listed_in_the_other_column() {
        let (virtuals, snapshot) = made(&[], &[VirtualKind::Speaker, VirtualKind::Microphone]);
        let cards = ports(Side::There, &snapshot, &Pipeline::default());
        let devices: Vec<_> = cards
            .iter()
            .filter_map(|p| p.end.virtual_device())
            .collect();
        assert_eq!(devices, virtuals.on(Place::There));
        // Anything here can feed the microphone, and the speaker can be heard here.
        let mic = cards
            .iter()
            .find(|p| {
                p.end
                    .virtual_device()
                    .is_some_and(|d| d.kind == VirtualKind::Microphone)
            })
            .unwrap();
        let input = End::From(Outlet::LocalInput("alsa_input.m".parse().unwrap()));
        assert!(matches!(join(&input, &mic.end), Ok(Route::FeedMic { .. })));
        assert!(mic.end.can_be_renamed());
        assert_eq!(mic.end.side(), Side::There);
    }

    #[test]
    fn every_card_of_a_device_is_found_for_removal() {
        let (virtuals, snapshot) = made(&[VirtualKind::Speaker], &[VirtualKind::Microphone]);
        let cards = ports(Side::Here, &snapshot, &Pipeline::default());
        for (place, device) in [
            (Place::Here, virtuals.on(Place::Here)[0]),
            (Place::There, virtuals.on(Place::There)[0]),
        ] {
            let ends = ends_of(device, place);
            assert!(!ends.is_empty());
            assert!(ends.iter().all(|e| e.virtual_device() == Some(device)));
        }
        assert_eq!(
            cards
                .iter()
                .filter(|p| p.end.virtual_device().is_some())
                .count(),
            2
        );
    }

    #[test]
    fn a_usb_microphone_that_came_back_renamed_keeps_its_wire() {
        let input = |name: &str| AudioInput {
            name: name.parse().unwrap(),
            label: "Shure".into(),
            usb: None,
        };
        let send = |name: &str| Route::SendInput {
            input: name.parse().unwrap(),
        };
        let old = "alsa_input.usb-Shure_MV5C-00.mono-fallback";
        let new = "alsa_input.usb-Shure_MV5C-01.analog-stereo";
        let mut snapshot = Snapshot::default();
        snapshot.local.inputs = vec![input(new)];
        assert_eq!(pinned(&send(old), &snapshot), Some(send(new)));
        // Nothing to do while the device is still there under its old name.
        snapshot.local.inputs.push(input(old));
        assert_eq!(pinned(&send(old), &snapshot), None);
        // Two candidates: not for us to guess.
        snapshot.local.inputs = vec![
            input(new),
            input("alsa_input.usb-Shure_MV5C-02.mono-fallback"),
        ];
        assert_eq!(pinned(&send(old), &snapshot), None);
    }

    #[test]
    fn a_usb_speaker_that_came_back_renamed_keeps_its_wire() {
        let output = |name: &str| AudioOutput {
            name: name.parse().unwrap(),
            label: "Bar".into(),
            monitor: format!("{name}.monitor").parse().unwrap(),
        };
        let play = |name: &str| Route::ReceiveNewSpeaker {
            play_on: name.parse().unwrap(),
        };
        let mut snapshot = Snapshot::default();
        snapshot.local.outputs = vec![output("alsa_output.usb-Bar-01.analog-stereo")];
        assert_eq!(
            pinned(&play("alsa_output.usb-Bar-00.analog-stereo"), &snapshot),
            Some(play("alsa_output.usb-Bar-01.analog-stereo"))
        );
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
            source: path.parse().unwrap(),
            target: VideoTarget::Camera(VideoNode(4)),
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
    fn screens_can_be_watched_in_a_window() {
        let mut snapshot = snapshot();
        snapshot.remote.video = crate::video::devices::parse("DP-1\twlroots\tscreen\t\t\t\tDell\n");
        let pipeline = Pipeline::default();
        let screen = End::From(Outlet::RemoteVideo("screen:DP-1".parse().unwrap()));
        let window = End::To(Inlet::LocalView(VideoTarget::Window));
        let there = ports(Side::There, &snapshot, &pipeline);
        assert!(there.iter().any(|p| p.end == screen));
        assert!(
            ports(Side::Here, &snapshot, &pipeline)
                .iter()
                .any(|p| p.end == window)
        );
        let route = join(&screen, &window).unwrap();
        assert_eq!(
            describe(&route, &snapshot),
            "Screen DP-1: Dell → New window"
        );
    }

    #[test]
    fn a_screen_follows_its_connector_across_desktops() {
        let mut snapshot = snapshot();
        snapshot.local.video = crate::video::devices::parse("HDMI-1\tgnome\tscreen\t\t\t\tTV\n");
        let share = |name: &str| Route::SendVideo {
            source: name.parse().unwrap(),
            target: VideoTarget::Window,
        };
        assert_eq!(
            pinned(&share("screen:HDMI-A-1"), &snapshot),
            Some(share("screen:HDMI-1"))
        );
        assert_eq!(pinned(&share("screen:HDMI-1"), &snapshot), None);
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

    fn titles(column: &Column) -> Vec<&str> {
        column
            .sections
            .iter()
            .flat_map(|(_, cards)| cards.iter().map(|c| c.title.as_str()))
            .collect()
    }

    #[test]
    fn cards_are_grouped_by_what_they_carry() {
        let column = column(
            Side::There,
            &Snapshot::default(),
            &Pipeline::default(),
            &DevicePrefs::default(),
            false,
        );
        let kinds: Vec<Kind> = column.sections.iter().map(|(kind, _)| *kind).collect();
        assert_eq!(kinds, [Kind::Audio, Kind::Other]);
        assert_eq!(column.sections[0].1.len(), 2);
    }

    #[test]
    fn a_group_is_collapsed_in_its_own_column_only() {
        let mut prefs = DevicePrefs::default();
        prefs.set_collapsed(section_id(Side::There, Kind::Audio), true);
        let shown = |side| column(side, &snapshot(), &Pipeline::default(), &prefs, false);
        assert_eq!(shown(Side::There).collapsed, [Kind::Audio]);
        assert_eq!(shown(Side::Here).collapsed, []);
    }

    #[test]
    fn a_hidden_card_stays_away_until_asked_for() {
        let mut prefs = DevicePrefs::default();
        let clipboard = End::To(Inlet::RemoteClipboard);
        prefs.set_hidden(clipboard.id(), true);
        let there = |show| {
            column(
                Side::There,
                &Snapshot::default(),
                &Pipeline::default(),
                &prefs,
                show,
            )
        };
        assert_eq!(there(false).hidden, 1);
        assert!(!titles(&there(false)).contains(&"Clipboard"));
        assert!(titles(&there(true)).contains(&"Clipboard"));
    }

    #[test]
    fn a_hidden_card_with_a_wire_is_shown_anyway() {
        let mut prefs = DevicePrefs::default();
        prefs.set_hidden(mic().id(), true);
        let mut pipeline = Pipeline::default();
        let route = join(&mic(), &End::To(Inlet::RemoteNewMic)).unwrap();
        pipeline.add(route).unwrap();
        let here = column(Side::Here, &snapshot(), &pipeline, &prefs, false);
        assert_eq!(here.hidden, 0);
        assert!(!can_be_hidden(&mic(), &pipeline));
        assert!(here.sections[0].1.iter().any(|c| c.end == mic()));
    }

    #[test]
    fn each_computer_offers_a_screen_lock_to_wire() {
        let ends = |side| {
            column(
                side,
                &Snapshot::default(),
                &Pipeline::default(),
                &DevicePrefs::default(),
                false,
            )
            .sections
            .into_iter()
            .flat_map(|(_, ports)| ports)
            .map(|port| port.end)
            .collect::<Vec<_>>()
        };
        assert!(ends(Side::Here).contains(&End::From(Outlet::LocalLock)));
        assert!(ends(Side::There).contains(&End::To(Inlet::RemoteLock)));
    }

    #[test]
    fn the_lock_wire_warns_that_unlocking_needs_no_password_on_the_other_side() {
        let said = consequence(&Route::ShareLock, &Snapshot::default());
        assert!(said.contains("without asking for its password"), "{said}");
    }

    #[test]
    fn the_users_names_replace_the_devices_names() {
        let mut prefs = DevicePrefs::default();
        prefs.rename(mic().id(), Some("Desk mic".parse().unwrap()));
        let named = with_names(snapshot(), &prefs);
        assert_eq!(title(&mic(), &named), "Desk mic");
        let route = join(&mic(), &End::To(Inlet::RemoteNewMic)).unwrap();
        assert!(consequence(&route, &named).contains("Desk mic"));
    }

    #[test]
    fn the_same_name_on_the_two_computers_is_two_devices() {
        let here = End::To(Inlet::LocalOutput("hp".parse().unwrap()));
        let there = End::From(Outlet::RemoteOutput("hp".parse().unwrap()));
        assert_ne!(here.id(), there.id());
    }
}
