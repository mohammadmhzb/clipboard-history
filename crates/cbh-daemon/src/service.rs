//! The D-Bus surface. Every method here is a thin wrapper around `cbh-core`; no business rule is
//! duplicated, so the extension and any future client see identical behaviour.
//!
//! Payloads are JSON strings. That keeps the interface stable while the payload grows (new fields
//! are ignored by old clients, serde defaults fill gaps in new ones) and avoids a breaking change
//! every time an entry gains a field. Clients parse them with `JSON.parse`.
//!
//! Database work runs on a blocking thread pool (`blocking::unblock`), never on the executor thread
//! that serves D-Bus, so a slow disk cannot stall the service.
//!
//! `Changed(reason)` is emitted after a mutation that actually altered history. It is advisory: a
//! missed signal only costs a refresh, and clients must not depend on exact delivery.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use cbh_core::status::read_snapshot;
use cbh_core::{migration, AddRequest, Entry, Settings, Store, UiSettings, PROTOCOL_VERSION};
use zbus::fdo;

use crate::shortcut;

pub const SERVICE_NAME: &str = "org.clipboardhistory.Service";
pub const SERVICE_PATH: &str = "/org/clipboardhistory/Service";
pub const SERVICE_INTERFACE: &str = "org.clipboardhistory.Service";

pub struct Service {
    store: Arc<Mutex<Store>>,
    connection: zbus::Connection,
    version: String,
    started_at_ms: i64,
    started: Instant,
}

impl Service {
    pub fn new(
        store: Arc<Mutex<Store>>,
        version: impl Into<String>,
        started_at_ms: i64,
        connection: zbus::Connection,
    ) -> Self {
        Self {
            store,
            connection,
            version: version.into(),
            started_at_ms,
            started: Instant::now(),
        }
    }

    /// Runs one database operation on a blocking thread. The mutex keeps operations serialised;
    /// nothing here touches the D-Bus executor.
    async fn with_store<T, F>(&self, work: F) -> fdo::Result<T>
    where
        T: Send + 'static,
        F: FnOnce(&mut Store) -> cbh_core::Result<T> + Send + 'static,
    {
        let store = Arc::clone(&self.store);
        blocking::unblock(move || {
            let mut guard: MutexGuard<'_, Store> =
                store.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            work(&mut guard)
        })
        .await
        .map_err(to_dbus)
    }

    /// Best effort: a failed signal must never fail the method that caused it.
    async fn emit_changed(&self, reason: &str) {
        if let Err(err) = self
            .connection
            .emit_signal(None::<&str>, SERVICE_PATH, SERVICE_INTERFACE, "Changed", &(reason,))
            .await
        {
            eprintln!("cbh-daemon: could not emit Changed({reason}): {err}");
        }
    }

    /// Tells the shell to put an entry on the clipboard. Best effort for the same reason.
    async fn emit_copy_requested(&self, entry_id: &str) {
        if let Err(err) = self
            .connection
            .emit_signal(
                None::<&str>,
                SERVICE_PATH,
                SERVICE_INTERFACE,
                "CopyRequested",
                &(entry_id,),
            )
            .await
        {
            eprintln!("cbh-daemon: could not emit CopyRequested: {err}");
        }
    }
}

/// Builds the live `Status()` payload from an open store.
pub fn build_status(
    store: &Store,
    version: &str,
    started_at_ms: i64,
    uptime_s: u64,
) -> Result<String, cbh_core::Error> {
    let (entries, pinned) = store.counts()?;
    let status = cbh_core::Status {
        protocol: PROTOCOL_VERSION,
        version: version.to_string(),
        pid: std::process::id(),
        uptime_seconds: uptime_s,
        entries,
        pinned,
        db_path: store.path().display().to_string(),
        healthy: store.is_healthy(),
        note: store.note().map(str::to_string),
        migrated: migration::is_migrated(store)?,
        started_at_ms,
    };
    Ok(serde_json::to_string(&status)?)
}

/// `cbh-daemon --status`: describes the database **without touching it**.
///
/// This is deliberately independent of `Store`: no schema is created, no damage is repaired, no
/// WAL index is produced. When the service is running it holds uncheckpointed writes, so the
/// snapshot says so instead of reading a file that is being modified.
pub fn read_only_status(path: &std::path::Path, version: &str) -> String {
    let snapshot = read_snapshot(path);
    serde_json::json!({
        "protocol": PROTOCOL_VERSION,
        "version": version,
        "readOnly": true,
        "source": "file",
        "exists": snapshot.exists,
        "available": snapshot.available(),
        "exact": snapshot.exact,
        "initialized": snapshot.initialized,
        "pid": null,
        "uptimeSeconds": 0,
        "entries": snapshot.entries,
        "pinned": snapshot.pinned,
        "dbPath": snapshot.path.display().to_string(),
        "healthy": snapshot.healthy,
        "note": snapshot.note,
        "migrated": snapshot.migrated,
        "schemaVersion": snapshot.schema_version,
        "startedAtMs": 0,
    })
    .to_string()
}

fn entries_json(entries: &[Entry]) -> fdo::Result<String> {
    serde_json::to_string(entries).map_err(|err| fdo::Error::Failed(err.to_string()))
}

fn to_dbus(err: cbh_core::Error) -> fdo::Error {
    match err {
        cbh_core::Error::InvalidArgument(message) => fdo::Error::InvalidArgs(message),
        cbh_core::Error::NotFound(id) => fdo::Error::UnknownObject(id),
        other => fdo::Error::Failed(other.to_string()),
    }
}

fn none_if_empty(value: String) -> Option<String> {
    if value.is_empty() {
        None
    } else {
        Some(value)
    }
}

fn status_name(status: &migration::MigrationStatus) -> &'static str {
    match status {
        migration::MigrationStatus::NoFile => "no-file",
        migration::MigrationStatus::AlreadyMigrated => "already-migrated",
        migration::MigrationStatus::Imported => "imported",
        migration::MigrationStatus::Partial => "partial",
        migration::MigrationStatus::Invalid => "invalid",
    }
}

// Method names are written in PascalCase and additionally named explicitly, so the published D-Bus
// members are exactly the documented ones regardless of how zbus maps Rust names.
#[allow(non_snake_case)]
#[zbus::interface(name = "org.clipboardhistory.Service")]
impl Service {
    /// Signals are declared here so they appear in D-Bus introspection. They are emitted through
    /// `Connection::emit_signal` (see `emit_changed`), which keeps the emission path simple; the
    /// declared functions themselves are never called.
    #[allow(dead_code)]
    #[zbus(signal)]
    async fn Changed(&self, _context: &zbus::object_server::SignalContext<'_>, reason: String) -> zbus::Result<()>;

    #[allow(dead_code)]
    #[zbus(signal)]
    async fn CopyRequested(&self, _context: &zbus::object_server::SignalContext<'_>, entry_id: String) -> zbus::Result<()>;

    /// Availability probe. Cheap enough to call on every reconnect.
    #[zbus(name = "Ping")]
    async fn Ping(&self) -> fdo::Result<String> {
        Ok(format!("cbh-daemon {}", self.version))
    }

    /// Returns the running daemon's version (set from CARGO_PKG_VERSION at startup).
    #[zbus(name = "GetVersion")]
    async fn GetVersion(&self) -> fdo::Result<String> {
        Ok(self.version.clone())
    }

    /// Stores one clipboard event. `event_id` is the idempotency key: resending the same value is
    /// safe and never duplicates an entry.
    #[zbus(name = "Add")]
    async fn Add(
        &self,
        text: String,
        event_id: String,
        source_app: String,
        mime_types: Vec<String>,
        app_ids: Vec<String>,
    ) -> fdo::Result<String> {
        let request = AddRequest {
            text,
            event_id: none_if_empty(event_id),
            source_app: none_if_empty(source_app),
            mime_types,
            app_ids,
        };
        let result = self.with_store(move |store| store.add(&request)).await?;

        let changed = result.accepted && result.reason != "duplicate";
        let payload = serde_json::to_string(&result)
            .map_err(|err| fdo::Error::Failed(err.to_string()))?;
        if changed {
            self.emit_changed("add").await;
        }
        Ok(payload)
    }

    /// Recent history, newest first. `limit = 0` means "a sane page" (500).
    #[zbus(name = "List")]
    async fn List(&self, limit: u32) -> fdo::Result<String> {
        let entries = self.with_store(move |store| store.list(limit)).await?;
        entries_json(&entries)
    }

    /// Case-insensitive substring search over the full history, newest first.
    #[zbus(name = "Search")]
    async fn Search(&self, query: String, limit: u32) -> fdo::Result<String> {
        let entries = self
            .with_store(move |store| store.search(&query, limit))
            .await?;
        entries_json(&entries)
    }

    #[zbus(name = "Pin")]
    async fn Pin(&self, id: String, pinned: bool) -> fdo::Result<bool> {
        let changed = self
            .with_store(move |store| store.set_pinned(&id, pinned))
            .await?;
        if changed {
            self.emit_changed("pin").await;
        }
        Ok(changed)
    }

    #[zbus(name = "Delete")]
    async fn Delete(&self, id: String) -> fdo::Result<bool> {
        let removed = self.with_store(move |store| store.delete(&id)).await?;
        if removed {
            self.emit_changed("delete").await;
        }
        Ok(removed)
    }

    /// Clears history. Pinned entries are kept unless `keep_pinned` is false.
    #[zbus(name = "Clear")]
    async fn Clear(&self, keep_pinned: bool) -> fdo::Result<u32> {
        let removed = self
            .with_store(move |store| store.clear(keep_pinned))
            .await?;
        if removed > 0 {
            self.emit_changed("clear").await;
        }
        Ok(removed.clamp(0, u32::MAX as i64) as u32)
    }

    #[zbus(name = "GetSettings")]
    async fn GetSettings(&self) -> fdo::Result<String> {
        let settings = self.with_store(|store| store.settings()).await?;
        serde_json::to_string(&settings).map_err(|err| fdo::Error::Failed(err.to_string()))
    }

    /// Applies settings (clamped to the schema range) and prunes immediately.
    #[zbus(name = "UpdateSettings")]
    async fn UpdateSettings(&self, settings: String) -> fdo::Result<String> {
        let parsed: Settings = serde_json::from_str(&settings)
            .map_err(|err| fdo::Error::InvalidArgs(format!("settings: {err}")))?;
        let applied = self
            .with_store(move |store| store.update_settings(parsed))
            .await?;
        let payload = serde_json::to_string(&applied)
            .map_err(|err| fdo::Error::Failed(err.to_string()))?;
        self.emit_changed("settings").await;
        Ok(payload)
    }

    #[zbus(name = "Status")]
    async fn Status(&self) -> fdo::Result<String> {
        let version = self.version.clone();
        let started_at_ms = self.started_at_ms;
        let uptime = self.started.elapsed().as_secs();
        self.with_store(move |store| build_status(store, &version, started_at_ms, uptime))
            .await
    }

    /// Pushes libsqlite's WAL into the main file. Used by the verification script and on shutdown.
    #[zbus(name = "Flush")]
    async fn Flush(&self) -> fdo::Result<bool> {
        self.with_store(|store| store.flush()).await?;
        Ok(true)
    }

    /// Re-imports a legacy JSON file on demand. Read-only: the file is never modified.
    #[zbus(name = "ImportLegacy")]
    async fn ImportLegacy(&self, path: String) -> fdo::Result<String> {
        let report = self
            .with_store(move |store| migration::migrate(store, std::path::Path::new(&path)))
            .await?;
        if report.imported > 0 {
            self.emit_changed("import").await;
        }
        serde_json::to_string(&serde_json::json!({
            "status": status_name(&report.status),
            "verdict": report.verdict,
            "imported": report.imported,
            "skippedExisting": report.skipped_existing,
            "skippedInvalid": report.skipped_invalid,
            "recordsSeen": report.records_seen,
            "summary": report.summary(),
        }))
        .map_err(|err| fdo::Error::Failed(err.to_string()))
    }

    /// One entry as JSON, or `null`. Used by desktop clients that hold an id.
    #[zbus(name = "GetEntry")]
    async fn GetEntry(&self, id: String) -> fdo::Result<String> {
        let entry = self.with_store(move |store| store.get_entry(&id)).await?;
        serde_json::to_string(&entry).map_err(|err| fdo::Error::Failed(err.to_string()))
    }

    /// Aggregate numbers for a dashboard. Computed by SQLite so clients never count history.
    #[zbus(name = "Stats")]
    async fn Stats(&self) -> fdo::Result<String> {
        let now = cbh_core::ids::now_ms();
        let stats = self.with_store(move |store| store.stats(now)).await?;
        serde_json::to_string(&stats).map_err(|err| fdo::Error::Failed(err.to_string()))
    }

    /// Asks the shell to put an entry back on the clipboard. The daemon never touches the clipboard
    /// itself: it records the request, emits `CopyRequested`, and the GNOME extension performs the
    /// copy. Returns false when the entry no longer exists.
    #[zbus(name = "RequestCopy")]
    async fn RequestCopy(&self, id: String) -> fdo::Result<bool> {
        let now = cbh_core::ids::now_ms();
        let lookup = id.clone();
        let exists = self
            .with_store(move |store| store.get_entry(&lookup))
            .await?
            .is_some();
        if !exists {
            return Ok(false);
        }
        let target = id.clone();
        self.with_store(move |store| store.set_pending_copy(&target, now))
            .await?;
        self.emit_copy_requested(&id).await;
        Ok(true)
    }

    /// Returns and clears the pending copy request. Empty string means "nothing pending".
    #[zbus(name = "TakePendingCopy")]
    async fn TakePendingCopy(&self) -> fdo::Result<String> {
        let now = cbh_core::ids::now_ms();
        let pending = self
            .with_store(move |store| {
                store.take_pending_copy(now, cbh_core::store::PENDING_COPY_TTL_MS)
            })
            .await?;
        Ok(pending.unwrap_or_default())
    }

    #[zbus(name = "GetUiSettings")]
    async fn GetUiSettings(&self) -> fdo::Result<String> {
        let settings = self.with_store(|store| store.ui_settings()).await?;
        Ok(settings.to_json())
    }

    /// Desktop-application preferences (theme, close behaviour, ...). Kept separate from the core
    /// settings so the extension's setting pushes cannot overwrite them.
    #[zbus(name = "UpdateUiSettings")]
    async fn UpdateUiSettings(&self, settings: String) -> fdo::Result<String> {
        let parsed: UiSettings = serde_json::from_str(&settings)
            .map_err(|err| fdo::Error::InvalidArgs(format!("ui settings: {err}")))?;
        let applied = self
            .with_store(move |store| store.set_ui_settings(&parsed))
            .await?;
        Ok(applied.to_json())
    }

    /// Current GNOME toggle shortcut, read from GSettings. Falls back to the default when the
    /// extension's schema is unavailable, so the UI always has a value to show.
    #[zbus(name = "GetShortcut")]
    async fn GetShortcut(&self) -> fdo::Result<String> {
        let shortcut = blocking::unblock(shortcut::read).await;
        Ok(serde_json::json!({
            "shortcut": shortcut,
            "default": shortcut::DEFAULT_SHORTCUT,
        })
        .to_string())
    }

    /// Validates, checks conflicts and writes the GNOME toggle shortcut.
    #[zbus(name = "SetShortcut")]
    async fn SetShortcut(&self, shortcut: String) -> fdo::Result<String> {
        let normalized = cbh_core::shortcut::normalize_accelerator(&shortcut)
            .map_err(fdo::Error::InvalidArgs)?;
        let applied = blocking::unblock(move || {
            let conflicts = shortcut::conflicts(&normalized)?;
            if !conflicts.is_empty() {
                return Err(format!(
                    "already used by GNOME: {}; choose another shortcut",
                    conflicts.join(", ")
                ));
            }
            shortcut::write(&normalized)?;
            Ok::<String, String>(normalized)
        })
        .await
        .map_err(fdo::Error::Failed)?;
        Ok(serde_json::json!({ "shortcut": applied }).to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbh_core::AddRequest;

    #[test]
    fn read_only_status_does_not_create_a_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        let json = read_only_status(&path, "test-version");
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();

        assert_eq!(value["readOnly"], true);
        assert_eq!(value["exists"], false);
        assert_eq!(value["available"], false);
        assert!(!path.exists(), "status must not create the database");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "no side files");
    }

    #[test]
    fn read_only_status_reports_real_counts_without_touching_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite3");
        {
            let (mut store, _report) = Store::open(&path).unwrap();
            store
                .add(&AddRequest { text: "one".into(), ..Default::default() })
                .unwrap();
            store.flush().unwrap();
        }
        let before = std::fs::read(&path).unwrap();
        let json = read_only_status(&path, "test-version");
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();

        assert_eq!(value["available"], true);
        assert_eq!(value["entries"], 1);
        assert_eq!(value["healthy"], true);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no side files");
    }
}
