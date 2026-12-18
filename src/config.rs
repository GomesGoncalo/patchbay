//! What is remembered between runs: the host and the wires.

use std::path::{Path, PathBuf};
use std::{env, fs, io};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::devices::{DuplicateVirtual, Place, Virtual, VirtualKind, Virtuals};
use crate::domain::{ParseError, SshHost};
use crate::pipeline::{
    AddError, Backlog, BacklogOutOfRange, BufferMode, Buffering, Delay, DelayTooLong, Margin,
    MarginTooLong, Pipeline, Route, Settings, Volume, VolumeTooHigh,
};
use crate::serial::{BadBaud, BadSerialPort, Baud};
use crate::video::pipeline::Quality;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub host: Option<SshHost>,
    pub pipeline: Pipeline,
    /// The virtual speakers and microphones the user made.
    pub virtuals: Virtuals,
    /// Connect and start the wires as soon as the app opens, without asking.
    pub connect_on_start: bool,
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("cannot access the config file: {0}")]
    Io(#[from] io::Error),
    #[error("config file is not valid: {0}")]
    Json(#[from] serde_json::Error),
    #[error("config file is not valid: {0}")]
    Value(#[from] ParseError),
    #[error("config file is not valid: {0}")]
    Wire(#[from] AddError),
    #[error("config file is not valid: {0}")]
    Virtual(#[from] DuplicateVirtual),
    #[error("config file is not valid: {0}")]
    Delay(#[from] DelayTooLong),
    #[error("config file is not valid: {0}")]
    Volume(#[from] VolumeTooHigh),
    #[error("config file is not valid: {0}")]
    Margin(#[from] MarginTooLong),
    #[error("config file is not valid: {0}")]
    Backlog(#[from] BacklogOutOfRange),
    #[error("config file is not valid: unknown video quality {0:?}")]
    Quality(String),
    #[error("config file is not valid: {0}")]
    SerialPort(#[from] BadSerialPort),
    #[error("config file is not valid: {0}")]
    Baud(#[from] BadBaud),
}

#[derive(Serialize, Deserialize)]
struct Stored {
    host: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    connect_on_start: bool,
    #[serde(default)]
    routes: Vec<StoredWire>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    virtuals: Vec<StoredVirtual>,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum StoredPlace {
    Here,
    There,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum StoredKind {
    Speaker,
    Microphone,
}

#[derive(Serialize, Deserialize)]
struct StoredVirtual {
    place: StoredPlace,
    kind: StoredKind,
    id: u32,
}

impl StoredVirtual {
    fn list(virtuals: &Virtuals) -> Vec<Self> {
        [
            (Place::Here, StoredPlace::Here),
            (Place::There, StoredPlace::There),
        ]
        .into_iter()
        .flat_map(|(place, stored)| {
            virtuals.on(place).iter().map(move |d| Self {
                place: stored,
                kind: match d.kind {
                    VirtualKind::Speaker => StoredKind::Speaker,
                    VirtualKind::Microphone => StoredKind::Microphone,
                },
                id: d.id,
            })
        })
        .collect()
    }
}

#[derive(Serialize, Deserialize)]
struct StoredWire {
    #[serde(flatten)]
    route: StoredRoute,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delay_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    quality: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    mirror: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    muted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    volume_percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    baud: Option<u32>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    adaptive_buffer: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    margin_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    backlog_ms: Option<u32>,
}

impl StoredWire {
    fn new(route: &Route, settings: Settings) -> Self {
        let default = Settings::default();
        Self {
            route: route.into(),
            delay_ms: (settings.delay != default.delay).then(|| settings.delay.ms()),
            quality: (settings.quality != default.quality)
                .then(|| settings.quality.name().to_owned()),
            mirror: settings.mirror,
            muted: settings.muted,
            volume_percent: (settings.volume != default.volume).then(|| settings.volume.percent()),
            baud: (settings.baud != default.baud).then(|| settings.baud.rate()),
            adaptive_buffer: settings.buffering.mode == BufferMode::Adaptive,
            margin_ms: (settings.buffering.margin != default.buffering.margin)
                .then(|| settings.buffering.margin.ms()),
            backlog_ms: (settings.buffering.backlog != default.buffering.backlog)
                .then(|| settings.buffering.backlog.ms()),
        }
    }

    fn settings(&self) -> Result<Settings, ConfigError> {
        let quality = match &self.quality {
            None => Quality::default(),
            Some(name) => {
                Quality::from_name(name).ok_or_else(|| ConfigError::Quality(name.clone()))?
            }
        };
        Ok(Settings {
            delay: Delay::from_ms(self.delay_ms.unwrap_or(0))?,
            quality,
            mirror: self.mirror,
            muted: self.muted,
            volume: self
                .volume_percent
                .map(Volume::from_percent)
                .transpose()?
                .unwrap_or_default(),
            baud: self.baud.map(Baud::new).transpose()?.unwrap_or_default(),
            buffering: Buffering {
                mode: if self.adaptive_buffer {
                    BufferMode::Adaptive
                } else {
                    BufferMode::Fixed
                },
                margin: self
                    .margin_ms
                    .map(Margin::from_ms)
                    .transpose()?
                    .unwrap_or_default(),
                backlog: self
                    .backlog_ms
                    .map(Backlog::from_ms)
                    .transpose()?
                    .unwrap_or_default(),
            },
        })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum StoredRoute {
    Monitor { input: String, play_on: String },
    SendInput { input: String },
    FeedMic { input: String, mic: String },
    ReceiveNewSpeaker { play_on: String },
    MirrorOutput { remote: String, play_on: String },
    SendVideo { capture: String, loopback: String },
    ReceiveVideo { capture: String, loopback: String },
    SendSerial { port: String },
    ReceiveSerial { port: String },
    ShareClipboard,
    ShareLock,
}

impl From<&Route> for StoredRoute {
    fn from(route: &Route) -> Self {
        match route {
            Route::Monitor { input, play_on } => Self::Monitor {
                input: input.to_string(),
                play_on: play_on.to_string(),
            },
            Route::SendInput { input } => Self::SendInput {
                input: input.to_string(),
            },
            Route::FeedMic { input, mic } => Self::FeedMic {
                input: input.to_string(),
                mic: mic.to_string(),
            },
            Route::ReceiveNewSpeaker { play_on } => Self::ReceiveNewSpeaker {
                play_on: play_on.to_string(),
            },
            Route::MirrorOutput { remote, play_on } => Self::MirrorOutput {
                remote: remote.to_string(),
                play_on: play_on.to_string(),
            },
            Route::SendVideo { source, target } => Self::SendVideo {
                capture: source.to_string(),
                loopback: target.to_string(),
            },
            Route::ReceiveVideo { source, target } => Self::ReceiveVideo {
                capture: source.to_string(),
                loopback: target.to_string(),
            },
            Route::SendSerial { port } => Self::SendSerial {
                port: port.to_string(),
            },
            Route::ReceiveSerial { port } => Self::ReceiveSerial {
                port: port.to_string(),
            },
            Route::ShareClipboard => Self::ShareClipboard,
            Route::ShareLock => Self::ShareLock,
        }
    }
}

impl TryFrom<StoredRoute> for Route {
    type Error = ConfigError;

    fn try_from(stored: StoredRoute) -> Result<Self, Self::Error> {
        Ok(match stored {
            StoredRoute::Monitor { input, play_on } => Self::Monitor {
                input: input.parse()?,
                play_on: play_on.parse()?,
            },
            StoredRoute::SendInput { input } => Self::SendInput {
                input: input.parse()?,
            },
            StoredRoute::FeedMic { input, mic } => Self::FeedMic {
                input: input.parse()?,
                mic: mic.parse()?,
            },
            StoredRoute::ReceiveNewSpeaker { play_on } => Self::ReceiveNewSpeaker {
                play_on: play_on.parse()?,
            },
            StoredRoute::MirrorOutput { remote, play_on } => Self::MirrorOutput {
                remote: remote.parse()?,
                play_on: play_on.parse()?,
            },
            StoredRoute::SendVideo { capture, loopback } => Self::SendVideo {
                source: capture.parse()?,
                target: loopback.parse()?,
            },
            StoredRoute::ReceiveVideo { capture, loopback } => Self::ReceiveVideo {
                source: capture.parse()?,
                target: loopback.parse()?,
            },
            StoredRoute::SendSerial { port } => Self::SendSerial {
                port: port.parse()?,
            },
            StoredRoute::ReceiveSerial { port } => Self::ReceiveSerial {
                port: port.parse()?,
            },
            StoredRoute::ShareClipboard => Self::ShareClipboard,
            StoredRoute::ShareLock => Self::ShareLock,
        })
    }
}

impl Config {
    pub fn from_json(json: &str) -> Result<Self, ConfigError> {
        let stored: Stored = serde_json::from_str(json)?;
        let host = stored.host.map(|h| h.parse()).transpose()?;
        let mut pipeline = Pipeline::default();
        for wire in stored.routes {
            let settings = wire.settings()?;
            let route = Route::try_from(wire.route)?;
            pipeline.add(route.clone())?;
            pipeline.set_settings(&route, settings);
        }
        let mut virtuals = Virtuals::default();
        for d in stored.virtuals {
            let place = match d.place {
                StoredPlace::Here => Place::Here,
                StoredPlace::There => Place::There,
            };
            let kind = match d.kind {
                StoredKind::Speaker => VirtualKind::Speaker,
                StoredKind::Microphone => VirtualKind::Microphone,
            };
            virtuals.insert(place, Virtual { id: d.id, kind })?;
        }
        Ok(Self {
            host,
            pipeline,
            virtuals,
            connect_on_start: stored.connect_on_start,
        })
    }

    pub fn to_json(&self) -> Result<String, ConfigError> {
        let stored = Stored {
            host: self.host.as_ref().map(ToString::to_string),
            connect_on_start: self.connect_on_start,
            routes: self
                .pipeline
                .routes()
                .iter()
                .map(|route| StoredWire::new(route, self.pipeline.settings(route)))
                .collect(),
            virtuals: StoredVirtual::list(&self.virtuals),
        };
        Ok(serde_json::to_string_pretty(&stored)?)
    }

    /// A missing file means a first run, not an error.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        match fs::read_to_string(path) {
            Ok(json) => Self::from_json(&json),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes to a temporary file first so a crash cannot leave half a config.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut temporary = path.as_os_str().to_owned();
        temporary.push(".part");
        fs::write(&temporary, self.to_json()?)?;
        fs::rename(temporary, path)?;
        Ok(())
    }
}

/// `$XDG_CONFIG_HOME/patchbay/config.json`, falling back to `~/.config`.
pub fn default_path() -> Option<PathBuf> {
    let base = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|home| Path::new(&home).join(".config")))?;
    Some(base.join("patchbay/config.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{VideoNode, VideoTarget};

    fn sample() -> Config {
        let mut pipeline = Pipeline::default();
        for route in [
            Route::Monitor {
                input: "mic".parse().unwrap(),
                play_on: "hp".parse().unwrap(),
            },
            Route::SendInput {
                input: "mic".parse().unwrap(),
            },
            Route::FeedMic {
                input: "mic".parse().unwrap(),
                mic: "patchbay_v2_feed".parse().unwrap(),
            },
            Route::ReceiveNewSpeaker {
                play_on: "hp".parse().unwrap(),
            },
            Route::MirrorOutput {
                remote: "spk".parse().unwrap(),
                play_on: "hp".parse().unwrap(),
            },
            Route::SendVideo {
                source: "/dev/v4l/by-id/usb-cam-video-index0".parse().unwrap(),
                target: VideoTarget::Camera(VideoNode(4)),
            },
            Route::ReceiveVideo {
                source: "screen:DP-1".parse().unwrap(),
                target: VideoTarget::Window,
            },
            Route::SendSerial {
                port: "ttyUSB0".parse().unwrap(),
            },
            Route::ReceiveSerial {
                port: "ttyACM1".parse().unwrap(),
            },
            Route::ShareClipboard,
            Route::ShareLock,
        ] {
            pipeline.add(route).unwrap();
        }
        let mut virtuals = Virtuals::default();
        virtuals.add(Place::Here, VirtualKind::Speaker);
        virtuals.add(Place::There, VirtualKind::Microphone);
        Config {
            host: Some("work-laptop".parse().unwrap()),
            pipeline,
            virtuals,
            connect_on_start: false,
        }
    }

    #[test]
    fn a_device_listed_twice_is_rejected() {
        let twice = r#"{"host":null,"virtuals":[
            {"place":"here","kind":"speaker","id":1},
            {"place":"there","kind":"microphone","id":1}]}"#;
        assert!(matches!(
            Config::from_json(twice),
            Err(ConfigError::Virtual(_))
        ));
    }

    #[test]
    fn setups_from_before_virtual_devices_still_load() {
        let config = Config::from_json(r#"{"host":null,"routes":[]}"#).unwrap();
        assert!(config.virtuals.is_empty());
    }

    #[test]
    fn every_kind_of_route_survives_a_round_trip() {
        let config = sample();
        let restored = Config::from_json(&config.to_json().unwrap()).unwrap();
        assert_eq!(restored, config);
    }

    #[test]
    fn connecting_on_start_is_off_unless_saved() {
        assert!(
            !Config::from_json(r#"{"host":null}"#)
                .unwrap()
                .connect_on_start
        );
        let config = Config {
            connect_on_start: true,
            ..sample()
        };
        let restored = Config::from_json(&config.to_json().unwrap()).unwrap();
        assert!(restored.connect_on_start);
    }

    #[test]
    fn wire_settings_survive_a_round_trip() {
        let mut config = sample();
        let route = config.pipeline.routes()[0].clone();
        config.pipeline.set_settings(
            &route,
            Settings {
                delay: Delay::from_ms(120).unwrap(),
                quality: Quality::High,
                mirror: true,
                muted: true,
                volume: Volume::from_percent(40).unwrap(),
                baud: Baud::new(9600).unwrap(),
                buffering: Buffering {
                    mode: BufferMode::Adaptive,
                    margin: Margin::from_ms(40).unwrap(),
                    backlog: Backlog::from_ms(150).unwrap(),
                },
            },
        );
        let restored = Config::from_json(&config.to_json().unwrap()).unwrap();
        assert_eq!(restored, config);
    }

    #[test]
    fn bad_settings_are_rejected() {
        let wire = |extra| {
            format!(r#"{{"host":null,"routes":[{{"kind":"send_input","input":"m",{extra}}}]}}"#)
        };
        assert!(matches!(
            Config::from_json(&wire(r#""delay_ms":999999"#)),
            Err(ConfigError::Delay(_))
        ));
        assert!(matches!(
            Config::from_json(&wire(r#""quality":"ultra""#)),
            Err(ConfigError::Quality(_))
        ));
        assert!(matches!(
            Config::from_json(&wire(r#""volume_percent":151"#)),
            Err(ConfigError::Volume(_))
        ));
        assert!(matches!(
            Config::from_json(&wire(r#""margin_ms":501"#)),
            Err(ConfigError::Margin(_))
        ));
        assert!(matches!(
            Config::from_json(&wire(r#""backlog_ms":0"#)),
            Err(ConfigError::Backlog(_))
        ));
        assert!(matches!(
            Config::from_json(&wire(r#""baud":1234"#)),
            Err(ConfigError::Baud(_))
        ));
    }

    #[test]
    fn hand_edited_bad_values_are_rejected() {
        let bad_host = r#"{"host":"-oProxyCommand=x"}"#;
        let bad_name = r#"{"host":null,"routes":[{"kind":"send_input","input":"a;b"}]}"#;
        assert!(matches!(
            Config::from_json(bad_host),
            Err(ConfigError::Value(_))
        ));
        assert!(matches!(
            Config::from_json(bad_name),
            Err(ConfigError::Value(_))
        ));
    }

    #[test]
    fn saves_and_loads_and_treats_missing_as_empty() {
        let dir = env::temp_dir().join(format!("patchbay-config-test-{}", std::process::id()));
        let path = dir.join("nested/config.json");
        assert_eq!(Config::load(&path).unwrap(), Config::default());
        sample().save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), sample());
        fs::remove_dir_all(dir).unwrap();
    }
}
