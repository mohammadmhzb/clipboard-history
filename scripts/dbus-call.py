#!/usr/bin/env python3
"""Call one method of the Clipboard History service and print its textual payload.

Used by scripts/verify-phase2.sh; needs python3-gi (installed on any GNOME desktop).

    scripts/dbus-call.py Status
    scripts/dbus-call.py List '(u)' '[10]'
    scripts/dbus-call.py Add '(sssasas)' '["text","event-1","",[],[]]'
"""

import json
import sys

from gi.repository import Gio, GLib

BUS_NAME = "org.clipboardhistory.Service"
OBJECT_PATH = "/org/clipboardhistory/Service"
INTERFACE = "org.clipboardhistory.Service"


def main() -> int:
    if len(sys.argv) < 2:
        print(__doc__, file=sys.stderr)
        return 2
    method = sys.argv[1]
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


if __name__ == "__main__":
    sys.exit(main())
