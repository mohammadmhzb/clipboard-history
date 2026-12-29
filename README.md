# Clipboard History Manager

Super+V clipboard history for GNOME Shell. A Rust background daemon owns your clipboard history in
SQLite; a GNOME Shell extension surfaces it in a popup, and a Slint desktop application lets you
browse, search, pin and restore entries. Everything stays on your machine.

[![Version 1.0.0](https://img.shields.io/badge/version-1.0.0-blue)](https://github.com/developer-model/clipboard-history/releases/tag/v1.0.0)
[![License: MIT](https://img.shields.io/badge/license-MIT-green)](https://github.com/developer-model/clipboard-history/blob/master/debian/copyright)
[![Platform: Linux amd64](https://img.shields.io/badge/platform-linux%20amd64-lightgrey)](https://github.com/developer-model/clipboard-history/releases/tag/v1.0.0)
[![GNOME Shell 45–51](https://img.shields.io/badge/GNOME%20Shell-45--51-lightgrey)](https://github.com/developer-model/clipboard-history/releases/tag/v1.0.0)

## Table of Contents

- [Overview](#overview)
- [Features](#features)
- [Architecture](#architecture)
- [Supported Environment](#supported-environment)
- [Installation](#installation)
- [First Launch and Usage](#first-launch-and-usage)
- [Data Storage and Privacy](#data-storage-and-privacy)
- [Development Setup](#development-setup)
- [Project Structure](#project-structure)
- [Troubleshooting](#troubleshooting)
- [Uninstallation](#uninstallation)
- [Testing and Validation](#testing-and-validation)
- [License and Contributions](#license-and-contributions)
- [Release Downloads](#release-downloads)

## Overview

Clipboard History Manager records the text you copy and makes it available later through a
Super+V popup and a desktop application.

- **What it does:** every distinct piece of text copied to the clipboard is stored, deduplicated,
  and timestamped. You can open the popup with Super+V, search the history, pin entries so they are
  never pruned, delete entries, or clear the unpinned history.
- **Why clipboard history is useful:** copied text is ephemeral — overwriting the clipboard loses the
  previous item. A history lets you retrieve something you copied minutes, hours or days ago without
  re-copying it from the original source.
- **How it integrates with GNOME Shell:** a system-wide GNOME Shell extension captures clipboard
  changes through `St.Clipboard`, registers the Super+V shortcut, shows the popup, and exposes
  preferences through GSettings. The extension is installed once for all users and runs inside each
  user's graphical session.
- **How the parts work together:** the GNOME Shell extension and the Slint desktop application are
  both clients of a single Rust background daemon over D-Bus. The daemon owns all business logic
  and the SQLite database. The extension captures clipboard events and opens the popup; the desktop
  application asks the daemon to restore an entry to the clipboard (the shell performs the actual
  clipboard write, which is the reliable path on Wayland). A per-user Python session helper starts
  with your graphical session and keeps the daemon reachable.

## Features

The following functionality is implemented in Version 1.0.0:

| Feature | Description |
|---|---|
| Clipboard history | Copied text is captured, deduplicated and timestamped as you work. |
| Super+V popup | Press `Super+V` (configurable) to open the history popup from any context. |
| Search | Filter the visible entries as you type. |
| Pin entries | Pin an entry so it is never removed by retention or clear-history. |
| Delete entries | Remove individual entries from the history. |
| Clear history | Remove all unpinned entries (pinned entries are kept). |
| Configurable limits | `max-entries` (default 200) and `max-entry-chars` (default 100000). |
| Configurable retention | `retention-days` deletes unpinned entries older than N days (`0` = keep forever). |
| Privacy settings | Pause monitoring, enable private mode (nothing recorded), skip password-manager hints, exclude apps. |
| Persistent SQLite storage | History is stored in a per-user SQLite database on disk. |
| Independent per-user data | Each graphical user gets their own daemon, database and settings. |
| GNOME Shell integration | System-wide extension with preferences (GSettings) and a desktop menu entry. |
| Desktop preferences | Graphical preferences window (shortcut, theme, position, history, privacy). |

Text only is captured; images and other MIME types are not recorded. Automatic paste is opt-in and
experimental (`auto-paste`): GNOME has no supported "paste into the previously focused app" API, so
terminals need `Ctrl+Shift+V`.

## Architecture

The extension and the desktop application are both D-Bus clients of a single Rust daemon that owns
persistence and business logic.

```mermaid
graph LR
    subgraph GNOME["GNOME Shell (user session)"]
        EXT["GNOME Shell Extension<br/>extension.js + lib/"]
        POPUP[("Super+V popup")]
        EXT -->|captures clipboard| POPUP
    end

    subgraph UI["Desktop application"]
        UIAPP["Slint UI (cbh-ui)"]
    end

    subgraph DAEMON["Rust clipboard daemon<br/>cbh-daemon"]
        DAEMON[("D-Bus API<br/>org.clipboardhistory.Service")]
    end

    subgraph STORE["Storage"]
        DB[("SQLite<br/>history.sqlite3")]
    end

    subgraph SESSION["Per-user session helper"]
        HELPER["cbh-extension-helper<br/>(Python, XDG autostart)"]
        SYSTEMD["systemd --user<br/>clipboard-history.service"]
    end

    EXT -- D-Bus --> DAEMON
    UIAPP -- D-Bus --> DAEMON
    DAEMON -- owns --> DB
    HELPER -.->|starts at login| SYSTEMD
    SYSTEMD -.->|activates| DAEMON
    EXT -.->|activates extension| HELPER
```

### Component responsibilities

**GNOME Shell Extension** (`extension.js`, `lib/`)
- Platform adapter for GNOME Shell. Captures clipboard text via `St.Clipboard`, registers the
  toggle shortcut, opens the Super+V popup, handles search/pin/remove/clear actions, and exposes the
  extension's own D-Bus API (`org.clipboardhistory.Extension`, `GetStatus`, `Loaded` signal).
- Reads settings from GSettings and pushes the daemon-relevant ones (limits, retention, privacy) to
  the daemon over D-Bus.

**Rust Clipboard Daemon** (`crates/cbh-daemon`)
- Owns all history business logic (delegated to `cbh-core`): dedupe, pins, limits, retention,
  search, privacy policy, SQLite persistence and migration.
- Exposes `org.clipboardhistory.Service` on the session bus: `GetVersion`, `Add`, `Search`, `Pin`,
  `Clear`, `Status`, plus a `Changed` signal.
- Runs as the logged-in user under systemd `--user` or D-Bus activation; never as root.

**Slint Desktop UI** (`crates/cbh-ui`)
- A pure D-Bus client. It has no direct access to the SQLite database and never monitors the
  clipboard. It asks the daemon for history, search results and copy/restore operations.
- The shell performs the actual clipboard write when an entry is restored.

**Per-user session helper** (`cbh-extension-helper`)
- Python helper started per user via XDG autostart at graphical login. Keeps the daemon reachable
  and participates in extension activation. Each user has an independent instance.

**SQLite database**
- Owned exclusively by the daemon. The UI cannot open it.

## Supported Environment

- **Operating system:** Linux, x86_64 / amd64 only.
- **GNOME Shell:** 45 through 51, as declared in the extension `metadata.json`. The extension runs
  on Wayland or X11 to the extent the underlying shell supports extensions on each session type.
- **Session type:** tested on the declared GNOME Shell versions. End-to-end GNOME Shell 51 Wayland
  integration (extension activation, Super+V interaction, notification delivery) has **not** been
  performed live and requires a real user session.

Required system dependencies (declared in the Debian package `Depends`):

```
dbus, gnome-shell (>= 45), libglib2.0-bin, systemd, python3-gi, libnotify-bin
```
plus `${misc:Depends}` and `${shlibs:Depends}` resolved by the package manager at install time.

No compatibility is promised beyond the declared and validated target.

## Installation

The **Debian package** is the recommended installation method. It handles dependencies, installs the
daemon, desktop application, system-wide GNOME Shell extension, D-Bus activation, systemd user unit
and XDG autostart helper.

Download the package from the official Version 1.0.0 release:

```text
https://github.com/developer-model/clipboard-history/releases/download/v1.0.0/clipboard-history-manager_1.0.0_amd64.deb
```

Then install it:

```bash
sudo apt install ./clipboard-history-manager_1.0.0_amd64.deb
```

What happens after installation:

- Required dependencies are pulled in automatically through the Debian package.
- The GNOME Shell extension is installed system-wide for all users.
- Each user's daemon runs under that user's systemd `--user` instance and is started by D-Bus
  activation when the extension first contacts it, or manually with:
  `systemctl --user enable --now clipboard-history.service`
- The Python session helper (`cbh-extension-helper`) is launched per user through XDG autostart at
  graphical login.
- Every user has an independent clipboard history database and independent settings.
- On Wayland, a logout and login may be required after installation before GNOME Shell loads the
  extension. A system reboot is **not** required.

Alternative: the Version 1.0.0 release also provides a `clipboard-history-manager-1.0.0-linux-amd64.tar.gz`
bundle containing the release binaries; see [Release Downloads](#release-downloads).

## First Launch and Usage

After installation and a fresh graphical login (or after enabling the extension):

1. **Open the popup** — press `Super+V` (the default toggle shortcut, configurable in preferences).
2. **Open the desktop preferences** — launch "Clipboard History" from the applications menu or run
   `cbh-ui`; settings are also reachable via `gnome-extensions prefs clipboard-history-manager@local`.
3. **Search history** — type in the popup or desktop application search box to filter entries.
4. **Pin / unpin** — pin an entry to keep it forever; unpin to allow it to be pruned by retention or
   cleared. Pinned entries are never removed by clear-history.
5. **Delete an entry** — select an entry and delete it.
6. **Manage history** — clear all unpinned entries, adjust `max-entries`, `retention-days`, privacy
   and excluded apps in the preferences.

Shortcut and actions (popup): Up/Down/PageUp/PageDown navigate, Enter copies, Esc closes, Delete
removes the selected entry, Ctrl+P pins, Ctrl+1…9 quick-select. (Shortcut itself is configurable in
settings; default `Super+V`.)

The desktop application depends on the GNOME extension being enabled to perform clipboard writes.
Closing the application window never stops the daemon.

## Data Storage and Privacy

- **Where the database is stored:**
  `$XDG_DATA_HOME/clipboard-history-manager@local/history.sqlite3`
  When `XDG_DATA_HOME` is unset, this defaults to
  `~/.local/share/clipboard-history-manager@local/history.sqlite3`.
- **User isolation:** the daemon runs as the logged-in user and each user's data directory is
  separate (`0700` directory, `0600` database), so users cannot read each other's history.
- **What is stored:** copied text, timestamps, pin state and entry ordering. Text only; no images or
  other MIME types.
- **Encryption:** the database is **not** encrypted. It is a plaintext SQLite file readable by your
  user.
- **Network:** nothing is sent over the network. Clipboard contents never leave your machine.
- **Spol:** copies made while the daemon is down are spooled and delivered once it is back; a hard
  crash can lose the last few hundred milliseconds of copies, and very large pending queues are
  dropped oldest-first (logged).

Clipboard managers can retain sensitive copied text (passwords, personal data, secrets). Use
private mode or excluded apps if you do not want certain applications recorded.

**Package removal preserves user history.** The maintainer scripts (`prerm`, `postrm`) never touch
the user data directory (`$XDG_DATA_HOME/clipboard-history-manager@local/`), whether the package is
removed or purged. Your history, settings and spool remain intact. If you want to erase your history
manually, delete that directory yourself — this is optional and destructive.

## Development Setup

The project is a Rust workspace with a GNOME Shell extension (GJS) and a Node.js test suite.

### Requirements

- **Rust toolchain:** `cargo` and `rustc` (Rust 1.77+, edition 2021). Install via
  `rustup` if needed.
- **System development packages:** `build-essential`, `libglib2.0-bin`, `sqlite3`
  (the `bundled` SQLite feature compiles SQLite itself, so `libsqlite3-dev` is not strictly needed).
- **Node.js:** required for the test suite (`node --test tests/node/`), Node 20+.
- **GNOME development:** `gnome-shell (>= 45)`, GJS for the extension, and
  `glib-compile-schemas` for validating GSettings schemas.
- **Python/PyGObject:** `python3-gi` for the session helper.

### Build and test commands

Build the Rust workspace:

```bash
cargo build --release --workspace --locked
```

Run the Rust test suite:

```bash
cargo test --workspace --locked
```

Run the Node.js test suite:

```bash
node --test tests/node/
```

Validate GSettings schemas:

```bash
glib-compile-schemas --strict --dry-run schemas/
```

Build the Debian package (from a disposable source copy):

```bash
dpkg-buildpackage -us -uc -b
```

## Project Structure

```
extension.js, prefs.js, lib/, stylesheet.css, schemas/    GNOME Shell extension
metadata.json                                               Extension metadata (GNOME Shell 45–51)
tests/run.js                                                GJS suite (0.1.x data-loss guarantees)
tests/node/*.test.js                                        Node suite (logic, protocol, outbox, spool)
crates/cbh-core                                             Rules: dedupe, pins, limits, retention, search,
                                                            privacy, SQLite persistence, migration, validation
crates/cbh-daemon                                           D-Bus service + systemd/D-Bus activation
crates/cbh-ui                                               Slint desktop application (pure D-Bus client)
cbh-extension-helper                                        Per-user Python session helper
data/                                                       systemd unit, D-Bus activation, desktop entry,
                                                            XDG autostart, icon
debian/                                                     Debian packaging (control, changelog, maintainer scripts, rules)
docs/IPC.md, docs/UI.md                                     API/lifecycle, desktop application
scripts/                                                    End-to-end tests and verification helpers
```

## Troubleshooting

**Extension does not appear**
- `gnome-extensions info clipboard-history-manager@local` — must say ENABLED.
- If not, enable it: `gnome-extensions enable clipboard-history-manager@local`.
- On Wayland, log out and back in after installation; the Shell cannot reload an extension in place.
- Extension logs: `journalctl -b /usr/bin/gnome-shell -o cat | grep clipboard-history`.

**Super+V does not work**
- Confirm the extension is ENABLED (see above).
- Another extension may be grabbing `Super+V`. Check your shortcut settings.
- The toggle shortcut is configurable; default is `<Super>v`.

**Daemon does not start**
- `systemctl --user status clipboard-history.service` — is the user service alive?
- `journalctl --user -u clipboard-history.service -b` — service log (migration, errors).
- Start/enable it: `systemctl --user enable --now clipboard-history.service`.
- The daemon is started per-user; root has no user session, so it is not enabled at package install.

**D-Bus connection problems**
- `busctl --user introspect org.clipboardhistory.Service /org/clipboardhistory/Service`
- `cbh-daemon --status` — read-only JSON status; does not create or modify the database.
- `cbh-ui --probe` — JSON report of every D-Bus call the UI makes.

**First login after package installation**
- A logout/login may be required on Wayland before GNOME Shell loads the extension.
- The extension starts the daemon through D-Bus activation on first contact; no reboot is needed.

**GNOME Extension status**
- `gnome-extensions info clipboard-history-manager@local` — shows enabled/disabled state and version.
- `gnome-extensions prefs clipboard-history-manager@local` — opens preferences; run from a terminal to
  see any errors.

Do not run commands that terminate unrelated processes, and do not stop or restart the daemon unless
you are the logged-in user managing your own session.

## Uninstallation

Remove the Debian package:

```bash
sudo apt remove clipboard-history-manager
```

or to also remove package configuration files:

```bash
sudo apt purge clipboard-history-manager
```

**Package removal is not user-data deletion.** The `prerm` and `postrm` maintainer scripts never
delete the user data directory (`$XDG_DATA_HOME/clipboard-history-manager@local/`). Your clipboard
history, settings and spool are preserved across removal and purge.

If you want to erase your history manually, delete the data directory yourself:

```bash
# Optional and destructive — this permanently deletes your clipboard history.
rm -rf "${XDG_DATA_HOME:-$HOME/.local/share}/clipboard-history-manager@local"
```

Only do this if you are certain you no longer need the history.

## Testing and Validation

The following was validated for Version 1.0.0:

| Check | Result |
|---|---|
| Rust unit tests | `cargo test --workspace --locked` — 88 tests passed, 0 failed (cbh-core: 61, cbh-daemon: 8, cbh-ui: 19) |
| Node.js tests | `node --test tests/node/*.test.js` — 39 tests passed, 0 failed |
| Private D-Bus `GetVersion()` test | Passed — returned `1.0.0` on an isolated bus with a temporary database |
| Private D-Bus `GetStatus()` mock test | Passed — received `'loaded'` from a mock service |
| Isolated D-Bus integration (`dbus-run-session`) | Introspection, `GetVersion` and clean daemon shutdown all passed |
| GSettings schema validation | `glib-compile-schemas --strict --dry-run schemas/` — passed |
| JavaScript syntax | `node --check extension.js lib/protocol.js lib/service.js` — valid |
| Python helper | `python3 -m py_compile cbh-extension-helper` — passed |
| Debian package | Built and inspected; version 1.0.0, architecture amd64 |
| SHA256 verification | `sha256sum -c SHA256SUMS` — both artifacts `OK` |

Notes on scope:
- `cargo fmt --check` was **not completed** because `rustfmt` was not installed in the toolchain; formatting was not verified by the tool.
- Live GNOME Shell / Wayland end-to-end integration testing (extension activation on GNOME Shell 51
  Wayland, Super+V interaction, real notification delivery) **has not** been performed and requires a
  real user session.

## License and Contributions

Clipboard History Manager is licensed under the **MIT License**. The full license text is in
[debian/copyright](debian/copyright) (upstream) and the packaging is under the same terms.

Contributions are welcome. There is no formal contributor policy beyond the existing repository
structure; please open an issue or pull request against the `master` branch and follow the code
style of the surrounding crates. The Rust workspace uses edition 2021 and the locked dependency
tree (`--locked`).

## Release Downloads

Official Version 1.0.0 release assets:

| Asset | Description |
|---|---|
| [clipboard-history-manager_1.0.0_amd64.deb](https://github.com/developer-model/clipboard-history/releases/download/v1.0.0/clipboard-history-manager_1.0.0_amd64.deb) | Debian package (amd64) — recommended installation method |
| [clipboard-history-manager-1.0.0-linux-amd64.tar.gz](https://github.com/developer-model/clipboard-history/releases/download/v1.0.0/clipboard-history-manager-1.0.0-linux-amd64.tar.gz) | Release binary bundle (Linux amd64) |
| [SHA256SUMS](https://github.com/developer-model/clipboard-history/releases/download/v1.0.0/SHA256SUMS) | SHA-256 checksums for the two release artifacts |
| [RELEASE-MANIFEST.md](https://github.com/developer-model/clipboard-history/releases/download/v1.0.0/RELEASE-MANIFEST.md) | Release manifest with build and test results |

Verify downloads with:

```bash
sha256sum -c SHA256SUMS
```
