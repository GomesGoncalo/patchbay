//! Screens as video sources, and windows to show video in.
//!
//! Both are shell scripts that work the same here and over SSH. They use what
//! the desktop there already has: `wf-recorder` on sway and other wlroots
//! compositors, Mutter's screen cast interface with GStreamer on GNOME.

use crate::domain::ScreenName;
use crate::server::SessionId;
use crate::video::pipeline::{MIRROR_FILTER, Quality};

const GNOME_LIST: &str = include_str!("gnome_list.py");
const GNOME_CAPTURE: &str = include_str!("gnome_capture.py");

/// Finds the graphical session, which an SSH login is not part of.
const SESSION: &str = r#"
export XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
export DBUS_SESSION_BUS_ADDRESS="${DBUS_SESSION_BUS_ADDRESS:-unix:path=$XDG_RUNTIME_DIR/bus}"
if [ -z "${WAYLAND_DISPLAY:-}" ]; then
  WAYLAND_DISPLAY=$(systemctl --user show-environment 2>/dev/null | sed -n 's/^WAYLAND_DISPLAY=//p')
  if [ ! -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; then
    # The newest socket belongs to the session started last.
    for socket in $(ls -tr "$XDG_RUNTIME_DIR" 2>/dev/null); do
      [ -S "$XDG_RUNTIME_DIR/$socket" ] && case $socket in wayland-*) WAYLAND_DISPLAY=$socket ;; esac
    done
  fi
  export WAYLAND_DISPLAY
fi
python=/usr/bin/python3
[ -x "$python" ] || python=python3
"#;

/// Appends a line per screen, in the format of the video device list:
/// `name, desktop, "screen", "", "", "", description`. A `needs-recorder`
/// line says why a sway screen cannot be offered.
///
/// This runs every few seconds, so it must not look like a recording: it asks
/// sway for the screens, and never spells out the recorder's name, which
/// "recording" indicators search command lines for.
const LIST: &str = r#"
screens=
if pgrep -u "$(id -u)" -x gnome-shell >/dev/null 2>&1; then
  screens=$("$python" -c "$1" 2>/dev/null | while IFS="$(printf '\t')" read -r name label; do
    printf '%s\tgnome\tscreen\t\t\t\t%s\n' "$name" "$label"
  done)
fi
if [ -z "$screens" ] && [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; then
  recorder=wf-rec''order
  outputs=
  # An SSH login does not know sway's socket, and old ones may linger.
  for socket in "${SWAYSOCK:-}" $(ls -t "$XDG_RUNTIME_DIR"/sway-ipc.*.sock 2>/dev/null); do
    [ -S "$socket" ] || continue
    outputs=$(SWAYSOCK=$socket timeout 3 swaymsg -p -t get_outputs 2>/dev/null) && break
  done
  if command -v "$recorder" >/dev/null; then
    # Disabled screens are marked as such, and so do not match.
    screens=$(printf '%s\n' "$outputs" |
      sed -n "s/^Output \([^ ]*\) '\(.*\)'\( (focused)\)\{0,1\}$/\1\twlroots\tscreen\t\t\t\t\2/p")
  elif [ -n "$outputs" ]; then
    screens=$(printf -- '-\t-\tneeds-recorder\t\t\t\t-')
  fi
fi
[ -z "$screens" ] || printf '%s\n' "$screens"
"#;

/// Writes a screen to standard output as H.264 in MPEG-TS, reporting progress
/// on standard error. Arguments: desktop, screen, width, height, kbit per
/// second, session tag, GNOME recorder.
const CAPTURE: &str = r#"
desktop=$1 screen=$2 width=$3 height=$4 kbit=$5 tag=$6 gnome=$7
record() {
  if [ "$desktop" = gnome ]; then
    exec "$python" -c "$gnome" "$screen" "$width" "$height" "$kbit" "comment=$tag"
  fi
  if [ "$width" = 0 ]; then
    # H.264 needs even dimensions.
    filter="scale=trunc(iw/2)*2:trunc(ih/2)*2"
  else
    filter="scale=$width:$height:force_original_aspect_ratio=decrease:force_divisible_by=2"
  fi
  # The odd program name lets the cleanup watchdog find it.
  exec -a "wf-recorder comment=$tag" wf-recorder -y -D -r 30 -o "$screen" \
    -c libx264 -x yuv420p \
    -F "$filter" \
    -p preset=ultrafast -p tune=zerolatency -p g=30 \
    -p crf=23 -p "maxrate=${kbit}k" -p "bufsize=$((kbit / 4))k" \
    -m mpegts -f pipe:3 3>&1 >/dev/null
}
# ffmpeg only repackages, but counts frames the same way as for cameras.
exec ffmpeg -hide_banner -loglevel error -probesize 4096 -analyzeduration 0 \
  -f mpegts -i - -c copy -flush_packets 1 -nostats -progress pipe:2 \
  -metadata "comment=$tag" -f mpegts - < <(record)
"#;

/// Shows video from standard input in a window. Arguments: title, session tag,
/// video filter.
const WINDOW: &str = r#"
export SDL_VIDEODRIVER=wayland
exec -a "ffplay comment=$2" ffplay -hide_banner -loglevel error -autoexit \
  -window_title "$1" -vf "$3" -fflags nobuffer -flags low_delay -framedrop \
  -probesize 4096 -analyzeduration 0 -f mpegts -i -
"#;

/// Which interface a screen is recorded through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Desktop {
    Wlroots,
    Gnome,
}

impl Desktop {
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "wlroots" => Some(Self::Wlroots),
            "gnome" => Some(Self::Gnome),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Wlroots => "wlroots",
            Self::Gnome => "gnome",
        }
    }
}

/// A script with the arguments to run it with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    pub body: String,
    pub args: Vec<String>,
}

/// A script that needs to reach the desktop.
pub fn in_session(body: &str, args: Vec<String>) -> Script {
    Script {
        body: format!("{SESSION}{body}"),
        args,
    }
}

pub fn list() -> Script {
    in_session(LIST, vec![GNOME_LIST.to_owned()])
}

pub fn capture(
    desktop: Desktop,
    screen: &ScreenName,
    quality: Quality,
    session: SessionId,
) -> Script {
    let f = quality.format();
    // Zero means the screen's own size.
    let (width, height) = f.size.unwrap_or((0, 0));
    let args = vec![
        desktop.name().to_owned(),
        screen.to_string(),
        width.to_string(),
        height.to_string(),
        f.kbit_per_second.to_string(),
        session.tag(),
        GNOME_CAPTURE.to_owned(),
    ];
    in_session(CAPTURE, args)
}

pub fn window(title: &str, mirror: bool, session: SessionId) -> Script {
    // `null` is the filter that changes nothing.
    let filter = if mirror { MIRROR_FILTER } else { "null" };
    in_session(
        WINDOW,
        vec![title.to_owned(), session.tag(), filter.to_owned()],
    )
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::UnixListener;
    use std::process::Command;

    use super::*;

    fn syntax_is_valid(script: &Script) {
        let status = Command::new("bash")
            .args(["-n", "-c", &script.body])
            .status()
            .unwrap();
        assert!(status.success(), "{}", script.body);
    }

    #[test]
    fn scripts_are_valid_bash() {
        let screen = "DP-1".parse().unwrap();
        syntax_is_valid(&list());
        syntax_is_valid(&capture(
            Desktop::Gnome,
            &screen,
            Quality::Low,
            SessionId(1),
        ));
        syntax_is_valid(&window("title", false, SessionId(1)));
    }

    #[test]
    fn capture_passes_the_screen_size_and_cleanup_tag() {
        let screen = "HDMI-A-1".parse().unwrap();
        let script = capture(Desktop::Wlroots, &screen, Quality::Medium, SessionId(7));
        assert_eq!(
            script.args[..6],
            [
                "wlroots",
                "HDMI-A-1",
                "1280",
                "720",
                "4000",
                "lanaudio_00000007_"
            ]
        );
    }

    /// Runs the screen list against a pretend sway.
    fn list_with_fake_sway(outputs: &str) -> (String, bool) {
        let dir = std::env::temp_dir().join(format!(
            "lanaudio-screens-{}-{}",
            std::process::id(),
            outputs.len()
        ));
        fs::create_dir_all(&dir).unwrap();
        let _wayland = UnixListener::bind(dir.join("wayland-9")).unwrap();
        let _sway = UnixListener::bind(dir.join("sway.sock")).unwrap();
        let program = |name: &str, body: &str| {
            let path = dir.join(name);
            fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        };
        // No GNOME, and a recorder that leaves a trace if it is ever run.
        program("pgrep", "exit 1");
        program("swaymsg", &format!("cat <<'END'\n{outputs}\nEND"));
        program("wf-recorder", &format!("touch {}/ran", dir.display()));
        let path = format!("{}:{}", dir.display(), std::env::var("PATH").unwrap());
        let script = list();
        let output = Command::new("bash")
            .args(["-c", &script.body, "list"])
            .args(&script.args)
            .env("PATH", path)
            .env("XDG_RUNTIME_DIR", &dir)
            .env("WAYLAND_DISPLAY", "wayland-9")
            .env("SWAYSOCK", dir.join("sway.sock"))
            .output()
            .unwrap();
        let ran = dir.join("ran").exists();
        fs::remove_dir_all(&dir).unwrap();
        (String::from_utf8_lossy(&output.stdout).into_owned(), ran)
    }

    #[test]
    fn screens_are_listed_without_starting_the_recorder() {
        let (listed, recorder_ran) = list_with_fake_sway(
            "Output HDMI-A-1 'Dell Inc. DELL U2715H X1' (focused)\n  Power: on\n\
             Output DP-1 'Acme 2'\n\
             Output DP-2 'Unplugged' (disabled)",
        );
        assert_eq!(
            listed,
            "HDMI-A-1\twlroots\tscreen\t\t\t\tDell Inc. DELL U2715H X1\n\
             DP-1\twlroots\tscreen\t\t\t\tAcme 2\n"
        );
        assert!(!recorder_ran);
    }

    #[test]
    fn listing_does_not_look_like_recording() {
        let script = list();
        assert!(!script.body.contains("wf-recorder"));
        assert!(!script.args.iter().any(|a| a.contains("wf-recorder")));
    }

    #[test]
    fn desktops_survive_the_trip_through_the_list() {
        for desktop in [Desktop::Wlroots, Desktop::Gnome] {
            assert_eq!(Desktop::from_name(desktop.name()), Some(desktop));
        }
    }
}
