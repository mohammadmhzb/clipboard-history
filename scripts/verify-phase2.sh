#!/usr/bin/env bash
# Phase 2 verification for Clipboard History. It never modifies your history: the API test runs on
# a private bus with a temporary database.
#
# Usage: scripts/verify-phase2.sh
set -uo pipefail

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(dirname "$HERE")"
UUID="clipboard-history-manager@local"
DATA_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/clipboard-history-manager@local"
DB="$DATA_DIR/history.sqlite3"
EXT_DIR="${XDG_DATA_HOME:-$HOME/.local/share}/gnome-shell/extensions/$UUID"

PASS=0
FAIL=0
SKIP=0
BIN="${XDG_BIN_HOME:-$HOME/.local/bin}/cbh-daemon"
if [ ! -x "$BIN" ]; then
  BIN="$ROOT/target/release/cbh-daemon"
fi
SPOOL="${XDG_CACHE_HOME:-$HOME/.cache}/clipboard-history-manager@local/outbox.v1.json"
section() { printf '\n== %s ==\n' "$1"; }
ok() { PASS=$((PASS + 1)); printf 'PASS  %s\n' "$1"; }
bad() { FAIL=$((FAIL + 1)); printf 'FAIL  %s\n' "$1"; }
skip() { SKIP=$((SKIP + 1)); printf 'SKIP  %s\n' "$1"; }
result() { if [ "$1" -eq 0 ]; then ok "$2"; else bad "$2"; fi; }
call() { python3 "$HERE/dbus-call.py" "$@" 2>/dev/null; }

# Runs a command in a directory, shows the tail of its output and records pass/fail.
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
echo "  gjs         : $(gjs --version 2>/dev/null || echo 'not installed')"
echo "  node        : $(node --version 2>/dev/null || echo 'not installed')"
echo "  Database    : $DB"

section "Rust unit tests"
if command -v cargo >/dev/null; then
  capture "cargo test --workspace" "$ROOT" cargo test --workspace
else
  skip "cargo is not installed"
fi

section "Extension unit tests (gjs)"
if command -v gjs >/dev/null; then
  capture "gjs -m tests/run.js" "$ROOT" gjs -m tests/run.js
else
  skip "gjs is not installed"
fi

section "JavaScript unit tests (node)"
if command -v node >/dev/null; then
  for file in "$ROOT"/tests/node/*.test.js; do
    capture "node $(basename "$file")" "$ROOT" node "tests/node/$(basename "$file")"
  done
else
  skip "node is not installed"
fi

section "Build"
if command -v cargo >/dev/null; then
  capture "cargo build --workspace" "$ROOT" cargo build --release --workspace
else
  skip "cargo is not installed"
fi

section "D-Bus API on an isolated bus (throw-away database)"
SMOKE_OUT="$(bash "$HERE/api-smoke.sh" "$ROOT/target/release/cbh-daemon" 2>&1)"
SMOKE_STATUS=$?
printf '%s\n' "$SMOKE_OUT" | sed 's/^/  /'
result "$SMOKE_STATUS" "isolated D-Bus end-to-end test"

section "Installed service"
if command -v systemctl >/dev/null; then
  systemctl --user is-active --quiet clipboard-history.service
  result "$?" "clipboard-history.service is active"
  systemctl --user is-enabled --quiet clipboard-history.service
  result "$?" "clipboard-history.service is enabled at login"
else
  skip "systemctl is not available"
fi

if command -v python3 >/dev/null; then
  STATUS="$(call Status)"
  if [ -n "$STATUS" ]; then
    echo "  $STATUS"
    ok "the running service answers Status()"
    case "$STATUS" in
      *'"healthy":true'*) ok "the running service reports healthy storage" ;;
      *'"healthy":false'*) bad "the running service reports a storage problem (see the note above)" ;;
      *) skip "the service does not report a health flag" ;;
    esac
    if command -v gdbus >/dev/null; then
      XML="$(gdbus introspect --session --dest org.clipboardhistory.Service \
        --object-path /org/clipboardhistory/Service --xml 2>/dev/null)"
      case "$XML" in
        *'<signal name="Changed"'*) ok "the service publishes the Changed signal" ;;
        *) bad "the Changed signal is missing from the interface" ;;
      esac
      case "$XML" in
        *'<signal name="CopyRequested"'*) ok "the service publishes the CopyRequested signal" ;;
        *) bad "the CopyRequested signal is missing from the interface" ;;
      esac
    fi
  else
    skip "the service is not reachable on the session bus (log out/in after installing)"
  fi
else
  skip "python3-gi is required to query the running service"
fi

if [ -f "$DB" ]; then
  ok "the SQLite database exists at $DB"
  if command -v sqlite3 >/dev/null; then
    COUNT="$(sqlite3 "$DB" 'select count(*) from entries;' 2>/dev/null)"
    echo "  entries in SQLite: ${COUNT:-unknown}"
    case "$COUNT" in
      ''|*[!0-9]*) bad "sqlite3 could not read the entries table" ;;
      *) ok "the entries table is readable ($COUNT rows)" ;;
    esac
  else
    skip "sqlite3 is not installed (sudo apt install sqlite3)"
  fi
else
  bad "no SQLite database yet (copy something with the extension enabled)"
fi

section "Status command is read-only"
SERVICE_ACTIVE=0
if command -v systemctl >/dev/null && systemctl --user is-active --quiet clipboard-history.service; then
  SERVICE_ACTIVE=1
fi
if [ -x "$BIN" ]; then
  if [ -f "$DB" ]; then
    CLI_STATUS="$("$BIN" --status 2>/dev/null)"
    echo "  $CLI_STATUS"
    case "$CLI_STATUS" in
      *'"readOnly":true'*) ok "--status declares itself read-only" ;;
      *) bad "--status did not mark its output as read-only" ;;
    esac
    if [ "$SERVICE_ACTIVE" -eq 1 ]; then
      echo "  the service is running; api-smoke.sh already proves non-mutation on a private bus"
      skip "hash comparison skipped while the service may be writing"
    else
      DB_SHA_BEFORE="$(sha256sum "$DB" | cut -d' ' -f1)"
      "$BIN" --status >/dev/null 2>&1
      DB_SHA_AFTER="$(sha256sum "$DB" | cut -d' ' -f1)"
      if [ "$DB_SHA_BEFORE" = "$DB_SHA_AFTER" ]; then
        ok "--status did not modify the database"
      else
        bad "--status modified the database"
      fi
    fi
  else
    skip "no database yet to test --status against"
  fi
  ABSENT_MARKER="${TMPDIR:-/tmp}/cbh-absent-$$.sqlite3"
  rm -f "$ABSENT_MARKER"
  "$BIN" --status --db "$ABSENT_MARKER" >/dev/null 2>&1
  if [ ! -e "$ABSENT_MARKER" ]; then
    ok "--status does not create a database that does not exist"
  else
    bad "--status created a database it was only asked to describe"
    rm -f "$ABSENT_MARKER"
  fi
else
  skip "cbh-daemon is not built or installed"
fi

if [ -f "$SPOOL" ]; then
  echo "  pending copies from an earlier session are spooled at $SPOOL"
else
  echo "  no spooled copies (expected when everything was delivered)"
fi

section "Extension state"
if command -v gnome-extensions >/dev/null; then
  INFO="$(gnome-extensions info "$UUID" 2>/dev/null)"
  case "$INFO" in
    *"State: ENABLED"*) ok "the extension is enabled" ;;
    *) bad "the extension is not enabled (gnome-extensions enable $UUID, then log out/in on Wayland)" ;;
  esac
fi
if [ -d "$EXT_DIR" ]; then ok "the extension is installed in $EXT_DIR"; else bad "the extension is not installed"; fi
if [ -f "$EXT_DIR/schemas/gschemas.compiled" ]; then ok "the GSettings schema is compiled"; else bad "gschemas.compiled is missing"; fi

section "Logs"
if command -v journalctl >/dev/null; then
  ERRORS="$(journalctl --user -u clipboard-history.service -b --no-pager 2>/dev/null | grep -iE 'error|panic' | head -n 5)"
  if [ -n "$ERRORS" ]; then
    bad "the service log contains errors:"
    printf '      %s\n' "$ERRORS"
  else
    ok "no errors in the service log"
  fi
  SHELL_ERRORS="$(journalctl -b /usr/bin/gnome-shell -o cat 2>/dev/null | grep -i 'clipboard-history' | grep -iE 'error|warning' | head -n 5)"
  if [ -n "$SHELL_ERRORS" ]; then
    bad "the shell log contains clipboard-history errors:"
    printf '      %s\n' "$SHELL_ERRORS"
  else
    ok "no clipboard-history errors in the shell log"
  fi
else
  skip "journalctl is not available"
fi

section "Manual checks (a human has to do these)"
cat <<'CHECKLIST'
  [ ] Copy text in two different apps (include Persian) -> Super+V shows both, newest first
  [ ] Copy the same text twice -> one entry only, not duplicated
  [ ] Up/Down/PageUp/PageDown move the selection, Enter copies, Esc and outside-click close
  [ ] Ctrl+F focuses search, typing filters, the highlighted match is visible
  [ ] Ctrl+P pins, the entry appears under "Pinned", and it survives a reboot
  [ ] Delete removes an entry; "Clear all" keeps pinned entries
  [ ] Private mode on -> copy -> nothing recorded; turn it off again
  [ ] Add an excluded app id -> copying in that app records nothing
  [ ] systemctl --user restart clipboard-history.service -> history is still there, new copies work
  [ ] kill -9 $(pgrep -f cbh-daemon) then copy -> popup shows "Service unavailable", and within a
      few seconds the copy appears (the outbox retried it)
  [ ] Log out and back in (Wayland) -> history intact, Super+V works
  [ ] gnome-extensions disable clipboard-history-manager@local -> Super+V opens GNOME notifications again
CHECKLIST

printf '\nSummary: %d passed, %d failed, %d skipped\n' "$PASS" "$FAIL" "$SKIP"
[ "$FAIL" -eq 0 ]
