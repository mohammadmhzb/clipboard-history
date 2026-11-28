# Clipboard History (GNOME Shell extension)

Super+V clipboard history for GNOME on Wayland (X11 too): search, pin, keyboard navigation, privacy controls.
Text only. Everything stays on your machine.

> **Status: v0.1, not yet verified inside a live GNOME Shell.**
> Unit tests (history, search, privacy rules, storage, recovery) pass under real `gjs`. The Shell-bound parts
> (monitor, popup, shortcut, prefs) have been syntax-checked only. See "Verify on your machine" below, and
> please report what breaks: GNOME Shell APIs shift between releases and I could not run Shell where this was written.

## Install
```bash
./install.sh
# Wayland: log out and back in (Shell cannot restart in place), then:
gnome-extensions enable clipboard-history-manager@local
gnome-extensions prefs  clipboard-history-manager@local
```
Uninstall: `./uninstall.sh` (your history file is kept; delete `~/.local/share/clipboard-history-manager@local/history.json` to erase it).
Targets GNOME Shell 45–50 (ES-module extensions). Older versions are not supported.

## Architecture (and why)
A Shell extension alone is sufficient: no helper process, no extra service, no Electron/Python.
GNOME Shell *is* the Wayland compositor, so it is the one process allowed to observe clipboard ownership and read it
regardless of which app has focus. A normal Wayland client cannot do that (it can only read the clipboard while focused,
which is why polling-based tools fail on Wayland).

| Module | Role |
|---|---|
| `lib/monitor.js` ClipboardMonitor | `global.display.get_selection()` `owner-changed` signal (event-driven, zero polling) -> `St.Clipboard.get_text` |
| `lib/history.js` ClipboardHistory | pure logic: dedupe, limits, retention, pins, load validation |
| `lib/storage.js` HistoryStorage | JSON in `~/.local/share/<uuid>/history.json`, mode 0600, atomic async writes, corrupt-file quarantine |
| `lib/popup.js` ClipboardPopup | St widgets, modal grab, keyboard handling; built per opening, destroyed on close |
| `lib/search.js` SearchController | case-insensitive filter, highlighting, debounce |
| `lib/privacy.js` PrivacyManager | pause / private mode / password-manager hint / excluded apps |
| `lib/shortcut.js` KeyboardShortcutManager | `Main.wm.addKeybinding` + conflict handling |
| `prefs.js` + GSettings schema | settings (Adw/GTK4) |

## What works, and the honest limits
- **Detecting copies**: reliable via `owner-changed`. Text only; images/other MIME types are deliberately not captured.
- **Restoring**: selecting an entry sets the clipboard and closes the popup; you press Ctrl+V. This is the guaranteed behaviour.
- **Auto-paste**: GNOME has no supported "paste into previously focused app" API. An *opt-in, off-by-default, experimental*
  setting sends Ctrl+V through the compositor's own virtual keyboard (no uinput/xdotool). Terminals need Ctrl+Shift+V and won't paste.
- **Super+V conflict**: GNOME binds Super+V to the notification list. While enabled, the extension removes that accelerator from
  `org.gnome.shell.keybindings` and restores the original value on disable (backup stored in `conflict-backup`). This edits your
  user dconf settings only, and is reversible. Or choose another shortcut in settings.
- **Launch at login**: an enabled extension is loaded by GNOME at login; there is no separate toggle.
- **Sensitive data**: only password managers that flag secrets with the `x-kde-passwordManagerHint` MIME type are skipped
  (checked before the text is read). There is no general secret detection. Use Private mode or pause for everything else.
- **Excluded apps**: best effort. Wayland doesn't reveal who owns the selection, so the *focused window* at copy time is matched.
- **Storage**: plaintext JSON, readable only by your user. Not encrypted.
- **Not implemented**: export/import (optional in the spec), image support.
- **Rendering**: up to 100 recent rows are drawn at once; search always covers the full history.

## Keys
Up/Down/PageUp/PageDown navigate, Enter copies, Esc closes, Ctrl+F focus search, Ctrl+Backspace clear search,
Delete removes the selected entry (when the search box is empty; Ctrl+Delete always), Ctrl+P pin, Ctrl+1..9 quick select.

## Verify on your machine
```bash
gjs -m tests/run.js                                   # logic tests
journalctl -f -o cat /usr/bin/gnome-shell             # watch for errors while testing
dbus-run-session -- gnome-shell --nested --wayland    # (GNOME <49) try without logging out; newer: gnome-shell --devkit
```
Manual checklist: copy text in 2-3 apps (incl. Persian); Super+V opens/toggles; search; pin then reboot; Private mode then copy;
KeePassXC copy is skipped; Escape and outside-click close; after disable, Super+V opens GNOME's notification list again.

## Troubleshooting
- *Extension not listed after install*: on Wayland log out/in.
- *Super+V does nothing*: `gnome-extensions info clipboard-history-manager@local` (state must be ENABLED); check the journal command above;
  check no other extension grabs Super+V.
- *Super+V no longer opens notifications after removing the extension*: `gsettings reset org.gnome.shell.keybindings toggle-message-tray`.
- *History empty after update*: a corrupt file is moved to `history.json.corrupt`.
- *Settings window errors*: `gnome-extensions prefs ...` from a terminal prints them.
