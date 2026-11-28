//! Read-only inspection of the database for `cbh-daemon --status`.
//!
//! Hard rule: this module must never create, repair, quarantine, migrate or initialize anything.
//! A status command that can modify user data is a foot-gun, so:
//!
//! * the database is opened **immutable and read-only** (`file:…?immutable=1`, `SQLITE_OPEN_READ_ONLY`),
//!   which cannot write, cannot create a WAL index, and never touches the `-wal`/`-shm` files;
//! * when a non-empty `-wal` exists, the live service owns uncheckpointed writes, so counts are
//!   reported as *not exact* instead of being read from a database that is being modified;
//! * a database that cannot be read is reported in `healthy`/`note` and left alone.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};

use crate::migration::{META_VERDICT, MIGRATED_VERDICTS};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DbSnapshot {
    pub path: PathBuf,
    pub exists: bool,
    /// False when the schema has not been created yet (fresh install).
    pub initialized: bool,
    pub entries: i64,
    pub pinned: i64,
    /// False when the file is unreadable or fails a quick integrity check.
    pub healthy: bool,
    /// False when the numbers could not be read from a quiescent file (a live service is writing).
    pub exact: bool,
    pub note: Option<String>,
    pub schema_version: Option<i64>,
    pub migrated: bool,
}

impl DbSnapshot {
    /// True when the numbers in this snapshot can be trusted as-is.
    pub fn available(&self) -> bool {
        self.exists && self.healthy && self.exact
    }
}

/// Reads a snapshot without writing anything. Never returns an error: problems are reported in
/// `healthy`/`exact`/`note`, because a status command must always answer.
pub fn read_snapshot(path: &Path) -> DbSnapshot {
    let mut snapshot = DbSnapshot {
        path: path.to_path_buf(),
        exists: path.exists(),
        initialized: false,
        entries: 0,
        pinned: 0,
        healthy: true,
        exact: true,
        note: None,
        schema_version: None,
        migrated: false,
    };

    if !snapshot.exists {
        snapshot.note = Some("the database does not exist yet".to_string());
        return snapshot;
    }

    if wal_has_data(path) {
        // Opening a WAL database read-only can require creating the -shm index, and immutable reads
        // would race the writer. Report instead of touching it.
        snapshot.exact = false;
        snapshot.note = Some(
            "the running service holds uncheckpointed writes; ask it for Status() over D-Bus for \
             live numbers"
                .to_string(),
        );
        return snapshot;
    }

    let conn = match open_immutable(path) {
        Ok(conn) => conn,
        Err(err) => {
            snapshot.healthy = false;
            snapshot.note = Some(format!("cannot open read-only: {err}"));
            return snapshot;
        }
    };

    // Belt and braces: a future edit must not be able to write through this connection.
    if let Err(err) = conn.execute_batch("PRAGMA query_only=ON;") {
        snapshot.healthy = false;
        snapshot.exact = false;
        snapshot.note = Some(format!("cannot set query_only: {err}"));
        return snapshot;
    }

    let has_entries = match table_exists(&conn, "entries") {
        Ok(found) => found,
        Err(err) => {
            snapshot.healthy = false;
            snapshot.note = Some(format!("cannot read the schema: {err}"));
            return snapshot;
        }
    };
    if !has_entries {
        snapshot.note = Some("the database has no history table yet".to_string());
        return snapshot;
    }
    snapshot.initialized = true;

    match conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(pinned), 0) FROM entries",
        [],
        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
    ) {
        Ok((entries, pinned)) => {
            snapshot.entries = entries;
            snapshot.pinned = pinned;
        }
        Err(err) => {
            snapshot.healthy = false;
            snapshot.exact = false;
            snapshot.note = Some(format!("cannot count entries: {err}"));
        }
    }

    if table_exists(&conn, "meta").unwrap_or(false) {
        if let Ok(value) = conn.query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get::<_, String>(0),
        ) {
            snapshot.schema_version = value.parse::<i64>().ok();
        }
        if let Ok(value) = conn.query_row(
            "SELECT value FROM meta WHERE key = ?1",
            [META_VERDICT],
            |row| row.get::<_, String>(0),
        ) {
            snapshot.migrated = MIGRATED_VERDICTS.contains(&value.as_str());
        }
    }

    match conn.query_row("PRAGMA quick_check(1)", [], |row| row.get::<_, String>(0)) {
        Ok(verdict) if verdict == "ok" => {}
        Ok(verdict) => {
            snapshot.healthy = false;
            snapshot.note = Some(format!("quick_check: {verdict}"));
        }
        Err(err) => {
            snapshot.healthy = false;
            snapshot.exact = false;
            snapshot.note = Some(format!("quick_check failed: {err}"));
        }
    }

    snapshot
}

fn table_exists(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
        [name],
        |row| row.get::<_, i64>(0).map(|count| count > 0),
    )
}

fn side_file(path: &Path, suffix: &str) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(suffix);
    PathBuf::from(os)
}

fn wal_has_data(path: &Path) -> bool {
    fs::metadata(side_file(path, "-wal")).map(|meta| meta.len() > 0).unwrap_or(false)
}

/// `file:<percent-encoded path>?immutable=1`: no locking, no WAL index, no writes.
fn open_immutable(path: &Path) -> rusqlite::Result<Connection> {
    let uri = format!("{}?immutable=1", file_uri(path));
    Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
}

fn file_uri(path: &Path) -> String {
    const SAFE: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-._~/";
    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len() + 8);
    out.push_str("file:");
    for &byte in raw.as_bytes() {
        if SAFE.contains(&byte) {
            out.push(byte as char);
        } else {
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{AddRequest, Entry};
    use crate::store::Store;

    fn add(store: &mut Store, text: &str) -> String {
        store
            .add(&AddRequest { text: text.to_string(), ..Default::default() })
            .expect("add")
            .entry_id
            .expect("entry id")
    }

    fn file_bytes(path: &Path) -> Vec<u8> {
        fs::read(path).expect("read file")
    }

    fn dir_entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .expect("dir")
            .map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_missing_database_is_reported_and_not_created() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        let snapshot = read_snapshot(&path);

        assert!(!snapshot.exists);
        assert!(!snapshot.initialized);
        assert!(!snapshot.available());
        assert!(snapshot.note.as_deref().unwrap_or_default().contains("does not exist"));
        assert!(!path.exists(), "--status must not create the database");
        assert!(dir_entries(dir.path()).is_empty(), "--status must not create side files");
    }

    #[test]
    fn a_healthy_database_is_described_without_being_touched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        {
            let (mut store, _report) = Store::open(&path).unwrap();
            let first = add(&mut store, "one");
            assert!(store.set_pinned(&first, true).unwrap());
            add(&mut store, "two");
            store.flush().unwrap();
        }

        let before = file_bytes(&path);
        let listing_before = dir_entries(dir.path());
        let snapshot = read_snapshot(&path);

        assert!(snapshot.exists);
        assert!(snapshot.initialized);
        assert!(snapshot.healthy, "note: {:?}", snapshot.note);
        assert!(snapshot.exact, "note: {:?}", snapshot.note);
        assert!(snapshot.available());
        assert_eq!(snapshot.entries, 2);
        assert_eq!(snapshot.pinned, 1);
        assert_eq!(snapshot.schema_version, Some(crate::store::SCHEMA_VERSION));
        assert!(!snapshot.migrated);
        assert_eq!(file_bytes(&path), before, "the database file is unchanged");
        assert_eq!(dir_entries(dir.path()), listing_before, "no -shm/-wal side files appear");
    }

    #[test]
    fn a_database_in_active_use_is_not_read_at_all() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        {
            let (mut store, _report) = Store::open(&path).unwrap();
            add(&mut store, "one");
            store.flush().unwrap();
        }
        // Simulate a writer holding an uncheckpointed WAL.
        fs::write(side_file(&path, "-wal"), b"not really a wal file").unwrap();
        let before = file_bytes(&path);
        let listing_before = dir_entries(dir.path());

        let snapshot = read_snapshot(&path);
        assert!(!snapshot.exact);
        assert!(!snapshot.available());
        assert!(snapshot.note.as_deref().unwrap_or_default().contains("uncheckpointed"));
        assert_eq!(file_bytes(&path), before);
        assert_eq!(dir_entries(dir.path()), listing_before, "nothing is created or removed");
    }

    #[test]
    fn a_corrupt_database_is_reported_but_never_quarantined() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        let garbage = b"definitely not a sqlite database";
        fs::write(&path, garbage).unwrap();

        let snapshot = read_snapshot(&path);
        assert!(!snapshot.healthy);
        assert!(snapshot.note.is_some());
        assert!(!snapshot.available());
        assert_eq!(file_bytes(&path), garbage, "the damaged file is left exactly as it was");
        assert_eq!(dir_entries(dir.path()), vec!["history.sqlite3".to_string()],
            "--status must not create a quarantine copy");
    }

    #[test]
    fn an_uninitialized_database_is_not_initialized_by_the_probe() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE unrelated (x INTEGER);").unwrap();
        }
        let before = file_bytes(&path);
        let snapshot = read_snapshot(&path);

        assert!(snapshot.exists);
        assert!(!snapshot.initialized);
        assert!(snapshot.healthy);
        assert_eq!(snapshot.entries, 0);
        assert_eq!(file_bytes(&path), before, "no schema was created");
    }

    #[test]
    fn migration_state_is_visible_but_not_changed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        let json_path = dir.path().join("history.json");
        fs::write(&json_path, br#"{"version":1,"entries":[{"id":"a","text":"imported","ts":1}]}"#)
            .unwrap();
        {
            let (mut store, _report) = Store::open(&path).unwrap();
            crate::migration::migrate(&mut store, &json_path).unwrap();
            store.flush().unwrap();
        }

        let before = file_bytes(&path);
        let snapshot = read_snapshot(&path);
        assert!(snapshot.migrated);
        assert_eq!(snapshot.entries, 1);
        assert_eq!(file_bytes(&path), before);
    }

    #[test]
    fn imported_entries_keep_their_pin_in_the_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        {
            let (mut store, _report) = Store::open(&path).unwrap();
            store
                .import_entries(&[
                    Entry::new("a", "pinned", 10, true),
                    Entry::new("b", "plain", 9, false),
                ])
                .unwrap();
            store.flush().unwrap();
        }
        let snapshot = read_snapshot(&path);
        assert_eq!((snapshot.entries, snapshot.pinned), (2, 1));
    }

    #[test]
    fn paths_with_spaces_and_unicode_are_encoded_for_the_uri() {
        assert_eq!(file_uri(Path::new("/tmp/a b/c#d%")), "file:/tmp/a%20b/c%23d%25");
        assert_eq!(file_uri(Path::new("/tmp/تست")), "file:/tmp/%D8%AA%D8%B3%D8%AA");
    }
}
