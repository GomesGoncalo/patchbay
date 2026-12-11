//! Video on Linux: cameras are V4L2 devices read by `ffmpeg`, virtual cameras
//! are v4l2loopback devices written by it, and screens and windows come from
//! the scripts in [`super::screen`].

use crate::domain::{CapturePath, SessionId, VideoNode, VideoSource, VideoTarget};
use crate::remote::Script;
use crate::video::devices::VideoDevices;
use crate::video::pipeline::{MIRROR_FILTER, PROGRESS_ARGS, Quality, marker, output_args, strings};

use super::{screen, udev};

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

fn camera_list_script() -> String {
    format!("{}{LIST_BODY}", udev::FUNCTIONS)
}

/// Cameras and screens, found by two scripts run as one.
pub fn list_script() -> Script {
    let screens = screen::list();
    Script {
        // A subshell keeps the two from sharing variables.
        body: format!("(\n{}\n)\n{}", camera_list_script(), screens.body),
        args: screens.args,
    }
}

/// What to run to produce or consume video.
pub enum Invocation {
    Ffmpeg(Vec<String>),
    Script(Script),
}

/// How to encode `source`, which must be among `devices`.
pub fn encoder(
    devices: &VideoDevices,
    source: &VideoSource,
    quality: Quality,
    session: SessionId,
) -> Result<Invocation, String> {
    match source {
        VideoSource::Camera(path) => {
            let camera = devices
                .captures
                .iter()
                .find(|d| d.path == *path)
                .ok_or_else(|| format!("{path} is not plugged in"))?;
            Ok(Invocation::Ffmpeg(encode_args(
                path,
                camera.mjpeg,
                quality,
                session,
            )))
        }
        VideoSource::Screen(name) => {
            let found = devices
                .screens
                .iter()
                .find(|s| s.name == *name)
                .ok_or_else(|| format!("there is no screen {name}"))?;
            Ok(Invocation::Script(screen::capture(
                found.desktop,
                name,
                quality,
                session,
            )))
        }
    }
}

/// How to show or store decoded video.
pub fn decoder(target: VideoTarget, mirror: bool, session: SessionId) -> Invocation {
    match target {
        VideoTarget::Camera(node) => Invocation::Ffmpeg(decode_args(node, mirror, session)),
        VideoTarget::Window => {
            let title = "patchbay: from the other computer";
            Invocation::Script(screen::window(title, mirror, session))
        }
    }
}

/// `ffmpeg` arguments that encode a capture device to standard output.
pub fn encode_args(
    capture: &CapturePath,
    mjpeg: bool,
    quality: Quality,
    session: SessionId,
) -> Vec<String> {
    let f = quality.format();
    let mut args = strings(&["-hide_banner", "-loglevel", "error", "-nostdin"]);
    args.extend(strings(&PROGRESS_ARGS));
    args.extend(strings(&["-f", "v4l2"]));
    if mjpeg {
        args.extend(strings(&["-input_format", "mjpeg"]));
    }
    args.extend(["-framerate".into(), f.fps.to_string()]);
    // Without a size the device picks its default.
    if let Some((width, height)) = f.size {
        args.extend(["-video_size".into(), format!("{width}x{height}")]);
    }
    args.extend(["-i".into(), capture.to_string()]);
    args.extend(output_args(quality, session));
    args
}

/// `ffmpeg` arguments that decode standard input into a virtual camera.
pub fn decode_args(node: VideoNode, mirror: bool, session: SessionId) -> Vec<String> {
    let mut args = strings(&[
        "-hide_banner",
        "-loglevel",
        "error",
        "-fflags",
        "nobuffer",
        "-flags",
        "low_delay",
        // Small, because a still screen produces very little to probe.
        "-probesize",
        "4096",
        "-analyzeduration",
        "0",
        "-f",
        "mpegts",
        "-i",
        "-",
        "-pix_fmt",
        "yuv420p",
    ]);
    if mirror {
        args.extend(strings(&["-vf", MIRROR_FILTER]));
    }
    args.extend(marker(session));
    args.extend(["-f".into(), "v4l2".into(), node.to_string()]);
    args
}

/// `ffplay` arguments that show a camera.
pub fn preview_args(capture: &CapturePath) -> Vec<String> {
    let path = capture.to_string();
    let title = "patchbay preview";
    [
        "-hide_banner",
        "-loglevel",
        "error",
        "-window_title",
        title,
        "-fflags",
        "nobuffer",
        "-f",
        "v4l2",
        "-i",
        &path,
    ]
    .map(str::to_owned)
    .to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    const SESSION: SessionId = SessionId(7);

    #[test]
    fn the_script_runs_on_this_machine() {
        let output = std::process::Command::new("bash")
            .args(["-c", &camera_list_script()])
            .output()
            .unwrap();
        assert!(output.status.success() || output.stdout.is_empty());
        assert!(output.stderr.is_empty());
    }

    fn capture(number: u32) -> CapturePath {
        VideoNode(number).to_string().parse().unwrap()
    }

    #[test]
    fn encoder_reads_the_device_and_writes_to_stdout() {
        let args = encode_args(&capture(2), true, Quality::Medium, SESSION).join(" ");
        assert!(args.contains("-input_format mjpeg -framerate 30 -video_size 1280x720"));
        assert!(args.contains("-i /dev/video2"));
        assert!(args.ends_with("-metadata comment=patchbay_00000007_ -f mpegts -"));
    }

    #[test]
    fn mjpeg_is_only_requested_when_supported() {
        let args = encode_args(&capture(0), false, Quality::Low, SESSION);
        assert!(!args.contains(&"-input_format".to_owned()));
    }

    #[test]
    fn native_quality_leaves_the_size_to_the_device() {
        let args = encode_args(&capture(0), false, Quality::Native, SESSION);
        assert!(!args.contains(&"-video_size".to_owned()));
    }

    #[test]
    fn decoder_writes_into_the_loopback() {
        let args = decode_args(VideoNode(9), false, SESSION).join(" ");
        assert!(args.ends_with("-f v4l2 /dev/video9"));
        assert!(args.contains("comment=patchbay_00000007_"));
        assert!(!args.contains("hflip"));
    }

    #[test]
    fn mirroring_flips_while_decoding() {
        let args = decode_args(VideoNode(9), true, SESSION).join(" ");
        assert!(args.contains("-vf hflip"));
    }

    #[test]
    fn the_preview_window_reads_the_chosen_device() {
        let args = preview_args(&"/dev/video2".parse().unwrap());
        assert_eq!(args.last().map(String::as_str), Some("/dev/video2"));
    }
}
