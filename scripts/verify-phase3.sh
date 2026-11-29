#!/usr/bin/env bash
# Phase 3 verification: builds everything, runs every test, and checks the desktop application's
# client layer headlessly. The GUI itself can only be checked by a human; the checklist is printed
# at the end.
#
# It never modifies history: the API test uses a throw-away database, and the probe only reads.
set -uo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(dirname "$HERE")"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/clipboard-history-manager@local"
DB="$DATA_DIR/history.sqlite3"
UI_BIN="${XDG_BIN_HOME:-$HOME/.local/bin}/cbh-ui"
DESKTOP_FILE="${XDG_DATA_HOME:-$HOME/.local/share}/applications/cbh-ui.desktop"
ICON_FILE="${XDG_DATA_HOME:-$HOME/.local/share}/icons/hicolor/scalable/apps/cbh-ui.svg"

PASS=0
FAIL=0
SKIP=0
section() { printf '\n== %s ==\n' "$1"; }
ok() { PASS=$((PASS + 1)); printf 'PASS  %s\n' "$1"; }
bad() { FAIL=$((FAIL + 1)); printf 'FAIL  %s\n' "$1"; }
skip() { SKIP=$((SKIP + 1)); printf 'SKIP  %s\n' "$1"; }
result() { if [ "$1" -eq 0 ]; then ok "$2"; else bad "$2"; fi; }

capture() {
  local label="$1" dir="$2"
  shift 2
  local out status
  out="$( cd "$dir" && "$@" 2>&1 )"
  status=$?
  printf '%s\n' "$out" | tail -n 15 | sed 's/^/  /'
  result "$status" "$label"
}

section "Environment"
echo "  GNOME Shell : $(gnome-shell --version 2>/dev/null || echo 'not found')"
echo "  Session     : ${XDG_SESSION_TYPE:-unknown} (${XDG_CURRENT_DESKTOP:-unknown})"
echo "  Rust        : $(cargo --version 2>/dev/null || echo 'not installed')"
echo "  node        : $(node --version 2>/dev/null || echo 'not installed')"
echo "  desktop app : $UI_BIN"

section "Build (workspace)"
if command -v cargo >/dev/null; then
  capture "cargo build --workspace" "$ROOT" cargo build --release --workspace
else
  skip "cargo is not installed"
fi

section "Tests"
if command -v cargo >/dev/null; then
  capture "cargo test --workspace" "$ROOT" cargo test --workspace
else
  skip "cargo is not installed"
fi
if command -v gjs >/dev/null; then
  capture "gjs -m tests/run.js" "$ROOT" gjs -m tests/run.js
else
  skip "gjs is not installed"
fi
if command -v node >/dev/null; then
  for file in "$ROOT"/tests/node/*.test.js; do
    capture "node $(basename "$file")" "$ROOT" node "tests/node/$(basename "$file")"
  done
else
  skip "node is not installed"
fi

section "Daemon API (isolated bus, throw-away database)"
SMOKE_OUT="$(bash "$HERE/api-smoke.sh" "$ROOT/target/release/cbh-daemon" 2>&1)"
SMOKE_STATUS=$?
printf '%s\n' "$SMOKE_OUT" | tail -n 40 | sed 's/^/  /'
result "$SMOKE_STATUS" "isolated D-Bus end-to-end test"

section "Desktop application client (headless probe)"
if command -v python3 >/dev/null && [ -x "$UI_BIN" ]; then
  DB_SHA_BEFORE=""
  if [ -f "$DB" ]; then DB_SHA_BEFORE="$(sha256sum "$DB" | cut -d' ' -f1)"; fi

  PROBE="$(cd "$ROOT" && "$UI_BIN" --probe 2>/tmp/cbh-ui-probe.err)"
  PROBE_STATUS=$?
  if [ "$PROBE_STATUS" -eq 0 ] && [ -n "$PROBE" ]; then
    echo "$PROBE" | head -n 30 | sed 's/^/  /'
    ok "cbh-ui --probe reached the service"
    if printf '%s' "$PROBE" | python3 -c '
import json, sys
data = json.load(sys.stdin)
assert data["ok"] is True
assert isinstance(data["stats"]["entries"], int)
assert isinstance(data["recent"], list)
assert "monitoringEnabled" in data["settings"]
assert "theme" in data["uiSettings"]
'; then
      ok "the probe returned stats, history, core settings and UI settings"
    else
      bad "the probe payload is missing expected fields"
    fi
  else
    bad "cbh-ui --probe failed"
    sed 's/^/  /' /tmp/cbh-ui-probe.err 2>/dev/null | tail -n 10
  fi

  if [ -f "$DB" ] && [ -n "$DB_SHA_BEFORE" ]; then
    DB_SHA_AFTER="$(sha256sum "$DB" | cut -d' ' -f1)"
    if [ "$DB_SHA_BEFORE" = "$DB_SHA_AFTER" ]; then
      ok "the desktop application did not modify the database"
    else
      skip "the database changed during the probe (the service may have written to it)"
    fi
  fi

  # The UI must not create its own storage.
  EXTRA_DB="$(find "$DATA_DIR" -maxdepth 1 -type f \( -name '*.db' -o -name '*.sqlite' -o -name '*.sqlite3' \) ! -name 'history.sqlite3' 2>/dev/null)"
  if [ -z "$EXTRA_DB" ]; then
    ok "no second database was created"
  else
    bad "unexpected database files: $EXTRA_DB"
  fi
else
  skip "cbh-ui is not installed or python3 is missing"
fi

section "Desktop integration"
if [ -f "$DESKTOP_FILE" ]; then
  ok "desktop entry installed at $DESKTOP_FILE"
  if grep -q '^Exec=' "$DESKTOP_FILE"; then ok "the desktop entry has an Exec line"; else bad "no Exec line"; fi
  if command -v desktop-file-validate >/dev/null; then
    desktop-file-validate "$DESKTOP_FILE" && ok "desktop-file-validate accepts the entry" || bad "desktop-file-validate reported problems"
  else
    skip "desktop-file-validate is not installed"
  fi
else
  bad "no desktop entry (run ./install.sh)"
fi
if [ -f "$ICON_FILE" ]; then ok "icon installed at $ICON_FILE"; else bad "the application icon is missing"; fi
if [ -f "${XDG_CONFIG_HOME:-$HOME/.config}/autostart/cbh-ui.desktop" ]; then
  echo "  launch-at-login is enabled (autostart entry present)"
else
  echo "  launch-at-login is disabled (no autostart entry)"
fi

section "Manual checks (a human has to do these)"
cat <<'CHECKLIST'
  [ ] Open "Clipboard History" from the applications menu; the window appears
  [ ] Dashboard numbers match the database (compare with: sqlite3 DB 'select count(*) from entries')
  [ ] Copy text in another app while the window is open -> history updates without pressing Refresh
  [ ] Search narrows the list; clearing the search restores it
  [ ] Pin/unpin, delete, and "Clear history" (confirmation dialog) behave as expected
  [ ] Copy from the window, then paste in a text editor: the content is on the clipboard
  [ ] Settings: change maximum entries, retention, max length -> values persist after restart
  [ ] Privacy: toggle monitoring/private mode/password hints/excluded apps -> daemon reflects them
  [ ] Appearance: switch Light/Dark/System and restart -> choice persists
  [ ] Shortcut: change it, check `gnome-extensions prefs` shows the same value, then use it
  [ ] Launch at login: enable, log out/in -> application starts hidden; launching it shows the window
  [ ] Close the window (Quit) -> the daemon keeps running, Super+V still works
  [ ] "Hide window" in Settings -> the window disappears, the process stays; launching again shows it
  [ ] systemctl --user restart clipboard-history.service -> banner appears, then reconnects
  [ ] Start the application twice -> a single window is focused, no second instance
  [ ] Keyboard in History: Up/Down move the selection, Enter copies, Space pins, Delete removes
  [ ] Persian and mixed Persian/English entries render right-aligned and unbroken
  [ ] Empty states appear for no history and for a search without matches
  [ ] Take screenshots: scripts/screenshot-ui.sh screenshots/
CHECKLIST

printf '\nSummary: %d passed, %d failed, %d skipped\n' "$PASS" "$FAIL" "$SKIP"
[ "$FAIL" -eq 0 ]
