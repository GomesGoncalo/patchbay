# How each kind of wire carries data

The data path of audio, video, serial, the clipboard and the screen lock. Part of the [architecture overview](architecture.md).

`live.rs`'s `Media` backend hands each route to the right carrier, which becomes
a `Carrier` variant (`Audio`, `Video`, `Serial`, `Clipboard`, `Lock`).

## Audio

Audio is the only kind patchbay handles itself, sample by sample, through
libpulse. The other computer's PulseAudio socket is forwarded over SSH, so
patchbay talks to it like a local client.

```mermaid
flowchart LR
    rec["Recorder<br/>local: platform AudioHost<br/>remote: PulseRecorder via<br/>forwarded socket"]
    buf[("LatencyBuffer<br/>margin + backlog, per wire;<br/>drops the oldest")]
    play["Player<br/>local: platform AudioHost<br/>remote: PulsePlayer via<br/>forwarded socket"]
    rec -- "record thread<br/>10 ms chunks" --> buf -- "play thread<br/>mute, volume, delay applied" --> play
```

Recording and playback run on separate threads. If playback stalls (a network
hiccup), old audio is dropped instead of queued, so delay never builds up.

The buffer is as big as the sync delay, plus a *margin* and a *backlog*, both
set per wire (see [decision 0003](decisions/0003-adaptive-audio-buffer.md)). The
play thread works out when the player has run dry, by keeping the time at which
what it was given runs out. When audio arrives after that, it counts an
underrun and waits for the margin to build up before resuming. On an adaptive
wire, an underrun or a drop grows the margin (`adaptive::Jitter`), and a calm
link gives it back slowly; the buffer is resized to follow. The counters carry
the margin and backlog in use, which the UI shows.

For a new virtual microphone or speaker, `pactl` creates the device on the other
computer first, and it is removed when the wire stops. When a wire fails because
the *real* device at the far end went away, the virtual device is kept, silent,
so a meeting program does not switch to a different microphone.

Virtual devices the user made are shared by their wires and last as long as the
last of them; see [Wires](wires.md#virtual-speakers-and-microphones).

A card's spectrogram and level meter (`preview.rs`) use the same relay, with a
player that plays nothing and only measures: the peak for the meter, and an FFT
every 20 ms for the spectrogram (`spectrogram.rs`). An output is listened to
through its monitor source, and one on the other computer through the
forwarded socket, whose address the controller puts in the `Snapshot`.

## Video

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

### Recording several devices

`recording.rs` writes each chosen device to its own file: audio straight from a
recorder, video from an encoder of its own or, if a running wire already has the
camera open, from that wire's `Tap`. It notes when each device first delivered
something, and packages the files with `ffmpeg` on stop so their timelines share
a start. Video and audio together are then also copied into one `merged.mkv`.

## Serial

A small script on each side joins the real port to a pseudo-terminal, and bytes
flow both ways through the SSH pipe.

```mermaid
flowchart LR
    port["Real serial port<br/>/dev/serial/by-id/…"] <--> s1["bridge script<br/>(baud set on the wire)"]
    s1 <-- "stdin / stdout<br/>(over ssh when crossing)" --> tap{{"Tap<br/>timestamped log"}}
    tap <--> s2["bridge script<br/>makes a pseudo-terminal"]
    s2 <--> vport["Virtual port<br/>$XDG_RUNTIME_DIR/patchbay-name"]
```

## Clipboard

One script per side watches the clipboard (`wl-paste` or `xclip`) and sets it.
patchbay relays what one sees to the other, with echo suppression so a pasted
value does not bounce back.

```mermaid
flowchart LR
    c1["clipboard here"] <--> h["script here<br/>report changes / set"]
    h <-- "lines<br/>(over ssh)" --> r["script there<br/>report changes / set"]
    r <--> c2["clipboard there"]
```

## Screen lock

One script per side (`linux/lock.rs`) asks `loginctl` for the graphical session's
`LockedHint` once a second, and runs `loginctl lock-session` or `unlock-session`
when told to. Like the clipboard it runs through `bridge.rs`. patchbay keeps what
it believes each screen to be, so the change that obeying a request causes is
recognised and not sent back. Unlike the clipboard, only the state is relayed, so
a screen that is already locked when the wire starts is left alone.

On sway the same script also runs `swayidle` with a one-second timeout to tell
whether the computer is in use: it is until swayidle says it has gone idle, which
it never does while something such as a video stops sway going idle. While in
use it prints `awake` every 15 seconds, and a computer that is told `awake` runs
`swaymsg seat - cursor move 0 0`, which sway counts as input and which keeps its
own idle timers from running out. Activity that follows within two seconds of
such a poke is the poke, so it is not reported back. `awake` is passed on without
changing what patchbay believes about the locks, and is not counted in the
wire's "synced" total.

```mermaid
flowchart LR
    s1["screen here"] <--> h["script here<br/>report lock / lock, unlock"]
    h <-- "locked / unlocked<br/>(over ssh)" --> r["script there<br/>report lock / lock, unlock"]
    r <--> s2["screen there"]
```
