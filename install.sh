#!/usr/bin/env bash
# Installs for the current user only. No system files are touched.
set -euo pipefail
UUID="clipboard-history-manager@local"
SRC="$(cd "$(dirname "$0")" && pwd)"
DEST="$HOME/.local/share/gnome-shell/extensions/$UUID"

command -v glib-compile-schemas >/dev/null || { echo "Missing glib-compile-schemas (apt install libglib2.0-bin)"; exit 1; }

echo "GNOME Shell: $(gnome-shell --version 2>/dev/null || echo 'not found')  Session: ${XDG_SESSION_TYPE:-unknown}"
mkdir -p "$DEST"
cp -r "$SRC/metadata.json" "$SRC/extension.js" "$SRC/prefs.js" "$SRC/stylesheet.css" "$SRC/lib" "$SRC/schemas" "$DEST/"
glib-compile-schemas "$DEST/schemas"

if command -v gnome-extensions >/dev/null; then
  if gnome-extensions enable "$UUID" 2>/dev/null; then echo "Enabled."; else echo "Not enabled yet."; fi
fi
cat <<MSG

Installed to $DEST
On Wayland GNOME Shell cannot be restarted in place: LOG OUT and log back in, then run:
    gnome-extensions enable $UUID
Settings:  gnome-extensions prefs $UUID
MSG
