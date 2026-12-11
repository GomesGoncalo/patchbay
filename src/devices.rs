//! Audio devices as reported by `pactl -f json`.

use serde::Deserialize;
use thiserror::Error;

use crate::domain::{SinkName, SourceName, UsbDevice};

/// Prefix of every device this program creates.
pub const OWN_PREFIX: &str = "lanaudio_";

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
        {"name":"lanaudio_1_0_mic","description":"lanaudio: Mic","properties":{}},
        {"name":"bad name","description":"Unrepresentable"}
    ]"#;

    const SINKS: &str = r#"[
        {"name":"alsa_output.hp","description":"Headphones","monitor_source":"alsa_output.hp.monitor"},
        {"name":"lanaudio_1_0_sink","description":"ours","monitor_source":"lanaudio_1_0_sink.monitor"}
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
    fn garbage_is_an_error() {
        assert!(parse_inputs("pa_context_connect() failed").is_err());
        assert!(parse_outputs("{}").is_err());
    }
}
