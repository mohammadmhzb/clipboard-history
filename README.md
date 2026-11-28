# Clipboard History

Super+V clipboard history for GNOME on Wayland (X11 too): search, pin, keyboard navigation, privacy
controls. The user interface stayed exactly as it was; history, persistence and privacy decisions
now live in a small Rust service with SQLite, so the same core can later serve a standalone UI and
the Windows/macOS integrations.

* **Extension** (`extension.js`, `lib/`) — platform adapter: event-driven clipboard capture through
  `St.Clipboard`, the popup, the shortcut, the preferences.
* **Service** (`crates/cbh-daemon`) — owns history and storage, speaks D-Bus.
* **Core** (`crates/cbh-core`) — every rule: dedupe, pins, limits, retention, search, privacy policy,
  SQLite persistence, migration. No GNOME, no D-Bus, fully unit-tested.

Phase 2 is about this integration; see [`docs/IPC.md`](docs/IPC.md) for the API and
[`docs/PHASE2-REPORT.md`](docs/PHASE2-REPORT.md) for what was verified and what was not.

## Install

Requirements: GNOME Shell 45–51 on Wayland or X11, `glib-compile-schemas`, and for the service a Rust
toolchain plus a C compiler:

```bash
sudo apt install build-essential dbus libglib2.0-bin sqlite3 python3-gi
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh && source "$HOME/.cargo/env"
```

Then:

```bash
./install.sh
# Wayland: log out and back in (the Shell cannot restart in place), then:
gnome-extensions enable clipboard-history-manager@local
gnome-extensions prefs  clipboard-history-manager@local
```

`install.sh` builds and installs `~/.local/bin/cbh-daemon`, the systemd user unit
`clipboard-history.service`, the D-Bus activation file, and the extension itself. It then runs the
one-way migration and prints the service status. `./install.sh --extension-only` skips the service.

Uninstall: `./uninstall.sh`. Your history is kept in
`~/.local/share/clipboard-history-manager@local/` — delete that directory to erase it.

## Data and migration

| File | Role |
|---|---|
| `~/.local/share/clipboard-history-manager@local/history.sqlite3` | the active store (WAL, `0600`, directory `0700`) |
| `…/history.json` | the 0.1.x store; **read once, never modified or deleted** |
| `…/history.json.backup-*` | backups the 0.1.x extension made of files it could not read |
| `…/history.sqlite3.corrupt-<ms>` | a damaged database, renamed instead of deleted |
| `~/.cache/clipboard-history-manager@local/outbox.v1.json` | copies still waiting for the service (`0600`, deleted when the queue is empty) |

Migration preserves entry IDs, timestamps, pin state and ordering. A file the old extension refused
to rewrite (unknown layout, newer version, invalid UTF-8, truncated) is **not imported and not
touched**; a partly damaged file contributes its readable records only, and that is reported in the
journal. Importing is idempotent: the SHA-256 of the file is remembered, so restarting the service
cannot duplicate entries, and a repaired file is imported again.

## Keys

Up/Down/PageUp/PageDown navigate, Enter copies, Esc closes, Ctrl+F focus search, Ctrl+Backspace clear
search, Delete removes the selected entry (when the search box is empty; Ctrl+Delete always), Ctrl+P
pin, Ctrl+1..9 quick select.

## Tests

| Suite | Command | Needs |
|---|---|---|
| Rust core (history, SQLite, migration, quarantine, read-only status) | `cargo test --workspace` | Rust |
| Extension legacy suite (JSON storage rules, recovery) | `gjs -m tests/run.js` | gjs |
| JS logic, protocol, outbox, spool | `node tests/node/logic.test.js` (and `protocol`/`outbox`/`spool`) | Node 20+ |
| D-Bus end-to-end on a private bus, throw-away database | `scripts/api-smoke.sh` | dbus, python3-gi |
| Everything above plus the installed service and logs | `scripts/verify-phase2.sh` | the above |

`scripts/api-smoke.sh` also proves that `cbh-daemon --status` never creates, modifies or quarantines
a database, and that `Changed` is emitted. `scripts/verify-phase2.sh` ends with the manual checklist
that only a human on a real GNOME session can complete.

## Troubleshooting

```bash
systemctl --user status clipboard-history.service     # is the service alive?
journalctl --user -u clipboard-history.service -b     # service log (migration, errors)
journalctl -b /usr/bin/gnome-shell -o cat | grep clipboard-history   # extension log
cbh-daemon --status                                   # JSON status, works while it runs
busctl --user introspect org.clipboardhistory.Service /org/clipboardhistory/Service
gnome-extensions info clipboard-history-manager@local # must say ENABLED
```

* **Popup says "Service unavailable"** — the copies are spooled to
  `~/.cache/clipboard-history-manager@local/outbox.v1.json` and delivered once the service is back;
  nothing is lost unless the shell crashes within the debounce window. Check
  `systemctl --user status clipboard-history.service`.
* **Is my history file healthy?** — `cbh-daemon --status` prints a read-only JSON report. It never
  creates, repairs, migrates or quarantines the database; when the service is running it reports
  that the numbers are not exact and you should ask the service (`Status()` over D-Bus) instead.
* **Super+V does nothing** — the extension must be ENABLED; on Wayland log out/in after installing.
  Another extension may grab Super+V.
* **Super+V stopped opening notifications after uninstalling** — `gsettings reset
  org.gnome.shell.keybindings toggle-message-tray`.
* **History is empty but `history.json` has entries** — look for `migration:` lines in the service
  log; a damaged file is intentionally not imported. `cbh-daemon --migrate` prints the verdict, and
  the file is still there for recovery.
* **`cargo build` fails on `libsqlite3-sys`** — install `build-essential`; the `bundled` feature
  compiles SQLite itself, no `libsqlite3-dev` needed.
* **Settings window errors** — run `gnome-extensions prefs clipboard-history-manager@local` from a
  terminal to see them.

## Honest limits

* Text only; images and other MIME types are not captured.
* Automatic paste is opt-in and experimental (`auto-paste`): GNOME has no supported "paste into the
  previously focused app" API. Terminals need Ctrl+Shift+V.
* Password-manager detection only covers the `x-kde-passwordManagerHint` MIME type; excluded apps
  match the focused window at copy time, which is best effort on Wayland.
* The history is plaintext SQLite readable by your user (and, through the session bus, by any process
  of your user).
* Copies pending while the service is down are kept in the spool and survive a shell restart or
  logout, but a hard crash can lose the last ~400 ms of copies, and more than 500 pending events /
  1,000,000 characters are dropped oldest-first (logged). See
  [IPC.md](docs/IPC.md#buffering-and-durability) for the exact loss windows.
* Export/import of history is not implemented.

## Repository layout

```
extension.js prefs.js lib/ schemas/ stylesheet.css   GNOME extension
tests/run.js                                         gjs suite (0.1.x data-loss guarantees)
tests/node/*.test.js                                 Node suite (logic, protocol, outbox)
crates/cbh-core                                      rules + SQLite + migration (no GNOME/D-Bus)
crates/cbh-daemon                                    D-Bus service + systemd/D-Bus activation
data/                                                unit and activation templates
docs/IPC.md                                          API, lifecycle, recovery, security
scripts/                                             isolated end-to-end test, verification
```
