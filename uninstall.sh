#!/usr/bin/env bash
# Removes the extension and the background service. Your history is kept.
set -euo pipefail

UUID="clipboard-history-manager@local"
DEST="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/$UUID"
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
DBUS_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/dbus-1/services"
APPS_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
ICON_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps"
BIN="${XDG_BIN_HOME:-$HOME/.local/bin}/cbh-daemon"
UI_BIN="${XDG_BIN_HOME:-$HOME/.local/bin}/cbh-ui"
AUTOSTART="${XDG_CONFIG_HOME:-$HOME/.config}/autostart/cbh-ui.desktop"
SCHEMA="org.gnome.shell.extensions.clipboard-history-manager"

# Disabling lets the extension give Super+V back to GNOME's notification list.
gnome-extensions disable "$UUID" 2>/dev/null || true
if [ -d "$DEST/schemas" ]; then
  B="$(gsettings --schemadir "$DEST/schemas" get $SCHEMA conflict-backup 2>/dev/null || echo "'{}'")"
  if [ "$B" != "'{}'" ] && [ "$B" != "''" ]; then
    echo "Restoring GNOME's default notification-list shortcut."
    gsettings reset org.gnome.shell.keybindings toggle-message-tray || true
  fi
fi

if command -v systemctl >/dev/null; then
  systemctl --user disable --now clipboard-history.service 2>/dev/null || true
fi
rm -f "$UNIT_DIR/clipboard-history.service" "$DBUS_DIR/org.clipboardhistory.Service.service" \
      "$BIN" "$UI_BIN" "$APPS_DIR/cbh-ui.desktop" "$ICON_DIR/cbh-ui.svg" "$AUTOSTART"
if command -v systemctl >/dev/null; then
  systemctl --user daemon-reload 2>/dev/null || true
fi
if command -v update-desktop-database >/dev/null; then
  update-desktop-database "$APPS_DIR" 2>/dev/null || true
fi

if [ -n "$DEST" ] && [ -d "$DEST" ]; then
  rm -rf "$DEST"
  echo "Removed $DEST"
fi
echo "Removed the background service and the desktop application."
echo "History kept at: ${XDG_DATA_HOME:-$HOME/.local/share}/$UUID/ (history.sqlite3 and history.json)."
echo "Delete that folder manually to erase all history."
