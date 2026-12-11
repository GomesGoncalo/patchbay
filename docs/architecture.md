# Architecture

patchbay pipes audio, video, serial ports and the clipboard between two
computers by drawing wires in a window. It is a GTK4/libadwaita program on **this
computer**. It drives **the other computer** by running shell commands over one
SSH connection; nothing is installed or written to disk there.

The diagrams are [Mermaid](https://mermaid.js.org/), which GitHub renders
inline.

- [The big picture](#the-big-picture)
- [Where the code lives](#where-the-code-lives)
- [From a drawn wire to a running one](#from-a-drawn-wire-to-a-running-one)
- [Threads](#threads)
- [Connecting](#connecting)
- [What a wire is](#what-a-wire-is)
- [Keeping wires alive](#keeping-wires-alive)
- [How each kind of wire carries data](#how-each-kind-of-wire-carries-data)
- [Cleaning up the other computer](#cleaning-up-the-other-computer)
- [Things kept on disk](#things-kept-on-disk)
- [Design rules the code follows](#design-rules-the-code-follows)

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
   dies. See [Cleaning up](#cleaning-up-the-other-computer).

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
        capture["capture.rs<br/>Tap: screenshots, clips, logs"]
        process["process.rs<br/>supervise child programs"]
    end

    subgraph os["This computer"]
        platform["platform/<br/>Host traits: AudioHost, VideoHost,<br/>SerialHost, ClipboardHost, SystemHost"]
        platform_linux["platform/linux.rs<br/>Current"]
    end

    subgraph linux["linux/ — Linux conventions<br/>(used here on Linux, and on the other computer always)"]
        pactl["pactl.rs"]
        udev["udev.rs"]
        lvideo["video.rs, screen/"]
        lserial["serial.rs"]
        lclip["clipboard.rs"]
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
| Carriers | `audio.rs`, `video/`, `serial.rs`, `clipboard.rs` | Move audio, video, serial data and the clipboard. `capture.rs` lets a wire be recorded. |
| This computer | `platform/` | Traits (`AudioHost`, `VideoHost`, `SerialHost`, `ClipboardHost`, `SystemHost`): audio, camera, screen and serial access, the commands that encode, decode and bridge them, and where files and sockets go. |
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
    participant K as Carrier (audio / video / serial / clipboard)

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

## Connecting

`Session::open` (in `ssh.rs`) does these steps in order. If any fails, dropping
the half-built session undoes what was done.

```mermaid
sequenceDiagram
    participant P as patchbay
    participant M as ssh master<br/>(ControlMaster socket)
    participant R as Other computer

    P->>M: start `ssh -M` (askpass dialog if a password is needed)
    M->>R: log in
    P->>M: ssh -O check, until ready
    P->>R: PROBE_SCRIPT (over the shared connection)
    R-->>P: runtime dir, has pactl / ffmpeg / python3 / pulse socket
    P->>R: WATCHDOG_SCRIPT (stdin kept open)
    R-->>P: "ready"
    loop every 2 s
        P->>R: heartbeat line
    end
    P->>M: ssh -O forward -L local.sock:remote pulse/native
    Note over P,R: now libpulse here can talk to the other computer's audio server
    P->>R: pactl: remove leftovers from earlier crashed sessions
```

Details worth knowing:

- All later commands reuse the master through `-S <control socket>` with
  `BatchMode=yes`, so they never ask for a password.
- The control and audio sockets live in a private `0700` directory under the
  runtime directory.
- The master runs `cat` on a pipe patchbay holds. If patchbay dies, even
  by `SIGKILL`, the pipe closes and `ssh` exits with it.
- Automatic reconnection uses `Login::Silent`, so it never pops up a password
  dialog on its own.

### Connection states

```mermaid
stateDiagram-v2
    [*] --> Disconnected
    Disconnected --> Connecting: Connect (user)
    Connecting --> Connected: session open
    Connecting --> Failed: login or probe error
    Connected --> Reconnecting: check() fails
    Reconnecting --> Connected: retry succeeds
    Reconnecting --> Reconnecting: retry fails, back off 3 s, 10 s, 30 s, 60 s
    Reconnecting --> Failed: needs a password or host key
    Connected --> Disconnected: Disconnect
    Failed --> Connecting: Connect (user)
```

Wires that stay on this computer (`Direction::WithinLocal`, such as hearing your
own microphone) run on a separate local engine and need no connection at all.

## What a wire is

A wire joins an **Outlet** (where data starts) to an **Inlet** (where it ends).
`Route::connect` is the only way to build a `Route`, so a wire between
incompatible ends cannot exist; the UI uses the same function to light up only
compatible ends.

```mermaid
flowchart LR
    subgraph outlets["Outlets"]
        LocalInput
        RemoteNewSpeaker
        RemoteOutput
        LocalVideo
        RemoteVideo
        LocalSerial
        RemoteSerial
        LocalClipboard
    end
    subgraph routes["Routes"]
        Monitor
        SendInput
        ReceiveNewSpeaker
        MirrorOutput
        SendVideo
        ReceiveVideo
        SendSerial
        ReceiveSerial
        ShareClipboard
    end
    subgraph inlets["Inlets"]
        LocalOutput
        RemoteNewMic
        RemoteView
        LocalView
        RemoteNewSerial
        LocalNewSerial
        RemoteClipboard
    end

    LocalInput --> Monitor --> LocalOutput
    LocalInput --> SendInput --> RemoteNewMic
    RemoteNewSpeaker --> ReceiveNewSpeaker --> LocalOutput
    RemoteOutput --> MirrorOutput --> LocalOutput
    LocalVideo --> SendVideo --> RemoteView
    RemoteVideo --> ReceiveVideo --> LocalView
    LocalSerial --> SendSerial --> RemoteNewSerial
    RemoteSerial --> ReceiveSerial --> LocalNewSerial
    LocalClipboard --> ShareClipboard --> RemoteClipboard
```

Each route also has `Settings` (delay, quality, mirror, mute, volume, baud). The
types parse their input at construction (`Delay`, `Volume`, `Baud`, `SshHost`,
`CapturePath`, ...), so code deeper in never re-validates.

## Keeping wires alive

The engine owns the retry policy. It is generic over a `Backend` (starts a
route) and `Running` (a started route), which is also how it is tested with
fakes.

```mermaid
stateDiagram-v2
    [*] --> Starting: Backend::start
    Starting --> Running
    Starting --> Failed
    Running --> Failed: device unplugged,<br/>process exited,<br/>no frames for 10 s
    Failed --> Running: retry
    Running --> Stopped: route removed
    Failed --> Stopped: route removed
    Stopped --> [*]
```

```mermaid
flowchart TD
    tick["Engine::retry_failed(now)"] --> status{"status?"}
    status -->|Running| reset["reset failed_since and attempts"]
    status -->|Failed| waited{"failed for at least<br/>retry_delay(attempts)?<br/>3 s, 10 s, 30 s, then 60 s"}
    waited -->|no| wait["leave it"]
    waited -->|yes| inplace{"Running::retry<br/>possible?"}
    inplace -->|"yes (audio: the virtual<br/>mic/speaker survives)"| done["attempts += 1"]
    inplace -->|no| restart["drop the old one first<br/>(devices can be exclusive),<br/>then Backend::start again"]
    restart --> done
```

Audio streams are pinned to their device (`PA_STREAM_DONT_MOVE`), so unplugging a
device fails the wire instead of silently switching to another one. See
[decision 1](decisions/0001-pin-audio-streams-to-their-device.md).

## How each kind of wire carries data

`live.rs`'s `Media` backend hands each route to the right carrier, which becomes
a `Carrier` variant (`Audio`, `Video`, `Serial`, `Clipboard`).

### Audio

Audio is the only kind patchbay handles itself, sample by sample, through
libpulse. The other computer's PulseAudio socket is forwarded over SSH, so
patchbay talks to it like a local client.

```mermaid
flowchart LR
    rec["Recorder<br/>local: platform AudioHost<br/>remote: PulseRecorder via<br/>forwarded socket"]
    buf[("LatencyBuffer<br/>about 80 ms max;<br/>drops the oldest")]
    play["Player<br/>local: platform AudioHost<br/>remote: PulsePlayer via<br/>forwarded socket"]
    rec -- "record thread<br/>10 ms chunks" --> buf -- "play thread<br/>mute, volume, delay applied" --> play
```

Recording and playback run on separate threads. If playback stalls (a network
hiccup), old audio is dropped instead of queued, so delay never builds up.

For a new virtual microphone or speaker, `pactl` creates the device on the other
computer first, and it is removed when the wire stops. When a wire fails because
the *real* device at the far end went away, the virtual device is kept, silent,
so a meeting program does not switch to a different microphone.

### Video

Two `ffmpeg` processes joined by a pipe. Whichever one belongs on the other
computer is started through `ssh`, so the video bytes ride the same connection
as MPEG-TS on a pipe.

```mermaid
flowchart LR
    src["Camera, capture card<br/>or screen"] --> enc["ffmpeg encoder<br/>low-latency H.264 → MPEG-TS<br/>on stdout"]
    enc -- "stdout → stdin<br/>(over ssh when crossing)" --> tap{{"Tap<br/>screenshots and clips"}}
    tap --> dec["ffmpeg decoder<br/>(or ffplay for a window)"]
    dec --> dst["v4l2loopback<br/>virtual camera<br/>or a window"]
    prog["ffmpeg progress<br/>on stderr"] -. "frames, bitrate;<br/>silence for 10 s = failed" .-> enc
```

- `SendVideo` encodes here and decodes there; `ReceiveVideo` is the reverse.
- Muting swaps the encoder for a blank picture and lets go of the camera.
- Screens are captured by `wf-recorder` (wlroots), GStreamer through PipeWire
  (GNOME) or `xrandr` and X11 grab; see `src/linux/screen/`.

### Serial

A small script on each side joins the real port to a pseudo-terminal, and bytes
flow both ways through the SSH pipe.

```mermaid
flowchart LR
    port["Real serial port<br/>/dev/serial/by-id/…"] <--> s1["bridge script<br/>(baud set on the wire)"]
    s1 <-- "stdin / stdout<br/>(over ssh when crossing)" --> tap{{"Tap<br/>timestamped log"}}
    tap <--> s2["bridge script<br/>makes a pseudo-terminal"]
    s2 <--> vport["Virtual port<br/>$XDG_RUNTIME_DIR/patchbay-name"]
```

### Clipboard

One script per side watches the clipboard (`wl-paste` or `xclip`) and sets it.
patchbay relays what one sees to the other, with echo suppression so a pasted
value does not bounce back.

```mermaid
flowchart LR
    c1["clipboard here"] <--> h["script here<br/>report changes / set"]
    h <-- "lines<br/>(over ssh)" --> r["script there<br/>report changes / set"]
    r <--> c2["clipboard there"]
```

## Cleaning up the other computer

Nothing may be left behind, even if the laptop closes or the network drops. Three
layers cover this.

```mermaid
sequenceDiagram
    participant P as patchbay
    participant W as Watchdog on the other computer
    participant R as Devices and processes tagged with the session

    P->>W: heartbeat every 2 s
    Note over W: waits for a line, up to 10 s each time
    alt normal exit
        P->>R: each wire removes what it created (Drop)
        P->>W: close stdin
    else patchbay killed, or network lost
        Note over W: no heartbeat for 10 s, or stdin closed
    end
    W->>R: unload tagged pactl modules,<br/>pkill processes tagged with the session
```

1. **Drop**: stopping a wire removes its virtual device and processes (best
   effort).
2. **Watchdog**: a shell loop on the other computer. When the heartbeat stops for
   10 s, or its input closes, it removes every audio module and kills every
   process carrying the session tag.
3. **Next connect**: `pactl::remove_stale` clears leftovers from earlier
   sessions that crashed.

Every created device and process carries `SessionId::tag()`, which is how the
watchdog finds exactly what belongs to the session and nothing else.

## Things kept on disk

| What | Where | Owner module |
|---|---|---|
| Current setup: host, wires, settings | `~/.config/patchbay/config.json` | `config.rs` |
| Named setups (presets) | `~/.config/patchbay/presets/`, one config file each | `presets.rs` |
| Device names, hidden devices, collapsed groups | `~/.config/patchbay/devices.json` | `prefs.rs` |
| Log (connections, wire failures, never the data) | `~/.local/state/patchbay/patchbay.log` | `log.rs` |
| Screenshots, clips, serial logs | `~/Videos/patchbay` | `capture.rs` |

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
