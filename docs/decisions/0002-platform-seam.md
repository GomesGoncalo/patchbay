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
- `src/platform/` holds `Host`, the trait for what this computer does: listing
  video and serial devices, running a script, and choosing where captures are
  saved. `Current` is the implementation for the target; building for a system
  with none is a compile error saying so.
- Code that is the same on every system (`Tap`, forwarding, timestamping, the
  `Script` type, parsing of device lists) stays outside both.

## Not yet behind the seam

A port still needs these, each of which assumes Linux when run on this computer:

- Audio: `linux::pactl` (listing, virtual devices) and `pulse.rs` (streams, via
  libpulse). A system without virtual devices needs a different design for what
  wires to "this computer's" ends.
- Video: `video::pipeline` builds `ffmpeg -f v4l2` encoders, and
  `video::backend` chooses screen scripts. Both run locally and remotely.
- Serial and clipboard: their local commands are `bash` and `python3` scripts
  with pseudo-terminals and X11 tools.
- `preview.rs` (`ffplay`), notifications, and the SSH control socket, which is
  a Unix socket.

## Consequences

- A change to how this computer lists devices or saves files has one place to
  go, and the compiler checks every system implements it.
- `Host` is deliberately small. It grows as the items above move behind it, not
  before there is a second implementation to shape it.
