# 2. Separate this computer's platform from the Linux the other one runs

Date: 2026-12-11

## Context

patchbay assumed Linux everywhere: `pactl`, udev links, V4L2, shell scripts for
finding screens, `$HOME/Videos`. Running on macOS or Windows needs somewhere to
put the differences. But the other computer is reached through SSH and a shell,
and that is Linux whatever this computer runs. So the Linux code cannot simply
become "the Linux backend": it is also the protocol spoken to the other side.

## Decision

- `src/linux/` holds the Linux tools and conventions (`pactl`, udev links,
  screen recording scripts). It is compiled on every platform, because the other
  computer needs it on every platform.
- `src/platform/` holds what this computer does, as one trait per area:
  `AudioHost` (listing and opening devices), `VideoHost` (cameras, screens, the
  commands that encode and decode video, camera preview), `SerialHost`,
  `ClipboardHost` and `SystemHost` (running a script, where captures and sockets
  go). `Host` is all of them together, and `Current` implements it for the
  target; building for a system with none is a compile error saying so.
- Code that is the same on every system (`Tap`, forwarding, timestamping, the
  `Script` type, parsing of device lists, the relay between a recorder and a
  player) stays outside both.
- Audio ends are either `Here`, opened through `AudioHost`, or `There`, a PulseAudio
  server reached through SSH. Virtual microphones and speakers are only ever
  created on the other computer, so creating them is not part of `AudioHost`.
- The scripts, their commands and the `/dev` naming rules for serial ports,
  the clipboard, and cameras and screens live in `linux/`, with the portable
  parsing, echo suppression and process handling left in `serial.rs`,
  `clipboard.rs` and `video/`.

## Still Linux-specific

These are not behind `Host`, because they serve the other computer too or have
no second implementation to shape them yet:

- `pulse.rs` talks to a PulseAudio server through libpulse. It is how this
  computer reaches the other one's audio over the forwarded socket on any
  system, so libpulse stays a dependency everywhere.
- The SSH session (`ssh.rs`) uses a `ControlMaster` Unix socket and a directory
  with mode 0700, which a Windows port would have to replace.
- `Process` supervises children with `sh`-style semantics (process groups,
  signals), and the cleanup watchdog on the other computer is a Linux script.
- `domain.rs` still parses camera paths with udev's link rules, and
  `video::devices::Screen` holds a Linux `Desktop`: both describe devices the
  other computer reports, so they are protocol, not local behaviour. A port
  whose local devices are named differently will need these types widened.
- The blank-picture encoder (`video::backend`) starts a plain `ffmpeg`.
- The scripts that `platform::linux` runs here (`bash`, `python3`, `wl-paste`,
  `xclip`, `ffplay`) are its own business; another system supplies its own
  commands behind the same methods.

## Consequences

- A change to how this computer lists devices or saves files has one place to
  go, and the compiler checks every system implements it.
- The traits have one implementation, so their shape is a guess about what
  another system needs. Expect to change it when the first port starts, for example if
  that system cannot produce video as a command writing MPEG-TS to a pipe.
