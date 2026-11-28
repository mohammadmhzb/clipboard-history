# Clipboard History — service API (Phase 2)

The GNOME extension is a thin platform adapter. All history rules live in Rust (`cbh-core`), are
persisted in SQLite, and are exposed over the **session bus** by `cbh-daemon`.

```
GNOME Shell (extension.js, lib/*.js)
  St.Clipboard + owner-changed  ──►  ClipboardService (lib/service.js)
                                        │  Outbox (lib/outbox.js): retries, idempotent event ids
                                        │  Spool (lib/spool.js, lib/spool-file.js): survives a restart
                                        ▼
                             D-Bus  org.clipboardhistory.Service
                                        │  methods + Changed signal
                                        ▼
                     cbh-daemon (crates/cbh-daemon)
                                        │  SQLite work on a blocking thread pool
                                        ▼
                     cbh-core: history rules + SQLite (rusqlite, WAL)
```

## Bus names

| Item | Value |
|---|---|
| Bus | session |
| Name | `org.clipboardhistory.Service` |
| Object path | `/org/clipboardhistory/Service` |
| Interface | `org.clipboardhistory.Service` |
| Activation | `~/.local/share/dbus-1/services/org.clipboardhistory.Service.service` |
| Unit | `clipboard-history.service` (systemd user unit, `Type=simple`) |

Payloads are **JSON strings** rather than D-Bus structs. Adding a field is then a non-breaking change
and both sides can stay independent; every client must treat unknown fields as absent. The version
of the payload shape is `Status().protocol` (currently `1`).

## Methods

All methods are asynchronous from the shell's point of view; none of them is called synchronously.

| Method | Signature | Returns |
|---|---|---|
| `Ping` | `()` | `s` — `cbh-daemon <version>`, used as an availability probe |
| `Add` | `(s text, s event_id, s source_app, as mime_types, as app_ids)` | `s` — [AddResult](#addresult) |
| `List` | `(u limit)` | `s` — array of [Entry](#entry); `0` means 500 |
| `Search` | `(s query, u limit)` | `s` — array of [Entry](#entry) |
| `Pin` | `(s id, b pinned)` | `b` — whether a row changed |
| `Delete` | `(s id)` | `b` |
| `Clear` | `(b keep_pinned)` | `u` — rows removed |
| `GetSettings` | `()` | `s` — [Settings](#settings) |
| `UpdateSettings` | `(s settings_json)` | `s` — the settings as applied (clamped) |
| `Status` | `()` | `s` — [Status](#status) |
| `Flush` | `()` | `b` — WAL checkpointed |
| `ImportLegacy` | `(s path)` | `s` — [import report](#import-report) |

Errors use `org.freedesktop.DBus.Error.*`. Invalid arguments raise `InvalidArgs`, unknown IDs raise
`UnknownObject`, storage failures raise `Failed` with a message. The extension treats only transport
failures as "service unavailable"; a rejected copy is a normal, successful reply.

### Entry

```json
{"id":"loyw3v28-0","text":"copied text","ts":1700000000000,"pinned":false,"sourceApp":"org.gnome.Nautilus"}
```

`ts` is milliseconds since the Unix epoch (the same unit and meaning the 0.1.x JSON file used).
`sourceApp` is optional and informational. Order is newest first, ties broken by insertion order.

### AddResult

```json
{"accepted":true,"reason":"","entryId":"loyw3v28-0","pruned":0}
```

| `reason` | Meaning | Retried by the shell? |
|---|---|---|
| `""` | stored as a new entry | no |
| `bumped` | existing entry moved to the top (same text copied again later) | no |
| `duplicate` | identical to the newest entry, or the same `event_id` was already handled | no |
| `empty` | empty or whitespace-only text | no |
| `too-long` | longer than `limits.maxChars` (UTF-16 units) | no |
| `paused` | `monitoringEnabled` is false | no |
| `private` | `privateMode` is true | no |
| `sensitive-hint` | a `x-kde-passwordManagerHint` MIME type was present | no |
| `excluded-app` | the app id is in `excludedApps` | no |

Only a transport error (no owner, timeout, daemon down) leads to a retry. Retries reuse the same
`event_id`, and the daemon answers them with `duplicate` and the original `entryId`.

### Settings

```json
{
  "limits": {"maxEntries": 200, "retentionDays": 0, "maxChars": 100000},
  "monitoringEnabled": true,
  "privateMode": false,
  "detectPasswordHints": true,
  "excludedApps": ["org.keepassxc.keepassxc"]
}
```

The daemon clamps limits into the GSettings schema range (`10..5000`, `0..3650`, `100..5_000_000`),
normalises app ids (lower case, no `.desktop`), and prunes immediately when limits shrink. GSettings
remains the preference UI: the extension pushes this payload on enable and on every change, and
re-sends it after a service restart. `privateMode` is deliberately *not* imported from dconf at
start-up, because it is a short-lived choice.

### Status

While the service is running, `Status()` describes the live store:

```json
{
  "protocol": 1, "version": "0.2.1", "pid": 4242, "uptimeSeconds": 12,
  "entries": 3, "pinned": 1,
  "dbPath": "/home/you/.local/share/clipboard-history-manager@local/history.sqlite3",
  "healthy": true, "note": null, "migrated": true, "startedAtMs": 1700000000000
}
```

`healthy` becomes `false` when the database had to be quarantined. `note` then contains the reason
and the backup path so the shell can tell the user instead of silently losing history.

### `cbh-daemon --status` (offline, strictly read-only)

The command-line form is different on purpose: it must never touch user data.

```json
{"protocol":1,"version":"0.2.1","readOnly":true,"source":"file","exists":true,
 "available":true,"exact":true,"initialized":true,"pid":null,"uptimeSeconds":0,
 "entries":3,"pinned":1,"dbPath":"…/history.sqlite3","healthy":true,"note":null,
 "migrated":true,"schemaVersion":1,"startedAtMs":0}
```

* It opens the file with `file:…?immutable=1` and `SQLITE_OPEN_READ_ONLY`, plus `PRAGMA query_only`:
  no schema creation, no migration, no repair, no quarantine, no `-shm`/`-wal` files.
* `available` means "these numbers can be trusted"; it is `false` for a missing file, a damaged file,
  an uninitialized database, or a live service holding uncheckpointed writes.
* `exact` is `false` in the last case: a non-empty `-wal` belongs to the running service, so the
  command reports that instead of reading a file that is being written. Ask the running service for
  `Status()` when you need live numbers.
* Exit status is 0 whenever the command produced an answer; the JSON says what it found. Nothing is
  ever deleted or renamed, including a corrupt database.

### Import report

```json
{"status":"imported","verdict":"ok","imported":12,"skippedExisting":0,
 "skippedInvalid":0,"recordsSeen":12,"summary":"imported 12 legacy entries (...)"}
```

`status` is one of `no-file`, `already-migrated`, `imported`, `partial`, `invalid`.

## Signals

| Signal | Payload | Emitted when |
|---|---|---|
| `Changed` | `(s reason)` | a call actually altered history: `add`, `pin`, `delete`, `clear`, `settings` (limits may prune), `import` |

`Changed` is advisory: it is emitted best-effort after the mutation committed, never for a rejected
or duplicate `Add`, and clients must not depend on exact delivery (a missed signal only costs a
refresh). The extension subscribes and refreshes its mirror on it, which also covers writes made by
another client — for example a future Slint window.

## Concurrency and blocking work

* All SQLite work runs on a blocking thread pool (`blocking::unblock`) and never on the executor
  thread that serves D-Bus, so a slow disk cannot stall the service.
* A mutex serialises database operations; each operation is a transaction, so a crash cannot leave
  a half-applied change.
* `Changed` is emitted after the transaction commits, so a client that refreshes on the signal sees
  the new state.

## Idempotency contract

`Add` is safe to retry. The daemon keeps a `seen_events(id, ts, entry_id)` table with a one hour
window; a repeated `event_id` returns the first `entryId` without writing. Deleting an entry and
retrying its event does **not** resurrect it. The extension also refuses to enqueue the same
`event_id` twice, so a bug cannot create duplicates locally either.

## Lifecycle and recovery

| Scenario | What happens |
|---|---|
| Shell starts before the daemon | The first `Add`/`UpdateSettings` call auto-starts the unit through D-Bus activation. Copies made before it is up sit in the outbox and are delivered immediately afterwards. |
| Daemon starts after the shell | The `g-name-owner` watch fires, the shell probes with `Ping`, re-applies settings, reloads history and flushes the outbox. |
| Daemon crashes | systemd restarts it (`Restart=on-failure`, `RestartSec=1`). The shell marks itself offline, keeps buffering, and recovers on its own. |
| Daemon restarted by hand | Same as above; SQLite is unaffected because every write is in a transaction. |
| GNOME Shell restarts | The extension re-enables, restores the spooled queue from `~/.cache/…/outbox.v1.json`, reloads history from SQLite and reads the current clipboard once (privacy rules apply). Undelivered copies are delivered, not lost. |
| User logs out and in | The user unit stops and comes back with the session (`WantedBy=graphical-session.target`) or on first use. The spool covers copies that were pending when the session ended. |
| SQLite temporarily unavailable | The daemon exits with a clear error and systemd retries; the shell keeps buffering copies and spools them. |
| SQLite file damaged | It is renamed to `history.sqlite3.corrupt-<ms>` (never deleted), a fresh database is created, `Status.healthy` is `false` and the shell warns once. `--status` never does this: it only reports. |
| Two daemons started | An exclusive lock in `$XDG_RUNTIME_DIR/cbh-daemon.lock` makes the second one exit quietly. |

## Buffering and durability

Clipboard events that cannot be delivered are queued in the shell and mirrored to a spool file:

* At most 500 events or 1,000,000 characters, whichever comes first; the oldest are dropped and the
  drop is logged.
* Retry backoff from 500 ms to 30 s with jitter; the queue is retried on every reconnect.
* The spool is `~/.cache/clipboard-history-manager@local/outbox.v1.json` (`0600`, directory `0700`),
  written debounced by 400 ms, rewritten on every queue change, and deleted as soon as the queue is
  empty. It is written synchronously on `disable()`.
* An unreadable spool is moved to `outbox.v1.json.corrupt-<ms>` and the session continues with an
  empty queue; nothing is deleted silently.

What can still be lost, precisely:

| Situation | Lost |
|---|---|
| Shell crashes (SIGKILL, segfault) within ~400 ms of a copy that the service had not accepted | that one copy (the debounce window) |
| Cache directory unwritable or disk full | everything still pending; the log says so, memory buffering continues |
| More than 500 pending events / 1,000,000 characters while the service is down | the oldest events, logged |
| A spool file that cannot be parsed | the queued copies are moved aside, not delivered |

What is **not** lost: anything the daemon acknowledged (it is in SQLite), and any copy pending at a
clean shell restart or logout.

Turning on private mode does not retract copies that are already queued: the daemon re-checks policy
on every `Add`, so they are rejected with `reason: "private"` when they are delivered and are never
written to the database.

## Security notes

* Everything runs as the logged-in user; there is no extra authentication beyond session-bus access,
  which means **any process of the same user can read the history through this API**. If that is not
  acceptable, the API belongs on a private bus connection with an allow-list.
* The database is `0600` inside a `0700` directory, and the text is stored unencrypted, exactly like
  the JSON file before it. The spool of undelivered copies (`outbox.v1.json`) has the same
  permissions and is deleted as soon as it is empty.
* The daemon never writes, renames or deletes `history.json`; migration only reads it.
* `ImportLegacy(path)` can make the daemon read an arbitrary file **as the user**. It only reports
  counts, never content, and it is intended for install/repair scripts.

## Extensibility

New methods and new fields are additive. Window/monitor tooling, a Slint UI or the Windows/macOS
integrations can either call the same API or reuse `cbh-core` directly; no behaviour is defined in
the GNOME extension except the clipboard capture itself.
