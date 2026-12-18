//! The screen lock on Linux, through systemd's `loginctl`. Desktops such as
//! GNOME and KDE lock when asked to, report that they are locked, and unlock
//! when asked to.

use crate::domain::SessionId;
use crate::remote::Script;

/// Prints `now locked` or `now unlocked` once, then `changed locked` or
/// `changed unlocked` each time the graphical session's screen locks or
/// unlocks, and locks or unlocks it for each `locked` or `unlocked` line read.
/// Ends when its input closes. Asking for what already is does nothing.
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
  if [ "$(loginctl show-session "$id" -p LockedHint --value 2>/dev/null)" = yes ]; then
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
  printf 'changed %s\n' "$current"
done &
watcher=$!
{
  while IFS= read -r line; do
    case $line in
      locked) loginctl lock-session "$id" ;;
      unlocked) loginctl unlock-session "$id" ;;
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

    /// A `loginctl` for a desktop that is locked when `state` says "yes".
    fn fake_loginctl(directory: &Path) {
        let program = directory.join("loginctl");
        fs::write(
            &program,
            format!(
                r#"#!/bin/bash
case "$1" in
  show-user) echo 7 ;;
  show-session) cat "{state}" ;;
  lock-session) echo "lock $2" >> "{calls}"; echo yes > "{state}" ;;
  unlock-session) echo "unlock $2" >> "{calls}"; echo no > "{state}" ;;
esac
"#,
                state = directory.join("state").display(),
                calls = directory.join("calls").display(),
            ),
        )
        .unwrap();
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(directory.join("state"), "no\n").unwrap();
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
        let directory = std::env::temp_dir().join(format!("patchbay-lock-{}", std::process::id()));
        fs::create_dir_all(&directory).unwrap();
        fake_loginctl(&directory);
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
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut next = || output.next().unwrap().unwrap();

        assert_eq!(next(), "now unlocked");
        // Locking it from outside is noticed.
        fs::write(directory.join("state"), "yes\n").unwrap();
        assert_eq!(next(), "changed locked");
        // Being asked to do what is not so makes it so, and is reported.
        input.write_all(b"unlocked\n").unwrap();
        assert_eq!(next(), "changed unlocked");
        input.write_all(b"locked\nnonsense\n").unwrap();
        assert_eq!(next(), "changed locked");
        let calls = fs::read_to_string(directory.join("calls")).unwrap();
        assert_eq!(calls, "unlock 7\nlock 7\n");

        // Closing its input ends it.
        drop(input);
        let deadline = Instant::now() + Duration::from_secs(5);
        while child.try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "the script did not stop");
            std::thread::sleep(Duration::from_millis(50));
        }
        fs::remove_dir_all(directory).unwrap();
    }
}
