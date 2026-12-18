//! The screen lock on Linux, through systemd's `loginctl`. Desktops such as
//! GNOME and KDE lock when asked to, report that they are locked, and unlock
//! when asked to. A running `swaylock`, which reports nothing, also counts as
//! locked, and is unlocked by signalling it; locking it on request needs
//! something that acts on the lock request, such as `swayidle lock <command>`.

use crate::domain::SessionId;
use crate::remote::Script;

/// Prints `now locked` or `now unlocked` once, then `changed locked` or
/// `changed unlocked` each time the graphical session's screen locks or
/// unlocks, and locks or unlocks it for each `locked` or `unlocked` line read.
/// Ends when its input closes. Asking for what already is does nothing.
/// Each change and each request is written to standard error, which ends up in
/// patchbay's log. swaylock does not tell logind that it is locked, so a running one (not a
/// zombie) counts as locked too.
/// Argument: `comment=` and the session tag, which lets the cleanup watchdog
/// find it.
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
    echo "screen lock: asked for: $line" >&2
    case $line in
      locked) loginctl lock-session "$id" ;;
      unlocked)
        loginctl unlock-session "$id"
        # swaylock unlocks when sent SIGUSR1.
        pkill -USR1 -u "$(id -u)" -x swaylock
        ;;
    esac
  done
} <&0 &
setter=$!
trap 'kill $watcher $setter 2>/dev/null' EXIT
# Either ending ends both.
wait -n $watcher $setter
"#;

pub fn script(session: SessionId) -> Script {
    Script {
        body: SHARE.to_owned(),
        args: vec![format!("comment={}", session.tag())],
    }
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
            let directory =
                std::env::temp_dir().join(format!("patchbay-lock-{name}-{}", std::process::id()));
            fs::create_dir_all(&directory).unwrap();
            fake_desktop(&directory);
            let path = format!(
                "{}:{}",
                directory.display(),
                std::env::var("PATH").unwrap_or_default()
            );
            let script = script(SessionId(1));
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
