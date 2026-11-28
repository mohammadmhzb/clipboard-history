# Clipboard History — service API (Phase 2)

The GNOME extension is a thin platform adapter. All history rules live in Rust (`cbh-core`), are
persisted in SQLite, and are exposed over the **session bus** by `cbh-daemon`.

```
GNOME Shell (extension.js, lib/*.js)
  St.Clipboard + owner-changed  ──►  ClipboardService (lib/service.js)
                                        │  Outbox (lib/outbox.js): retries, idempotent event ids
                                        ▼
                             D-Bus  org.clipboardhistory.Service
                                        │
                                        ▼
                     cbh-daemon (crates/cbh-daemon)
                                        │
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

```json
{
  "protocol": 1, "version": "0.2.0", "pid": 4242, "uptimeSeconds": 12,
  "entries": 3, "pinned": 1,
  "dbPath": "/home/you/.local/share/clipboard-history-manager@local/history.sqlite3",
  "healthy": true, "note": null, "migrated": true, "startedAtMs": 1700000000000
}
```

`healthy` becomes `false` when the database had to be quarantined. `note` then contains the reason
and the backup path so the shell can tell the user instead of silently losing history.

### Import report

```json
{"status":"imported","verdict":"ok","imported":12,"skippedExisting":0,
 "skippedInvalid":0,"recordsSeen":12,"summary":"imported 12 legacy entries (...)"}
```

`status` is one of `no-file`, `already-migrated`, `imported`, `partial`, `invalid`.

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
| GNOME Shell restarts | The extension re-enables, reloads history from SQLite and reads the current clipboard once (privacy rules apply) so the last copy is not lost. |
| User logs out and in | The user unit stops and comes back with the session (`WantedBy=graphical-session.target`) or on first use. |
| SQLite temporarily unavailable | The daemon exits with a clear error and systemd retries; the shell keeps buffering copies. |
| SQLite file damaged | It is renamed to `history.sqlite3.corrupt-<ms>` (never deleted), a fresh database is created, `Status.healthy` is `false` and the shell warns once. |
| Two daemons started | An exclusive lock in `$XDG_RUNTIME_DIR/cbh-daemon.lock` makes the second one exit quietly. |

Buffering limits: at most 500 events, oldest dropped (and logged) when full; retry backoff from
500 ms to 30 s with jitter. The queue lives in the shell process, so a shell restart discards it —
the start-up clipboard read covers the common case.

## Security notes

* Everything runs as the logged-in user; there is no extra authentication beyond session-bus access,
  which means **any process of the same user can read the history through this API**. If that is not
  acceptable, the API belongs on a private bus connection with an allow-list.
* The database is `0600` inside a `0700` directory, and the text is stored unencrypted, exactly like
  the JSON file before it.
* The daemon never writes, renames or deletes `history.json`; migration only reads it.
* `ImportLegacy(path)` can make the daemon read an arbitrary file **as the user**. It only reports
  counts, never content, and it is intended for install/repair scripts.

## Extensibility

New methods and new fields are additive. Window/monitor tooling, a Slint UI or the Windows/macOS
integrations can either call the same API or reuse `cbh-core` directly; no behaviour is defined in
the GNOME extension except the clipboard capture itself.
