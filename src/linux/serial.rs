//! Serial ports on Linux: udev's stable links, `/dev/tty*` names, and the
//! scripts that list ports, open them, and make virtual ones.

use std::process::Command;

use super::udev;
use crate::domain::SessionId;
use crate::remote::{Script, bash_command, quote};
use crate::serial::{Baud, SerialPort};

/// The way to open the port called `raw`, if it is one: preferably a udev link,
/// which keeps pointing at the same device, otherwise a node such as
/// `/dev/ttyUSB0`.
pub fn port_name(raw: &str) -> Option<String> {
    if udev::is_stable_link(raw, "serial") {
        return Some(raw.to_owned());
    }
    let name = raw.strip_prefix("/dev/").unwrap_or(raw);
    let kind = name.trim_end_matches(|c: char| c.is_ascii_digit());
    let numbered = kind.len() < name.len();
    (numbered && ["ttyUSB", "ttyACM", "ttyAMA", "ttyS"].contains(&kind))
        .then(|| format!("/dev/{name}"))
}

/// Prints `name, access, path, description` per USB or on-board serial port.
/// Needs [`udev::FUNCTIONS`].
const LIST_BODY: &str = r#"
for dev in /dev/ttyUSB* /dev/ttyACM* /dev/ttyAMA*; do
  [ -c "$dev" ] || continue
  name=${dev##*/}
  access=no
  [ -r "$dev" ] && [ -w "$dev" ] && access=yes
  usb=$(usb_device "$(readlink -f "/sys/class/tty/$name/device")")
  label=
  [ -n "$usb" ] && [ -r "$usb/product" ] && label=$(cat "$usb/product")
  printf '%s\t%s\t%s\t%s\n' "$name" "$access" "$(stable_path "$dev" serial "$usb")" "$label"
done
"#;

pub fn list_script() -> Script {
    Script {
        body: format!("{}{LIST_BODY}", udev::FUNCTIONS),
        args: Vec::new(),
    }
}

/// Connects a real port to stdin and stdout. Arguments: port, baud rate, marker.
const DEVICE_SCRIPT: &str = r#"
stty -F "$1" "$2" raw -echo clocal || exit 1
exec 3<>"$1" 4<&0 || exit 1
cat <&3 &
cat <&4 >&3 &
trap 'kill $(jobs -p) 2>/dev/null' EXIT
trap 'exit 0' HUP INT TERM
wait -n
"#;

/// Makes a virtual port connected to stdin and stdout. Arguments: link name
/// (placed in the runtime directory), marker.
const VIRTUAL_PORT_SCRIPT: &str = r#"
import os, pty, select, signal, sys, tty

runtime = os.environ.get("XDG_RUNTIME_DIR") or "/run/user/%d" % os.getuid()
link = os.path.join(runtime, sys.argv[1])
primary, secondary = pty.openpty()
tty.setraw(secondary)
if os.path.islink(link):
    os.unlink(link)
os.symlink(os.ttyname(secondary), link)
for number in (signal.SIGHUP, signal.SIGINT, signal.SIGTERM):
    signal.signal(number, lambda *_: sys.exit(0))
# If no program is reading the port, drop data instead of stalling.
os.set_blocking(primary, False)
try:
    while True:
        ready = select.select([primary, 0], [], [])[0]
        if primary in ready:
            data = os.read(primary, 4096)
            while data:
                data = data[os.write(1, data):]
        if 0 in ready:
            data = os.read(0, 4096)
            if not data:
                break
            try:
                os.write(primary, data)
            except BlockingIOError:
                pass
finally:
    os.unlink(link)
"#;

/// Lets the cleanup watchdog find processes belonging to a session.
fn marker(session: SessionId) -> String {
    format!("comment={}", session.tag())
}

fn local(program: &str, args: &[&str]) -> Command {
    let mut command = Command::new(program);
    command.args(args);
    command
}

pub fn device_command(port: &str, baud: Baud, session: SessionId) -> Command {
    let (rate, marker) = (baud.rate().to_string(), marker(session));
    local(
        "bash",
        &["-c", DEVICE_SCRIPT, "patchbay", port, &rate, &marker],
    )
}

pub fn virtual_port_command(name: &str, session: SessionId) -> Command {
    local(
        "python3",
        &["-c", VIRTUAL_PORT_SCRIPT, name, &marker(session)],
    )
}

/// The remote command line for [`device_command`].
pub fn remote_device(port: &SerialPort, baud: Baud, session: SessionId) -> String {
    let (port, rate) = (port.to_string(), baud.rate().to_string());
    bash_command(DEVICE_SCRIPT, &[&port, &rate, &marker(session)])
}

/// The remote command line for [`virtual_port_command`].
pub fn remote_virtual_port(name: &str, session: SessionId) -> String {
    format!(
        "exec python3 -c {} {} {}",
        quote(VIRTUAL_PORT_SCRIPT),
        quote(name),
        quote(&marker(session))
    )
}
