//! One clipboard shared between the two computers. On each, a script watches
//! the clipboard and sets it, with `wl-paste` and `wl-copy` on Wayland or
//! `xclip` on X11; this passes what one sees to the other.

use std::io::{self, BufRead, BufReader, PipeWriter, Write};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::domain::SessionId;
use crate::linux::screen;
use crate::process::Process;
use crate::relay::Status;
use crate::remote::Script;
use crate::stats::Counters;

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Here,
    There,
}

impl Side {
    fn other(self) -> Self {
        match self {
            Self::Here => Self::There,
            Self::There => Self::Here,
        }
    }

    fn index(self) -> usize {
        match self {
            Self::Here => 0,
            Self::There => 1,
        }
    }
}

/// Setting a clipboard makes it report a change. Remembering what each side was
/// just given keeps that from being sent back, forever.
#[derive(Default)]
struct Echoes([Vec<String>; 2]);

/// More than could be on its way at once.
const REMEMBERED: usize = 8;

impl Echoes {
    fn expect(&mut self, side: Side, text: &str) {
        let expected = &mut self.0[side.index()];
        expected.push(text.to_owned());
        if expected.len() > REMEMBERED {
            expected.remove(0);
        }
    }

    /// What to give the other side, if a line from `side` is news.
    fn heard<'a>(&mut self, side: Side, line: &'a str) -> Option<&'a str> {
        let (kind, text) = line.split_once(' ')?;
        match kind {
            // What was there before sharing started stays where it is.
            "now" => {
                self.expect(side, text);
                None
            }
            "copy" => {
                let expected = &mut self.0[side.index()];
                if let Some(position) = expected.iter().position(|e| e == text) {
                    expected.remove(position);
                    None
                } else {
                    self.expect(side.other(), text);
                    Some(text)
                }
            }
            _ => None,
        }
    }
}

#[derive(Default)]
struct Shared {
    echoes: Echoes,
    /// The scripts' inputs. Emptied to tell them to finish.
    inputs: [Option<PipeWriter>; 2],
    ready: [bool; 2],
    counters: Counters,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

fn listen(shared: Arc<Mutex<Shared>>, side: Side, from: impl io::Read + Send + 'static) {
    thread::spawn(move || {
        for line in BufReader::new(from).lines().map_while(Result::ok) {
            let mut shared = lock(&shared);
            if line.starts_with("now ") {
                shared.ready[side.index()] = true;
            }
            let Some(text) = shared.echoes.heard(side, &line) else {
                continue;
            };
            let message = format!("{text}\n");
            if let Some(input) = &mut shared.inputs[side.other().index()]
                // A failure shows up as that script having ended.
                && input.write_all(message.as_bytes()).is_ok()
            {
                shared.counters.frames += 1;
                shared.counters.bytes += (text.len() / 4 * 3) as u64;
            }
        }
    });
}

/// A shared clipboard. Dropping it stops sharing.
pub struct ClipboardPipe {
    processes: [Process; 2],
    shared: Arc<Mutex<Shared>>,
}

impl ClipboardPipe {
    pub fn start(here: Command, there: Command) -> Result<Self, String> {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let run = |mut command: Command, side: Side| {
            let (reader, writer) = io::pipe().map_err(|e| format!("cannot make a pipe: {e}"))?;
            let process = Process::spawn(command.stdin(reader).stdout(Stdio::piped()))?;
            lock(&shared).inputs[side.index()] = Some(writer);
            Ok::<_, String>(process)
        };
        let processes = [run(here, Side::Here)?, run(there, Side::There)?];
        // Only once both can be written to.
        for (process, side) in processes.iter().zip([Side::Here, Side::There]) {
            let output = process.take_stdout().ok_or("cannot read the clipboard")?;
            listen(Arc::clone(&shared), side, output);
        }
        Ok(Self { processes, shared })
    }

    pub fn status(&self) -> Status {
        for (process, place) in self.processes.iter().zip(["here", "there"]) {
            if let Some(why) = process.failure() {
                return Status::Failed(format!("clipboard {place}: {why}"));
            }
        }
        if lock(&self.shared).ready == [true, true] {
            Status::Running
        } else {
            Status::Starting
        }
    }

    /// `frames` counts the things copied across.
    pub fn counters(&self) -> Counters {
        lock(&self.shared).counters
    }
}

impl Drop for ClipboardPipe {
    fn drop(&mut self) {
        // Closing their input lets the scripts stop their watchers, which
        // killing them outright would leave running.
        lock(&self.shared).inputs = [None, None];
        let deadline = Instant::now() + Duration::from_secs(1);
        while self.processes.iter().any(|p| p.failure().is_none()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_copy_crosses_once_and_its_echo_stops() {
        let mut echoes = Echoes::default();
        assert_eq!(echoes.heard(Side::Here, "copy aGk="), Some("aGk="));
        // The other side reports what it was just given.
        assert_eq!(echoes.heard(Side::There, "copy aGk="), None);
        // Copying the same thing there later is news again.
        assert_eq!(echoes.heard(Side::There, "copy aGk="), Some("aGk="));
    }

    #[test]
    fn what_was_already_there_is_not_sent() {
        let mut echoes = Echoes::default();
        assert_eq!(echoes.heard(Side::Here, "now b2xk"), None);
        // The watcher reports the current contents as soon as it starts.
        assert_eq!(echoes.heard(Side::Here, "copy b2xk"), None);
    }

    #[test]
    fn copying_on_both_sides_at_once_settles() {
        let mut echoes = Echoes::default();
        assert!(echoes.heard(Side::Here, "copy YQ==").is_some());
        assert!(echoes.heard(Side::There, "copy Yg==").is_some());
        assert_eq!(echoes.heard(Side::There, "copy YQ=="), None);
        assert_eq!(echoes.heard(Side::Here, "copy Yg=="), None);
    }

    #[test]
    fn nonsense_is_ignored() {
        let mut echoes = Echoes::default();
        assert_eq!(echoes.heard(Side::Here, "hello"), None);
        assert_eq!(echoes.heard(Side::Here, "paste x"), None);
    }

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
