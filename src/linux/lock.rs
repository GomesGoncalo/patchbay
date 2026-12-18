//! The screen lock on Linux, through systemd's `loginctl`. Desktops such as
//! GNOME and KDE lock when asked to, report that they are locked, and unlock
//! when asked to. A running `swaylock`, which reports nothing, also counts as
//! locked, and is unlocked by signalling it; locking it on request needs
//! something that acts on the lock request, such as `swayidle lock <command>`.

use super::screen;
use crate::domain::SessionId;
use crate::remote::Script;

/// Seconds between telling the other computer that this one is in use.
/// Shorter than any idle timeout anyone sets.
const HEARTBEAT: u64 = 15;

/// Prints `now locked` or `now unlocked` once, then `changed locked` or
/// `changed unlocked` each time the graphical session's screen locks or
/// unlocks, and locks or unlocks it for each `locked` or `unlocked` line read.
/// Ends when its input closes. Asking for what already is does nothing.
/// On sway, where swayidle can tell when the computer is being used, it also
/// prints `awake` when someone starts using it and every few seconds for as
/// long as they go on, and an `awake` line read makes sway think someone did
/// something, which keeps the idle timers from running out. Something that
/// stops sway going idle, such as a video, counts as using it. What the poke
/// itself makes swayidle report is not mistaken for someone.
/// Each change and each request is written to standard error, which ends up in
/// patchbay's log. swaylock does not tell logind that it is locked, so a running one (not a
/// zombie) counts as locked too.
/// Arguments: `comment=` and the session tag, which lets the cleanup watchdog
/// find it, and the seconds between `awake` lines.
const SHARE: &str = r#"
if ! command -v loginctl >/dev/null; then
  echo "loginctl (systemd) is not installed" >&2
  exit 1
fi
# An SSH login is not the graphical session, so ask for the user's.
id=$(loginctl show-user "$(id -u)" -p Display --value 2>/dev/null)
if [ -z "$id" ]; then
  echo "nobody is logged in to a desktop" >&2
  exit 1
fi
heartbeat=${2:-15}
marker=$(mktemp)
echo 0 > "$marker"
# Only sway can be told that someone is there, and asked when they are.
sway=0
if command -v swayidle >/dev/null && command -v swaymsg >/dev/null; then
  if [ -z "${SWAYSOCK:-}" ]; then
    SWAYSOCK=$(ls -t "$XDG_RUNTIME_DIR"/sway-ipc.*.sock 2>/dev/null | head -1)
    [ -z "$SWAYSOCK" ] || export SWAYSOCK
  fi
  swaymsg -t get_version >/dev/null 2>&1 && sway=1
fi
state() {
  if [ "$(loginctl show-session "$id" -p LockedHint --value 2>/dev/null)" = yes ] ||
      ps -C swaylock -o uid=,stat= 2>/dev/null |
        awk -v uid="$(id -u)" '$1 == uid && $2 !~ /^Z/ { found = 1 } END { exit !found }'; then
    echo locked
  else
    echo unlocked
  fi
}
last=$(state)
printf 'now %s\n' "$last"
while sleep 1; do
  current=$(state)
  [ "$current" = "$last" ] && continue
  last=$current
  echo "screen lock: the screen is now $current" >&2
  printf 'changed %s\n' "$current"
done &
watcher=$!
{
  while IFS= read -r line; do
    case $line in
      locked | unlocked) echo "screen lock: asked for: $line" >&2 ;;
    esac
    case $line in
      locked) loginctl lock-session "$id" ;;
      unlocked)
        loginctl unlock-session "$id"
        # swaylock unlocks when sent SIGUSR1.
        pkill -USR1 -u "$(id -u)" -x swaylock
        ;;
      awake)
        if [ "$sway" = 1 ]; then
          # Before the poke, so that what it makes swayidle report is known.
          echo "${EPOCHREALTIME/./}" > "$marker"
          swaymsg seat - cursor move 0 0 >/dev/null 2>&1
        fi
        ;;
    esac
  done
} <&0 &
setter=$!
activity=
idle_watcher=
if [ "$sway" = 1 ]; then
  # Reports being idle for a second, and being used again. The comment lets the
  # cleanup watchdog find it.
  exec 3< <(swayidle -w timeout 1 "echo idle # $1" resume "echo active # $1")
  idle_watcher=$!
  {
    # Until it is known to be idle, it is in use: that, or something is
    # keeping it awake, in which case swayidle never says it is idle.
    in_use=1
    while :; do
      if read -r -t "$heartbeat" -u 3 event; then
        case $event in
          idle) in_use=0 ;;
          active)
            # What our own poke caused is not someone using it.
            if (( ${EPOCHREALTIME/./} - $(cat "$marker") < 2000000 )); then
              continue
            fi
            in_use=1
            echo awake
            ;;
        esac
      elif [ $? -le 128 ]; then
        # swayidle ended.
        break
      elif [ $in_use = 1 ]; then
        echo awake
      fi
    done
  } &
  activity=$!
else
  echo "screen lock: sway and swayidle are not here, so being in use is not shared" >&2
fi
trap 'kill $watcher $setter $activity $idle_watcher 2>/dev/null; rm -f "$marker"' EXIT
# Either ending ends both.
wait -n $watcher $setter
"#;

pub fn script(session: SessionId) -> Script {
    screen::in_session(
        SHARE,
        vec![format!("comment={}", session.tag()), HEARTBEAT.to_string()],
    )
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    /// Programs for a desktop that is locked when `state` says "yes", and
    /// that has a swaylock running when there is a `swaylock` file. Every
    /// request is written to `calls`.
    fn fake_desktop(directory: &Path) {
        let program = |name: &str, body: String| {
            let path = directory.join(name);
            fs::write(&path, format!("#!/bin/bash\n{body}\n")).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        };
        let state = directory.join("state");
        let calls = directory.join("calls");
        let swaylock = directory.join("swaylock");
        program(
            "loginctl",
            format!(
                r#"case "$1" in
  show-user) echo 7 ;;
  show-session) cat "{state}" ;;
  lock-session) echo "lock $2" >> "{calls}"; echo yes > "{state}" ;;
  unlock-session) echo "unlock $2" >> "{calls}"; echo no > "{state}" ;;
esac"#,
                state = state.display(),
                calls = calls.display(),
            ),
        );
        // `ps -C swaylock -o uid=,stat=`: our sleeping process, a zombie of
        // ours that must not count, and someone else's, or none.
        program(
            "ps",
            format!(
                r#"[ -e "{}" ] && printf '%s S\n%s Z\n%s S\n' "$(id -u)" "$(id -u)" "$(( $(id -u) + 1 ))"; true"#,
                swaylock.display()
            ),
        );
        // `pkill -USR1 -u UID -x swaylock`
        program(
            "pkill",
            format!(
                r#"echo "signal $1 $5" >> "{}"; rm -f "{}""#,
                calls.display(),
                swaylock.display()
            ),
        );
        // sway is there only when there is a `sway` file. Its idle reports
        // are what is appended to `events`, and a poke makes it report
        // activity, as the real one does.
        let events = directory.join("events");
        program(
            "swayidle",
            format!(r#"exec tail -n +1 -f "{}""#, events.display()),
        );
        program(
            "swaymsg",
            format!(
                r#"[ -e "{sway}" ] || exit 1
[ "$1" = -t ] && exit 0
echo "poke $*" >> "{calls}"; echo active >> "{events}""#,
                sway = directory.join("sway").display(),
                calls = calls.display(),
                events = events.display(),
            ),
        );
        fs::write(&events, "").unwrap();
        fs::write(state, "no\n").unwrap();
    }

    /// The script, run among those programs, with what it prints and the
    /// way to talk to it.
    struct Running {
        child: std::process::Child,
        input: std::process::ChildStdin,
        output: std::io::Lines<BufReader<std::process::ChildStdout>>,
        directory: std::path::PathBuf,
    }

    impl Running {
        fn start(name: &str) -> Self {
            Self::start_with(name, false)
        }

        /// With `sway`, there is a sway to watch and to poke, and a heartbeat
        /// every second.
        fn start_with(name: &str, sway: bool) -> Self {
            let directory =
                std::env::temp_dir().join(format!("patchbay-lock-{name}-{}", std::process::id()));
            fs::create_dir_all(&directory).unwrap();
            fake_desktop(&directory);
            if sway {
                fs::write(directory.join("sway"), "").unwrap();
            }
            let path = format!(
                "{}:{}",
                directory.display(),
                std::env::var("PATH").unwrap_or_default()
            );
            let mut script = script(SessionId(1));
            // The seconds between reports of being in use.
            script.args[1] = "1".into();
            let mut child = Command::new("bash")
                .args(["-c", &script.body, "patchbay"])
                .args(&script.args)
                .env("PATH", path)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let input = child.stdin.take().unwrap();
            let output = BufReader::new(child.stdout.take().unwrap()).lines();
            Self {
                child,
                input,
                output,
                directory,
            }
        }

        fn next(&mut self) -> String {
            self.output.next().unwrap().unwrap()
        }

        fn happens(&self, event: &str) {
            let mut events = fs::OpenOptions::new()
                .append(true)
                .open(self.directory.join("events"))
                .unwrap();
            writeln!(events, "{event}").unwrap();
        }

        fn say(&mut self, lines: &str) {
            self.input.write_all(lines.as_bytes()).unwrap();
        }

        fn calls(&self) -> String {
            fs::read_to_string(self.directory.join("calls")).unwrap_or_default()
        }

        /// Closing its input ends it.
        fn finish(self) {
            let Self {
                mut child,
                input,
                directory,
                ..
            } = self;
            drop(input);
            let deadline = Instant::now() + Duration::from_secs(5);
            while child.try_wait().unwrap().is_none() {
                assert!(Instant::now() < deadline, "the script did not stop");
                std::thread::sleep(Duration::from_millis(50));
            }
            fs::remove_dir_all(directory).unwrap();
        }
    }

    #[test]
    fn the_script_is_valid_bash() {
        let status = Command::new("bash")
            .args(["-n", "-c", &script(SessionId(1)).body])
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn it_reports_the_lock_and_obeys_requests_to_change_it() {
        let mut run = Running::start("logind");
        assert_eq!(run.next(), "now unlocked");
        // Locking it from outside is noticed.
        fs::write(run.directory.join("state"), "yes\n").unwrap();
        assert_eq!(run.next(), "changed locked");
        // Being asked to do what is not so makes it so, and is reported.
        run.say("unlocked\n");
        assert_eq!(run.next(), "changed unlocked");
        run.say("locked\nnonsense\n");
        assert_eq!(run.next(), "changed locked");
        assert_eq!(run.calls(), "unlock 7\nsignal -USR1 swaylock\nlock 7\n");
        run.finish();
    }

    #[test]
    fn use_of_the_computer_is_reported_for_as_long_as_it_lasts() {
        let mut run = Running::start_with("use", true);
        assert_eq!(run.next(), "now unlocked");
        // Idle for a second, then used: reported at once.
        run.happens("idle");
        run.happens("active");
        assert_eq!(run.next(), "awake");
        // And again, with no more input, until it goes idle.
        assert_eq!(run.next(), "awake");
        run.happens("idle");
        // The next thing said is a lock, not another report.
        fs::write(run.directory.join("state"), "yes\n").unwrap();
        assert_eq!(run.next(), "changed locked");
        run.finish();
    }

    #[test]
    fn a_computer_kept_awake_by_the_other_is_poked_and_does_not_report_it() {
        let mut run = Running::start_with("poke", true);
        assert_eq!(run.next(), "now unlocked");
        run.happens("idle");
        run.say("awake\n");
        // The poke makes sway report activity, which is not someone using it.
        fs::write(run.directory.join("state"), "yes\n").unwrap();
        assert_eq!(run.next(), "changed locked");
        assert_eq!(run.calls(), "poke seat - cursor move 0 0\n");
        run.finish();
    }

    #[test]
    fn without_sway_being_in_use_is_neither_reported_nor_acted_on() {
        let mut run = Running::start("no-sway");
        assert_eq!(run.next(), "now unlocked");
        run.say("awake\n");
        fs::write(run.directory.join("state"), "yes\n").unwrap();
        assert_eq!(run.next(), "changed locked");
        assert_eq!(run.calls(), "");
        run.finish();
    }

    #[test]
    fn a_running_swaylock_counts_as_locked_and_is_unlocked_by_a_signal() {
        let mut run = Running::start("swaylock");
        assert_eq!(run.next(), "now unlocked");
        // swaylock does not tell logind, so logind still says unlocked.
        fs::write(run.directory.join("swaylock"), "").unwrap();
        assert_eq!(run.next(), "changed locked");
        run.say("unlocked\n");
        assert_eq!(run.next(), "changed unlocked");
        assert!(run.calls().contains("signal -USR1 swaylock"));
        assert!(!run.directory.join("swaylock").exists());
        run.finish();
    }
}
