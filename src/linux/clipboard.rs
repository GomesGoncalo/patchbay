//! The clipboard on Linux: `wl-paste` and `wl-copy` on Wayland, `xclip` on X11.

use super::screen;
use crate::domain::SessionId;
use crate::remote::Script;

/// Run by `wl-paste` each time the clipboard changes, with the new text on
/// standard input. Passwords are marked "sensitive" and left alone, and so is
/// anything over a megabyte.
const REPORT: &str = r#"
[ "${CLIPBOARD_STATE:-data}" = data ] || exit 0
text=$(head -c 1000001 | base64 -w0)
[ -n "$text" ] && [ ${#text} -le 1333336 ] && printf 'copy %s\n' "$text"
"#;

/// Run on X11, which cannot announce changes: looks at the clipboard twice a
/// second. Prints `now <text>` once, then `copy <text>` for every change. It
/// leaves out anything over a megabyte, like [`REPORT`]. X11 has no way to mark
/// text as sensitive, so passwords are not left out.
const X11_WATCH: &str = r#"
read_clipboard() {
  xclip -selection clipboard -o -t UTF8_STRING 2>/dev/null ||
    xclip -selection clipboard -o -t STRING 2>/dev/null
}
last=$(read_clipboard | head -c 1000001 | base64 -w0)
printf 'now %s\n' "$last"
while sleep 0.5; do
  text=$(read_clipboard | head -c 1000001 | base64 -w0)
  [ "$text" = "$last" ] && continue
  last=$text
  [ -n "$text" ] && [ ${#text} -le 1333336 ] && printf 'copy %s\n' "$text"
done
"#;

/// Prints `now <text>` once, then `copy <text>` for every change, and puts each
/// line read on the clipboard. Text is base64. Ends when its input closes.
/// Uses `wl-clipboard` on Wayland, otherwise `xclip` on X11.
/// Arguments: session tag, [`REPORT`], [`X11_WATCH`].
const SHARE: &str = r#"
if command -v wl-paste >/dev/null && command -v wl-copy >/dev/null &&
    [ -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]; then
  backend=wayland
elif [ -n "${DISPLAY:-}" ] && command -v xclip >/dev/null; then
  backend=x11
else
  echo "wl-clipboard (or xclip, on X11) is not installed" >&2
  exit 1
fi
# The extra argument lets the cleanup watchdog find the watcher.
if [ "$backend" = wayland ]; then
  printf 'now %s\n' "$(wl-paste --no-newline --type text 2>/dev/null | base64 -w0)"
  wl-paste --type text --watch bash -c "$2" "comment=$1" </dev/null &
else
  bash -c "$3" "comment=$1" </dev/null &
fi
watcher=$!
{
  while IFS= read -r line; do
    # The program that sets the clipboard stays behind to serve the text, so it
    # must not hold our pipes.
    if [ "$backend" = wayland ]; then
      printf %s "$line" | base64 -d | wl-copy --type text/plain >/dev/null 2>&1
    else
      printf %s "$line" | base64 -d | xclip -selection clipboard -i -t UTF8_STRING >/dev/null 2>&1
    fi
  done
} <&0 &
setter=$!
trap 'kill $watcher $setter 2>/dev/null' EXIT
# Either ending ends both.
wait -n $watcher $setter
"#;

pub fn script(session: SessionId) -> Script {
    screen::in_session(
        SHARE,
        vec![session.tag(), REPORT.to_owned(), X11_WATCH.to_owned()],
    )
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn the_scripts_are_valid_bash() {
        for body in [script(SessionId(1)).body.as_str(), REPORT, X11_WATCH] {
            let status = Command::new("bash")
                .args(["-n", "-c", body])
                .status()
                .unwrap();
            assert!(status.success());
        }
    }
}
