#!/usr/bin/env bash
# Installs Clipboard History for the current user: the Rust service (systemd user unit + D-Bus
# activation) and the GNOME Shell extension. No system files are touched.
#
# Usage: ./install.sh [--extension-only]
set -euo pipefail

UUID="clipboard-history-manager@local"
SRC="$(cd "$(dirname "$0")" && pwd)"
DEST="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/$UUID"
BIN_DIR="${XDG_BIN_HOME:-$HOME/.local/bin}"
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
DBUS_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/dbus-1/services"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/$UUID"
EXTENSION_ONLY=0

if [ "${1:-}" = "--extension-only" ]; then
  EXTENSION_ONLY=1
fi

command -v glib-compile-schemas >/dev/null || { echo "Missing glib-compile-schemas (sudo apt install libglib2.0-bin)"; exit 1; }

if [ "$EXTENSION_ONLY" -eq 0 ]; then
  if ! command -v cargo >/dev/null; then
    cat <<'MSG'
The Rust background service needs a toolchain:
    sudo apt install build-essential curl
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
    source "$HOME/.cargo/env"
Then run ./install.sh again (or ./install.sh --extension-only to install just the extension).
MSG
    exit 1
  fi

  echo "Building cbh-daemon (release)…"
  cargo build --release --manifest-path "$SRC/Cargo.toml" -p cbh-daemon
  install -Dm755 "$SRC/target/release/cbh-daemon" "$BIN_DIR/cbh-daemon"

  mkdir -p "$UNIT_DIR" "$DBUS_DIR"
  sed "s|@BIN@|$BIN_DIR/cbh-daemon|g" "$SRC/data/clipboard-history.service" \
    > "$UNIT_DIR/clipboard-history.service"
  sed "s|@BIN@|$BIN_DIR/cbh-daemon|g" "$SRC/data/org.clipboardhistory.Service.service" \
    > "$DBUS_DIR/org.clipboardhistory.Service.service"

  if command -v systemctl >/dev/null; then
    systemctl --user daemon-reload || true
    systemctl --user enable clipboard-history.service || true
    systemctl --user restart clipboard-history.service || true
  fi
fi

mkdir -p "$DEST"
cp -r "$SRC/metadata.json" "$SRC/extension.js" "$SRC/prefs.js" "$SRC/stylesheet.css" \
      "$SRC/lib" "$SRC/schemas" "$DEST/"
glib-compile-schemas "$DEST/schemas"

if [ "$EXTENSION_ONLY" -eq 0 ] && [ -x "$BIN_DIR/cbh-daemon" ]; then
  # Migration reads history.json and never writes to it, so running this repeatedly is safe.
  echo
  "$BIN_DIR/cbh-daemon" --migrate || true
  echo "Service status:"
  "$BIN_DIR/cbh-daemon" --status || true
fi

echo
echo "GNOME Shell: $(gnome-shell --version 2>/dev/null || echo 'not found')  Session: ${XDG_SESSION_TYPE:-unknown}"
if command -v gnome-extensions >/dev/null; then
  gnome-extensions enable "$UUID" 2>/dev/null || echo "Not enabled yet (see below)."
fi

cat <<MSG

Installed:
  service    $BIN_DIR/cbh-daemon   (systemd user unit: clipboard-history.service)
  extension  $DEST
  data       $DATA_DIR   (history.sqlite3; history.json is kept untouched)

On Wayland GNOME Shell cannot restart in place: LOG OUT and log back in, then run:
    gnome-extensions enable $UUID
Settings:  gnome-extensions prefs $UUID
Verify:    scripts/verify-phase2.sh
MSG
