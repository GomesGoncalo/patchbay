# Wires

What a wire is, and how running wires are kept alive. Part of the [architecture overview](architecture.md).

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
        LocalLock
    end
    subgraph routes["Routes"]
        Monitor
        SendInput
        FeedMic
        ReceiveNewSpeaker
        MirrorOutput
        SendVideo
        ReceiveVideo
        SendSerial
        ReceiveSerial
        ShareClipboard
        ShareLock
    end
    subgraph inlets["Inlets"]
        LocalOutput
        RemoteNewMic
        RemoteMic
        RemoteView
        LocalView
        RemoteNewSerial
        LocalNewSerial
        RemoteClipboard
        RemoteLock
    end

    LocalInput --> Monitor --> LocalOutput
    LocalInput --> SendInput --> RemoteNewMic
    LocalInput --> FeedMic --> RemoteMic
    RemoteNewSpeaker --> ReceiveNewSpeaker --> LocalOutput
    RemoteOutput --> MirrorOutput --> LocalOutput
    LocalVideo --> SendVideo --> RemoteView
    RemoteVideo --> ReceiveVideo --> LocalView
    LocalSerial --> SendSerial --> RemoteNewSerial
    RemoteSerial --> ReceiveSerial --> LocalNewSerial
    LocalClipboard --> ShareClipboard --> RemoteClipboard
    LocalLock --> ShareLock --> RemoteLock
```

Each route also has `Settings` (delay, quality, mirror, mute, volume, baud,
buffering). The types parse their input at construction (`Delay`, `Volume`,
`Margin`, `Backlog`, `Baud`, `SshHost`,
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

A USB sound card can come back under another name: the sound server numbers it
again (`-00` to `-01`) or picks another profile (`mono-fallback` to
`analog-stereo`). When a wire's device is not listed and exactly one listed
device has the same USB name apart from those two parts, the wire is moved to it
(`model::pinned`), so the wire does not stay red next to a second, unwired card.

## Sending one speaker's sound to another

Every real output on this computer is also listed as a source, "<speaker>'s
sound", which is its `.monitor` (`AudioOutput::sound`, added in
`live.rs`'s `local_scan`). Wiring it to another output is an ordinary `Monitor`
wire. A speaker cannot be wired into itself (`devices::is_monitor_of`, checked
by `Route::connect`), but a loop through two speakers is not detected, as with
virtual ones.

Which speaker is heard on which depends on the cards picked: a speaker's
"sound" card is the source, its "play here" card the destination. A selected
wire between two speakers has **Reverse direction** (`Route::reversed`), which
swaps it for the same two speakers the other way round, keeping its settings.

## Virtual speakers and microphones

`SendInput` and `ReceiveNewSpeaker` each make their own virtual device on the
other computer and remove it with the wire. The user can also make virtual
speakers and microphones of their own, on either computer, which any number of
wires share:

- They are saved in the config (`virtuals`, with the wires, so presets carry
  them) and shown as cards from the moment they are made. They are named and
  deleted like other cards; a device with wires cannot be deleted.
- The sound server only has one while a wire uses it. `virtuals::Shared` makes
  it for the first wire (a `Lease`) and removes it when the last wire's lease is
  dropped. One registry serves this computer; the connection has one for the
  other computer.
- Wires know them by name only: `patchbay_v<n>_speaker` (and its `.monitor`),
  or `patchbay_v<n>_feed` and `patchbay_v<n>_mic`. So they are ordinary
  `Monitor`, `ReceiveNewSpeaker` and `MirrorOutput` wires, plus `FeedMic` for
  feeding one of the other computer's microphones. `ui::model::with_virtuals`
  adds them to the listing of devices.
- A virtual speaker cannot be wired into itself.
- On the other computer they carry the session's tag in their module arguments,
  so the watchdog removes them if the connection dies.
