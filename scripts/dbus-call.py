#!/usr/bin/env python3
"""Call one method of the Clipboard History service and print its textual payload.

Used by scripts/verify-phase2.sh and scripts/api-smoke.sh; needs python3-gi.

    scripts/dbus-call.py Status
    scripts/dbus-call.py List '(u)' '[10]'
    scripts/dbus-call.py Add '(sssasas)' '["text","event-1","",[],[]]'
    scripts/dbus-call.py --watch-signal Changed 5000
"""

import json
import sys

from gi.repository import Gio, GLib

BUS_NAME = "org.clipboardhistory.Service"
OBJECT_PATH = "/org/clipboardhistory/Service"
INTERFACE = "org.clipboardhistory.Service"


def watch_signal(name: str, timeout_ms: int) -> int:
    bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    loop = GLib.MainLoop()
    seen = []

    def on_signal(_conn, _sender, _path, _iface, signal, _params, _user):
        if signal == name:
            seen.append(signal)
            loop.quit()

    def on_timeout():
        loop.quit()
        return False

    bus.signal_subscribe(
        BUS_NAME, INTERFACE, name, OBJECT_PATH, None, Gio.DBusSignalFlags.NONE, on_signal, None
    )
    GLib.timeout_add(timeout_ms, on_timeout)
    print("ready", flush=True)
    loop.run()
    if seen:
        print(f"signal {seen[0]}")
        return 0
    print("timeout", file=sys.stderr)
    return 1


def call(method: str) -> int:
    signature = sys.argv[2] if len(sys.argv) > 2 else "()"
    args = json.loads(sys.argv[3]) if len(sys.argv) > 3 else []

    try:
        bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        reply = bus.call_sync(
            BUS_NAME,
            OBJECT_PATH,
            INTERFACE,
            method,
            GLib.Variant(signature, tuple(args)),
            None,
            Gio.DBusCallFlags.NONE,
            8000,
            None,
        )
    except GLib.Error as error:
        print(f"ERROR {error.message}", file=sys.stderr)
        return 1

    values = reply.unpack()
    if not values:
        return 0
    value = values[0]
    if isinstance(value, bool):
        print("true" if value else "false")
    elif isinstance(value, (dict, list)):
        print(json.dumps(value, ensure_ascii=False))
    else:
        print(value)
    return 0


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__, file=sys.stderr)
        return 2
    if sys.argv[1] == "--watch-signal":
        if len(sys.argv) < 3:
            print(__doc__, file=sys.stderr)
            return 2
        timeout_ms = int(sys.argv[3]) if len(sys.argv) > 3 else 5000
        return watch_signal(sys.argv[2], timeout_ms)
    return call(sys.argv[1])


if __name__ == "__main__":
    sys.exit(main())
