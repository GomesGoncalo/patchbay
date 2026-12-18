# patchbay

Pipe audio, video, serial ports, the clipboard and the screen lock between this
computer and another one over SSH, by drawing wires between them.

Nothing is installed or written to disk on the other computer, and nothing there
needs root. What gets created there disappears when you disconnect, quit, or
lose the network.

## Demos

Short recordings of the window, made with made-up devices and a throwaway
server standing in for the other computer. They show the window as it was when
they were recorded, so they can differ from the current one.

Connecting, then looking at each wire's speed, buffer and uptime
([full quality](docs/media/overview.webm)):

![Connecting and inspecting wires](docs/media/overview.gif)

An adaptive wire grows its margin as the link stalls, then the same wire is
switched to a fixed margin ([full quality](docs/media/adaptive-buffer.webm)):

![An adaptive buffer growing, then a fixed one](docs/media/adaptive-buffer.gif)

## Install

Either package puts patchbay in your application launcher.

**Ubuntu 24.04 or newer.** Building needs only Docker; the package is written
to `dist/`:

```bash
packaging/deb/build.sh
sudo apt install ./dist/patchbay_*.deb
```

**Arch Linux**, building the checkout you are in:

```bash
cd packaging/arch && makepkg -si
```

To remove it: `sudo apt remove patchbay` or `sudo pacman -R patchbay`.

If you added the launcher entry by hand before these packages existed, delete
that copy or patchbay is listed twice:

```bash
rm ~/.local/share/applications/patchbay.desktop
```

## Run from source

```bash
cargo run --release
```

## Use

1. Type the SSH host (anything `ssh` accepts, including aliases from
   `~/.ssh/config`) and press **Connect**. Passwords and passphrases are asked
   for in a dialog and never stored.
2. Drag from a source to a destination, or click one and then the other. Only
   compatible ends light up.
3. Confirm what will be created on the other computer.
4. Click a wire to see its status, change its settings, or remove it.

If the connection drops, because the other computer slept or the network went
away, patchbay reconnects and restores the wires. It never pops up a password
dialog on its own: if the login needs one, press **Connect**. A wire that fails
is retried, less often each time. Unplugging an audio device fails its wires
until it is back; they never switch to a different device. A virtual microphone
or speaker made for such a wire stays in place, silent, in the meantime.

Cameras and serial ports are remembered by identity (`/dev/v4l/by-id`,
`/dev/serial/by-id`), so a wire stays with its device even if `/dev/video0` and
`/dev/video2` swap.

Your setup is saved automatically. To keep several, such as one for meetings
and one for debugging a set-top box, save them under **Presets** and switch with
one click. **Save…** and **Load…** do the same with files of your choosing.

| Wire | What happens |
|---|---|
| Your input → *New virtual microphone* | A microphone appears on the other computer |
| *New virtual speaker* → your output | A speaker appears there; what plays on it, you hear here |
| Anything → a virtual speaker or microphone you made | See below |
| Their output → your output | You hear what they are already playing there |
| Your input → your output | You hear your own input; needs no connection |
| Your speaker's sound → another of your outputs | What plays on one speaker also plays on the other; needs no connection. Select the wire and press **Reverse direction** to swap which one is heard on which |
| A camera or capture card → a virtual camera on the other side | Video, either direction |
| A serial port → *New virtual serial port* on the other side | The port appears there, either direction |

### Virtual speakers and microphones

*Add virtual speaker* and *Add virtual microphone*, under either column, make a
device of your own. Rename it like any other card, and delete it, once it has no
wires, with **Delete device**. You can make as many as you like.

- A **virtual speaker** takes any number of wires, and its sound comes out as a
  card of its own that you wire to a real output. To change where everything
  plays, move that one wire. On the other computer, programs play on it and you
  can listen here.
- A **virtual microphone** takes any number of wires; programs on that computer
  record from it as a microphone.

They are made on the computer only while a wire uses them, and are saved with
your setup.

To check a device before wiring it, click its card. **Show spectrogram** on a
microphone or speaker, on either computer, draws the last ten seconds of what it hears or plays
(time to the right, pitch upwards, brighter is louder), with a level meter. A
capture card's sound is a card of its own under **Audio**, so this works for that
too. **Preview** opens a window for a camera on this computer (this needs
`ffplay`). Nothing is opened until you ask, and it stops when you click a card
again.

For text that stays sharp, select the wire and pick **Native** quality, which
sends the screen at its own resolution. It uses about 20 Mbit/s, so it wants a
wired network or good Wi-Fi.

## Mirrored video

Select a video wire and tick **Mirror** to flip it left to right, for programs
that show it the other way round. Note that many meeting programs only mirror
your own preview: others already see it the right way, and would see it flipped
with this on.

## Connecting on startup

Tick **Connect on startup** at the bottom of the window and patchbay connects
and starts your wires as soon as it opens. Because that happens without the
usual question, it asks once when you turn it on. If logging in needs a
password, you are still prompted for it.

## Tidying the device list

Click a group's heading, such as **Audio** or **Video**, to collapse it, and
again to expand it. Wires to its devices stay visible, joined to the heading.

Click a device, then **Rename…** to call it something you'll recognise, such as
"STB" instead of "HDMI to U3 capture Analog Stereo", or **Hide** to take away one
you never use. **Show hidden** at the bottom of a column brings them back into
view so you can unhide them. A device with a wire is always shown. Names,
hidden devices and collapsed groups are kept in `~/.config/patchbay/devices.json`.

## When something goes wrong

patchbay keeps a log in `~/.local/state/patchbay/patchbay.log`: connections,
wires starting and failing, and everything the programs it runs complain about.
It never contains what goes through a wire. **Open log** appears next to a failed
wire.

## Stats

Working wires carry a small label with their bitrate, plus the frame rate for
video. An audio wire says **dropping** when the network can't keep up. Select a wire for the details, including how much it has
carried, how long it has been up, and any audio dropped to keep the delay down.
For audio it also shows the buffer in use right now: the margin and backlog, and
whether they are fixed or adaptive. It also draws the speed over the last minute as a row of bars, so a stall shows as a dip.

## Notifications

While the window is not in front, patchbay sends a desktop notification when the
connection is lost or comes back, and when a wire stops working or works again.
A wire that keeps failing and being retried is reported once, and while the
connection is down only the connection is reported, not every wire on it.

## Clipboard

Wire **Clipboard** on one side to **Clipboard** on the other, and text copied on
either computer can be pasted on the other. Nothing already on the clipboards is
sent, only what you copy from then on. Text that a password manager marks as
sensitive is left out, but not every program marks it, so remove the wire if you
don't want something to reach the other computer. Each computer needs
`wl-clipboard` on Wayland, which works on sway and other wlroots desktops but not
GNOME, or `xclip` on X11. The two sides can differ. X11 has no way to mark text as
sensitive, so there everything copied is sent, and it is noticed within half a
second.

## Screen lock

Wire **Screen lock** on one side to **Screen lock** on the other, and when either
computer locks its screen the other locks too, and when one unlocks the other
unlocks. A screen that is already locked when you draw the wire is left as it is.

Unlocking one computer unlocks the other **without asking for its password**, so
only wire computers you trust equally. Each computer needs systemd's `loginctl`
and a desktop that reports its lock and locks and unlocks when asked, which GNOME
and KDE do. It is noticed within a second. If a desktop ignores the request, the
two can disagree until the next lock or unlock.

On sway, a running `swaylock` counts as locked and is unlocked by signalling it,
but locking on request needs something to act on it. With swayidle, add
`lock <your lock command>` to its arguments, such as
`swayidle -w lock swaylock-themed`.

Otherwise one computer would lock while you are using the other. On sway, with
`swayidle` installed, using either computer (moving the mouse, typing, or
something like a video that stops sway going idle) keeps the other from going
idle, so its idle lock and screen blanking wait too. It does this by telling sway
there was input, every 15 seconds while you carry on, which does not move the
pointer. A computer that is not running sway is simply left out of this part.

## Screenshots, clips and serial logs

Select a running video wire and press **Screenshot**, or **Record** and later
**Stop recording** to get an MP4. Select a serial wire and press **Log to file**
to keep everything the device says, with the time on each line. It all goes to
`~/Videos/patchbay` on this computer, whichever way the wire runs. If a wire
restarts while recording, the recording ends there and stays as a `.ts` file.

## Recording several devices at once

Press **Record** at the top of the window, tick what you want (cameras, screens,
microphones, what a speaker is playing), and press **Start recording**. Press
**Stop recording** when you're done.

Each recording is a folder in `~/Videos/patchbay`, with an `.mkv` for every
camera or screen and a `.flac` for every audio device. They share a clock: audio
is padded with silence back to the moment you pressed Start, and a camera that
took a while to start has that delay in its timestamps.

If you recorded both video and audio, the folder also gets a `merged.mkv` with
all of it in one file, each device as a track of its own. Most players play the
first audio track and let you switch to the others.

A camera that is on a running wire is recorded from the wire, so there is no need
to stop it, at the wire's quality. If that wire restarts, the recording of that
camera ends there. A device that can't be recorded is named in a message, and the
others carry on. Recording needs `ffmpeg`, and only covers this computer's
devices.

## Muting

Select a wire and tick **Mute**, or **Hide picture** for video. The wire turns
dashed. A muted microphone stays available on the other computer and carries
silence, so a meeting doesn't switch to a different one. Hidden video sends
black and lets go of the camera.

## Screen sharing

Each computer's screens appear as video sources. Wire one to **New window** on
the other side to simply watch it, or to a virtual camera to use it in a call.
Closing the window stops the wire; select it and press **Reopen window** to get
it back.

The computer being shared needs `ffmpeg` and:

- on sway and other wlroots desktops, `wf-recorder`;
- on GNOME, GStreamer with the PipeWire plugin and Python's GObject bindings.
  GNOME shows its screen sharing indicator while it is being recorded.
- on any desktop running on X11, such as KDE or i3, `xrandr`. Wayland sessions
  that have neither of the above, such as KDE on Wayland, cannot be shared.

A computer showing a window needs `ffplay`.

If a camera or capture card also has sound, selecting its video wire offers
**Also send its audio**. That adds an ordinary, separate wire, which you can
delay or remove on its own.

Wire settings: audio has a volume (up to 150%, to boost a quiet source), can
be delayed (to line it up with video) and has a buffer, video has four
quality levels, and serial ports have a baud rate.

An audio wire's buffer is set per wire, and changing it does not interrupt the
wire. **Fixed** uses the two numbers you set: the *margin* is audio held back
before playing resumes after it ran dry (0 plays as soon as there is audio), and
the *backlog* is how much may queue before the oldest audio is dropped, so the
longest stall of the link that is ridden out (80 ms to start with). **Adaptive**
grows the margin (from 40 ms, up to 300 ms) when audio is late or dropped and
gives 5 ms back after 10 s without trouble, with a backlog of 80 ms on top. Your
fixed numbers are kept while a wire is adaptive. Video wires have no such buffer.

## What is needed

This computer: PipeWire with `pipewire-pulse` (or PulseAudio), `pactl`, `ssh`,
GTK 4 and libadwaita. `ffmpeg` for video, `python3` for serial ports.

The other computer:

| For | Needs |
|---|---|
| Audio | SSH access, `bash`, `pactl`, a running `pipewire-pulse` |
| Video | `ffmpeg`, and `v4l2loopback` to receive it |
| Serial | `python3` to receive a port; access to the device to share one |

### Virtual cameras

Receiving video needs a v4l2loopback device on the receiving side. Creating one
needs root, so patchbay leaves that to you:

```bash
sudo modprobe v4l2loopback exclusive_caps=1 card_label=patchbay
```

Each virtual camera takes one source. To feed, say, a webcam and a set-top box
capture separately, add a second one:

```bash
sudo v4l2loopback-ctl add -x 1 -n "patchbay stb"
```

`exclusive_caps=1` (`-x 1`) is what makes browsers list the camera.

### Serial ports

The mirrored port appears at `$XDG_RUNTIME_DIR/patchbay-<name>`, where `<name>`
is the device's entry in `/dev/serial/by-id`, so it does not change when ports
are renumbered. Click the wire to see the exact path. Opening the real port
usually requires being in the `dialout` or `uucp` group.

The baud rate is the one set on the wire; changes made by a program using the
virtual port are not passed on. Neither are the control lines (DTR, RTS), so
flashing boards that rely on auto-reset will not work.

## How it works

One SSH connection carries everything, so no ports are opened. For diagrams of
the parts, the connection steps, retries and cleanup, start with
[docs/architecture.md](docs/architecture.md).

- **Audio:** the other computer's PulseAudio socket is forwarded here, and
  patchbay talks to it like any local client. Each wire has its own buffer,
  fixed or adaptive, and drops the oldest audio after a stall.
- **Video:** `ffmpeg` encodes low latency H.264 on one side and decodes into the
  virtual camera on the other.
- **Serial:** a short script on each side joins the real port to a
  pseudo-terminal.
- **Cleanup:** a small shell loop on the other computer waits for a heartbeat.
  If it stops for 10 seconds, it removes the virtual devices and processes that
  this session created.

## Develop

```bash
cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test
```

Tests that need real services are ignored by default:

```bash
# A running audio server and ffmpeg
cargo test -- --ignored --test-threads=1
```

They also read `PATCHBAY_TEST_SSH_CONFIG`, an ssh config defining a host called
`patchbay-test`, and `PATCHBAY_TEST_LOOPBACK`, an unused v4l2loopback device.
Without those, the tests that need them fail.

`PATCHBAY_SSH_CONFIG` makes the app use another ssh config file.

## License

Licensed under either of [Apache License 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in this project, as defined in the Apache-2.0 license, is
dual licensed as above, without any additional terms or conditions.
