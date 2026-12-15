//! Audio devices as reported by `pactl -f json`.

use serde::Deserialize;
use thiserror::Error;

use crate::domain::{SinkName, SourceName, UsbDevice};

/// Prefix of every device this program creates.
pub const OWN_PREFIX: &str = "patchbay_";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum VirtualKind {
    /// Wires play into it; what plays there is recorded from its monitor, which
    /// can be wired on to a real speaker.
    Speaker,
    /// Wires play into it; programs record from it as a microphone.
    Microphone,
}

/// A virtual speaker or microphone the user made, on either computer. It is
/// listed from the moment it is made, but the sound server only has it while a
/// wire uses it, and the names below are what wires and the server know it by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Virtual {
    pub id: u32,
    pub kind: VirtualKind,
}

const VIRTUAL_PREFIX: &str = "patchbay_v";

impl Virtual {
    /// What wires play into.
    pub fn sink_name(self) -> String {
        let suffix = match self.kind {
            VirtualKind::Speaker => "speaker",
            VirtualKind::Microphone => "feed",
        };
        format!("{VIRTUAL_PREFIX}{}_{suffix}", self.id)
    }

    /// What can be recorded from it: the speaker's monitor, or the microphone.
    pub fn source_name(self) -> String {
        match self.kind {
            VirtualKind::Speaker => format!("{}.monitor", self.sink_name()),
            VirtualKind::Microphone => format!("{VIRTUAL_PREFIX}{}_mic", self.id),
        }
    }

    /// What it is called until the user names it.
    pub fn label(self) -> String {
        let what = match self.kind {
            VirtualKind::Speaker => "speaker",
            VirtualKind::Microphone => "microphone",
        };
        format!("Virtual {what} {}", self.id)
    }

    /// The device that a sink name is, if it is one.
    pub fn of_sink(name: &SinkName) -> Option<Self> {
        Self::parse(name.as_str(), "speaker", "feed")
    }

    /// The device that a source name is, if it is one.
    pub fn of_source(name: &SourceName) -> Option<Self> {
        Self::parse(name.as_str(), "speaker.monitor", "mic")
    }

    fn parse(name: &str, speaker: &str, microphone: &str) -> Option<Self> {
        let rest = name.strip_prefix(VIRTUAL_PREFIX)?;
        let (id, suffix) = rest.split_once('_')?;
        let kind = if suffix == speaker {
            VirtualKind::Speaker
        } else if suffix == microphone {
            VirtualKind::Microphone
        } else {
            return None;
        };
        Some(Self {
            id: id.parse().ok()?,
            kind,
        })
    }

    /// Where it can be wired into.
    pub fn output(self) -> Option<AudioOutput> {
        Some(AudioOutput {
            name: self.sink_name().parse().ok()?,
            monitor: self.source_name().parse().ok()?,
            label: self.label(),
        })
    }

    /// Where it can be wired from: only a speaker's sound. A microphone is for
    /// other programs to record from.
    pub fn input(self) -> Option<AudioInput> {
        (self.kind == VirtualKind::Speaker)
            .then(|| {
                Some(AudioInput {
                    name: self.source_name().parse().ok()?,
                    label: format!("{}'s sound", self.label()),
                    usb: None,
                })
            })
            .flatten()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Here,
    There,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("virtual device {0} is listed twice")]
pub struct DuplicateVirtual(pub u32);

/// The virtual devices the user has made, on this computer and on the other.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Virtuals {
    here: Vec<Virtual>,
    there: Vec<Virtual>,
}

impl Virtuals {
    pub fn on(&self, place: Place) -> &[Virtual] {
        match place {
            Place::Here => &self.here,
            Place::There => &self.there,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.here.is_empty() && self.there.is_empty()
    }

    fn all(&self) -> impl Iterator<Item = &Virtual> {
        self.here.iter().chain(&self.there)
    }

    /// Lists a device with a number it already has, as when loading a setup.
    pub fn insert(&mut self, place: Place, device: Virtual) -> Result<(), DuplicateVirtual> {
        if self.all().any(|d| d.id == device.id) {
            return Err(DuplicateVirtual(device.id));
        }
        match place {
            Place::Here => self.here.push(device),
            Place::There => self.there.push(device),
        }
        Ok(())
    }

    /// Makes a new one, numbered after every earlier one so that a name given
    /// to a removed device is never inherited.
    pub fn add(&mut self, place: Place, kind: VirtualKind) -> Virtual {
        let id = self.all().map(|d| d.id).max().map_or(1, |n| n + 1);
        let device = Virtual { id, kind };
        match place {
            Place::Here => self.here.push(device),
            Place::There => self.there.push(device),
        }
        device
    }

    pub fn remove(&mut self, device: Virtual) {
        self.here.retain(|d| *d != device);
        self.there.retain(|d| *d != device);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioInput {
    pub name: SourceName,
    pub label: String,
    /// Set for USB devices, to match audio with video from the same one.
    pub usb: Option<UsbDevice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioOutput {
    pub name: SinkName,
    pub label: String,
    /// The source that records what this output is playing.
    pub monitor: SourceName,
}

impl AudioOutput {
    /// What this output is playing, as something to wire from.
    pub fn sound(&self) -> AudioInput {
        AudioInput {
            name: self.monitor.clone(),
            label: format!("{}'s sound", self.label),
            usb: None,
        }
    }
}

/// Whether `input` records what `output` plays.
pub fn is_monitor_of(input: &SourceName, output: &SinkName) -> bool {
    input.as_str().strip_suffix(".monitor") == Some(output.as_str())
}

#[derive(Debug, Error)]
#[error("unexpected output from pactl: {0}")]
pub struct DeviceListError(#[from] serde_json::Error);

#[derive(Deserialize)]
struct RawSource {
    name: String,
    description: String,
    #[serde(default)]
    properties: Properties,
}

#[derive(Deserialize, Default)]
struct Properties {
    #[serde(rename = "device.class")]
    class: Option<String>,
    #[serde(rename = "sysfs.path")]
    sysfs_path: Option<String>,
}

#[derive(Deserialize)]
struct RawSink {
    name: String,
    description: String,
    monitor_source: String,
}

/// Parses `pactl -f json list sources`.
///
/// Monitors and our own virtual devices are not offered as inputs. A device with
/// a name we cannot represent is skipped rather than failing the whole list.
pub fn parse_inputs(json: &str) -> Result<Vec<AudioInput>, DeviceListError> {
    let raw: Vec<RawSource> = serde_json::from_str(json)?;
    Ok(raw
        .into_iter()
        .filter(|s| s.properties.class.as_deref() != Some("monitor"))
        .filter(|s| !s.name.ends_with(".monitor") && !s.name.starts_with(OWN_PREFIX))
        .filter_map(|s| {
            Some(AudioInput {
                name: s.name.parse().ok()?,
                label: s.description,
                usb: s
                    .properties
                    .sysfs_path
                    .as_deref()
                    .and_then(UsbDevice::in_sysfs_path),
            })
        })
        .collect())
}

/// Parses `pactl -f json list sinks`, leaving out our own virtual devices.
pub fn parse_outputs(json: &str) -> Result<Vec<AudioOutput>, DeviceListError> {
    let raw: Vec<RawSink> = serde_json::from_str(json)?;
    Ok(raw
        .into_iter()
        .filter(|s| !s.name.starts_with(OWN_PREFIX))
        .filter_map(|s| {
            Some(AudioOutput {
                name: s.name.parse().ok()?,
                monitor: s.monitor_source.parse().ok()?,
                label: s.description,
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCES: &str = r#"[
        {"name":"alsa_input.usb-mic.mono","description":"USB Mic","properties":{"device.class":"sound","sysfs.path":"/devices/x/usb1/1-2/1-2:1.0/sound/card0"}},
        {"name":"alsa_output.hp.monitor","description":"Monitor of HP","properties":{"device.class":"monitor"}},
        {"name":"patchbay_1_0_mic","description":"patchbay: Mic","properties":{}},
        {"name":"bad name","description":"Unrepresentable"}
    ]"#;

    const SINKS: &str = r#"[
        {"name":"alsa_output.hp","description":"Headphones","monitor_source":"alsa_output.hp.monitor"},
        {"name":"patchbay_1_0_sink","description":"ours","monitor_source":"patchbay_1_0_sink.monitor"}
    ]"#;

    #[test]
    fn inputs_exclude_monitors_our_own_and_unrepresentable() {
        let inputs = parse_inputs(SOURCES).unwrap();
        assert_eq!(
            inputs,
            vec![AudioInput {
                name: "alsa_input.usb-mic.mono".parse().unwrap(),
                label: "USB Mic".into(),
                usb: UsbDevice::from_port("1-2"),
            }]
        );
    }

    #[test]
    fn outputs_carry_their_monitor_and_exclude_our_own() {
        let outputs = parse_outputs(SINKS).unwrap();
        assert_eq!(outputs.len(), 1);
        assert_eq!(outputs[0].label, "Headphones");
        assert_eq!(outputs[0].monitor.as_str(), "alsa_output.hp.monitor");
    }

    #[test]
    fn an_output_offers_its_sound_as_an_input() {
        let output = &parse_outputs(SINKS).unwrap()[0];
        let sound = output.sound();
        assert_eq!(sound.name, output.monitor);
        assert_eq!(sound.label, "Headphones's sound");
        assert!(is_monitor_of(&sound.name, &output.name));
        assert!(!is_monitor_of(&sound.name, &"other".parse().unwrap()));
    }

    #[test]
    fn virtual_devices_are_known_by_their_names() {
        let speaker = Virtual {
            id: 3,
            kind: VirtualKind::Speaker,
        };
        let mic = Virtual {
            id: 12,
            kind: VirtualKind::Microphone,
        };
        let sink = |d: Virtual| d.sink_name().parse::<SinkName>().unwrap();
        let source = |d: Virtual| d.source_name().parse::<SourceName>().unwrap();
        for d in [speaker, mic] {
            assert_eq!(Virtual::of_sink(&sink(d)), Some(d));
            assert_eq!(Virtual::of_source(&source(d)), Some(d));
            // They are ours, so listings of real devices never include them.
            assert!(d.sink_name().starts_with(OWN_PREFIX));
        }
        assert_eq!(speaker.source_name(), "patchbay_v3_speaker.monitor");
        // A speaker's sink is not a microphone's source.
        let sink_as_source: SourceName = speaker.sink_name().parse().unwrap();
        assert_eq!(Virtual::of_source(&sink_as_source), None);
        for other in [
            "alsa_output.hp",
            "patchbay_1_0_feed",
            "patchbay_vx_feed",
            "patchbay_v_feed",
        ] {
            assert_eq!(Virtual::of_sink(&other.parse().unwrap()), None, "{other}");
        }
    }

    #[test]
    fn only_a_speaker_can_be_wired_from() {
        let device = |kind| Virtual { id: 1, kind };
        assert!(device(VirtualKind::Speaker).input().is_some());
        assert!(device(VirtualKind::Microphone).input().is_none());
        assert!(device(VirtualKind::Microphone).output().is_some());
    }

    #[test]
    fn new_devices_never_reuse_a_number() {
        let mut set = Virtuals::default();
        let first = set.add(Place::Here, VirtualKind::Speaker);
        let second = set.add(Place::There, VirtualKind::Microphone);
        assert_eq!((first.id, second.id), (1, 2));
        set.remove(second);
        assert_eq!(set.on(Place::There), []);
        assert_eq!(set.add(Place::Here, VirtualKind::Speaker).id, 2);
        assert_eq!(set.insert(Place::There, first), Err(DuplicateVirtual(1)));
    }

    #[test]
    fn garbage_is_an_error() {
        assert!(parse_inputs("pa_context_connect() failed").is_err());
        assert!(parse_outputs("{}").is_err());
    }
}
