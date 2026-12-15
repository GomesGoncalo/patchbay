//! Core types. Raw strings are parsed into these once, at the boundary, so the
//! rest of the program never has to re-check them.

use std::fmt;
use std::str::FromStr;

use thiserror::Error;

use crate::devices::OWN_PREFIX;
use crate::linux::udev;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ParseError {
    #[error("host is empty")]
    EmptyHost,
    #[error("host {0:?} may not start with '-' or contain spaces or control characters")]
    BadHost(String),
    #[error("{0:?} is not a valid audio device name")]
    BadDeviceName(String),
    #[error("{0:?} is not a video device such as /dev/video0")]
    BadVideoNode(String),
    #[error("{0:?} is not a screen name such as DP-1")]
    BadScreenName(String),
}

/// Identifies one connection, so its devices can be told apart and cleaned up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionId(pub u32);

impl SessionId {
    /// Every device and process of this session carries this in its name.
    pub fn tag(self) -> String {
        format!("{OWN_PREFIX}{:08x}_", self.0)
    }
}

/// Where to open a camera or capture card: preferably a udev link, which keeps
/// pointing at the same device, otherwise a `/dev/videoN` node.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CapturePath(String);

impl FromStr for CapturePath {
    type Err = ParseError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        if udev::is_stable_link(raw, "v4l") {
            Ok(Self(raw.to_owned()))
        } else {
            raw.parse::<VideoNode>().map(|node| Self(node.to_string()))
        }
    }
}

/// A monitor, by the name of its connector, such as `HDMI-A-1`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ScreenName(String);

impl ScreenName {
    /// Whether two names mean the same connector. GNOME calls `HDMI-1` what
    /// sway calls `HDMI-A-1`.
    pub fn same_connector(&self, other: &Self) -> bool {
        self.0.replace("-A-", "-") == other.0.replace("-A-", "-")
    }
}

impl FromStr for ScreenName {
    type Err = ParseError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let plain = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if raw.is_empty() || raw.starts_with('-') || !raw.chars().all(plain) {
            return Err(ParseError::BadScreenName(raw.to_owned()));
        }
        Ok(Self(raw.to_owned()))
    }
}

const SCREEN_PREFIX: &str = "screen:";

/// Something video can be taken from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum VideoSource {
    Camera(CapturePath),
    Screen(ScreenName),
}

impl FromStr for VideoSource {
    type Err = ParseError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.strip_prefix(SCREEN_PREFIX) {
            Some(name) => name.parse().map(Self::Screen),
            None => raw.parse().map(Self::Camera),
        }
    }
}

impl fmt::Display for VideoSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Camera(path) => path.fmt(f),
            Self::Screen(name) => write!(f, "{SCREEN_PREFIX}{name}"),
        }
    }
}

const WINDOW: &str = "window";

/// Somewhere video can be shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoTarget {
    /// A v4l2loopback device, which programs see as a camera.
    Camera(VideoNode),
    /// A new window on the desktop.
    Window,
}

impl FromStr for VideoTarget {
    type Err = ParseError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        if raw == WINDOW {
            Ok(Self::Window)
        } else {
            raw.parse().map(Self::Camera)
        }
    }
}

impl fmt::Display for VideoTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Camera(node) => node.fmt(f),
            Self::Window => f.write_str(WINDOW),
        }
    }
}

/// An SSH destination: an alias, `host` or `user@host`.
///
/// It can never be mistaken for a command line option by `ssh`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SshHost(String);

impl FromStr for SshHost {
    type Err = ParseError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let host = raw.trim();
        if host.is_empty() {
            return Err(ParseError::EmptyHost);
        }
        if host.starts_with('-') || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err(ParseError::BadHost(host.to_owned()));
        }
        Ok(Self(host.to_owned()))
    }
}

/// Characters PulseAudio device names are made of. None of them is special to a
/// shell, so a parsed name is safe to place in a remote command.
fn is_device_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-:+".contains(c))
}

/// What stays the same in the name of a USB audio device when it is plugged in
/// again: `alsa_input.usb-Shure_Inc_MV5C-00.mono-fallback` and
/// `alsa_input.usb-Shure_Inc_MV5C-01.analog-stereo` are both
/// `("alsa_input", "Shure_Inc_MV5C")`. The index counts the device's cards and
/// the profile is whichever the sound server picked.
fn usb_identity(name: &str) -> Option<(&str, &str)> {
    let (kind, rest) = name.split_once('.')?;
    let (device, _profile) = rest.strip_prefix("usb-")?.rsplit_once('.')?;
    let (id, index) = device.rsplit_once('-')?;
    let numbered = !index.is_empty() && index.chars().all(|c| c.is_ascii_digit());
    (numbered && !id.is_empty()).then_some((kind, id))
}

macro_rules! device_name {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $name(String);

        impl $name {
            /// Whether both names are of the same USB device, even if it has
            /// come back with another index or profile.
            pub fn same_usb_device(&self, other: &Self) -> bool {
                match (usb_identity(&self.0), usb_identity(&other.0)) {
                    (Some(a), Some(b)) => a == b,
                    _ => false,
                }
            }
        }

        impl FromStr for $name {
            type Err = ParseError;

            fn from_str(raw: &str) -> Result<Self, Self::Err> {
                if is_device_name(raw) {
                    Ok(Self(raw.to_owned()))
                } else {
                    Err(ParseError::BadDeviceName(raw.to_owned()))
                }
            }
        }
    };
}

device_name!(
    /// Name of something audio can be recorded from.
    SourceName
);
device_name!(
    /// Name of something audio can be played into.
    SinkName
);

/// A physical USB device, identified by where it is plugged in, such as
/// `3-4.4.2`. A capture card's video and audio share one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UsbDevice(String);

impl UsbDevice {
    /// Parses a sysfs directory name such as `3-4.4.2`.
    pub fn from_port(name: &str) -> Option<Self> {
        let (bus, ports) = name.split_once('-')?;
        let number = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
        (number(bus) && ports.split('.').all(number)).then(|| Self(name.to_owned()))
    }

    /// The USB device that something at this sysfs path belongs to.
    pub fn in_sysfs_path(path: &str) -> Option<Self> {
        // Interfaces are named `<device>:<configuration>.<interface>`.
        path.rsplit('/')
            .find_map(|part| Self::from_port(part.split_once(':')?.0))
    }
}

/// A `/dev/videoN` device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VideoNode(pub u32);

impl FromStr for VideoNode {
    type Err = ParseError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        raw.strip_prefix("/dev/")
            .unwrap_or(raw)
            .strip_prefix("video")
            .filter(|n| n.chars().all(|c| c.is_ascii_digit()))
            .and_then(|n| n.parse().ok())
            .map(Self)
            .ok_or_else(|| ParseError::BadVideoNode(raw.to_owned()))
    }
}

impl fmt::Display for VideoNode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "/dev/video{}", self.0)
    }
}

macro_rules! display_inner {
    ($($name:ident),*) => {$(
        impl $name {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    )*};
}

display_inner!(SshHost, SourceName, SinkName, CapturePath, ScreenName);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_accepts_aliases_and_user_at_host() {
        for raw in ["work-laptop", "me@192.168.7.199", "  padded  "] {
            let host: SshHost = raw.parse().unwrap();
            assert_eq!(host.as_str(), raw.trim());
        }
    }

    #[test]
    fn host_rejects_empty() {
        assert_eq!("   ".parse::<SshHost>(), Err(ParseError::EmptyHost));
    }

    #[test]
    fn host_rejects_option_injection_and_spaces() {
        for raw in ["-oProxyCommand=sh", "a b", "a\nb"] {
            assert!(raw.parse::<SshHost>().is_err(), "{raw:?}");
        }
    }

    #[test]
    fn device_names_accept_real_pulse_names() {
        for raw in [
            "alsa_input.usb-Shure_Inc_Shure_MV5C__With_Playback_-00.mono-fallback",
            "alsa_output.pci-0000_65_00.6.HiFi__Headphones__sink",
            "bluez_output.AA:BB:CC.1",
        ] {
            assert!(raw.parse::<SourceName>().is_ok(), "{raw:?}");
        }
    }

    #[test]
    fn device_names_reject_shell_syntax() {
        for raw in ["", "a b", "a;rm", "$(id)", "a'b", "-x"] {
            assert!(raw.parse::<SinkName>().is_err(), "{raw:?}");
        }
    }

    #[test]
    fn video_node_parses_with_or_without_dev_prefix() {
        assert_eq!("/dev/video2".parse(), Ok(VideoNode(2)));
        assert_eq!("video10".parse(), Ok(VideoNode(10)));
        assert_eq!(VideoNode(3).to_string(), "/dev/video3");
    }

    #[test]
    fn finds_the_usb_device_in_a_sound_card_path() {
        let path =
            "/devices/pci0000:00/0000:00:08.1/0000:65:00.4/usb1/1-1/1-1.4/1-1.4:1.2/sound/card0";
        assert_eq!(
            UsbDevice::in_sysfs_path(path),
            UsbDevice::from_port("1-1.4")
        );
    }

    #[test]
    fn sound_cards_that_are_not_usb_have_no_usb_device() {
        let path = "/devices/pci0000:00/0000:00:08.1/0000:65:00.6/sound/card2";
        assert_eq!(UsbDevice::in_sysfs_path(path), None);
        assert_eq!(UsbDevice::from_port(""), None);
        assert_eq!(UsbDevice::from_port("usb1"), None);
    }

    #[test]
    fn video_sources_and_targets_round_trip_as_text() {
        for text in ["/dev/video2", "screen:HDMI-A-1"] {
            assert_eq!(text.parse::<VideoSource>().unwrap().to_string(), text);
        }
        for text in ["/dev/video4", "window"] {
            assert_eq!(text.parse::<VideoTarget>().unwrap().to_string(), text);
        }
        for bad in ["screen:", "screen:-o", "screen:a b", "window"] {
            assert!(bad.parse::<VideoSource>().is_err(), "{bad}");
        }
    }

    #[test]
    fn gnome_and_sway_names_for_a_connector_match() {
        let name = |s: &str| s.parse::<ScreenName>().unwrap();
        assert!(name("HDMI-A-1").same_connector(&name("HDMI-1")));
        assert!(!name("HDMI-A-1").same_connector(&name("DP-1")));
    }

    #[test]
    fn a_usb_sound_card_is_the_same_after_a_new_index_or_profile() {
        let name = |s: &str| s.parse::<SourceName>().unwrap();
        let mic = name("alsa_input.usb-Shure_Inc_MV5C-00.mono-fallback");
        assert!(mic.same_usb_device(&name("alsa_input.usb-Shure_Inc_MV5C-01.analog-stereo")));
        // Dots in the device's own name do not confuse it.
        let cam = name("alsa_input.usb-Sonix_Co.__Ltd._Cam_SN1-02.analog-stereo");
        assert!(cam.same_usb_device(&name(
            "alsa_input.usb-Sonix_Co.__Ltd._Cam_SN1-03.mono-fallback"
        )));
        assert!(!mic.same_usb_device(&name("alsa_input.usb-Other_Mic-00.mono-fallback")));
        // Only USB devices are told apart this way.
        let pci = name("alsa_input.pci-0000_65_00.6.HiFi__Mic1__source");
        assert!(!pci.same_usb_device(&pci));
    }

    #[test]
    fn capture_paths_are_links_or_nodes() {
        let link = "/dev/v4l/by-id/usb-Cam_SN1-video-index0";
        assert_eq!(link.parse::<CapturePath>().unwrap().as_str(), link);
        let node: CapturePath = "video2".parse().unwrap();
        assert_eq!(node.as_str(), "/dev/video2");
        assert!("/etc/passwd".parse::<CapturePath>().is_err());
    }

    #[test]
    fn video_node_rejects_other_paths() {
        for raw in ["/dev/sda", "video", "video+1", "video1x", ""] {
            assert!(raw.parse::<VideoNode>().is_err(), "{raw:?}");
        }
    }
}
