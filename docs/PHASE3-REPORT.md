# Phase 3 report — Slint desktop application

> **Verification status: nothing in this phase was compiled or run.**
> This environment has no Rust toolchain, no Slint, no display and no Linux session, and it blocks
> the network, so `cargo build --workspace`, `cargo test --workspace`, `cbh-ui`, and every screenshot
> are **not done**. Everything below marked "implemented" is source code plus reasoning; only the
> items in "Executed here" were actually executed. Do not treat Phase 3 as accepted until the
> acceptance table at the end can be filled in on the Ubuntu machine.

## 1. Changed-signal investigation (the reported issue)

**Symptom reported:** the isolated test received `Changed`, but the installed service's introspection
did not expose it.

**Root cause (confirmed by reading the code):** the signal was *emitted* with
`Connection::emit_signal(...)`, but it was never *declared* in the zbus interface. zbus builds the
introspection XML from declared members, so `<signal name="Changed">` was missing while the raw
message still reached a subscriber that filtered by name. Emission worked; discovery did not.

**Fix:** `Changed` and the new `CopyRequested` are now declared in the interface with `#[zbus(signal)]`
(in [service.rs](../crates/cbh-daemon/src/service.rs)). Emission stays on the explicit
`emit_signal` path, so the emission code did not change. The declaration adds the metadata to
introspection; this was not a reimplementation.

**How it is verified now** (on a machine with a bus, not here):

* `scripts/api-smoke.sh` starts a daemon on a private bus and asserts
  `<signal name="Changed">` and `<signal name="CopyRequested">` in `gdbus introspect --xml`, then
  subscribes and provokes both signals.
* `scripts/verify-phase2.sh` checks both signals on the *installed* service.

Emission rules are unchanged: `Changed` only after a committed mutation (`add`, `pin`, `delete`,
`clear`, `settings`, `import`), never for duplicates or rejected copies.

## 2. What was added

| Area | Change |
|---|---|
| `crates/cbh-core` | `Stats` (SQL aggregates), `get_entry`, pending-copy request (atomic take with 60 s TTL), `UiSettings` + validation, accelerator validation (`shortcut.rs`) |
| `crates/cbh-daemon` | declared `Changed`/`CopyRequested`; new methods `GetEntry`, `Stats`, `RequestCopy`, `TakePendingCopy`, `GetUiSettings`, `UpdateUiSettings`, `GetShortcut`, `SetShortcut`; GSettings shortcut read/write with conflict detection (`shortcut.rs`) |
| Extension | `CopyRequested` handling: the shell takes the pending request, fetches the entry and writes `St.Clipboard`; catch-up call when it reconnects. No change to capture, popup or shortcut behaviour |
| `crates/cbh-ui` | the Slint application (see below) |
| `data/` | `cbh-ui.desktop`, `data/icons/cbh-ui.svg` |
| Scripts | `run-ui.sh`, `screenshot-ui.sh`, `verify-phase3.sh`; `install.sh`/`uninstall.sh` install/remove the app, entry and icon |
| Docs | [UI.md](UI.md) (application), IPC additions, README |

## 3. The application

`crates/cbh-ui` is a pure view. It never opens SQLite, never monitors the clipboard and contains no
history rule.

### Fixes from independent review

Two separate read-throughs of the uncompiled code found issues that are all addressed in the final
revision:

1. Slint compile errors: a self-referential `entry: entry` binding in the indexed repeat, the
   non-existent `Window.close-requested`, `vertical-alignment` used on layouts, and `SpinBox`
   float↔int two-way bindings.
2. Behaviour: a background `Changed` refresh replaced search results (it now re-runs the active
   search), the selection clamp jumped to the oldest row, the excluded-apps field lost its binding
   after the first keystroke, and `GetShortcut` failed hard when GSettings was unavailable (it now
   falls back to the default so "use default" always works).
3. Robustness: the single-instance pid is now prefixed and liveness-checked before `SIGUSR1`;
   `--probe` exercises `Search`/`GetEntry` as advertised; `api-smoke.sh` now treats a shortcut failure
   as a failure unless it is the missing schema, and positively applies the current shortcut.

* `ui/app.slint` — window, sidebar navigation, dashboard, history, settings (General / History /
  Privacy / Appearance / Shortcuts), confirmation modal, banners, empty states.
* `ui/theme.slint` — one palette global; complete light and dark palettes.
* `src/dbus.rs` — typed zbus proxy with explicit D-Bus member names, a worker thread, `Changed`
  subscription via `MessageStream`, command/update channels, reconnect with backoff, error
  classification (message vs. reconnect).
* `src/main.rs` — callback wiring, property updates, single-instance activation timer.
* `src/ipc.rs`, `src/model.rs`, `src/theme.rs`, `src/autostart.rs`, `src/single_instance.rs`,
  `src/messages.rs`, `src/probe.rs`.

Copying from the window is a **request**: `RequestCopy` → daemon records it and emits
`CopyRequested` → extension writes the clipboard with `St.Clipboard`. The application never touches
the clipboard itself.

`cbh-ui --probe` is a headless mode that performs every call the window performs and prints JSON.
It exists so the client layer can be checked over SSH and in the acceptance script.

### Architecture rules, point by point

| Rule | How it is met |
|---|---|
| `cbh-core` is the single source of truth | The UI has no rules: previews/relative times are formatting, search/stats/counts/limits/validation all come from the daemon |
| `cbh-daemon` exposes functionality | Every read and mutation is a D-Bus call; the new methods are additive |
| Slint only draws the UI | `ui/*.slint` has no logic beyond navigation state and layout |
| SQLite is the only database | The application has no storage at all; `cbh-core`'s `sqlite` feature is off for `cbh-ui`, so `Store`/`status`/`migration` are not even compiled into a standalone UI build |
| GNOME extension owns clipboard monitoring | Capture code untouched; the only extension change is consuming `CopyRequested` |
| Super+V popup independent | Popup, monitor, shortcut and prefs untouched |
| No second database / no duplicated logic | No file is written by the UI except the opt-in autostart entry |
| No clipboard monitoring in Slint | The application never reads the clipboard |
| No Slint popup | The existing popup is still the GNOME one |

## 4. Executed in this environment

| Command | Result |
|---|---|
| `node tests/node/logic.test.js` | **14 passed** |
| `node tests/node/protocol.test.js` | **8 passed** |
| `node tests/node/outbox.test.js` | **9 passed** |
| `node tests/node/spool.test.js` | **8 passed** |
| `node --check` on all 16 extension JS files | **0 syntax errors** |
| Structural scan of 25 Rust files (balanced literals/brackets) | **OK** |
| Balance check of both `.slint` files | **OK** |
| `python -m py_compile scripts/dbus-call.py` | **OK** |
| Static review of the new Rust/Slint code (by the same process that reviews every change) | done |

## 5. Not executed here (must run on Ubuntu)

| Command | What it proves |
|---|---|
| `cargo build --workspace` | the daemon, the core and the Slint application compile (88 Rust tests exist; none have run) |
| `cargo test --workspace` | core rules, SQLite, migration, status, stats, pending copy, UI settings, shortcut validation, payload parsing, previews/RTL, autostart, single instance |
| `gjs -m tests/run.js` | the 0.1.x data-loss guarantees still hold |
| `scripts/api-smoke.sh` | the D-Bus API including both signals, copy requests and new methods |
| `cbh-ui --probe` | the desktop application's client layer against a real daemon, no display needed |
| `scripts/verify-phase3.sh` | build, all tests, probe, desktop entry/icon, "no second database", plus the manual UI checklist |
| The GUI itself | layout, themes, keyboard, dialogs, RTL content, reconnection banner |

## 6. Acceptance criteria — status

| # | Criterion | Status |
|---|---|---|
| 1 | The Slint application builds | **not verified** (code written; no compiler here) |
| 2 | UI connects to the daemon over D-Bus | implemented; verified only by `--probe`/scripts on the target |
| 3 | Dashboard shows real data | implemented from `Stats`/`List`; not verified |
| 4 | History displays correctly | implemented; not verified visually |
| 5 | Search works | implemented via server-side `Search`; not verified |
| 6 | Pin/unpin/delete/clear work | implemented via the existing methods + confirmation dialog; not verified |
| 7 | Settings read and updated | implemented through `Settings`/`UiSettings`; not verified |
| 8 | Privacy controls work | implemented through `Settings`; not verified |
| 9 | Reacts to `Changed` without polling | implemented (signal stream, 80 ms coalescing); signal now introspectable; not verified at runtime |
| 10 | Reconnects after daemon restart | implemented (stream end → reconnect loop); not verified |
| 11 | Closing the UI does not stop monitoring | implemented (separate processes); not verified |
| 12 | Super+V popup still works | untouched except the additive copy-request handler; not verified here |
| 13 | Existing history/pins intact | untouched data path; `verify-phase3.sh` checks that the UI does not modify the database and creates no second one |
| 14 | Existing tests still pass | Node suites pass here; Rust/gjs suites must run on the target |
| 15 | New tests cover the functionality | 88 Rust tests + 4 extended script suites written; not executed |
| 16 | Launchable from the desktop entry | entry and icon implemented and installed by `install.sh`; not verified |

**Nothing above is claimed as passing.**

## 7. Screenshots

Not provided. They are explicitly requested as "screenshots of the actual running application", and
no application could be built or displayed in this environment; producing images here would be
fabrication. `scripts/screenshot-ui.sh` captures the three screens with `grim` on Wayland (or
`gnome-screenshot` on X11) into `screenshots/`; run it after opening the window.

## 8. Known limitations of this phase

1. **Uncompiled Rust and Slint.** The highest risk is the Slint file (attached properties such as
   `vertical-stretch`, `for item[index]`, `@children`) and the zbus proxy/`MessageStream` surface.
   Failures will be local and the compiler names them exactly. Two compile errors found by an
   independent read-through were fixed before this commit: a self-referential `entry: entry` binding
   in the indexed repeat, and `close-requested`, which Slint 1.x does not provide on `Window`.
2. **No tests of the visual layer.** There is no automated GUI test; the checklist is manual.
3. **No tray icon, and closing quits.** Slint 1.x cannot intercept the window-close event, so the
   application keeps itself in the background with an explicit "Hide window" action (and
   `--hidden`/launch-at-login); a second launch focuses the running instance.
4. **Direction-aware content, not full RTL.** Entries are aligned per their first strong character;
   the layout stays LTR and there is no Persian translation.
5. **Copying needs the GNOME extension** — by design, since it owns the clipboard on Wayland.
6. **No pinned-only filter, no date filters, no export/import.** The history page shows up to 500
   entries; search covers everything.
7. **Window size/position are not remembered.**
8. **`SetShortcut` shells out to `gsettings`**; on a machine without the extension schema it returns
   an error and the UI shows it.
9. **Slint's own widgets** do not follow the GTK theme beyond light/dark.
10. **The application ID is `cbh-ui`** (matching binary, desktop file, icon and Wayland app id).
    A reverse-DNS AppStream ID belongs to Phase 4 packaging.

## 9. Manual verification to run

```bash
sudo apt install build-essential dbus libglib2.0-bin sqlite3 python3-gi \
                 libfontconfig1-dev libfreetype-dev libxkbcommon-dev libwayland-dev
cargo build --workspace
cargo test --workspace
./install.sh
scripts/verify-phase3.sh 2>&1 | tee ~/cbh-phase3.log
```

Then the checklist printed by `verify-phase3.sh` (navigation, dashboard numbers, live updates,
search, pin/delete/clear, copy and paste, settings persistence, privacy toggles, theme, shortcut,
launch at login, hiding, daemon restart, second launch, keyboard, Persian rendering, empty
states) and `scripts/screenshot-ui.sh screenshots/`.

## 10. Suggested next phase

Phase 4 should be packaging and distribution, after this phase is accepted:

1. Fix whatever the compiler reports (expected: a handful of Slint/zbus adjustments).
2. Address the limitations that affect daily use: tray/background behaviour, remembered window
   geometry, pinned-only filter, Persian translation.
3. Then package: `.deb` + AppImage for Linux (extension stays a separate archive), an AppStream
   metadata file, and the reverse-DNS application ID.
4. Only afterwards: Windows/macOS clipboard sources, which the `cbh-core` boundary is already shaped
   for.
