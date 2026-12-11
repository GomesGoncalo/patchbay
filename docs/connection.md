# Connecting and cleaning up

How patchbay reaches the other computer, notices when it is lost, and leaves nothing behind there. Part of the [architecture overview](architecture.md).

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
