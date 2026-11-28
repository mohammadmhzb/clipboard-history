# Phase 2 report — GNOME extension connected to the Rust service

> **Verification status: the Rust code has never been compiled or tested.**
> This machine has no Rust toolchain, no gjs and no Linux, and blocks outbound HTTPS, so
> `cargo build --workspace` / `cargo test --workspace` have **not** run. Everything below marked
> "written" is code plus reasoning; only the items in "Executed in this environment" were actually
> run. Do not treat Phase 2 as verified until those two commands succeed on the Ubuntu machine.

## 0. Reliability pass (0.2.1)

| Issue | Change | Tests |
|---|---|---|
| `--status` could initialize/quarantine the database | new `cbh_core::status` reads an **immutable, read-only** snapshot (`file:…?immutable=1`), never creates schema/`-shm`/`-wal`, never quarantines, and refuses to read while a live service holds an uncheckpointed WAL (`exact:false`). The CLI no longer opens `Store` at all | 8 Rust tests + live checks in `api-smoke.sh` and `verify-phase2.sh` (byte-identical file, no new files, corrupt file untouched, missing file not created) |
| in-memory queue could lose copies on shell restart | durable spool `lib/spool.js` + `lib/spool-file.js`: validated versioned JSON in `~/.cache/…/outbox.v1.json` (`0600`), 400 ms debounce, sync write on `disable()`, deleted when empty, unreadable spool moved to `.corrupt-<ms>`. Loss windows documented in [IPC.md](IPC.md#buffering-and-durability) | 8 Node tests (roundtrip, version, garbage, duplicate ids, caps) |
| SQLite work ran on the D-Bus executor | every method now goes through `Service::with_store` → `blocking::unblock`, so database I/O happens on a blocking thread pool | not unit-testable here; covered by the API smoke test at runtime |
| no way to observe changes | `Changed(s reason)` signal emitted after a committed mutation (`add`, `pin`, `delete`, `clear`, `settings`, `import`); the extension subscribes and refreshes, which also covers future clients | signal is asserted by `api-smoke.sh` (subscribes, then adds) and introspected by `verify-phase2.sh` |
| scripts could touch real data | `api-smoke.sh` refuses paths outside its temp dir, checks a missing DB is not created and a corrupt DB is not quarantined; `install.sh` removes only its own `lib`/`schemas` before copying (idempotent, no user data), validates the build, supports `--help`; `verify-phase2.sh` hashes the real database around `--status` and never runs `--migrate` | asserted inside the scripts themselves |

## 1. What this phase did

Phase 2 connects the existing GNOME Shell extension to a Rust service that owns history and
persistence. The extension keeps its capture path, popup, keys and prefs; it stops being the source
of truth for data.

Starting point and the evidence for it: [`HANDOFF-ASSESSMENT.md`](HANDOFF-ASSESSMENT.md). The
handoff copy contained the 0.1.5 extension only — no Rust, no SQLite, no IPC, no git history, and no
reachable Linux environment. The Rust core and service were therefore rebuilt in this repository from
the extension's tested semantics (the 0.1.x rules were treated as the specification), not restored.

## 2. Repository changes

### New files

| Path | Purpose |
|---|---|
| `Cargo.toml` | Rust workspace (`cbh-core`, `cbh-daemon`) |
| `crates/cbh-core/src/{lib,error,ids,model,policy,store,migration,status}.rs` | rules, privacy policy, SQLite, legacy import, read-only status snapshot |
| `crates/cbh-core/Cargo.toml` | rusqlite (bundled), serde, serde_json, sha2, thiserror |
| `crates/cbh-daemon/src/{main,service,paths,legacy_settings}.rs` | D-Bus service, activation, migration wiring, GSettings bootstrap |
| `crates/cbh-daemon/Cargo.toml` | zbus 4, futures-lite, fs2, signal-hook |
| `lib/service.js` | D-Bus client: proxy, name-owner watch, retry loop, settings cache |
| `lib/outbox.js` | bounded, idempotent, backoff retry queue |
| `lib/spool.js`, `lib/spool-file.js` | durable spool for undelivered copies (format + validation, Gio file access) |
| `lib/protocol.js` | payload parsing/validation and settings mapping |
| `data/clipboard-history.service` | systemd user unit template (`Type=simple`, `Restart=on-failure`) |
| `data/org.clipboardhistory.Service.service` | D-Bus activation template |
| `scripts/api-smoke.sh` | end-to-end API test on a private bus, temporary DB |
| `scripts/verify-phase2.sh` | everything runnable plus the manual checklist |
| `scripts/dbus-call.py` | JSON-friendly D-Bus caller used by the scripts |
| `scripts/pack-extension.sh` | builds a distributable extension zip |
| `tests/node/{logic,protocol,outbox,spool}.test.js` | 38 executed Node tests |
| `docs/IPC.md`, `docs/HANDOFF-ASSESSMENT.md`, this report | API/lifecycle/security, assessment, results |
| `package.json`, `.gitignore` | Node ESM test harness; build artefacts ignored |

### Modified files

| Path | Change |
|---|---|
| `extension.js` | no longer owns history/storage; uses `ClipboardService`, keeps a read-only mirror, pushes settings, keeps shortcut/theme/position/auto-paste behaviour |
| `lib/popup.js` | data source became `source` (mirror + async search + reload); footer status line; actions awaited before re-render. Rendering, keys, focus and grab logic untouched |
| `lib/monitor.js` | passes `{appIds, mimeTypes}` with each capture; adds `captureCurrent()` for start-up recovery. Still `owner-changed`-driven, still privacy-before-read |
| `stylesheet.css` | `.cbh-status` style for the degraded-service line |
| `metadata.json` | version 0.2.0 |
| `install.sh` | builds/installs the service, systemd unit, D-Bus activation, then the extension |
| `uninstall.sh` | stops/removes the service and unit, keeps user data |
| `README.md` | new architecture, install, data/migration, tests, troubleshooting, limits |
| `tests/run.js`, `lib/history.js`, `lib/storage.js` | **untouched**: kept as the reference implementation and regression suite for the JSON format the migrator must accept |

## 3. Final architecture

```
GNOME Shell process                          User systemd / session bus
┌───────────────────────────────┐            ┌──────────────────────────────┐
│ extension.js                  │  D-Bus     │ cbh-daemon                   │
│  ClipboardMonitor (St.Clipboard│ ────────► │  org.clipboardhistory.Service│
│   owner-changed, privacy first)│           │  cbh-core: rules + SQLite    │
│  ClipboardPopup (unchanged UI) │ ◄──────── │  WAL, 0600, migration        │
│  ClipboardService + Outbox     │  replies  └──────────────────────────────┘
└───────────────────────────────┘
```

Responsibilities: the extension captures clipboard text (only the compositor can), renders the
popup and forwards intent. Rust decides what is stored, how it is deduplicated, pruned, searched and
persisted. There is exactly one writer of history, and it is Rust.

## 4. IPC and D-Bus interface

Full specification: [`IPC.md`](IPC.md). Summary:

* Session bus, `org.clipboardhistory.Service`, `/org/clipboardhistory/Service`.
* `Ping`, `Add`, `List`, `Search`, `Pin`, `Delete`, `Clear`, `GetSettings`, `UpdateSettings`,
  `Status`, `Flush`, `ImportLegacy`.
* Payloads are JSON strings (`AddResult`, `Entry[]`, `Settings`, `Status`), so fields can be added
  without breaking clients; `Status().protocol` versions the shape.
* `Add` carries a client-generated `event_id`; the daemon remembers it for one hour and returns the
  original entry, so retries and reconnects can never duplicate a copy.
* Only transport failures are retried. Policy rejections (`private`, `excluded-app`,
  `sensitive-hint`, `too-long`, `empty`, `duplicate`, `bumped`) are successful replies.

## 5. Service lifecycle

* **Start**: D-Bus activation file → `clipboard-history.service` (user unit, `Type=simple`), so the
  first call from the extension starts it. Readiness is detected by the bus and by the shell's
  `Ping` probe, not by systemd name-watching, which is unreliable for user units.
* **Single instance**: exclusive lock on `$XDG_RUNTIME_DIR/cbh-daemon.lock`; a second process exits
  with status 0. systemd also enforces one instance.
* **Duplicate clipboard events**: prevented twice — the outbox refuses to enqueue an event id it
  already holds, and the daemon's `seen_events` table answers retries idempotently.
* **Shutdown**: SIGTERM/SIGINT set a flag; the loop exits, the WAL is checkpointed, the connection is
  closed. A hard kill is still safe: every write is a transaction and WAL is durable.
* **Crash recovery**: `Restart=on-failure`, `RestartSec=1`; the shell notices the owner disappearing
  (`notify::g-name-owner`), buffers copies, and on return re-applies settings, reloads history and
  flushes the outbox.
* **Shell started before service**: the first `UpdateSettings`/`Add` call triggers activation; copies
  made before the service is up are queued and delivered.
* **Shell restart / logout+login**: history comes from SQLite; the queue is memory-only; the
  extension reads the current clipboard once at enable (privacy rules apply) to recover the copy that
  would otherwise be lost.
* **Damaged SQLite**: renamed to `history.sqlite3.corrupt-<ms>` (with its `-wal`/`-shm`), a fresh
  database is created, `Status.healthy=false` with a note, the shell warns once. Nothing is deleted.
* **Unavailable storage**: the daemon exits with a clear error; systemd retries; the shell buffers.

## 6. Data safety

* `history.json` is opened **read-only** by the migrator and is never renamed, rewritten or deleted.
  A file the 0.1.x extension refused to rewrite stays untouched and is not imported.
* Partly damaged files contribute their readable records (`partial`), fully unreadable ones nothing
  (`invalid`); both are reported with the file path in the journal.
* Migration is idempotent: the SHA-256 of the file is stored in `meta`; a changed (repaired) file is
  re-imported without duplicating existing rows (`INSERT OR IGNORE` on id and text hash).
* Ordering and identity are preserved: entry ids, `ts` (ms), pin state, and file order for equal
  timestamps (ties are broken by insertion order).
* Database is `0600` inside a `0700` directory; directory permission is only tightened when the
  daemon creates it.

## 7. Tests

### Executed in this environment (Windows sandbox, no Rust/gjs/GNOME)

| Command | Result |
|---|---|
| `node tests/node/logic.test.js` | **14 passed, 0 failed** |
| `node tests/node/protocol.test.js` | **7 passed, 0 failed** |
| `node tests/node/outbox.test.js` | **9 passed, 0 failed** |
| `node tests/node/spool.test.js` | **8 passed, 0 failed** |
| `node --check` on all 16 extension JS files | **0 syntax errors** |
| Rust structural scan (balanced literals/brackets, 12 files) | **OK** |
| `python -m py_compile scripts/dbus-call.py` | **OK** |
| `git` baseline commit of the untouched import, then the Phase 2 commits | done |

The Node suites cover: history rules (dedupe, pins, limits, retention, clear/delete, input
validation), search (case folding, highlighting, 1,000-entry latency, debounce), the JS privacy
pre-check, protocol parsing/validation, GSettings mapping, status text, the outbox (ordering, retry
with the same event id, no double delivery under concurrent flush, bounded queue, exponential
backoff with cap, `markOnline`, `destroy`), and the spool (roundtrip, version rejection, broken
records, duplicate ids, caps).

### Not executed here — must run on the Ubuntu box

| Command | Why not here | What it proves |
|---|---|---|
| `cargo build --workspace` | no Rust toolchain; the sandbox blocks HTTPS so one cannot be installed | every crate compiles (the only thing that can turn "written" into "verified") |
| `cargo test --workspace` | same | 54 Rust unit tests: history/SQLite/migration/quarantine/read-only status |
| `gjs -m tests/run.js` | gjs not installed | the 0.1.x data-loss guarantees (35 cases) still hold |
| `scripts/api-smoke.sh` | needs a session bus and the built binary | the real D-Bus API end to end, including restart, migration, quarantine, `Changed`, and `--status` non-mutation |
| `scripts/verify-phase2.sh` | needs GNOME + systemd | installed service, extension state, logs, signal presence, plus the manual checklist |
| `bash -n scripts/*.sh` | no usable bash in this sandbox (WSL access denied) | shell syntax; the scripts were reviewed manually instead |

**No test in the "not executed" table may be reported as passing until it is run on that machine.**

### Independent review of the uncompilable Rust

Because nothing here can compile, the Rust sources were reviewed line by line by a second agent.
That review found and the code now fixes:

1. `Error::Unavailable` held a `PathBuf` in its `Display` message (`PathBuf` has no `Display`) — the
   field is now a `String`.
2. `Store::open` moved `path` into the struct and then used `&path` — it now uses `store.path()`.
3. `PRAGMA journal_mode` / `wal_checkpoint` return rows, which `execute_batch` may reject — both are
   now read with `query_row`.
4. The daemon's wait loop sat outside the async context, which could stop zbus from answering —
   the loop now awaits `async_io::Timer` inside `block_on`.
5. D-Bus member names were implicit; every method now carries an explicit
   `#[zbus(name = "...")]`.
6. Two Rust tests used limits below the GSettings minimum and would have been clamped (so the
   assertions could not hold) — a test-only `force_limits` setter now stores raw limits.
7. `file_roundtrip_survives_reopen` depended on two writes landing in different milliseconds — it now
   uses a fake clock.
8. `skipped_invalid` in the migration report lost the records dropped while parsing — it now adds
   `document.dropped`.
9. Minor: an unused `serde` dependency, a non-unix `unused variable`, and a test helper that called
   `update_settings` instead of storing limits.

Residual uncertainty is limited to exact crate-version APIs (zbus 4 surface, `fs2`'s
`ErrorKind::WouldBlock` mapping, `async-io` `Timer`), which `cargo build` will report precisely.

## 8. Known bugs and limitations

1. **The Rust code has not been compiled anywhere yet.** It is the highest-risk part of this change.
   The independent review above removed nine concrete defects; what remains is the possibility of
   small API mismatches in zbus 4, `blocking`, `async-io`, `fs2` and rusqlite, which the compiler
   names exactly on the first `cargo build --workspace`.
2. **The shell-side integration has not run in a GNOME session.** `lib/service.js`, `lib/spool-file.js`,
   the popup's async source and `ClipboardMonitor.captureCurrent()` are syntax-checked only (the
   pure parts have Node tests). The popup's rendering, keys and grab code were deliberately left
   unchanged to keep this risk small.
3. **`Changed` emission relies on `Connection::emit_signal`'s generic signature.** If zbus 4 differs,
   the compiler points at one helper and the fix is local. A missed signal is harmless: clients also
   refresh after their own mutations.
4. **The spool window.** A hard shell crash can lose the last ~400 ms of copies that the daemon had
   not accepted yet; more than 500 pending events / 1,000,000 characters are dropped oldest-first.
   Exact windows: [IPC.md](IPC.md#buffering-and-durability).
5. **`ImportLegacy(path)`** lets any process of the same user make the daemon read a file and report
   counts (never content). It exists for install/repair; drop it if that is not acceptable.
6. **Search cost for non-ASCII queries** is a full scan of the (bounded) entry table per keystroke;
   ASCII queries use a SQL prefilter. Not benchmarked on real data.
7. **Migration re-reads `history.json` at start** until it has been imported; afterwards the hash
   match short-circuits it. Large files make start-up I/O slightly larger for one run.
8. **`--status` is exact only when the service is not writing.** It reports `exact:false` while a live
   service holds a WAL, because reading an actively written file cannot be both safe and accurate.
9. **Inherited limits**: text only, best-effort excluded apps on Wayland, hint-based password
   detection, plaintext storage, at most 100 rows rendered, no export/import.
10. **Session-bus exposure**: any process of the same user can read the history through the API. This
    is inherent to a user service; see IPC.md for the mitigation option.

## 9. Manual verification required from you

On the Ubuntu 26.04 / GNOME 50.1 / Wayland machine:

1. `sudo apt install build-essential dbus libglib2.0-bin sqlite3 python3-gi` and install Rust if
   missing (`rustup`).
2. `cargo build --workspace && cargo test --workspace` — this is the step that turns the Rust from
   "written" into "verified". Send the full output if anything fails.
3. `./install.sh` — it rebuilds, installs the unit/activation/extension, migrates, and prints a
   read-only status. Re-running it is safe.
4. `scripts/verify-phase2.sh` — paste the whole output. It runs the Rust tests, the gjs suite, the
   Node suites, the isolated D-Bus test (including `--status` non-mutation and `Changed`), and checks
   the installed service, signals and logs.
5. Log out and back in (Wayland cannot restart the shell), then `gnome-extensions enable
   clipboard-history-manager@local`.
6. Work through the manual checklist printed at the end of the verification script: popup via
   Super+V, keyboard navigation, restore, pin/unpin, delete, clear, search, private mode, excluded
   app, service restart, `kill -9` recovery, spool recovery after logout, shortcut restoration.
7. If something fails, send `journalctl --user -u clipboard-history.service -b --no-pager` and
   `journalctl -b /usr/bin/gnome-shell -o cat | grep clipboard-history`.

## 10. Recommended next phase

**Phase 3: validate, then build the standalone surface on the same core.**

1. *Stabilise first* (small): fix whatever the compiler and GNOME reveal. The `Changed` signal and the
   blocking thread pool are already in this revision. Do not add features before the Phase 2
   checklist is green.
2. *Slint desktop app*: link `cbh-core` directly (no D-Bus round trip) for history browsing, search,
   pin/delete, settings and export/import. Keep the extension popup as the fast path; both write the
   same database, so `cbh-core` stays the single source of truth. This is the phase the architecture
   was built for.
3. *Only then* platform integrations: extract a `ClipboardSource`/`ClipboardSink` boundary from the
   capture code, implement Windows (`AddClipboardFormatListener`) and macOS (`NSPasteboard`
   change-count) sources, and keep every rule in `cbh-core`.
4. *Packaging last*: deb/AppImage for Linux (the extension must stay a separate archive), MSI/DMG
   after the integrations exist.

Rationale: the remaining risk in this codebase is unverified runtime behaviour, not missing
features. A standalone UI multiplies the surfaces that can drift unless the Phase 2 verification is
green first.
