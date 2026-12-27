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


def _tokenize_signature(sig: str) -> list[str]:
    """Split a D-Bus signature into top-level type tokens.

    Handles arrays (`as`, `a{sv}`, etc.) and nested tuples.
    """
    tokens = []
    i = 0
    while i < len(sig):
        ch = sig[i]
        if ch == ',':
            i += 1
            continue
        if ch in 'busytixdnvgoh':
            tokens.append(ch)
            i += 1
        elif ch == 'a':
            # Array: 'a' followed by element type (which may itself be an array or tuple)
            j = i + 1
            if j < len(sig) and sig[j] == '{':
                # Dict entry: a{kt,vt}
                depth = 1
                j += 1
                while j < len(sig) and depth > 0:
                    if sig[j] == '{':
                        depth += 1
                    elif sig[j] == '}':
                        depth -= 1
                    j += 1
            elif j < len(sig) and sig[j] == '(':
                # Array of tuples: a(...)
                depth = 1
                j += 1
                while j < len(sig) and depth > 0:
                    if sig[j] == '(':
                        depth += 1
                    elif sig[j] == ')':
                        depth -= 1
                    j += 1
            else:
                # Simple array: as, ai, etc.
                j = i + 2
            tokens.append(sig[i:j])
            i = j
        elif ch == '(':
            # Nested tuple: (...)
            j = i + 1
            depth = 1
            while j < len(sig) and depth > 0:
                if sig[j] == '(':
                    depth += 1
                elif sig[j] == ')':
                    depth -= 1
                j += 1
            tokens.append(sig[i:j])
            i = j
        else:
            raise TypeError(f'unknown signature character {ch!r} at position {i} in {sig!r}')
    return tokens


def build_variant(signature: str, value) -> GLib.Variant:
    """Build a GLib.Variant from a signature and a JSON-parsed value.

    Arrays ('a' followed by an element type) must be built with a
    VariantBuilder because GLib.Variant(signature, tuple) cannot infer
    element types from empty or mixed Python lists.
    """
    if signature.startswith('a'):
        element_sig = signature[1:]
        builder = GLib.VariantBuilder.new(GLib.VariantType(signature))
        for item in value:
            builder.add_value(build_variant(element_sig, item))
        return builder.end()
    if signature.startswith('('):
        inner = signature[1:-1]
        parts = _tokenize_signature(inner)
        if len(parts) != len(value):
            raise TypeError(f'signature {signature} expects {len(parts)} values, got {len(value)}')
        builder = GLib.VariantBuilder.new(GLib.VariantType(signature))
        for part_sig, part_value in zip(parts, value):
            builder.add_value(build_variant(part_sig, part_value))
        return builder.end()
    return GLib.Variant(signature, value)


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
            build_variant(signature, args),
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
