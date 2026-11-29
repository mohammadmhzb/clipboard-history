#!/usr/bin/env bash
# Development helper: run the desktop application out of the workspace.
#
# It starts the background service if it is not running (the application is a client, so it needs
# one), then runs `cargo run`. Nothing is installed.
set -euo pipefail

SRC="$(cd "$(dirname "$0")/.." && pwd)"

if command -v systemctl >/dev/null && systemctl --user is-active --quiet clipboard-history.service; then
  echo "background service: running"
else
  echo "background service: not running"
  if command -v systemctl >/dev/null; then
    systemctl --user start clipboard-history.service 2>/dev/null && echo "started clipboard-history.service" || true
  fi
  if ! command -v cbh-daemon >/dev/null && [ ! -x "$SRC/target/release/cbh-daemon" ]; then
    echo "Build it first: cargo build --workspace"
  fi
fi

exec cargo run --manifest-path "$SRC/Cargo.toml" -p cbh-ui -- "$@"
