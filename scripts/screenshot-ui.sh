#!/usr/bin/env bash
# Captures the three main screens of the running application into ./screenshots.
#
# Wayland: needs grim (sudo apt install grim). X11: falls back to gnome-screenshot.
# This is a developer convenience, not part of the application.
set -uo pipefail

OUT="${1:-$PWD/screenshots}"
mkdir -p "$OUT"

capture() {
  if command -v grim >/dev/null; then
    grim "$1"
  elif command -v gnome-screenshot >/dev/null; then
    gnome-screenshot -f "$1"
  else
    echo "Install grim (Wayland) or gnome-screenshot, or take the screenshot manually." >&2
    return 1
  fi
}

echo "Start cbh-ui first (desktop entry or scripts/run-ui.sh)."
for screen in dashboard history settings; do
  printf 'Show the %s screen in the window, then press Enter… ' "$screen"
  read -r _
  if capture "$OUT/$screen.png"; then
    echo "saved $OUT/$screen.png"
  else
    exit 1
  fi
done
echo "Done. Files are in $OUT"
