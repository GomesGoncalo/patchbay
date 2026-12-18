# Architecture

patchbay pipes audio, video, serial ports, the clipboard and the screen lock
between two computers by drawing wires in a window. It is a GTK4/libadwaita program on **this
computer**. It drives **the other computer** by running shell commands over one
SSH connection; nothing is installed or written to disk there.

The diagrams are [Mermaid](https://mermaid.js.org/), which GitHub renders
inline.

- [The big picture](#the-big-picture)
- [Where the code lives](#where-the-code-lives)
- [From a drawn wire to a running one](#from-a-drawn-wire-to-a-running-one)
- [Threads](#threads)
- [Things kept on disk](#things-kept-on-disk)
- [Design rules the code follows](#design-rules-the-code-follows)

## Going deeper

| Page | Read it for |
|---|---|
| [Connecting and cleaning up](connection.md) | SSH session setup, connection states and reconnecting, the watchdog |
| [Wires](wires.md) | Outlets, inlets and routes; retry policy and wire states |
| [How each kind of wire carries data](data-paths.md) | Audio, video, serial, clipboard and screen lock data paths |
| [Decisions](decisions/) | Why things are the way they are |

## The big picture

One SSH connection carries everything, so no ports are opened. The system `ssh`
is used, so the user's `~/.ssh/config` applies.

```mermaid
flowchart LR
    subgraph here["This computer (any supported OS)"]
        direction TB
        ui["patchbay window<br/>(GTK4 / libadwaita)"]
        local_dev["Local devices<br/>mic, speakers, camera,<br/>screen, serial, clipboard"]
        ssh_here["ssh (control master)"]
        ui --- local_dev
        ui --- ssh_here
    end

    subgraph there["Other computer (always Linux)"]
        direction TB
        sshd["sshd + bash"]
        pulse["PulseAudio / PipeWire<br/>(pipewire-pulse)"]
        tools["ffmpeg, python3,<br/>v4l2loopback, wl-clipboard / xclip"]
        remote_dev["Remote devices"]
        sshd --- tools
        sshd --- pulse
        tools --- remote_dev
        pulse --- remote_dev
    end

    ssh_here == "one SSH connection<br/>shell commands · piped streams · forwarded audio socket" ==> sshd
```

Two facts shape the whole design:

1. **The other computer is always Linux**, whatever this one runs, because it is
   reached through a shell. The Linux commands (`pactl`, udev links, `ffmpeg`
   arguments, screen-recording scripts) are therefore the *protocol* spoken to
   the far side, not just a local backend.
2. **Nothing persists there.** Everything created on the other computer (virtual
   microphones, speakers, cameras, pseudo-terminals, helper processes) is tagged
   with the session and removed on disconnect, or by a watchdog if the network
   dies. See [Cleaning up](connection.md#cleaning-up-the-other-computer).

## Where the code lives

```mermaid
flowchart TB
    subgraph ui["ui/ — the window"]
        window["window/<br/>board, devices, bar, setup"]
        model["model.rs<br/>what to show, no widgets"]
        notify["notify.rs"]
        presets_menu["presets_menu.rs"]
    end

    subgraph control["Control"]
        controller["controller.rs<br/>worker thread, Command / Snapshot"]
        engine["engine.rs<br/>keeps running routes = drawn pipeline,<br/>retries failures"]
        pipeline["pipeline.rs<br/>Outlet, Inlet, Route, Settings"]
    end

    subgraph conn["Connection"]
        live["live.rs<br/>SshConnector, SshLink, Media"]
        ssh["ssh.rs<br/>Session: master, watchdog,<br/>heartbeat, audio forward"]
        remote["remote.rs<br/>probe + watchdog scripts"]
    end

    subgraph carriers["Carriers — move the data"]
        audio["audio.rs + relay.rs<br/>buffer.rs, pulse.rs"]
        video["video/<br/>backend, pipeline, devices"]
        serial["serial.rs"]
        clipboard["clipboard.rs"]
        lock["lock.rs"]
        bridge["bridge.rs<br/>two scripts, shared by<br/>clipboard and lock"]
        capture["capture.rs<br/>Tap: screenshots, clips, logs"]
        recording["recording.rs<br/>several devices to files"]
        process["process.rs<br/>supervise child programs"]
    end

    subgraph os["This computer"]
        platform["platform/<br/>Host traits: AudioHost, VideoHost,<br/>SerialHost, ClipboardHost,<br/>LockHost, SystemHost"]
        platform_linux["platform/linux.rs<br/>Current"]
    end

    subgraph linux["linux/ — Linux conventions<br/>(used here on Linux, and on the other computer always)"]
        pactl["pactl.rs"]
        udev["udev.rs"]
        lvideo["video.rs, screen/"]
        lserial["serial.rs"]
        lclip["clipboard.rs"]
        llock["lock.rs"]
    end

    persist["Persistence<br/>config.rs, prefs.rs, presets.rs, log.rs"]
    domain["domain.rs, devices.rs<br/>parsed core types"]

    window --> model --> pipeline
    window -->|Command| controller
    controller -->|Snapshot| window
    controller --> engine
    controller --> live
    live --> ssh --> remote
    live --> carriers
    engine --> carriers
    carriers --> platform
    carriers --> linux
    platform --> platform_linux --> linux
    window --> persist
    control --> domain
    carriers --> domain
```

| Part | Where | Role |
|---|---|---|
| Window and model | `src/ui/` | Cards for devices, wires between them, presets. `model.rs` decides what is shown without touching widgets, so it is testable. |
| Controller | `controller.rs`, `engine.rs` | Turns the wires drawn into running routes, reconnects, retries failures. |
| Connection | `ssh.rs`, `remote.rs`, `live.rs` | The SSH session, probing and cleaning up the other computer, building each route's carrier. |
| Carriers | `audio.rs`, `video/`, `serial.rs`, `clipboard.rs`, `lock.rs` | Move audio, video, serial data, the clipboard and the screen lock. `clipboard.rs` and `lock.rs` share `bridge.rs`, which runs a script on each computer and passes on what one reports. `capture.rs` lets a wire be recorded, and `recording.rs` records several devices at once. |
| This computer | `platform/` | Traits (`AudioHost`, `VideoHost`, `SerialHost`, `ClipboardHost`, `LockHost`, `SystemHost`): audio, camera, screen and serial access, the commands that encode, decode and bridge them, and where files and sockets go. |
| Linux conventions | `linux/` | `pactl`, udev links and screen scripts, used here on Linux and on the other computer always. |

The split between `platform/` and `linux/` is explained in
[decision 2](decisions/0002-platform-seam.md).

## From a drawn wire to a running one

The window never blocks. It sends `Command`s to a controller thread and
receives `Snapshot`s back.

```mermaid
sequenceDiagram
    actor User
    participant UI as UI (GTK main thread)
    participant C as Controller thread
    participant L as SshLink (remote wires)
    participant E as Engine
    participant K as Carrier (audio / video / serial / clipboard / lock)

    User->>UI: drag from an outlet to an inlet
    UI->>UI: Route::connect(outlet, inlet)<br/>rejects incompatible ends
    UI->>C: Command::SetPipeline(pipeline)
    C->>C: split by Direction:<br/>WithinLocal vs. needs the link
    C->>L: apply(remote part)
    L->>E: apply(pipeline)
    E->>K: Backend::start(route, settings)
    K-->>E: Running (or an error string)
    loop every 500 ms
        C->>E: statuses(), counters()
        C-->>UI: Snapshot
        UI-->>User: wire coloured by status, with bitrate
    end
```

`Engine::apply` is a diff: it stops routes that were removed, starts new ones,
and for a changed route either adjusts it in place (mute and volume only) or
restarts it.

## Threads

```mermaid
flowchart LR
    ui["UI thread<br/>draws, handles input"]
    ctl["Controller thread<br/>owns the link and engines,<br/>ticks every 500 ms"]
    scan["Scan threads<br/>device listing, every 3 s,<br/>one per computer"]
    relay["Audio relay threads<br/>record + play per wire"]
    sup["Process supervisors<br/>read ffmpeg / script output"]
    hb["Heartbeat thread<br/>one line every 2 s"]

    ui -- "mpsc: Command" --> ctl
    ctl -- "Snapshot" --> ui
    ctl -- "spawns" --> scan
    scan -- "Inventory" --> ctl
    ctl -- "starts" --> relay
    ctl -- "starts" --> sup
    ctl -- "starts" --> hb
```

Anything that can block on a slow network lives off the UI thread. Device scans
get threads of their own so that a poor connection cannot stall commands.

## Things kept on disk

| What | Where | Owner module |
|---|---|---|
| Current setup: host, wires, settings | `~/.config/patchbay/config.json` | `config.rs` |
| Named setups (presets) | `~/.config/patchbay/presets/`, one config file each | `presets.rs` |
| Device names, hidden devices, collapsed groups | `~/.config/patchbay/devices.json` | `prefs.rs` |
| Log (connections, wire failures, never the data) | `~/.local/state/patchbay/patchbay.log` | `log.rs` |
| Screenshots, clips, serial logs | `~/Videos/patchbay` | `capture.rs` |
| Recordings of several devices | `~/Videos/patchbay/<date and time>/` | `recording.rs` |

Setups and device preferences are separate, so loading a preset leaves your device
names alone. Config files are parsed back into the same validated types, and a
file with an invalid value is rejected at load rather than half-applied.

## Design rules the code follows

- **Parse, don't validate.** Raw strings become `SshHost`, `CapturePath`,
  `VideoSource`, `SerialPort`, `Delay`, `Volume`, and so on once, at the edge.
- **Impossible states are unrepresentable.** `Route::connect` is the only
  constructor, so incompatible wires do not exist.
- **Everything slow is off the UI thread.** The UI is driven by `Snapshot`s.
- **Testable seams.** `Connector`/`Link` (controller), `Backend`/`Running`
  (engine) and the `platform` traits let tests substitute fakes; tests needing
  real services are `#[ignore]`d.
- **No `unsafe`, no `unwrap`/`expect`** (enforced in `Cargo.toml`).

Decisions and their reasons are in [`docs/decisions/`](decisions/).
