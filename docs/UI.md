# Clipboard History — desktop application (`cbh-ui`)

The desktop application is a **client of the existing service**. It does not capture the clipboard,
does not open SQLite, and does not implement any history rule. Everything it shows comes from
`cbh-daemon` over D-Bus; everything it changes goes back through the same API. This is enforced
structurally: `cbh-ui` depends on `cbh-core` with `default-features = false`, so the `sqlite` feature
(and with it `rusqlite`, `store`, `status` and `migration`) is off and none of those modules can be
referenced from the UI. When the UI is built on its own (`cargo build -p cbh-ui`) the database layer
is not compiled at all; a full `--workspace` build unifies features with the daemon, but the UI still
has no API to reach it.

```
GNOME Shell extension ──┐                         ┌── Slint window (cbh-ui)
  St.Clipboard capture  │                         │     dashboard · history · settings
  Super+V popup         │                         │
          │ outbox/spool│                         │ worker thread
          ▼             ▼                         ▼
        D-Bus ──► cbh-daemon ──► cbh-core ──► SQLite ◄── (only the daemon opens it)
                       │
                       └── Changed / CopyRequested signals ──► both clients refresh
```

## Layout

```
crates/cbh-ui/
  Cargo.toml, build.rs            Slint compiler hook
  ui/app.slint                    window, pages and reusable components
  ui/theme.slint                  light/dark palette (one global, no hard-coded colours)
  src/main.rs                     wiring: Slint callbacks ↔ commands, updates → properties
  src/dbus.rs                     typed D-Bus proxy, worker thread, signal subscription, reconnect
  src/ipc.rs                      JSON payload parsing/serialisation (tested)
  src/model.rs                    previews, RTL detection, relative timestamps (tested)
  src/theme.rs                    system/light/dark resolution (tested)
  src/autostart.rs                "launch at login" (XDG autostart entry, tested)
  src/single_instance.rs          lock file + SIGUSR1 activation (tested)
  src/messages.rs                 user-visible strings produced by Rust
  src/probe.rs                    `--probe`: headless integration check
```

## Threading model

* **UI thread** owns the Slint window and all properties. It only sends commands
  (`async_channel::Sender<Command>`); it never blocks on D-Bus.
* **Worker thread** owns one `zbus::Connection`, the typed proxy and the signal subscription. It
  handles commands and `Changed` signals in one loop and pushes `Update` values back with
  `slint::invoke_from_event_loop`.
* A `Changed` burst is coalesced for 80 ms before refreshing, and the refresh is three read calls
  (`List`, `Stats`, `GetSettings`) plus `GetUiSettings`. There is no periodic polling.
* `Stats` is computed by SQLite, so the dashboard cannot drift from the database.

## Pages

### Dashboard
Entry count, pinned count, entries from the last 24 hours, total characters, the most recent copy
with a copy button, and the five newest entries. All values come from `Stats`/`List`.

### History
Newest-first list with search (server-side `Search`), pin/unpin, copy, delete, "Clear history" with a
confirmation dialog, timestamps and size per row, a pinned marker, and keyboard control:
Up/Down/PageUp/PageDown move the selection, Enter copies, Space pins, Delete removes, Escape clears
the search. Empty states differ for "nothing copied yet" and "no matches".

### Settings
* **General** — monitoring status (read from the daemon), "Hide window" (keeps the process alive),
  start hidden, launch at login. Closing the window quits: Slint 1.x has no close-event hook, so
  background operation is explicit rather than automatic.
* **History** — maximum entries, retention days, maximum characters (validated and clamped by the
  daemon; pinned entries never count).
* **Privacy** — record clipboard, private mode, password-manager hints, excluded applications.
* **Appearance** — system/light/dark.
* **Keyboard shortcut** — current value, apply a new one (validated, conflicts with GNOME rejected),
  restore the default.

Core settings are the daemon's `Settings`; the application preferences are the daemon's
`UiSettings`. Nothing is stored in a second configuration source.

## Connection lifecycle

| Situation | Behaviour |
|---|---|
| Service running | Worker connects, probes with `Ping`, loads everything, subscribes to `Changed` |
| Service unavailable | Banner explains it, commands stay usable where they make sense, worker retries every 2 s |
| Service restarted | Signal stream ends → worker reconnects → full reload; banner disappears |
| Application restarted | Fresh load from the daemon; nothing is cached on disk by the UI |
| Application closed | Daemon and GNOME extension keep running; Super+V keeps working |
| Second launch | Detected by a lock file; the running instance gets `SIGUSR1` and shows its window |
| Window closed | The application quits; the daemon and GNOME extension keep running |
| "Hide window" | Process stays alive; launching again shows the window |

## Copying

Selecting "Copy" calls `RequestCopy`. The daemon records the request and emits `CopyRequested`; the
GNOME extension takes it and writes the clipboard with `St.Clipboard`, because that is the reliable
path on Wayland. The copy is then captured like any other, which bumps the entry to the top. If the
extension is not running, the application cannot complete the copy and says so.

## Themes, text direction and localisation

* One palette global drives every colour; light and dark are complete and consistent.
* Every entry is aligned left or right based on its first strong character (Arabic/Hebrew/Persian
  ranges), which makes mixed Persian/English rows readable. **The window layout itself stays
  left-to-right**: this is direction-aware content, not a full RTL interface.
* UI strings use Slint's `@tr()` so they can be extracted into `.po` files later; strings produced by
  Rust live in `messages.rs`. Persian translations are **not** provided yet.

## Building and running

```bash
# Build everything (daemon + UI)
cargo build --workspace

# Run from the workspace (starts the service if needed)
scripts/run-ui.sh

# Or the installed application
cbh-ui            # window
cbh-ui --hidden   # start in the background; launching again shows the window
cbh-ui --probe    # headless check of every D-Bus call the window makes, prints JSON
```

Slint needs the usual desktop development headers on Ubuntu:

```bash
sudo apt install libfontconfig1-dev libfreetype-dev libxkbcommon-dev libwayland-dev
```

## Tests

| What | Command |
|---|---|
| Payload parsing, previews, RTL, timestamps, autostart, single instance, shortcut validation | `cargo test --workspace` |
| D-Bus API end to end (including `Changed`/`CopyRequested` and copy requests) | `scripts/api-smoke.sh` |
| Client layer without a display | `cbh-ui --probe` |
| Everything above plus desktop integration and a manual checklist | `scripts/verify-phase3.sh` |

The window itself has no automated test: Slint needs a display backend, and this repository was
written in an environment without one. The manual checklist in `scripts/verify-phase3.sh` covers the
visual behaviour.

## Known limitations

* No tray icon and no close interception. "Hide window" keeps the process alive, but a second launch
  (or the desktop entry) is what brings the window back; closing the window quits.
* No full RTL layout and no Persian translation yet (content direction only).
* Search is server-side; there is no filter for "pinned only" or date ranges yet.
* The history page renders up to 500 entries (`List` limit); search still covers the whole history.
* Copying requires the GNOME extension to be enabled.
* Window position/size are not remembered between sessions.
* Slint renders its own widgets, so the window does not follow the GTK theme exactly; the palette
  follows light/dark only.

## Troubleshooting

| Symptom | Check |
|---|---|
| "Service unavailable" banner | `systemctl --user status clipboard-history.service`; `cbh-daemon --status` |
| Window opens empty, no error | `cbh-ui --probe` must print JSON; if it fails, the daemon is not reachable |
| Copy does nothing | Is the GNOME extension enabled? `gnome-extensions info clipboard-history-manager@local` |
| Settings do not persist | UI preferences live in the daemon's database: check `cbh-daemon --status` and the service log |
| Shortcut change rejected | The value must look like `<Super>v`; GNOME's own shortcuts are rejected |
| Second launch does not focus the window | The runtime directory lock may be stale: remove `$XDG_RUNTIME_DIR/cbh-ui.lock` |
| Icon missing in the menu | Re-run `./install.sh` (it installs `cbh-ui.svg` and refreshes the icon cache) |
