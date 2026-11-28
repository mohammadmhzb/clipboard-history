#!/usr/bin/env bash
# Builds a distributable extension zip (the Rust service is installed separately by install.sh,
# because extension archives cannot ship binaries).
set -euo pipefail

SRC="$(cd "$(dirname "$0")/.." && pwd)"
OUT="${1:-$SRC/dist}"

command -v gnome-extensions >/dev/null || { echo "gnome-extensions is required (GNOME Shell 45+)"; exit 1; }
mkdir -p "$OUT"
cd "$SRC"
gnome-extensions pack --force \
  --out-dir "$OUT" \
  --extra-source=lib \
  --extra-source=schemas \
  --extra-source=README.md \
  .
echo "Archive written to $OUT"
ls -l "$OUT"
