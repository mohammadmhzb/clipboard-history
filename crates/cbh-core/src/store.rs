//! SQLite persistence. This module owns every rule about history: deduplication, ordering,
//! pinning, limits, retention and the idempotency of clipboard events.
//!
//! Design notes
//! - One connection, guarded by the caller. The daemon serialises access with a mutex; SQLite is
//!   configured for WAL so a crash cannot leave a half-written history behind.
//! - `text_hash` (SHA-256) carries the uniqueness constraint. A unique index on the full text
//!   would be huge for long entries, and a short hash would risk collisions, so the hash is only
//!   used to find a candidate row and the text is compared before anything is merged.
//! - `seen_events` makes `Add` idempotent: retries after a reboot, a reconnect or a timeout can
//!   never duplicate an entry.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(test)]
use std::sync::atomic::{AtomicI64, Ordering};
#[cfg(test)]
use std::sync::Arc;

use rusqlite::{params, Connection, OptionalExtension, Transaction, TransactionBehavior};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::ids::{is_usable_id, new_entry_id, now_ms};
use crate::model::{AddRequest, AddResult, CaptureReason, Entry, Limits, Settings, Stats};
use crate::policy::{self, CaptureDecision};
use crate::ui::UiSettings;
use serde::{Deserialize, Serialize};

pub const SCHEMA_VERSION: i64 = 1;

/// How long an event id is remembered. Long enough to cover a GNOME Shell restart or a short
/// outage, short enough that the table stays tiny.
pub const SEEN_EVENT_TTL_MS: i64 = 3_600_000;

/// Default page of entries returned when a caller asks for "everything".
pub const DEFAULT_LIST_LIMIT: u32 = 500;
pub const MAX_LIST_LIMIT: u32 = 10_000;

/// A copy requested by a desktop client and not yet consumed by the shell.
pub const PENDING_COPY_KEY: &str = "pending_copy";
/// Preferences of the desktop application (theme, close behaviour, ...).
pub const UI_SETTINGS_KEY: &str = "ui_settings";
/// How long a pending copy request stays valid, so a stale request can never fire much later.
pub const PENDING_COPY_TTL_MS: i64 = 60_000;

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS entries (
    id         TEXT PRIMARY KEY,
    text       TEXT NOT NULL,
    text_hash  TEXT NOT NULL,
    ts         INTEGER NOT NULL,
    pinned     INTEGER NOT NULL DEFAULT 0,
    source_app TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_entries_text_hash ON entries(text_hash);
CREATE INDEX IF NOT EXISTS idx_entries_order ON entries(ts DESC);
CREATE TABLE IF NOT EXISTS seen_events (
    id       TEXT PRIMARY KEY,
    ts       INTEGER NOT NULL,
    entry_id TEXT
);
CREATE INDEX IF NOT EXISTS idx_seen_events_ts ON seen_events(ts);
CREATE TABLE IF NOT EXISTS settings (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
"#;

const ENTRY_COLUMNS: &str = "id, text, ts, pinned, source_app";
const ENTRY_ORDER: &str = "ORDER BY ts DESC, rowid ASC";

#[derive(Debug, Default, Clone)]
pub struct OpenReport {
    pub new_db: bool,
    /// Set when the existing database was damaged: it is renamed, never deleted.
    pub quarantined: Option<PathBuf>,
    pub note: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ImportReport {
    pub imported: usize,
    pub skipped_existing: usize,
    pub skipped_invalid: usize,
}

pub struct Store {
    conn: Connection,
    path: PathBuf,
    healthy: bool,
    note: Option<String>,
    clock: Clock,
}

type Clock = Box<dyn Fn() -> i64 + Send + Sync>;

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("path", &self.path)
            .field("healthy", &self.healthy)
            .finish()
    }
}

impl Store {
    /// Opens (or creates) the database. A damaged file is renamed to
    /// `<name>.corrupt-<ms>` and a fresh database is created: the user's bytes are kept on disk,
    /// the daemon still starts and `Status` reports the problem.
    pub fn open(path: impl AsRef<Path>) -> Result<(Self, OpenReport)> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                #[cfg(unix)]
                let created = !parent.exists();
                fs::create_dir_all(parent)?;
                // Clipboard history is private: a directory we create is never world readable.
                #[cfg(unix)]
                if created {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(parent, fs::Permissions::from_mode(0o700));
                }
            }
        }

        let existed = path.exists();
        let mut report = OpenReport::default();

        let conn = match Self::open_checked(&path) {
            Ok(conn) => conn,
            Err(err) => {
                report.note = Some(err.to_string());
                report.quarantined = quarantine(&path)?;
                match Self::open_checked(&path) {
                    Ok(conn) => conn,
                    Err(fatal) => {
                        return Err(Error::Unavailable {
                            path: path.display().to_string(),
                            source: Box::new(fatal),
                        });
                    }
                }
            }
        };

        let mut store = Store {
            conn,
            path,
            healthy: report.quarantined.is_none(),
            note: report.note.clone(),
            clock: Box::new(now_ms),
        };
        store.init_schema()?;
        restrict_file_permissions(store.path());
        report.new_db = !existed || report.quarantined.is_some();
        Ok((store, report))
    }

    /// In-memory database for tests and for a dry run of the migration.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let mut store = Store {
            conn,
            path: PathBuf::from(":memory:"),
            healthy: true,
            note: None,
            clock: Box::new(now_ms),
        };
        store.init_schema()?;
        Ok(store)
    }

    /// Replaces the clock; tests use it to exercise retention without sleeping.
    pub fn set_clock(&mut self, clock: impl Fn() -> i64 + Send + Sync + 'static) {
        self.clock = Box::new(clock);
    }

    fn now(&self) -> i64 {
        (self.clock)()
    }

    fn open_checked(path: &Path) -> Result<Connection> {
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        // `journal_mode` and `wal_checkpoint` return a row, so they are queried rather than
        // executed: `execute_batch` is only used for statements that return nothing.
        let _mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
        conn.execute_batch("PRAGMA synchronous=NORMAL; PRAGMA temp_store=MEMORY;")?;
        let verdict: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        if verdict != "ok" {
            return Err(Error::Corrupt(verdict));
        }
        Ok(conn)
    }

    fn init_schema(&mut self) -> Result<()> {
        self.conn.execute_batch(SCHEMA)?;
        match self.meta("schema_version")? {
            None => self.set_meta("schema_version", &SCHEMA_VERSION.to_string())?,
            Some(raw) => {
                let found: i64 = raw.parse().unwrap_or(0);
                if found > SCHEMA_VERSION {
                    return Err(Error::InvalidArgument(format!(
                        "database schema {found} is newer than this daemon understands ({SCHEMA_VERSION})"
                    )));
                }
            }
        }
        Ok(())
    }

    // ---- meta ------------------------------------------------------------------------------

    pub fn meta(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM meta WHERE key = ?1", params![key], |row| row.get(0))
            .optional()?)
    }

    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
            params![key, value],
        )?;
        Ok(())
    }

    // ---- settings --------------------------------------------------------------------------

    pub fn settings(&self) -> Result<Settings> {
        let raw: Option<String> = self
            .conn
            .query_row("SELECT value FROM settings WHERE key = 'current'", [], |row| row.get(0))
            .optional()?;
        Ok(raw
            .and_then(|json| serde_json::from_str::<Settings>(&json).ok())
            .unwrap_or_default())
    }

    /// Applies settings, clamps them into range and prunes immediately, so shrinking
    /// `maxEntries` takes effect without waiting for the next copy. Settings and the resulting
    /// prune commit together.
    pub fn update_settings(&mut self, settings: Settings) -> Result<Settings> {
        let normalized = settings.normalized();
        let now = self.now();
        let json = serde_json::to_string(&normalized)?;
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES ('current', ?1)",
            params![json],
        )?;
        prune_tx(&tx, &normalized.limits, now)?;
        tx.commit()?;
        Ok(normalized)
    }

    /// Test helper: stores limits verbatim, without clamping, so the pruning rules can be
    /// exercised below the GSettings minimum.
    #[cfg(test)]
    pub fn force_limits(&mut self, limits: Limits) -> Result<()> {
        let mut settings = self.settings()?;
        settings.limits = limits;
        let json = serde_json::to_string(&settings)?;
        self.conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES ('current', ?1)",
            params![json],
        )?;
        Ok(())
    }

    // ---- history ---------------------------------------------------------------------------

    /// Stores one clipboard event.
    ///
    /// Order of checks is deliberate and matches the extension: privacy, then validity, then
    /// idempotency, then deduplication.
    pub fn add(&mut self, request: &AddRequest) -> Result<AddResult> {
        let settings = self.settings()?;
        match policy::evaluate(&settings, &request.mime_types, &request.app_ids) {
            CaptureDecision::Capture => {}
            decision => return Ok(AddResult::rejected(decision.reason())),
        }

        if request.text.trim().is_empty() {
            return Ok(AddResult::rejected(CaptureReason::Empty));
        }
        if request.text.encode_utf16().count() as i64 > settings.limits.max_chars {
            return Ok(AddResult::rejected(CaptureReason::TooLong));
        }

        let now = self.now();
        let event_id = request.event_id.as_deref().filter(|id| is_usable_id(id));
        let hash = text_hash(&request.text);

        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;

        // A retried event must not add a second row; answer with the row the first attempt made.
        if let Some(event_id) = event_id {
            let seen: Option<Option<String>> = tx
                .query_row("SELECT entry_id FROM seen_events WHERE id = ?1", params![event_id], |row| row.get(0))
                .optional()?;
            if let Some(entry_id) = seen {
                tx.commit()?;
                return Ok(AddResult {
                    accepted: true,
                    reason: CaptureReason::Duplicate.as_str().to_string(),
                    entry_id,
                    pruned: 0,
                });
            }
        }

        // Copying the same text twice in a row must not move it or touch its timestamp.
        let top: Option<(String, String)> = tx
            .query_row(
                "SELECT id, text FROM entries ORDER BY ts DESC, rowid ASC LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((top_id, top_text)) = top {
            if top_text == request.text {
                remember_event(&tx, event_id, &top_id, now)?;
                tx.commit()?;
                return Ok(AddResult::stored(CaptureReason::Duplicate, top_id, 0));
            }
        }

        let existing: Option<(String, String)> = tx
            .query_row(
                "SELECT id, text FROM entries WHERE text_hash = ?1",
                params![hash],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;

        let (entry_id, reason) = match existing {
            Some((id, text)) if text == request.text => {
                // Re-copy of an older entry: it becomes the newest one and keeps id + pin state.
                tx.execute("UPDATE entries SET ts = ?1 WHERE id = ?2", params![now, id])?;
                (id, CaptureReason::Bumped)
            }
            Some(_) => {
                // SHA-256 collision between two different texts. Refuse rather than merge them.
                return Err(Error::InvalidArgument(
                    "text hash collision; refusing to merge two different entries".into(),
                ));
            }
            None => {
                let id = new_entry_id(now);
                tx.execute(
                    "INSERT INTO entries (id, text, text_hash, ts, pinned, source_app) \
                     VALUES (?1, ?2, ?3, ?4, 0, ?5)",
                    params![id, request.text, hash, now, request.source_app],
                )?;
                (id, CaptureReason::Stored)
            }
        };

        let pruned = prune_tx(&tx, &settings.limits, now)?;
        remember_event(&tx, event_id, &entry_id, now)?;
        tx.commit()?;

        Ok(AddResult::stored(reason, entry_id, pruned))
    }

    pub fn list(&self, limit: u32) -> Result<Vec<Entry>> {
        let limit = normalize_limit(limit);
        let sql = format!("SELECT {ENTRY_COLUMNS} FROM entries {ENTRY_ORDER} LIMIT ?1");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![limit], row_to_entry)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// Case-insensitive substring search, newest first.
    ///
    /// ASCII queries use SQLite's `lower()` as a cheap prefilter and are then matched exactly in
    /// Rust; other queries scan the table because SQLite cannot case-fold non-ASCII text.
    pub fn search(&self, query: &str, limit: u32) -> Result<Vec<Entry>> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return self.list(limit);
        }
        let limit = normalize_limit(limit) as usize;

        let (sql, prefilter) = if needle.is_ascii() {
            (
                format!(
                    "SELECT {ENTRY_COLUMNS} FROM entries WHERE instr(lower(text), ?1) > 0 {ENTRY_ORDER}"
                ),
                true,
            )
        } else {
            (format!("SELECT {ENTRY_COLUMNS} FROM entries {ENTRY_ORDER}"), false)
        };

        let mut stmt = self.conn.prepare(&sql)?;
        let rows = if prefilter {
            stmt.query_map(params![needle], row_to_entry)?
        } else {
            stmt.query_map([], row_to_entry)?
        };

        let mut out = Vec::new();
        for row in rows {
            let entry = row?;
            if entry.text.to_lowercase().contains(&needle) {
                out.push(entry);
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    pub fn set_pinned(&mut self, id: &str, pinned: bool) -> Result<bool> {
        let changed = self.conn.execute(
            "UPDATE entries SET pinned = ?1 WHERE id = ?2",
            params![pinned as i64, id],
        )?;
        Ok(changed > 0)
    }

    pub fn delete(&mut self, id: &str) -> Result<bool> {
        let changed = self.conn.execute("DELETE FROM entries WHERE id = ?1", params![id])?;
        Ok(changed > 0)
    }

    /// Clears history. Pinned entries are kept by default, matching the popup's "Clear all".
    pub fn clear(&mut self, keep_pinned: bool) -> Result<i64> {
        let removed = if keep_pinned {
            self.conn.execute("DELETE FROM entries WHERE pinned = 0", [])?
        } else {
            self.conn.execute("DELETE FROM entries", [])?
        };
        Ok(removed as i64)
    }

    /// Drops expired and excess entries. Returns how many rows were removed.
    pub fn prune(&mut self) -> Result<i64> {
        let limits = self.settings()?.limits;
        let now = self.now();
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let removed = prune_tx(&tx, &limits, now)?;
        tx.commit()?;
        Ok(removed)
    }

    pub fn counts(&self) -> Result<(i64, i64)> {
        let row: (i64, i64) = self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(pinned), 0) FROM entries",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(row)
    }

    /// One entry by id, or `None`. Used by clients that hold an id and need the text.
    pub fn get_entry(&self, id: &str) -> Result<Option<Entry>> {
        let sql = format!("SELECT {ENTRY_COLUMNS} FROM entries WHERE id = ?1");
        Ok(self.conn.query_row(&sql, params![id], row_to_entry).optional()?)
    }

    /// Aggregate numbers for the dashboard, computed by SQLite so a client never counts history
    /// itself (and can never disagree with the database).
    pub fn stats(&self, now: i64) -> Result<Stats> {
        let (entries, pinned, total_chars, last_ts): (i64, i64, i64, Option<i64>) =
            self.conn.query_row(
                "SELECT COUNT(*), COALESCE(SUM(pinned), 0), COALESCE(SUM(LENGTH(text)), 0), MAX(ts) \
                 FROM entries",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )?;
        let recent_entries: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM entries WHERE ts >= ?1",
            params![now.saturating_sub(86_400_000)],
            |row| row.get(0),
        )?;
        Ok(Stats { entries, pinned, recent_entries, total_chars, last_ts, generated_at: now })
    }

    // ---- desktop-application state ---------------------------------------------------------

    pub fn delete_meta(&self, key: &str) -> Result<()> {
        self.conn
            .execute("DELETE FROM meta WHERE key = ?1", params![key])?;
        Ok(())
    }

    /// Remembers a copy request for the shell to pick up. Idempotent: the newest request wins.
    pub fn set_pending_copy(&mut self, entry_id: &str, now: i64) -> Result<()> {
        let payload = serde_json::to_string(&PendingCopy { id: entry_id.to_string(), ts: now })?;
        self.set_meta(PENDING_COPY_KEY, &payload)
    }

    /// Returns and clears a pending copy request. Expired or malformed requests become `None`.
    pub fn take_pending_copy(&mut self, now: i64, ttl_ms: i64) -> Result<Option<String>> {
        let Some(raw) = self.meta(PENDING_COPY_KEY)? else {
            return Ok(None);
        };
        self.delete_meta(PENDING_COPY_KEY)?;
        let Ok(payload) = serde_json::from_str::<PendingCopy>(&raw) else {
            return Ok(None);
        };
        if now.saturating_sub(payload.ts) > ttl_ms {
            return Ok(None);
        }
        Ok(Some(payload.id))
    }

    pub fn ui_settings(&self) -> Result<UiSettings> {
        let raw = self.meta(UI_SETTINGS_KEY)?;
        Ok(raw
            .and_then(|json| serde_json::from_str::<UiSettings>(&json).ok())
            .unwrap_or_default())
    }

    /// Stores desktop-application preferences and returns what was written.
    pub fn set_ui_settings(&mut self, settings: &UiSettings) -> Result<UiSettings> {
        self.set_meta(UI_SETTINGS_KEY, &settings.to_json())?;
        Ok(settings.clone())
    }

    // ---- migration -------------------------------------------------------------------------

    /// Imports entries without touching existing rows. IDs, timestamps, pin state and insertion
    /// order are preserved; existing text or IDs are skipped rather than overwritten.
    pub fn import_entries(&mut self, entries: &[Entry]) -> Result<ImportReport> {
        let mut report = ImportReport::default();
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for entry in entries {
            if entry.text.trim().is_empty() {
                report.skipped_invalid += 1;
                continue;
            }
            let id = if is_usable_id(&entry.id) { entry.id.clone() } else { new_entry_id(entry.ts) };
            let inserted = tx.execute(
                "INSERT OR IGNORE INTO entries (id, text, text_hash, ts, pinned, source_app) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    id,
                    entry.text,
                    text_hash(&entry.text),
                    entry.ts,
                    entry.pinned as i64,
                    entry.source_app
                ],
            )?;
            if inserted > 0 {
                report.imported += 1;
            } else {
                report.skipped_existing += 1;
            }
        }
        tx.commit()?;
        Ok(report)
    }

    // ---- lifecycle -------------------------------------------------------------------------

    /// Forces pending WAL frames into the main database file. Called on shutdown and on `Flush`.
    pub fn flush(&self) -> Result<()> {
        // Returns a row (busy, log, checkpointed); the values are informational for us.
        self.conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_row| Ok(()))?;
        Ok(())
    }

    pub fn verify_integrity(&self) -> Result<bool> {
        let verdict: String = self.conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
        Ok(verdict == "ok")
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_healthy(&self) -> bool {
        self.healthy
    }

    pub fn note(&self) -> Option<&str> {
        self.note.as_deref()
    }
}

/// Shape stored in `meta.pending_copy`. Kept private: clients use the methods above.
#[derive(Debug, Serialize, Deserialize)]
struct PendingCopy {
    id: String,
    ts: i64,
}

fn normalize_limit(limit: u32) -> i64 {
    let limit = if limit == 0 { DEFAULT_LIST_LIMIT } else { limit.min(MAX_LIST_LIMIT) };
    limit as i64
}

fn row_to_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
    Ok(Entry {
        id: row.get(0)?,
        text: row.get(1)?,
        ts: row.get(2)?,
        pinned: row.get(3)?,
        source_app: row.get(4)?,
    })
}

fn text_hash(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    format!("{:x}", hasher.finalize())
}

fn remember_event(
    tx: &Transaction<'_>,
    event_id: Option<&str>,
    entry_id: &str,
    now: i64,
) -> Result<()> {
    if let Some(event_id) = event_id {
        tx.execute(
            "INSERT OR REPLACE INTO seen_events (id, ts, entry_id) VALUES (?1, ?2, ?3)",
            params![event_id, now, entry_id],
        )?;
    }
    Ok(())
}

/// Deletes expired and excess rows inside an existing transaction.
///
/// Pinned entries never count against `maxEntries` and are never removed by retention, which is
/// exactly what the 0.1.x `ClipboardHistory.prune()` did.
fn prune_tx(tx: &Transaction<'_>, limits: &Limits, now: i64) -> Result<i64> {
    let mut removed = 0i64;

    if limits.retention_days > 0 {
        let cutoff = now - limits.retention_days.saturating_mul(86_400_000);
        removed += tx.execute(
            "DELETE FROM entries WHERE pinned = 0 AND ts < ?1",
            params![cutoff],
        )? as i64;
    }

    removed += tx.execute(
        "DELETE FROM entries WHERE pinned = 0 AND id NOT IN ( \
             SELECT id FROM entries WHERE pinned = 0 ORDER BY ts DESC, rowid ASC LIMIT ?1 \
         )",
        params![limits.max_entries],
    )? as i64;

    // Event ids are only kept to make retries idempotent; old ones are worthless.
    tx.execute(
        "DELETE FROM seen_events WHERE ts < ?1",
        params![now.saturating_sub(SEEN_EVENT_TTL_MS)],
    )?;

    Ok(removed)
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

/// The history holds everything the user ever copied: only the owner may read it.
#[cfg(unix)]
fn restrict_file_permissions(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(metadata) = fs::metadata(path) {
        let mut permissions = metadata.permissions();
        if permissions.mode() & 0o777 != 0o600 {
            permissions.set_mode(0o600);
            let _ = fs::set_permissions(path, permissions);
        }
    }
}

#[cfg(not(unix))]
fn restrict_file_permissions(_path: &Path) {}

/// Renames a damaged database (and its WAL side files) out of the way. Returns the backup path.
fn quarantine(path: &Path) -> Result<Option<PathBuf>> {
    if !path.exists() {
        return Ok(None);
    }
    let backup = with_suffix(path, &format!(".corrupt-{}", now_ms()));
    fs::rename(path, &backup)?;
    for suffix in ["-wal", "-shm"] {
        let side = with_suffix(path, suffix);
        if side.exists() {
            // Side files belong to the quarantined database; move them together with it.
            let _ = fs::rename(&side, with_suffix(&backup, suffix));
        }
    }
    Ok(Some(backup))
}

/// Convenience for tests: an in-memory store with a controllable clock and raw limits.
#[cfg(test)]
pub fn store_with_clock(max_entries: i64, retention_days: i64) -> (Store, Arc<AtomicI64>) {
    let clock = Arc::new(AtomicI64::new(1_000));
    let mut store = Store::open_in_memory().expect("in-memory store");
    let tick = clock.clone();
    store.set_clock(move || tick.load(Ordering::SeqCst));
    store
        .force_limits(Limits { max_entries, retention_days, max_chars: 100_000 })
        .expect("limits");
    (store, clock)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DEFAULT_MAX_CHARS, MAX_MAX_CHARS};

    fn request(text: &str) -> AddRequest {
        AddRequest { text: text.to_string(), ..Default::default() }
    }

    fn event(text: &str, event_id: &str) -> AddRequest {
        AddRequest { text: text.to_string(), event_id: Some(event_id.to_string()), ..Default::default() }
    }

    fn tick(clock: &Arc<AtomicI64>, by: i64) {
        clock.fetch_add(by, Ordering::SeqCst);
    }

    fn texts(entries: &[Entry]) -> Vec<String> {
        entries.iter().map(|e| e.text.clone()).collect()
    }

    fn sorted_texts(entries: &[Entry]) -> Vec<String> {
        let mut out = texts(entries);
        out.sort();
        out
    }

    #[test]
    fn adds_entries_newest_first_and_keeps_unicode() {
        let (mut store, clock) = store_with_clock(200, 0);
        store.add(&request("one")).unwrap();
        tick(&clock, 10);
        store.add(&request("خط اول\nخط دوم 🌿")).unwrap();

        let entries = store.list(0).unwrap();
        assert_eq!(texts(&entries), vec!["خط اول\nخط دوم 🌿", "one"]);
        assert!(entries[0].ts > entries[1].ts, "timestamps increase");
    }

    #[test]
    fn rejects_consecutive_duplicates_without_touching_the_row() {
        let (mut store, _clock) = store_with_clock(200, 0);
        let first = store.add(&request("a")).unwrap();
        assert!(first.accepted);
        let before = store.list(0).unwrap();

        let second = store.add(&request("a")).unwrap();
        assert!(second.accepted, "the service handled it");
        assert_eq!(second.reason, "duplicate");
        assert_eq!(store.counts().unwrap().0, 1);
        assert_eq!(store.list(0).unwrap()[0].ts, before[0].ts, "timestamp unchanged");
    }

    #[test]
    fn re_copy_of_older_entry_moves_it_up_and_keeps_pin_and_id() {
        let (mut store, clock) = store_with_clock(200, 0);
        let a = store.add(&event("a", "e1")).unwrap().entry_id.unwrap();
        assert!(store.set_pinned(&a, true).unwrap());
        tick(&clock, 10);
        store.add(&request("b")).unwrap();
        tick(&clock, 10);
        let again = store.add(&request("a")).unwrap();

        assert_eq!(again.reason, "bumped");
        assert_eq!(again.entry_id.as_deref(), Some(a.as_str()));
        let entries = store.list(0).unwrap();
        assert_eq!(texts(&entries), vec!["a", "b"]);
        assert!(entries[0].pinned, "pin state survives a re-copy");
    }

    #[test]
    fn enforces_max_entries() {
        let (mut store, clock) = store_with_clock(3, 0);
        for i in 0..10 {
            store.add(&request(&format!("x{i}"))).unwrap();
            tick(&clock, 1);
        }
        assert_eq!(texts(&store.list(0).unwrap()), vec!["x9", "x8", "x7"]);
    }

    #[test]
    fn pinned_entries_survive_cleanup_and_do_not_count_against_the_limit() {
        let (mut store, clock) = store_with_clock(2, 0);
        let keep = store.add(&request("keep")).unwrap().entry_id.unwrap();
        assert!(store.set_pinned(&keep, true).unwrap());
        for i in 0..5 {
            tick(&clock, 1);
            store.add(&request(&format!("x{i}"))).unwrap();
        }
        assert_eq!(sorted_texts(&store.list(0).unwrap()), vec!["keep", "x3", "x4"]);
    }

    #[test]
    fn retention_removes_old_unpinned_entries_only() {
        let (mut store, clock) = store_with_clock(200, 1);
        store.add(&request("old")).unwrap();
        let pinned = store.add(&request("oldpin")).unwrap().entry_id.unwrap();
        assert!(store.set_pinned(&pinned, true).unwrap());

        tick(&clock, 3 * 86_400_000);
        store.add(&request("new")).unwrap();

        assert_eq!(sorted_texts(&store.list(0).unwrap()), vec!["new", "oldpin"]);
    }

    #[test]
    fn delete_and_clear_respect_pins() {
        let (mut store, clock) = store_with_clock(200, 0);
        for text in ["a", "b", "c"] {
            store.add(&request(text)).unwrap();
            tick(&clock, 10);
        }
        // Newest first: c, b, a.
        let middle = store.list(0).unwrap()[1].id.clone();
        assert!(store.delete(&middle).unwrap(), "deletes b");
        assert!(!store.delete("nope").unwrap());

        let top = store.list(0).unwrap()[0].id.clone();
        assert!(store.set_pinned(&top, true).unwrap(), "pins c");
        assert_eq!(store.clear(true).unwrap(), 1, "only the unpinned a is removed");
        assert_eq!(texts(&store.list(0).unwrap()), vec!["c"]);

        assert_eq!(store.clear(false).unwrap(), 1);
        assert_eq!(store.counts().unwrap(), (0, 0));
    }

    #[test]
    fn rejects_empty_oversized_and_privacy_blocked_input() {
        let (mut store, _clock) = store_with_clock(200, 0);
        // Below the schema minimum on purpose: this is the store's own limit check.
        store.force_limits(Limits { max_chars: 10, ..Default::default() }).unwrap();

        assert_eq!(store.add(&request("")).unwrap().reason, "empty");
        assert_eq!(store.add(&request("   \n\t")).unwrap().reason, "empty");
        assert_eq!(store.add(&request(&"x".repeat(11))).unwrap().reason, "too-long");
        assert!(store.add(&request("1234567890")).unwrap().accepted);
        assert_eq!(store.counts().unwrap().0, 1);

        let private = Settings { private_mode: true, ..Default::default() };
        store.update_settings(private).unwrap();
        assert_eq!(store.add(&request("while private")).unwrap().reason, "private");

        let paused = Settings { monitoring_enabled: false, ..Default::default() };
        store.update_settings(paused).unwrap();
        assert_eq!(store.add(&request("while paused")).unwrap().reason, "paused");

        let excluded = Settings {
            excluded_apps: vec!["org.keepassxc.keepassxc".into()],
            ..Default::default()
        };
        store.update_settings(excluded).unwrap();
        let blocked = AddRequest {
            text: "secret".into(),
            app_ids: vec!["org.keepassxc.KeePassXC.desktop".into()],
            ..Default::default()
        };
        assert_eq!(store.add(&blocked).unwrap().reason, "excluded-app");

        let hint = AddRequest {
            text: "secret".into(),
            mime_types: vec!["x-kde-passwordManagerHint".into()],
            ..Default::default()
        };
        assert_eq!(store.add(&hint).unwrap().reason, "sensitive-hint");
    }

    #[test]
    fn repeated_event_ids_are_idempotent() {
        let (mut store, _clock) = store_with_clock(200, 0);
        let first = store.add(&event("once", "evt-1")).unwrap();
        assert_eq!(first.reason, "");
        let second = store.add(&event("once", "evt-1")).unwrap();

        assert_eq!(store.counts().unwrap().0, 1, "retry must not duplicate");
        assert_eq!(second.entry_id, first.entry_id);
        assert_eq!(second.reason, "duplicate");
    }

    #[test]
    fn retry_after_a_delete_does_not_resurrect_the_entry() {
        let (mut store, _clock) = store_with_clock(200, 0);
        let id = store.add(&event("gone", "evt-2")).unwrap().entry_id.unwrap();
        assert!(store.delete(&id).unwrap());
        let retry = store.add(&event("gone", "evt-2")).unwrap();

        assert!(retry.accepted);
        assert_eq!(store.counts().unwrap().0, 0);
    }

    #[test]
    fn search_is_case_insensitive_for_ascii_and_unicode() {
        let (mut store, clock) = store_with_clock(200, 0);
        store.add(&request("Hello World")).unwrap();
        tick(&clock, 10);
        store.add(&request("line1\nNEEDLE here")).unwrap();
        tick(&clock, 10);
        store.add(&request("سلام دنیا")).unwrap();
        tick(&clock, 10);
        store.add(&request("ÄPFEL und Birnen")).unwrap();

        assert_eq!(store.search("needle", 0).unwrap().len(), 1);
        assert_eq!(store.search("HELLO", 0).unwrap().len(), 1);
        assert_eq!(store.search("دنیا", 0).unwrap().len(), 1);
        assert_eq!(store.search("äpfel", 0).unwrap().len(), 1, "non-ASCII case folding");
        assert_eq!(store.search("", 0).unwrap().len(), 4);
        assert_eq!(store.search("zzz", 0).unwrap().len(), 0);

        let limited = store.search("", 2).unwrap();
        assert_eq!(texts(&limited), vec!["ÄPFEL und Birnen", "سلام دنیا"]);
    }

    #[test]
    fn import_preserves_ids_timestamps_pins_and_order() {
        let (mut store, _clock) = store_with_clock(200, 0);
        let entries = vec![
            Entry::new("abc-0", "newest", 300, false),
            Entry::new("abc-1", "pinned", 200, true),
            Entry::new("abc-2", "oldest", 100, false),
        ];
        let report = store.import_entries(&entries).unwrap();
        assert_eq!(report.imported, 3);
        assert_eq!(report.skipped_existing, 0);

        let stored = store.list(0).unwrap();
        assert_eq!(texts(&stored), vec!["newest", "pinned", "oldest"]);
        assert_eq!(stored[1].id, "abc-1");
        assert_eq!(stored[1].ts, 200);
        assert!(stored[1].pinned);

        // Importing the same file again changes nothing.
        let again = store.import_entries(&entries).unwrap();
        assert_eq!(again.imported, 0);
        assert_eq!(again.skipped_existing, 3);
        assert_eq!(store.counts().unwrap().0, 3);
    }

    #[test]
    fn import_skips_invalid_records_and_keeps_valid_ones() {
        let (mut store, _clock) = store_with_clock(200, 0);
        let entries = vec![
            Entry::new("a", "keep", 10, false),
            Entry::new("b", "   ", 9, false),
            Entry::new("c", "keep", 8, false),
        ];
        let report = store.import_entries(&entries).unwrap();
        assert_eq!(report.imported, 1);
        assert_eq!(report.skipped_invalid, 1);
        assert_eq!(report.skipped_existing, 1);
        assert_eq!(texts(&store.list(0).unwrap()), vec!["keep"]);
    }

    #[test]
    fn file_roundtrip_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        let clock = Arc::new(AtomicI64::new(1_000));
        {
            let (mut store, _report) = Store::open(&path).unwrap();
            let ticker = clock.clone();
            store.set_clock(move || ticker.load(Ordering::SeqCst));
            store.add(&request("persist me — سلام")).unwrap();

            tick(&clock, 10);
            let pinned = store.add(&request("pinned one")).unwrap().entry_id.unwrap();
            store.set_pinned(&pinned, true).unwrap();
            store.flush().unwrap();
        }
        let (store, report) = Store::open(&path).unwrap();
        assert!(report.quarantined.is_none());
        let entries = store.list(0).unwrap();
        assert_eq!(texts(&entries), vec!["pinned one", "persist me — سلام"]);
        assert!(entries[0].pinned);
    }

    #[test]
    fn damaged_database_is_quarantined_not_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        let garbage = b"this is not a sqlite database, and must never be thrown away";
        fs::write(&path, garbage).unwrap();

        let (store, report) = Store::open(&path).unwrap();
        let backup = report.quarantined.expect("a backup path is reported");
        assert_eq!(fs::read(&backup).unwrap(), garbage, "original bytes kept");
        assert!(!store.is_healthy());
        assert!(report.note.is_some());
        assert_eq!(store.counts().unwrap().0, 0);
        assert!(path.exists(), "a fresh database is in place");
    }

    #[test]
    fn settings_roundtrip_is_clamped_and_survives_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        {
            let (mut store, _report) = Store::open(&path).unwrap();
            let applied = store
                .update_settings(Settings {
                    limits: Limits { max_entries: 1, retention_days: -1, max_chars: 99_999_999 },
                    excluded_apps: vec!["Foo.desktop".into(), "foo".into()],
                    detect_password_hints: false,
                    ..Default::default()
                })
                .unwrap();
            assert_eq!(applied.limits.max_entries, 10);
            assert_eq!(applied.limits.retention_days, 0);
            assert_eq!(applied.limits.max_chars, MAX_MAX_CHARS);
            assert_eq!(applied.excluded_apps, vec!["foo"]);
            assert!(!applied.detect_password_hints);
        }
        let (store, _report) = Store::open(&path).unwrap();
        let settings = store.settings().unwrap();
        assert_eq!(settings.limits.max_entries, 10);
        assert_eq!(settings.excluded_apps, vec!["foo"]);
    }

    #[test]
    fn default_limits_match_the_extension() {
        let (store, _clock) = store_with_clock(200, 0);
        let settings = store.settings().unwrap();
        assert_eq!(settings.limits.max_entries, 200);
        assert_eq!(settings.limits.max_chars, DEFAULT_MAX_CHARS);
        assert_eq!(settings.limits.retention_days, 0);
    }

    #[test]
    fn list_limit_zero_returns_the_default_page() {
        let (mut store, _clock) = store_with_clock(200, 0);
        for i in 0..3 {
            store.add(&request(&format!("e{i}"))).unwrap();
        }
        assert_eq!(store.list(0).unwrap().len(), 3);
        assert_eq!(store.list(2).unwrap().len(), 2);
    }

    #[test]
    fn stats_count_entries_pins_and_the_last_day() {
        let (mut store, clock) = store_with_clock(200, 0);
        let first = store.add(&request("one")).unwrap().entry_id.unwrap();
        assert!(store.set_pinned(&first, true).unwrap());
        tick(&clock, 10);
        store.add(&request("two")).unwrap();

        let now = clock.load(Ordering::SeqCst);
        let stats = store.stats(now).unwrap();
        assert_eq!(stats.entries, 2);
        assert_eq!(stats.pinned, 1);
        assert_eq!(stats.recent_entries, 2);
        assert_eq!(stats.total_chars, 6);
        assert_eq!(stats.last_ts, Some(now));
        assert_eq!(stats.generated_at, now);

        tick(&clock, 2 * 86_400_000);
        store.add(&request("three")).unwrap();
        let later = clock.load(Ordering::SeqCst);
        let stats = store.stats(later).unwrap();
        assert_eq!(stats.entries, 3);
        assert_eq!(stats.recent_entries, 1, "only the newest is within 24h");
    }

    #[test]
    fn stats_of_an_empty_history_are_zero_not_null() {
        let (store, clock) = store_with_clock(200, 0);
        let stats = store.stats(clock.load(Ordering::SeqCst)).unwrap();
        assert_eq!((stats.entries, stats.pinned, stats.recent_entries, stats.total_chars), (0, 0, 0, 0));
        assert_eq!(stats.last_ts, None);
    }

    #[test]
    fn get_entry_returns_the_text_or_none() {
        let (mut store, _clock) = store_with_clock(200, 0);
        let id = store.add(&request("hello")).unwrap().entry_id.unwrap();
        let entry = store.get_entry(&id).unwrap().expect("entry");
        assert_eq!(entry.text, "hello");
        assert_eq!(entry.id, id);
        assert!(store.get_entry("missing").unwrap().is_none());
    }

    #[test]
    fn a_pending_copy_request_is_returned_once() {
        let (mut store, clock) = store_with_clock(200, 0);
        let now = clock.load(Ordering::SeqCst);
        store.set_pending_copy("entry-1", now).unwrap();

        assert_eq!(
            store.take_pending_copy(now, PENDING_COPY_TTL_MS).unwrap(),
            Some("entry-1".to_string())
        );
        assert_eq!(store.take_pending_copy(now, PENDING_COPY_TTL_MS).unwrap(), None);
    }

    #[test]
    fn an_expired_or_broken_pending_copy_is_discarded() {
        let (mut store, clock) = store_with_clock(200, 0);
        let now = clock.load(Ordering::SeqCst);
        store.set_pending_copy("old", now).unwrap();
        assert_eq!(
            store.take_pending_copy(now + PENDING_COPY_TTL_MS + 1, PENDING_COPY_TTL_MS).unwrap(),
            None
        );

        store.set_meta(PENDING_COPY_KEY, "{not json").unwrap();
        assert_eq!(store.take_pending_copy(now, PENDING_COPY_TTL_MS).unwrap(), None);
        assert_eq!(store.meta(PENDING_COPY_KEY).unwrap(), None, "the bad value is cleared");
    }

    #[test]
    fn ui_settings_roundtrip_and_fall_back_to_defaults() {
        let (mut store, _clock) = store_with_clock(200, 0);
        use crate::ui::{CloseAction, ThemePreference, UiSettings};

        assert_eq!(store.ui_settings().unwrap(), UiSettings::default());

        let wanted = UiSettings {
            theme: ThemePreference::Dark,
            close_action: CloseAction::Hide,
            start_hidden: true,
            launch_at_login: true,
        };
        assert_eq!(store.set_ui_settings(&wanted).unwrap(), wanted);
        assert_eq!(store.ui_settings().unwrap(), wanted);

        store.set_meta(UI_SETTINGS_KEY, "{broken").unwrap();
        assert_eq!(store.ui_settings().unwrap(), UiSettings::default());
    }
}
