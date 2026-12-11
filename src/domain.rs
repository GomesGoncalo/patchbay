//! Core types. Raw strings are parsed into these once, at the boundary, so the
//! rest of the program never has to re-check them.

use std::fmt;
use std::str::FromStr;

use thiserror::Error;

use crate::udev;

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

macro_rules! device_name {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash)]
        pub struct $name(String);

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

display_inner!(SshHost, SourceName, SinkName, CapturePath);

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
