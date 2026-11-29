#!/usr/bin/env bash
# End-to-end test of the D-Bus API on a private session bus with a throw-away database and a
# throw-away legacy JSON file. Your real history is never read or written by this script.
#
# Usage: scripts/api-smoke.sh [path-to-cbh-daemon]
set -uo pipefail

if [ -z "${CBH_IN_PRIVATE_BUS:-}" ]; then
  command -v dbus-run-session >/dev/null || { echo "dbus-run-session not found (sudo apt install dbus)"; exit 1; }
  exec dbus-run-session -- env CBH_IN_PRIVATE_BUS=1 bash "$0" "$@"
fi

HERE="$(cd "$(dirname "$0")" && pwd)"
ROOT="$(dirname "$HERE")"
BIN="${1:-${CBH_BIN:-}}"
if [ -z "$BIN" ]; then
  BIN="$(command -v cbh-daemon || true)"
fi
if [ -z "$BIN" ]; then
  BIN="$ROOT/target/release/cbh-daemon"
fi
[ -x "$BIN" ] || { echo "cbh-daemon not found; build it first: cargo build --release"; exit 1; }
command -v python3 >/dev/null || { echo "python3 is required"; exit 1; }

PASS=0
FAIL=0
ok() { PASS=$((PASS + 1)); printf '  PASS  %s\n' "$1"; }
bad() { FAIL=$((FAIL + 1)); printf '  FAIL  %s\n' "$1"; }
skip() { printf '  SKIP  %s\n' "$1"; }
expect_eq() { if [ "$2" = "$3" ]; then ok "$1"; else bad "$1 (expected [$3], got [$2])"; fi; }
expect_contains() { case "$2" in *"$3"*) ok "$1" ;; *) bad "$1 (expected to contain [$3], got [$2])" ;; esac; }
call() { python3 "$HERE/dbus-call.py" "$@" 2>/dev/null; }
json_len() { python3 -c 'import json,sys; print(len(json.loads(sys.stdin.read() or "[]")))'; }
entry_id() { python3 -c 'import json,sys
data = json.load(sys.stdin)
print(next((e["id"] for e in data if e["text"] == sys.argv[1]), ""))' "$1"; }

TMP="$(mktemp -d)"
DB="$TMP/history.sqlite3"
LEGACY="$TMP/history.json"
LOG="$TMP/daemon.log"
PID=""

cleanup() {
  if [ -n "$PID" ]; then
    kill "$PID" 2>/dev/null
    wait "$PID" 2>/dev/null
  fi
  rm -rf "$TMP"
}
trap cleanup EXIT

# Keep the single-instance lock away from the real service.
export XDG_RUNTIME_DIR="$TMP/run"
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"

# Safety: this test must never work outside its own temporary directory.
for path in "$DB" "$LEGACY"; do
  case "$path" in
    "$TMP"/*) ;;
    *) echo "refusing to run: $path is outside $TMP"; exit 1 ;;
  esac
done

start() {
  "$BIN" --db "$DB" --legacy-json "$LEGACY" >>"$LOG" 2>&1 &
  PID=$!
  for _ in $(seq 1 100); do
    if [ -n "$(call Ping)" ]; then return 0; fi
    sleep 0.1
  done
  echo "  FAIL  the daemon did not start; log follows:"
  sed 's/^/        /' "$LOG"
  return 1
}

stop() {
  if [ -n "$PID" ]; then
    kill -TERM "$PID" 2>/dev/null
    wait "$PID" 2>/dev/null
    PID=""
  fi
}

echo "Isolated D-Bus smoke test"
echo "  binary: $BIN"
echo

# --status must be read-only. Checked before anything else so even a first run is safe.
ABSENT="$TMP/absent.sqlite3"
STATUS_ABSENT="$("$BIN" --status --db "$ABSENT" 2>/dev/null)"
expect_contains "--status reports a missing database as unavailable" "$STATUS_ABSENT" '"available":false'
expect_contains "--status marks its output as read-only" "$STATUS_ABSENT" '"readOnly":true'
if [ ! -e "$ABSENT" ]; then
  ok "--status did not create the missing database"
else
  bad "--status created the database it was only asked to describe"
fi

start || exit 1

STATUS="$(call Status)"
expect_contains "Status() reports the API version" "$STATUS" '"protocol"'
expect_contains "Status() reports the database in use" "$STATUS" "$DB"

# Signals must be discoverable, not only emittable.
if command -v gdbus >/dev/null; then
  XML="$(gdbus introspect --session --dest org.clipboardhistory.Service \
    --object-path /org/clipboardhistory/Service --xml 2>/dev/null)"
  case "$XML" in
    *'<signal name="Changed"'*) ok "Changed is declared in the introspection data" ;;
    *) bad "Changed is missing from the introspection data" ;;
  esac
  case "$XML" in
    *'<signal name="CopyRequested"'*) ok "CopyRequested is declared in the introspection data" ;;
    *) bad "CopyRequested is missing from the introspection data" ;;
  esac
else
  skip "gdbus is not installed; cannot introspect"
fi

ADD="$(call Add '(sssasas)' '["verify-alpha","evt-1","",[],[]]')"
expect_contains "Add() stores new text" "$ADD" '"accepted":true'

LIST="$(call List '(u)' '[50]')"
expect_contains "List() returns the new entry" "$LIST" 'verify-alpha'

if command -v sqlite3 >/dev/null; then
  ROW="$(sqlite3 "$DB" "select text from entries where text = 'verify-alpha';" 2>/dev/null)"
  expect_eq "The entry is really in SQLite" "$ROW" "verify-alpha"
  MODE="$(sqlite3 "$DB" "pragma journal_mode;" 2>/dev/null)"
  expect_eq "SQLite runs in WAL mode" "$MODE" "wal"
else
  skip "sqlite3 not installed; skipping direct database inspection"
fi

DUP="$(call Add '(sssasas)' '["verify-alpha","evt-2","",[],[]]')"
expect_contains "Copying the same text twice is deduplicated" "$DUP" '"reason":"duplicate"'

call Add '(sssasas)' '["verify-beta","evt-3","",[],[]]' >/dev/null
call Add '(sssasas)' '["verify-beta","evt-3","",[],[]]' >/dev/null
COUNT="$(call List '(u)' '[500]' | json_len)"
expect_eq "A retried event id never duplicates an entry" "$COUNT" "2"

SEARCH="$(call Search '(su)' '["beta",50]')"
expect_contains "Search() finds the entry" "$SEARCH" 'verify-beta'
SEARCH_MISS="$(call Search '(su)' '["nothing-matches-this",50]')"
expect_eq "Search() returns an empty list for no match" "$(printf '%s' "$SEARCH_MISS" | json_len)" "0"

BETA_ID="$(call List '(u)' '[500]' | entry_id verify-beta)"
PIN="$(call Pin '(sb)' "[\"$BETA_ID\",true]")"
expect_eq "Pin() reports success" "$PIN" "true"
PINNED="$(call List '(u)' '[500]')"
expect_contains "The pinned flag survives" "$PINNED" '"pinned":true'

# Restart: history must survive, including the pin.
stop
start || exit 1
AFTER_RESTART="$(call List '(u)' '[500]')"
expect_contains "History survives a service restart" "$AFTER_RESTART" 'verify-beta'
expect_contains "The pin survives a service restart" "$AFTER_RESTART" '"pinned":true'

DELETE="$(call Delete '(s)' "[\"$BETA_ID\"]")"
expect_eq "Delete() reports success" "$DELETE" "true"
GONE="$(call Search '(su)' '["beta",50]')"
expect_eq "The deleted entry is gone" "$(printf '%s' "$GONE" | json_len)" "0"

call Add '(sssasas)' '["clear-me-1","evt-4","",[],[]]' >/dev/null
call Add '(sssasas)' '["clear-me-2","evt-5","",[],[]]' >/dev/null
KEPT="$(call Add '(sssasas)' '["keep-me","evt-6","",[],[]]' | python3 -c 'import json,sys; print(json.load(sys.stdin).get("entryId",""))')"
call Pin '(sb)' "[\"$KEPT\",true]" >/dev/null
REMOVED="$(call Clear '(b)' '[true]')"
expect_eq "Clear(keepPinned) removes only unpinned entries" "$REMOVED" "3"
LEFT="$(call List '(u)' '[500]')"
expect_contains "The pinned entry is still there after Clear" "$LEFT" 'keep-me'
expect_eq "Only the pinned entry is left" "$(printf '%s' "$LEFT" | json_len)" "1"

# Changed signal: a client must be able to learn about mutations without polling.
python3 "$HERE/dbus-call.py" --watch-signal Changed 5000 > "$TMP/signal.out" 2>&1 &
WATCH=$!
for _ in $(seq 1 60); do
  if grep -q '^ready' "$TMP/signal.out" 2>/dev/null; then break; fi
  sleep 0.05
done
SIGNAL_ID="$(call Add '(sssasas)' '["signal-probe","evt-signal","",[],[]]' \
  | python3 -c 'import json,sys; print(json.load(sys.stdin).get("entryId",""))')"
wait "$WATCH"
WATCH_STATUS=$?
if [ "$WATCH_STATUS" -eq 0 ] && grep -q 'signal Changed' "$TMP/signal.out"; then
  ok "the Changed signal is emitted for a new copy"
else
  bad "no Changed signal was received"
  sed 's/^/      /' "$TMP/signal.out"
fi
if [ -n "$SIGNAL_ID" ]; then call Delete '(s)' "[\"$SIGNAL_ID\"]" >/dev/null; fi
expect_eq "The signal probe left the history unchanged" "$(call List '(u)' '[500]' | json_len)" "1"

# Settings are clamped server side and privacy is enforced by the daemon, not only by the shell.
SETTINGS="$(call UpdateSettings '(s)' '["{\"limits\":{\"maxEntries\":1,\"maxChars\":50},\"monitoringEnabled\":true}"]')"
expect_contains "UpdateSettings() clamps maxEntries into range" "$SETTINGS" '"maxEntries":10'
expect_contains "UpdateSettings() clamps maxChars into range" "$SETTINGS" '"maxChars":100'
READ_BACK="$(call GetSettings)"
expect_contains "GetSettings() returns what was applied" "$READ_BACK" '"maxEntries":10'
call UpdateSettings '(s)' '["{\"privateMode\":true}"]' >/dev/null
PRIVATE="$(call Add '(sssasas)' '["while-private","evt-7","",[],[]]')"
expect_contains "Private mode blocks Add() in the daemon" "$PRIVATE" '"reason":"private"'
call UpdateSettings '(s)' '["{\"privateMode\":false}"]' >/dev/null

# --- Desktop application surface: entry lookup, stats, copy requests, UI settings -----------
ENTRY_ID="$(call List '(u)' '[500]' | entry_id keep-me)"
GET="$(call GetEntry '(s)' "[\"$ENTRY_ID\"]")"
expect_contains "GetEntry() returns the stored text" "$GET" 'keep-me'
expect_eq "GetEntry() returns null for a missing entry" "$(call GetEntry '(s)' '["nope"]')" "null"

STATS="$(call Stats)"
expect_contains "Stats() counts the entries" "$STATS" '"entries":1'
expect_contains "Stats() counts pinned entries" "$STATS" '"pinned":1'
expect_contains "Stats() counts the last 24 hours" "$STATS" '"recentEntries":1'
expect_contains "Stats() sums stored characters" "$STATS" '"totalChars":7'

python3 "$HERE/dbus-call.py" --watch-signal CopyRequested 5000 > "$TMP/copy-signal.out" 2>&1 &
COPY_WATCH=$!
for _ in $(seq 1 60); do
  if grep -q '^ready' "$TMP/copy-signal.out" 2>/dev/null; then break; fi
  sleep 0.05
done
COPY="$(call RequestCopy '(s)' "[\"$ENTRY_ID\"]")"
expect_eq "RequestCopy() accepts an existing entry" "$COPY" "true"
wait "$COPY_WATCH"
if [ $? -eq 0 ] && grep -q 'signal CopyRequested' "$TMP/copy-signal.out"; then
  ok "CopyRequested is emitted for a copy request"
else
  bad "no CopyRequested signal was received"
fi
expect_eq "TakePendingCopy() returns the requested id" "$(call TakePendingCopy)" "$ENTRY_ID"
expect_eq "TakePendingCopy() clears the request" "$(call TakePendingCopy)" ""
expect_eq "RequestCopy() rejects a missing entry" "$(call RequestCopy '(s)' '["nope"]')" "false"

UI_DEFAULTS="$(call GetUiSettings)"
expect_contains "GetUiSettings() reports defaults" "$UI_DEFAULTS" '"theme":"system"'
UI_APPLIED="$(call UpdateUiSettings '(s)' '["{\"theme\":\"dark\",\"startHidden\":true}"]')"
expect_contains "UpdateUiSettings() stores the theme" "$UI_APPLIED" '"theme":"dark"'
expect_eq "GetUiSettings() reads back the start-hidden flag" \
  "$(call GetUiSettings | python3 -c 'import json,sys; print(json.load(sys.stdin)["startHidden"])')" \
  "True"

if call UpdateUiSettings '(s)' '["{\"theme\":\"neon\"}"]' >/dev/null 2>&1; then
  bad "UpdateUiSettings() accepted an invalid enum value"
else
  ok "UpdateUiSettings() rejects invalid values"
fi
call UpdateUiSettings '(s)' '["{\"theme\":\"system\"}"]' >/dev/null

SHORTCUT_OUT="$(call GetShortcut 2>/dev/null)"
if [ $? -eq 0 ] && [ -n "$SHORTCUT_OUT" ]; then
  expect_contains "GetShortcut() reports a shortcut" "$SHORTCUT_OUT" '"shortcut"'
  CURRENT_SHORTCUT="$(printf '%s' "$SHORTCUT_OUT" | python3 -c 'import json,sys; print(json.load(sys.stdin).get("shortcut",""))')"
else
  CURRENT_SHORTCUT=""
  bad "GetShortcut() failed"
fi
# Never change the user's shortcut: re-apply the value that is already stored, which exercises the
# positive path without altering anything.
if [ -n "$CURRENT_SHORTCUT" ]; then
  if SET_OUT="$(call SetShortcut '(s)' "[\"$CURRENT_SHORTCUT\"]" 2>/dev/null)"; then
    expect_contains "SetShortcut() accepts the current shortcut" "$SET_OUT" '"shortcut"'
  else
    skip "SetShortcut() unavailable (the GNOME extension schema is not installed here)"
  fi
fi
# Validation happens before any write, so this cannot touch the real setting.
if call SetShortcut '(s)' '["v"]' >/dev/null 2>&1; then
  bad "SetShortcut() accepted an accelerator without a modifier"
else
  ok "SetShortcut() rejects invalid accelerators"
fi

# Migration: valid records are imported, damaged ones are skipped, the file is never rewritten.
stop

# --status on a quiescent database: exact numbers, and the file must be byte-identical afterwards.
DB_SHA_BEFORE="$(sha256sum "$DB" | cut -d' ' -f1)"
TMP_LISTING_BEFORE="$(ls -1 "$TMP" | sort)"
STATUS_FILE="$("$BIN" --status --db "$DB" 2>/dev/null)"
expect_contains "--status reports the stored entry count" "$STATUS_FILE" '"entries":1'
expect_contains "--status reports the database as readable" "$STATUS_FILE" '"available":true'
DB_SHA_AFTER="$(sha256sum "$DB" | cut -d' ' -f1)"
expect_eq "--status leaves the database byte-identical" "$DB_SHA_AFTER" "$DB_SHA_BEFORE"
if [ "$(ls -1 "$TMP" | sort)" = "$TMP_LISTING_BEFORE" ]; then
  ok "--status creates no side files or quarantine copies"
else
  bad "--status changed the contents of the data directory"
fi

cat > "$LEGACY" <<'JSON'
{"version":1,"entries":[
  {"id":"legacy-1","text":"imported pinned","ts":1700000000000,"pinned":true},
  {"id":"legacy-2","text":"imported plain","ts":1699999999000},
  {"text":"broken record","ts":"not-a-number"}
]}
JSON
SHA_BEFORE="$(sha256sum "$LEGACY" | cut -d' ' -f1)"
start || exit 1
MIGRATED="$(call List '(u)' '[500]')"
expect_contains "Migration imports readable legacy entries" "$MIGRATED" 'imported plain'
expect_contains "Migration keeps legacy IDs" "$MIGRATED" '"legacy-1"'
expect_contains "Migration keeps legacy pin state" "$MIGRATED" '"pinned":true'
SHA_AFTER="$(sha256sum "$LEGACY" | cut -d' ' -f1)"
expect_eq "history.json is byte-for-byte unchanged" "$SHA_AFTER" "$SHA_BEFORE"

# A damaged legacy file must be left alone and must not stop the service.
stop
printf '%s' '{"version":1,"entries":{"precious":"yes"}}' > "$LEGACY"
DAMAGED_BEFORE="$(cat "$LEGACY")"
start || exit 1
expect_eq "A damaged history.json is untouched" "$(cat "$LEGACY")" "$DAMAGED_BEFORE"
AFTER_DAMAGED="$(call List '(u)' '[500]')"
expect_contains "Previously imported entries are still served" "$AFTER_DAMAGED" 'imported plain'

# A damaged database must be quarantined, not deleted, and the service must still start.
stop
rm -f "$DB"-wal "$DB"-shm
printf 'this is not a sqlite database' > "$DB"

# Even a corrupt database must only be reported by --status, never touched.
STATUS_CORRUPT="$("$BIN" --status --db "$DB" 2>/dev/null)"
expect_contains "--status reports a corrupt database as unhealthy" "$STATUS_CORRUPT" '"healthy":false'
if compgen -G "$DB.corrupt-*" >/dev/null; then
  bad "--status quarantined the corrupt database"
else
  ok "--status did not quarantine the corrupt database"
fi

start || exit 1
STATUS="$(call Status)"
expect_contains "A damaged database is reported as unhealthy" "$STATUS" '"healthy":false'
if compgen -G "$DB.corrupt-*" >/dev/null; then
  ok "The damaged database was quarantined, not deleted"
else
  bad "No quarantined database copy was found"
fi
expect_contains "The service still serves requests" "$(call Ping)" "cbh-daemon"

stop
echo
echo "Result: $PASS passed, $FAIL failed"
[ "$FAIL" -eq 0 ]
