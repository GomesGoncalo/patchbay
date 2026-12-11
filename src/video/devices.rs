//! Finding video devices, with a script that works the same on both computers.

use crate::domain::{CapturePath, VideoNode};
use crate::udev;

/// Prints `node, index, kind, mjpeg, path, name` per device, tab separated.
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
  if [ "$kind" = capture ]; then
    if command -v v4l2-ctl >/dev/null; then
      v4l2-ctl -d "/dev/$node" --list-formats 2>/dev/null | grep -q MJPG && mjpeg=yes
    fi
    path=$(stable_path "/dev/$node" v4l "$(usb_device "$(readlink -f "$dir/device")")")
  fi
  printf '%s\t%s\t%s\t%s\t%s\t%s\n' "$node" "$index" "$kind" "$mjpeg" "$path" "$(cat "$dir/name")"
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
}

/// A virtual camera that video can be written into.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackDevice {
    pub node: VideoNode,
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VideoDevices {
    pub captures: Vec<CaptureDevice>,
    pub loopbacks: Vec<LoopbackDevice>,
}

/// Parses the output of [`list_script`], skipping lines that make no sense.
pub fn parse(output: &str) -> VideoDevices {
    let mut devices = VideoDevices::default();
    for line in output.lines() {
        let fields: Vec<&str> = line.splitn(6, '\t').collect();
        let [node, index, kind, mjpeg, path, name] = fields[..] else {
            continue;
        };
        let (Ok(node), Ok(path)) = (node.parse(), path.parse()) else {
            continue;
        };
        let label = name.trim().to_owned();
        match kind {
            // Higher indexes of one camera only carry metadata.
            "capture" if index == "0" => devices.captures.push(CaptureDevice {
                path,
                node,
                label,
                mjpeg: mjpeg == "yes",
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

    const OUTPUT: &str = "video2\t0\tcapture\tyes\t/dev/v4l/by-id/usb-hdmi\tHDMI capture\n\
                          video0\t0\tcapture\tno\t/dev/video0\tUSB camera\n\
                          video1\t1\tcapture\tno\t/dev/video1\tUSB camera\n\
                          video10\t0\tloopback\tno\t/dev/video10\tlanaudio\n\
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
                label: "lanaudio".into()
            }]
        );
    }

    #[test]
    fn remembers_mjpeg_support() {
        let devices = parse(OUTPUT);
        assert!(!devices.captures[0].mjpeg);
        assert!(devices.captures[1].mjpeg);
        assert_eq!(devices.captures[1].path.as_str(), "/dev/v4l/by-id/usb-hdmi");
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
