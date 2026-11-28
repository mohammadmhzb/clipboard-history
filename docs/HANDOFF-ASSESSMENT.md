# Handoff assessment (as found, before any change)

## What was actually in the handoff copy

`Clipboard History Extension 0.1.5.zip` unpacked to **one directory** containing only the GNOME Shell
extension:

```
metadata.json (version-name 0.1.5), extension.js, prefs.js, stylesheet.css, install.sh, uninstall.sh
lib/{history,storage,monitor,popup,privacy,search,shortcut}.js
schemas/org.gnome.shell.extensions.clipboard-history-manager.gschema.xml
tests/run.js
```

Evidence gathered before touching anything:

| Claim in the handoff | Found in the copy |
|---|---|
| Rust core, SQLite storage, migration, D-Bus service | **absent** — no `Cargo.toml`, no `.rs`, no `.sql` anywhere on this machine |
| 35 Rust tests | **absent** |
| 18 extension tests reporting against the old implementation | the suite exists (`tests/run.js`, 35 cases including 13 damaged-file regressions) but no Rust tests |
| Git history / working tree | **absent** — no `.git`, so `git init` + an untouched baseline commit was made first |
| Ubuntu 26.04 / GNOME 50.1 test box | not reachable from this session (`wsl` → "Access is denied", no Docker, no VM) |
| Extension archive 0.1.5 | present, and it is the complete extension |

The workspace therefore started as **Phase 1 only**: a self-contained JavaScript extension that owns
clipboard capture, history rules, privacy decisions and JSON persistence.

## Implemented (verified by reading the code)

* Event-driven capture: `global.display.get_selection()` `owner-changed` → `St.Clipboard.get_text`
  with a 30 ms coalescing timer and a privacy check **before** the text is read.
* Pure history rules in `lib/history.js` (dedupe, pins, limits, retention) with a coherent
  "consecutive duplicate vs. re-copy bumps to top" policy.
* The data-loss fix: `lib/storage.js` `inspect()` classifies a document as `ok`/`partial`/`invalid`
  and, for anything that is not `ok`, copies the untouched bytes to a content-addressed
  `history.json.backup-<sha>` and refuses to write. 13 damaged-file cases plus early-write,
  unreadable-file and invalid-UTF-8 cases are covered in `tests/run.js`.
* Popup, keyboard handling, modal grab safety, scroll-into-view fallbacks, shortcut conflict
  handling with backup/restore of GNOME's Super+V binding, prefs UI, GSettings schema.

## Missing at handoff (all of Phase 2)

* No Rust core, no SQLite, no migration, no D-Bus, no service, no startup management.
* History and privacy rules live in JavaScript, so the shell is the source of truth (against the
  target architecture).
* Nothing survives a shell restart except the JSON file; there is no service to talk to.

## Architectural problems worth fixing while integrating

1. **Split brain.** If JS keeps writing JSON while Rust writes SQLite, dedupe/pins diverge. Resolution:
   JS keeps only a read-only mirror; every mutation goes through D-Bus; `history.json` becomes
   read-only input to a one-way migration.
2. **Blocking shutdown.** `HistoryStorage.destroy()` calls `flushSync()`, a synchronous write on the
   shell thread. In Phase 2 the shell no longer writes history at all.
3. **Writes are the risk, not reads.** The 0.1.x fix protects the file; the strongest guarantee is
   not writing it at all, which the Rust migrator enforces.
4. **Popup data source.** The popup pulls `history.entries` synchronously. It had to become a
   mirror + async reload without changing rendering, keys or focus behaviour.
5. **Retry amplification.** A naive reconnect loop would re-send clipboard events and duplicate rows;
   the protocol needs an idempotency key per copy, not per request.

## Test state at handoff (not assumed — checked)

| Suite | Result in this environment |
|---|---|
| `gjs -m tests/run.js` | not run: `gjs` is not installed here |
| `cargo test` | not run: no Rust toolchain, and the sandbox blocks HTTPS so it cannot be installed |
| GNOME/D-Bus/desktop behaviour | not run: Windows session, Linux box unreachable |

Everything that *could* be executed here was executed after the changes: see
[`PHASE2-REPORT.md`](PHASE2-REPORT.md) for the exact commands and their output.
