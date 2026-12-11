# Records one GNOME screen as H.264 in MPEG-TS on standard output.
# Arguments: connector name, width, height, kbit per second, a tag for cleanup.
# A width of 0 keeps the screen's own size.
#
# Mutter hands out the screen as a PipeWire stream for as long as this process
# stays on the session bus, so nothing needs undoing when it dies.
import signal
import subprocess
import sys

from gi.repository import Gio, GLib

NAME = "org.gnome.Mutter.ScreenCast"
FPS = 30

connector, width, height, kbit = sys.argv[1], *map(int, sys.argv[2:5])
bus = Gio.bus_get_sync(Gio.BusType.SESSION)
loop = GLib.MainLoop()
children = []


def call(path, interface, method, arguments):
    return bus.call_sync(
        NAME, path, interface, method, arguments, None, Gio.DBusCallFlags.NONE, 5000, None
    )


def fail(why):
    print(why, file=sys.stderr, flush=True)
    sys.exit(1)


def record(_bus, _sender, _path, _interface, _signal, parameters):
    (node,) = parameters.unpack()
    size = f",width={width},height={height}" if width else ""
    pipeline = (
        f"pipewiresrc path={node} do-timestamp=true keepalive-time={1000 // FPS} "
        f"! videorate ! video/x-raw,framerate={FPS}/1 "
        f"! videoconvert ! videoscale "
        f"! video/x-raw,format=I420{size},pixel-aspect-ratio=1/1 "
        f"! x264enc tune=zerolatency speed-preset=ultrafast bitrate={kbit} key-int-max={FPS} "
        f"! mpegtsmux alignment=7 ! fdsink fd=1"
    )
    child = subprocess.Popen(["gst-launch-1.0", "-q", *pipeline.split()])
    children.append(child)
    GLib.child_watch_add(GLib.PRIORITY_DEFAULT, child.pid, lambda *_: loop.quit())


try:
    (session,) = call(
        "/org/gnome/Mutter/ScreenCast", NAME, "CreateSession", GLib.Variant("(a{sv})", ({},))
    ).unpack()
    (stream,) = call(
        session,
        NAME + ".Session",
        "RecordMonitor",
        # Cursor mode 1 draws the pointer into the picture.
        GLib.Variant("(sa{sv})", (connector, {"cursor-mode": GLib.Variant("u", 1)})),
    ).unpack()
    bus.signal_subscribe(
        NAME,
        NAME + ".Stream",
        "PipeWireStreamAdded",
        stream,
        None,
        Gio.DBusSignalFlags.NONE,
        record,
    )
    call(session, NAME + ".Session", "Start", None)
except GLib.Error as error:
    fail(f"GNOME would not share the screen: {error.message}")

for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
    signal.signal(number, lambda *_: loop.quit())
# Stop when whoever reads the video goes away: GStreamer does not always notice.
GLib.io_add_watch(
    sys.stdout.fileno(),
    GLib.PRIORITY_DEFAULT,
    GLib.IOCondition.ERR | GLib.IOCondition.HUP,
    lambda *_: loop.quit(),
)
# Gives Python a chance to run signal handlers.
GLib.timeout_add(500, lambda: True)
loop.run()
for child in children:
    child.kill()
