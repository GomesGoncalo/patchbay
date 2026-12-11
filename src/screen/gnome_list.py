# Prints "connector<TAB>description" for each screen of a running GNOME session.
from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION)
state = bus.call_sync(
    "org.gnome.Mutter.DisplayConfig",
    "/org/gnome/Mutter/DisplayConfig",
    "org.gnome.Mutter.DisplayConfig",
    "GetCurrentState",
    None,
    None,
    Gio.DBusCallFlags.NONE,
    3000,
    None,
).unpack()
for (connector, vendor, product, _serial), _modes, properties in state[1]:
    name = properties.get("display-name") or f"{vendor} {product}"
    print(f"{connector}\t{name}")
