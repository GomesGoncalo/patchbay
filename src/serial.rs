//! Serial ports. The real port is opened on one computer, and a virtual port (a
//! pseudo-terminal) is made on the other; bytes flow both ways between them.

use std::fmt;
use std::io;
use std::process::{Command, Stdio};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use thiserror::Error;

use crate::capture::{self, Tap};
use crate::domain::SessionId;
use crate::linux::udev;
use crate::pipeline::Route;
use crate::platform::{Current, SerialHost};
use crate::process::Process;
use crate::process::output_within;
use crate::relay::Status;
use crate::remote::{Script, bash_command, quote};
use crate::ssh::RemoteShell;
use crate::stats::Counters;

/// Where to open a serial device: preferably a udev link, which keeps pointing
/// at the same one, otherwise a node such as `/dev/ttyUSB0`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SerialPort(String);

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0:?} is not a serial port such as /dev/ttyUSB0")]
pub struct BadSerialPort(String);

impl FromStr for SerialPort {
    type Err = BadSerialPort;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        if udev::is_stable_link(raw, "serial") {
            return Ok(Self(raw.to_owned()));
        }
        let name = raw.strip_prefix("/dev/").unwrap_or(raw);
        let kind = name.trim_end_matches(|c: char| c.is_ascii_digit());
        let numbered = kind.len() < name.len();
        if numbered && ["ttyUSB", "ttyACM", "ttyAMA", "ttyS"].contains(&kind) {
            Ok(Self(format!("/dev/{name}")))
        } else {
            Err(BadSerialPort(raw.to_owned()))
        }
    }
}

impl SerialPort {
    /// The name of the virtual port that mirrors this one on the other side.
    pub fn virtual_name(&self) -> String {
        let name = self.0.rsplit('/').next().unwrap_or(&self.0);
        format!("patchbay-{name}")
    }
}

impl fmt::Display for SerialPort {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A line speed that serial hardware commonly supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Baud(u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("{0} is not a supported baud rate")]
pub struct BadBaud(u32);

impl Baud {
    pub const ALL: [Self; 8] = [
        Self(9_600),
        Self(19_200),
        Self(38_400),
        Self(57_600),
        Self(115_200),
        Self(230_400),
        Self(460_800),
        Self(921_600),
    ];

    pub fn new(rate: u32) -> Result<Self, BadBaud> {
        Self::ALL
            .into_iter()
            .find(|b| b.0 == rate)
            .ok_or(BadBaud(rate))
    }

    pub fn rate(self) -> u32 {
        self.0
    }
}

impl Default for Baud {
    fn default() -> Self {
        Self(115_200)
    }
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

pub(crate) fn list_script() -> Script {
    Script {
        body: format!("{}{LIST_BODY}", udev::FUNCTIONS),
        args: Vec::new(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SerialDevice {
    /// Stays the same when devices are renumbered.
    pub port: SerialPort,
    /// Its name right now.
    pub node: SerialPort,
    pub label: String,
    /// Whether the user may open it.
    pub accessible: bool,
}

/// Parses the output of the listing script, skipping lines that make no sense.
pub fn parse(output: &str) -> Vec<SerialDevice> {
    let mut devices: Vec<SerialDevice> = output
        .lines()
        .filter_map(|line| {
            let mut fields = line.splitn(4, '\t');
            let node: SerialPort = fields.next()?.parse().ok()?;
            let accessible = fields.next()? == "yes";
            let port = fields.next()?.parse().ok()?;
            let label = match fields.next()?.trim() {
                "" => node.to_string(),
                product => format!("{product} ({node})"),
            };
            Some(SerialDevice {
                port,
                node,
                label,
                accessible,
            })
        })
        .collect();
    devices.sort_by(|a, b| a.node.cmp(&b.node));
    devices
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

pub(crate) fn device_command(port: &str, baud: Baud, session: SessionId) -> Command {
    let (rate, marker) = (baud.rate().to_string(), marker(session));
    local(
        "bash",
        &["-c", DEVICE_SCRIPT, "patchbay", port, &rate, &marker],
    )
}

pub(crate) fn virtual_port_command(name: &str, session: SessionId) -> Command {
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

/// A running serial wire: two processes, each one's output the other's input.
pub struct SerialPipe {
    device: Process,
    virtual_port: Process,
    /// Sees what the device says.
    tap: Arc<Tap>,
}

impl SerialPipe {
    pub fn start(mut device: Command, mut virtual_port: Command) -> Result<Self, String> {
        let pipe = || io::pipe().map_err(|e| format!("cannot make a pipe: {e}"));
        let (from_tap, to_virtual) = pipe()?;
        let (from_virtual, virtual_out) = pipe()?;
        let device_process = Process::spawn(device.stdin(from_virtual).stdout(Stdio::piped()))?;
        let from_device = device_process
            .take_stdout()
            .ok_or("cannot read from the serial port")?;
        let virtual_process = Process::spawn(
            virtual_port
                .stdin(from_tap)
                .stdout(Stdio::from(virtual_out)),
        )?;
        // The commands still hold copies of the pipe ends. They are dropped
        // here, so that each process sees end of file when the other exits.
        drop((device, virtual_port));
        let tap = Arc::new(Tap::default());
        capture::forward(from_device, to_virtual, Arc::clone(&tap));
        Ok(Self {
            device: device_process,
            virtual_port: virtual_process,
            tap,
        })
    }

    pub fn counters(&self) -> Counters {
        Counters {
            bytes: self.tap.total(),
            ..Counters::default()
        }
    }

    /// Where what the device says can be logged from.
    pub fn tap(&self) -> &Arc<Tap> {
        &self.tap
    }

    pub fn status(&self) -> Status {
        // The port is the more likely culprit: busy, unplugged or no permission.
        if let Some(why) = self.device.failure() {
            Status::Failed(format!("serial port: {why}"))
        } else if let Some(why) = self.virtual_port.failure() {
            Status::Failed(format!("virtual port: {why}"))
        } else {
            Status::Running
        }
    }
}

/// Longest a port listing may take before it is abandoned.
const LIST_LIMIT: Duration = Duration::from_secs(8);

/// A computer whose ports cannot be listed is shown as having none.
pub(crate) fn list(mut command: Command) -> Vec<SerialDevice> {
    output_within(&mut command, LIST_LIMIT)
        .map(|output| parse(&String::from_utf8_lossy(&output.stdout)))
        .unwrap_or_default()
}

/// Brings serial wires to life.
#[derive(Clone)]
pub struct Serial {
    pub shell: RemoteShell,
    pub session: SessionId,
    pub remote_has_python3: bool,
}

impl Serial {
    pub fn remote_devices(&self) -> Vec<SerialDevice> {
        let script = list_script();
        list(self.shell.command(&bash_command(&script.body, &[])))
    }

    /// Fails for other kinds of route, which this does not handle.
    pub fn start(&self, route: &Route, baud: Baud) -> Result<SerialPipe, String> {
        match route {
            Route::SendSerial { port } => {
                if !self.remote_has_python3 {
                    return Err("the other computer has no python3, which this needs".into());
                }
                let there = remote_virtual_port(&port.virtual_name(), self.session);
                SerialPipe::start(
                    Current::serial_device(&port.to_string(), baud, self.session),
                    self.shell.command(&there),
                )
            }
            Route::ReceiveSerial { port } => SerialPipe::start(
                self.shell.command(&remote_device(port, baud, self.session)),
                Current::serial_virtual_port(&port.virtual_name(), self.session),
            ),
            _ => Err("not a serial route".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_serial_port_names() {
        for raw in ["/dev/ttyUSB0", "ttyACM12", "/dev/ttyS1", "/dev/ttyAMA0"] {
            assert!(raw.parse::<SerialPort>().is_ok(), "{raw}");
        }
    }

    #[test]
    fn a_node_is_written_in_full() {
        let port: SerialPort = "ttyUSB0".parse().unwrap();
        assert_eq!(port.to_string(), "/dev/ttyUSB0");
        assert_eq!(port.virtual_name(), "patchbay-ttyUSB0");
    }

    #[test]
    fn rejects_other_paths() {
        for raw in ["/dev/sda", "/dev/tty", "ttyUSB", "ttyUSB0;id", "../ttyUSB0"] {
            assert!(raw.parse::<SerialPort>().is_err(), "{raw}");
        }
    }

    #[test]
    fn only_standard_baud_rates() {
        assert_eq!(Baud::new(9600).map(Baud::rate), Ok(9600));
        assert!(Baud::new(12345).is_err());
    }

    #[test]
    fn device_list_notes_missing_permission() {
        let devices = parse(
            "ttyUSB0\tno\t/dev/serial/by-id/usb-ft-port0\tFT232R\nttyACM0\tyes\t/dev/ttyACM0\t\njunk\n",
        );
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].label, "/dev/ttyACM0");
        assert!(devices[0].accessible);
        assert_eq!(devices[1].label, "FT232R (/dev/ttyUSB0)");
        assert!(!devices[1].accessible);
        assert_eq!(devices[1].port.virtual_name(), "patchbay-usb-ft-port0");
    }
}
