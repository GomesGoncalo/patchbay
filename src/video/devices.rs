//! Finding video devices, with a script that works the same on both computers.

use crate::domain::{CapturePath, ScreenName, UsbDevice, VideoNode};
use crate::linux::screen::Desktop;
use crate::linux::udev;

/// Prints `node, index, kind, mjpeg, path, usb, name` per device, tab separated.
/// Needs [`udev::FUNCTIONS`].
const LIST_BODY: &str = r#"
for dir in /sys/class/video4linux/video*; do
  [ -e "$dir" ] || continue
  node=${dir##*/}
  index=$(cat "$dir/index")
  kind=capture
  case $(readlink -f "$dir") in */devices/virtual/*) kind=loopback ;; esac
  mjpeg=no
  path=/dev/$node
  usb=
  if [ "$kind" = capture ]; then
    if command -v v4l2-ctl >/dev/null; then
      v4l2-ctl -d "/dev/$node" --list-formats 2>/dev/null | grep -q MJPG && mjpeg=yes
    fi
    usb=$(usb_device "$(readlink -f "$dir/device")")
    path=$(stable_path "/dev/$node" v4l "$usb")
  fi
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' \
    "$node" "$index" "$kind" "$mjpeg" "$path" "${usb##*/}" "$(cat "$dir/name")"
done
"#;

pub fn list_script() -> String {
    format!("{}{LIST_BODY}", udev::FUNCTIONS)
}

/// A camera or capture card that video can be read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureDevice {
    /// Stays the same when devices are renumbered.
    pub path: CapturePath,
    /// Its number right now.
    pub node: VideoNode,
    pub label: String,
    /// Compressed capture, which usually allows higher frame rates over USB.
    pub mjpeg: bool,
    pub usb: Option<UsbDevice>,
}

/// A virtual camera that video can be written into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackDevice {
    pub node: VideoNode,
    pub label: String,
}

/// A monitor whose picture can be recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Screen {
    pub name: ScreenName,
    pub desktop: Desktop,
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoDevices {
    pub captures: Vec<CaptureDevice>,
    pub loopbacks: Vec<LoopbackDevice>,
    pub screens: Vec<Screen>,
    /// It runs sway, but has nothing to record the screen with.
    pub needs_wf_recorder: bool,
}

/// Parses the output of [`list_script`] and of the screen list, skipping lines
/// that make no sense.
pub fn parse(output: &str) -> VideoDevices {
    let mut devices = VideoDevices::default();
    for line in output.lines() {
        let fields: Vec<&str> = line.splitn(7, '\t').collect();
        let [node, index, kind, mjpeg, path, usb, name] = fields[..] else {
            continue;
        };
        let label = name.trim().to_owned();
        match kind {
            // For screens the first two fields are the name and desktop.
            "screen" => {
                if let (Ok(name), Some(desktop)) = (node.parse(), Desktop::from_name(index)) {
                    devices.screens.push(Screen {
                        name,
                        desktop,
                        label,
                    });
                }
                continue;
            }
            "needs-recorder" => {
                devices.needs_wf_recorder = true;
                continue;
            }
            _ => {}
        }
        let (Ok(node), Ok(path)) = (node.parse(), path.parse()) else {
            continue;
        };
        match kind {
            // Higher indexes of one camera only carry metadata.
            "capture" if index == "0" => devices.captures.push(CaptureDevice {
                path,
                node,
                label,
                mjpeg: mjpeg == "yes",
                usb: UsbDevice::from_port(usb),
            }),
            "loopback" => devices.loopbacks.push(LoopbackDevice { node, label }),
            _ => {}
        }
    }
    devices.captures.sort_by_key(|d| d.node);
    devices.loopbacks.sort_by_key(|d| d.node);
    devices
}

#[cfg(test)]
mod tests {
    use super::*;

    const OUTPUT: &str = "video2\t0\tcapture\tyes\t/dev/v4l/by-id/usb-hdmi\t8-1\tHDMI capture\n\
                          video0\t0\tcapture\tno\t/dev/video0\t\tUSB camera\n\
                          video1\t1\tcapture\tno\t/dev/video1\t\tUSB camera\n\
                          video10\t0\tloopback\tno\t/dev/video10\t\tpatchbay\n\
                          nonsense\n";

    #[test]
    fn separates_captures_from_loopbacks() {
        let devices = parse(OUTPUT);
        let captures: Vec<_> = devices.captures.iter().map(|d| d.node.0).collect();
        assert_eq!(captures, [0, 2]);
        assert_eq!(
            devices.loopbacks,
            [LoopbackDevice {
                node: VideoNode(10),
                label: "patchbay".into()
            }]
        );
    }

    #[test]
    fn remembers_mjpeg_support() {
        let devices = parse(OUTPUT);
        assert!(!devices.captures[0].mjpeg);
        assert!(devices.captures[1].mjpeg);
        assert_eq!(devices.captures[1].path.as_str(), "/dev/v4l/by-id/usb-hdmi");
        assert_eq!(devices.captures[1].usb, UsbDevice::from_port("8-1"));
        assert_eq!(devices.captures[0].usb, None);
    }

    #[test]
    fn reads_screens() {
        let devices = parse(
            "DP-1\twlroots\tscreen\t\t\t\tDell U2715H\n\
             HDMI-1\tgnome\tscreen\t\t\t\tTV\n",
        );
        let screens: Vec<_> = devices
            .screens
            .iter()
            .map(|s| (s.name.as_str(), s.desktop))
            .collect();
        assert_eq!(
            screens,
            [("DP-1", Desktop::Wlroots), ("HDMI-1", Desktop::Gnome)]
        );
        assert!(!devices.needs_wf_recorder);
        assert!(parse("-\t-\tneeds-recorder\t\t\t\t-\n").needs_wf_recorder);
    }

    #[test]
    fn no_devices_is_fine() {
        assert_eq!(parse(""), VideoDevices::default());
    }

    #[test]
    fn the_script_runs_on_this_machine() {
        let output = std::process::Command::new("bash")
            .args(["-c", &list_script()])
            .output()
            .unwrap();
        assert!(output.status.success() || output.stdout.is_empty());
        assert!(output.stderr.is_empty());
    }
}
