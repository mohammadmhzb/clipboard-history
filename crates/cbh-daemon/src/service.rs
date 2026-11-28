//! The D-Bus surface. Every method here is a thin wrapper around `cbh-core`; no business rule is
//! duplicated, so the extension and any future client see identical behaviour.
//!
//! Payloads are JSON strings. That keeps the interface stable while the payload grows (new fields
//! are ignored by old clients, serde defaults fill gaps in new ones) and avoids a breaking change
//! every time an entry gains a field. Clients parse them with `JSON.parse`.

use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use cbh_core::migration;
use cbh_core::{AddRequest, Entry, Settings, Status, Store, PROTOCOL_VERSION};
use zbus::fdo;

pub const SERVICE_NAME: &str = "org.clipboardhistory.Service";
pub const SERVICE_PATH: &str = "/org/clipboardhistory/Service";

pub struct Service {
    store: Arc<Mutex<Store>>,
    version: String,
    started_at_ms: i64,
    started: Instant,
}

impl Service {
    pub fn new(store: Arc<Mutex<Store>>, version: impl Into<String>, started_at_ms: i64) -> Self {
        Self { store, version: version.into(), started_at_ms, started: Instant::now() }
    }

    fn lock(&self) -> MutexGuard<'_, Store> {
        // A panic elsewhere must not take the whole service down for the session.
        self.store.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn status_json(&self) -> Result<String, cbh_core::Error> {
        build_status(&self.lock(), &self.version, self.started_at_ms, self.started.elapsed().as_secs())
    }
}

/// Builds the `Status()` payload. Shared with `--status` so both report the same thing.
pub fn build_status(
    store: &Store,
    version: &str,
    started_at_ms: i64,
    uptime_s: u64,
) -> Result<String, cbh_core::Error> {
    let (entries, pinned) = store.counts()?;
    let status = Status {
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
    /// Availability probe. Cheap enough to call on every reconnect.
    #[zbus(name = "Ping")]
    async fn Ping(&self) -> fdo::Result<String> {
        Ok(format!("cbh-daemon {}", self.version))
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
        let mut store = self.lock();
        let result = store.add(&request).map_err(to_dbus)?;
        serde_json::to_string(&result).map_err(|err| fdo::Error::Failed(err.to_string()))
    }

    /// Recent history, newest first. `limit = 0` means "a sane page" (500).
    #[zbus(name = "List")]
    async fn List(&self, limit: u32) -> fdo::Result<String> {
        let entries = self.lock().list(limit).map_err(to_dbus)?;
        entries_json(&entries)
    }

    /// Case-insensitive substring search over the full history, newest first.
    #[zbus(name = "Search")]
    async fn Search(&self, query: String, limit: u32) -> fdo::Result<String> {
        let entries = self.lock().search(&query, limit).map_err(to_dbus)?;
        entries_json(&entries)
    }

    #[zbus(name = "Pin")]
    async fn Pin(&self, id: String, pinned: bool) -> fdo::Result<bool> {
        self.lock().set_pinned(&id, pinned).map_err(to_dbus)
    }

    #[zbus(name = "Delete")]
    async fn Delete(&self, id: String) -> fdo::Result<bool> {
        self.lock().delete(&id).map_err(to_dbus)
    }

    /// Clears history. Pinned entries are kept unless `keep_pinned` is false.
    #[zbus(name = "Clear")]
    async fn Clear(&self, keep_pinned: bool) -> fdo::Result<u32> {
        let removed = self.lock().clear(keep_pinned).map_err(to_dbus)?;
        Ok(removed.clamp(0, u32::MAX as i64) as u32)
    }

    #[zbus(name = "GetSettings")]
    async fn GetSettings(&self) -> fdo::Result<String> {
        let settings = self.lock().settings().map_err(to_dbus)?;
        serde_json::to_string(&settings).map_err(|err| fdo::Error::Failed(err.to_string()))
    }

    /// Applies settings (clamped to the schema range) and prunes immediately.
    #[zbus(name = "UpdateSettings")]
    async fn UpdateSettings(&self, settings: String) -> fdo::Result<String> {
        let parsed: Settings = serde_json::from_str(&settings)
            .map_err(|err| fdo::Error::InvalidArgs(format!("settings: {err}")))?;
        let applied = self.lock().update_settings(parsed).map_err(to_dbus)?;
        serde_json::to_string(&applied).map_err(|err| fdo::Error::Failed(err.to_string()))
    }

    #[zbus(name = "Status")]
    async fn Status(&self) -> fdo::Result<String> {
        self.status_json().map_err(to_dbus)
    }

    /// Pushes libsqlite's WAL into the main file. Used by the verification script and on shutdown.
    #[zbus(name = "Flush")]
    async fn Flush(&self) -> fdo::Result<bool> {
        self.lock().flush().map_err(to_dbus)?;
        Ok(true)
    }

    /// Re-imports a legacy JSON file on demand. Read-only: the file is never modified.
    #[zbus(name = "ImportLegacy")]
    async fn ImportLegacy(&self, path: String) -> fdo::Result<String> {
        let mut store = self.lock();
        let report = migration::migrate(&mut store, std::path::Path::new(&path)).map_err(to_dbus)?;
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
}
