//! One-way import of the 0.1.x JSON history into SQLite.
//!
//! Hard rules (they encode the data-loss fix that the previous implementation added to the
//! extension, and they are stricter here because migration must never be a write path):
//!
//! 1. The JSON file is opened **read-only**. It is never renamed, rewritten or deleted — not even
//!    when it is damaged. The old extension's guarantee was "a file that could not be read
//!    completely is never overwritten"; the daemon cannot break it because it never writes.
//! 2. A document is imported only if its layout is understood. The rules mirror `inspect()` in
//!    `lib/storage.js`: top level must be exactly `{version: 1, entries: [...]}`, records may only
//!    contain `id`, `text`, `ts`, `pinned`.
//! 3. Records that are individually damaged are dropped, the rest are imported (`partial`), and
//!    that is reported instead of silently pretending everything went fine.
//! 4. Importing is idempotent: the SHA-256 of the file is remembered, and existing rows are never
//!    overwritten (`INSERT OR IGNORE` on both id and text hash).

use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::Result;
use crate::ids::now_ms;
use crate::model::Entry;
use crate::store::Store;

pub const META_SHA: &str = "legacy_json_sha256";
pub const META_VERDICT: &str = "legacy_json_verdict";
pub const META_PATH: &str = "legacy_json_path";
pub const META_AT: &str = "legacy_json_imported_at";
pub const META_COUNT: &str = "legacy_json_entries";

/// Verdicts that mean "the file was imported" (fully or partially).
pub const MIGRATED_VERDICTS: &[&str] = &["ok", "partial"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyVerdict {
    /// Everything was understood; every record was valid.
    Ok,
    /// Layout understood, some records were dropped.
    Partial,
    /// Not a history document this version understands; nothing is imported.
    Invalid(String),
}

impl LegacyVerdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            LegacyVerdict::Ok => "ok",
            LegacyVerdict::Partial => "partial",
            LegacyVerdict::Invalid(_) => "invalid",
        }
    }
}

#[derive(Debug, Clone)]
pub struct LegacyDocument {
    pub verdict: LegacyVerdict,
    pub entries: Vec<Entry>,
    /// Records dropped because they were malformed or duplicated.
    pub dropped: usize,
    pub records_seen: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MigrationStatus {
    /// No legacy file: nothing to do.
    NoFile,
    /// This exact file was already imported.
    AlreadyMigrated,
    /// Everything imported.
    Imported,
    /// Imported what could be read; some records were dropped.
    Partial,
    /// The file was left untouched and nothing was imported.
    Invalid,
}

#[derive(Debug, Clone)]
pub struct MigrationReport {
    pub status: MigrationStatus,
    pub path: PathBuf,
    pub verdict: &'static str,
    pub imported: usize,
    pub skipped_existing: usize,
    pub skipped_invalid: usize,
    pub records_seen: usize,
    pub reason: Option<String>,
}

impl MigrationReport {
    fn empty(status: MigrationStatus, path: &Path) -> Self {
        Self {
            status,
            path: path.to_path_buf(),
            verdict: "ok",
            imported: 0,
            skipped_existing: 0,
            skipped_invalid: 0,
            records_seen: 0,
            reason: None,
        }
    }

    /// One line for the journal. Never contains clipboard text.
    pub fn summary(&self) -> String {
        let mut out = match self.status {
            MigrationStatus::NoFile => "no legacy history file found".to_string(),
            MigrationStatus::AlreadyMigrated => "legacy history already imported".to_string(),
            MigrationStatus::Imported => format!("imported {} legacy entries", self.imported),
            MigrationStatus::Partial => format!(
                "imported {} legacy entries, {} malformed record(s) skipped",
                self.imported, self.skipped_invalid
            ),
            MigrationStatus::Invalid => {
                "legacy history file was left untouched: it is not a readable history document".to_string()
            }
        };
        out.push_str(&format!(" ({}: {}", self.path.display(), self.verdict));
        if let Some(reason) = &self.reason {
            out.push_str(&format!(", {reason}"));
        }
        out.push(')');
        out
    }
}

/// Parses a legacy history document without touching the disk.
pub fn parse_legacy_json(bytes: &[u8]) -> LegacyDocument {
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => return invalid("the file is not valid UTF-8"),
    };
    let value: Value = match serde_json::from_str(text) {
        Ok(value) => value,
        Err(err) => return invalid(&format!("not JSON: {err}")),
    };
    let object = match value.as_object() {
        Some(object) => object,
        None => return invalid("the top level is not an object"),
    };
    if object.len() != 2 || !object.contains_key("version") || !object.contains_key("entries") {
        return invalid("unexpected top-level fields (only version and entries are understood)");
    }
    match object.get("version").and_then(Value::as_i64) {
        Some(1) => {}
        Some(other) => return invalid(&format!("unsupported history version {other}")),
        None => return invalid("version is not an integer"),
    }
    let records = match object.get("entries").and_then(Value::as_array) {
        Some(records) => records,
        None => return invalid("entries is not a list"),
    };

    let mut entries: Vec<Entry> = Vec::with_capacity(records.len());
    let mut seen: HashSet<String> = HashSet::new();
    let mut dropped = 0usize;

    for record in records {
        match parse_record(record) {
            Some(entry) if seen.insert(entry.text.clone()) => entries.push(entry),
            Some(_) => dropped += 1, // duplicate text: the first occurrence wins, as before
            None => dropped += 1,
        }
    }

    // File order is kept: timestamps decide the visible order, and equal timestamps keep the
    // order they had on disk (the store breaks ties by insertion order).
    let verdict = if dropped == 0 { LegacyVerdict::Ok } else { LegacyVerdict::Partial };
    LegacyDocument { verdict, entries, dropped, records_seen: records.len() }
}

fn parse_record(value: &Value) -> Option<Entry> {
    let object = value.as_object()?;
    if object.len() > 4 {
        return None;
    }
    for key in object.keys() {
        if !matches!(key.as_str(), "id" | "text" | "ts" | "pinned") {
            return None;
        }
    }

    let text = object.get("text")?.as_str()?.to_string();
    if text.trim().is_empty() {
        return None;
    }
    let ts = match object.get("ts")? {
        Value::Number(number) => {
            if let Some(ts) = number.as_i64() {
                ts
            } else {
                let float = number.as_f64()?;
                if !float.is_finite() {
                    return None;
                }
                float.round() as i64
            }
        }
        _ => return None,
    };
    let id = match object.get("id") {
        None => String::new(),
        Some(Value::String(id)) => id.clone(),
        Some(_) => return None,
    };
    let pinned = match object.get("pinned") {
        None => false,
        Some(Value::Bool(pinned)) => *pinned,
        Some(_) => return None,
    };

    Some(Entry { id, text, ts, pinned, source_app: None })
}

fn invalid(reason: &str) -> LegacyDocument {
    LegacyDocument {
        verdict: LegacyVerdict::Invalid(reason.to_string()),
        entries: Vec::new(),
        dropped: 0,
        records_seen: 0,
    }
}

/// Imports the legacy file at `json_path` if it was not imported before.
///
/// The file is only read. Markers are stored in the database so a second start is a no-op and a
/// repaired file (different bytes) is retried.
pub fn migrate(store: &mut Store, json_path: &Path) -> Result<MigrationReport> {
    let bytes = match fs::read(json_path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Ok(MigrationReport::empty(MigrationStatus::NoFile, json_path));
        }
        Err(err) => return Err(err.into()),
    };

    let sha = sha256_hex(&bytes);
    if store.meta(META_SHA)?.as_deref() == Some(sha.as_str()) {
        let verdict = store.meta(META_VERDICT)?.unwrap_or_else(|| "unknown".into());
        let mut report = MigrationReport::empty(MigrationStatus::AlreadyMigrated, json_path);
        report.verdict = match verdict.as_str() {
            "invalid" => "invalid",
            "partial" => "partial",
            _ => "ok",
        };
        report.reason = Some(format!("sha256 {sha}"));
        return Ok(report);
    }

    let document = parse_legacy_json(&bytes);
    let mut report = MigrationReport::empty(MigrationStatus::Invalid, json_path);
    report.verdict = document.verdict.as_str();
    report.records_seen = document.records_seen;
    if let LegacyVerdict::Invalid(reason) = &document.verdict {
        report.reason = Some(reason.clone());
    }

    match &document.verdict {
        LegacyVerdict::Invalid(_) => {
            // Nothing is imported, but the verdict is remembered so the journal is not spammed
            // with the same message on every start. The file itself stays exactly as it was.
            report.status = MigrationStatus::Invalid;
        }
        LegacyVerdict::Ok | LegacyVerdict::Partial => {
            let imported = store.import_entries(&document.entries)?;
            report.status = if document.verdict == LegacyVerdict::Ok {
                MigrationStatus::Imported
            } else {
                MigrationStatus::Partial
            };
            report.imported = imported.imported;
            report.skipped_existing = imported.skipped_existing;
            // Records dropped while parsing plus records the store refused.
            report.skipped_invalid = imported.skipped_invalid + document.dropped;
        }
    }

    store.set_meta(META_SHA, &sha)?;
    store.set_meta(META_VERDICT, document.verdict.as_str())?;
    store.set_meta(META_PATH, &json_path.display().to_string())?;
    store.set_meta(META_AT, &now_ms().to_string())?;
    store.set_meta(META_COUNT, &document.entries.len().to_string())?;

    Ok(report)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// True when a legacy file was actually imported (fully or partially).
pub fn is_migrated(store: &Store) -> Result<bool> {
    Ok(matches!(
        store.meta(META_VERDICT)?.as_deref(),
        Some(verdict) if MIGRATED_VERDICTS.contains(&verdict)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::store_with_clock;

    const VALID: &str = r#"{"version":1,"entries":[
        {"id":"aaa-0","text":"newest — سلام","ts":3000,"pinned":true},
        {"id":"aaa-1","text":"middle","ts":2000},
        {"id":"aaa-2","text":"oldest","ts":1000}
    ]}"#;

    #[test]
    fn parses_a_valid_document_and_preserves_everything() {
        let document = parse_legacy_json(VALID.as_bytes());
        assert_eq!(document.verdict, LegacyVerdict::Ok);
        assert_eq!(document.entries.len(), 3);
        assert_eq!(document.dropped, 0);

        let first = &document.entries[0];
        assert_eq!(first.id, "aaa-0");
        assert_eq!(first.text, "newest — سلام");
        assert_eq!(first.ts, 3000);
        assert!(first.pinned);
        assert_eq!(document.entries[2].id, "aaa-2");
        assert_eq!(document.entries[2].ts, 1000);
    }

    #[test]
    fn rejects_documents_the_extension_refused_to_rewrite() {
        let cases = [
            r#"{"version":2,"items":[{"text":"precious"}]}"#,
            r#"{"version":1,"entries":{"0":{"text":"precious","ts":1}}}"#,
            r#"[{"text":"precious","ts":1}]"#,
            "null",
            r#"{"entries":[{"text":"precious","ts":1}]}"#,
            r#"{"version":1,"entries":[],"folders":["precious"]}"#,
            r#"{"version":1,"entries":[{"text":"precious","ts":1},{"te"#,
            "{not json precious",
            "",
        ];
        for case in cases {
            let document = parse_legacy_json(case.as_bytes());
            assert!(
                matches!(document.verdict, LegacyVerdict::Invalid(_)),
                "should be invalid: {case}"
            );
            assert!(document.entries.is_empty(), "nothing imported from: {case}");
        }
    }

    #[test]
    fn keeps_valid_records_of_a_partly_damaged_document() {
        let document = parse_legacy_json(
            br#"{"version":1,"entries":[{"text":"precious","ts":1},{"text":"b","ts":"x"}]}"#,
        );
        assert_eq!(document.verdict, LegacyVerdict::Partial);
        assert_eq!(document.entries.len(), 1);
        assert_eq!(document.entries[0].text, "precious");
        assert_eq!(document.dropped, 1);
    }

    #[test]
    fn treats_unknown_record_fields_and_bad_types_as_partial() {
        for case in [
            r#"{"version":1,"entries":[{"text":"a","ts":1,"html":"precious"}]}"#,
            r#"{"version":1,"entries":[{"text":"precious","ts":1,"pinned":"yes"}]}"#,
            r#"{"version":1,"entries":[{"text":"precious","ts":1,"id":5}]}"#,
            r#"{"version":1,"entries":[{"text":"   ","ts":1}]}"#,
        ] {
            let document = parse_legacy_json(case.as_bytes());
            assert_eq!(document.verdict, LegacyVerdict::Partial, "{case}");
            assert!(document.entries.is_empty(), "{case}");
        }
    }

    #[test]
    fn duplicate_text_keeps_the_first_record() {
        let document = parse_legacy_json(
            br#"{"version":1,"entries":[
                {"id":"one","text":"precious","ts":1},
                {"id":"two","text":"precious","ts":2,"pinned":true}
            ]}"#,
        );
        assert_eq!(document.verdict, LegacyVerdict::Partial);
        assert_eq!(document.entries.len(), 1);
        assert_eq!(document.entries[0].id, "one");
        assert!(!document.entries[0].pinned);
    }

    #[test]
    fn invalid_utf8_is_invalid_and_not_reencoded() {
        let mut bytes = b"{\"version\":1,\"entries\":[{\"text\":\"a".to_vec();
        bytes.push(0xff);
        bytes.extend_from_slice(b"b\",\"ts\":1}]}");
        let document = parse_legacy_json(&bytes);
        assert!(matches!(document.verdict, LegacyVerdict::Invalid(_)));
    }

    #[test]
    fn migration_imports_then_becomes_a_noop_and_never_touches_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let json_path = dir.path().join("history.json");
        fs::write(&json_path, VALID).unwrap();
        let before = fs::read(&json_path).unwrap();

        let (mut store, _clock) = crate::store::store_with_clock(200, 0);
        let first = migrate(&mut store, &json_path).unwrap();
        assert_eq!(first.status, MigrationStatus::Imported);
        assert_eq!(first.imported, 3);
        assert_eq!(store.counts().unwrap().0, 3);
        assert_eq!(fs::read(&json_path).unwrap(), before, "the JSON file is untouched");

        let entries = store.list(0).unwrap();
        assert_eq!(
            entries.iter().map(|e| e.id.as_str()).collect::<Vec<_>>(),
            vec!["aaa-0", "aaa-1", "aaa-2"],
            "IDs and order survive the import"
        );
        assert!(entries[0].pinned);

        let second = migrate(&mut store, &json_path).unwrap();
        assert_eq!(second.status, MigrationStatus::AlreadyMigrated);
        assert_eq!(store.counts().unwrap().0, 3, "no duplicates on a second start");
    }

    #[test]
    fn a_damaged_file_is_left_alone_and_nothing_is_imported() {
        let dir = tempfile::tempdir().unwrap();
        let json_path = dir.path().join("history.json");
        let damaged = br#"{"version":1,"entries":{"precious":"yes"}}"#;
        fs::write(&json_path, damaged).unwrap();

        let (mut store, _clock) = crate::store::store_with_clock(200, 0);
        let report = migrate(&mut store, &json_path).unwrap();
        assert_eq!(report.status, MigrationStatus::Invalid);
        assert_eq!(report.verdict, "invalid");
        assert_eq!(store.counts().unwrap().0, 0);
        assert_eq!(fs::read(&json_path).unwrap(), damaged.to_vec());
        assert_eq!(store.meta(META_VERDICT).unwrap().as_deref(), Some("invalid"));
        assert!(!is_migrated(&store).unwrap(), "an invalid file is not a completed migration");
    }

    #[test]
    fn a_partly_damaged_file_imports_the_readable_records() {
        let dir = tempfile::tempdir().unwrap();
        let json_path = dir.path().join("history.json");
        fs::write(
            &json_path,
            br#"{"version":1,"entries":[{"text":"precious","ts":1},{"text":"b","ts":"x"}]}"#,
        )
        .unwrap();

        let (mut store, _clock) = store_with_clock(200, 0);
        let report = migrate(&mut store, &json_path).unwrap();
        assert_eq!(report.status, MigrationStatus::Partial);
        assert_eq!(report.imported, 1);
        assert_eq!(store.list(0).unwrap()[0].text, "precious");
    }

    #[test]
    fn a_repared_file_is_imported_again_without_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let json_path = dir.path().join("history.json");
        fs::write(&json_path, br#"{"version":1,"entries":[{"id":"x","text":"one","ts":1}]}"#).unwrap();

        let (mut store, _clock) = store_with_clock(200, 0);
        assert_eq!(migrate(&mut store, &json_path).unwrap().imported, 1);

        fs::write(
            &json_path,
            br#"{"version":1,"entries":[{"id":"x","text":"one","ts":1},{"id":"y","text":"two","ts":2}]}"#,
        )
        .unwrap();
        let report = migrate(&mut store, &json_path).unwrap();
        assert_eq!(report.status, MigrationStatus::Imported);
        assert_eq!(report.imported, 1, "only the new record is added");
        assert_eq!(store.counts().unwrap().0, 2);
    }

    #[test]
    fn a_missing_file_is_not_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let (mut store, _clock) = store_with_clock(200, 0);
        let report = migrate(&mut store, &dir.path().join("absent.json")).unwrap();
        assert_eq!(report.status, MigrationStatus::NoFile);
        assert_eq!(store.counts().unwrap().0, 0);
    }
}
