# Architecture

patchbay is a GTK4/libadwaita program on this computer. It drives the other
computer by running shell commands over one SSH connection; nothing is installed
there.

| Part | Where | Role |
|---|---|---|
| Window and model | `src/ui/` | Cards for devices, wires between them, presets |
| Controller | `controller.rs`, `engine.rs` | Turns the wires drawn into running routes, retrying failures |
| Connection | `ssh.rs`, `remote.rs`, `live.rs` | SSH session, probing and cleaning up the other computer, building each route's carrier |
| Carriers | `audio.rs`, `video/`, `serial.rs`, `clipboard.rs` | Move audio, video, serial data and the clipboard; `capture.rs` lets a wire be recorded |
| This computer | `platform/` | Traits (`AudioHost`, `VideoHost`, `SerialHost`, `ClipboardHost`, `SystemHost`): audio, camera, screen and serial access, the commands that encode, decode and bridge them, and where files and sockets go |
| Linux conventions | `linux/` | `pactl`, udev links and screen scripts, used here on Linux and on the other computer always |

The other computer is always Linux. Whatever runs here, the commands sent there
come from `linux/`. See `docs/decisions/` for why.
