#!/usr/bin/env bash
set -euo pipefail
UUID="clipboard-history-manager@local"
DEST="$HOME/.local/share/gnome-shell/extensions/$UUID"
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
rm -rf "$DEST"
echo "Removed $DEST"
echo "History file kept at: ${XDG_DATA_HOME:-$HOME/.local/share}/$UUID/history.json  (delete it manually to erase all history)"
