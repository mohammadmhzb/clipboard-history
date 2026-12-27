use crate::policy;
use serde::{Deserialize, Serialize};

pub const DEFAULT_MAX_ENTRIES: i64 = 200;
pub const DEFAULT_MAX_CHARS: i64 = 100_000;

/// Bounds mirror the GSettings schema, so a value coming from D-Bus can never be out of range.
pub const MIN_MAX_ENTRIES: i64 = 10;
pub const MAX_MAX_ENTRIES: i64 = 5_000;
pub const MIN_RETENTION_DAYS: i64 = 0;
pub const MAX_RETENTION_DAYS: i64 = 3_650;
pub const MIN_MAX_CHARS: i64 = 100;
pub const MAX_MAX_CHARS: i64 = 5_000_000;

pub const SENSITIVE_MIME_HINT: &str = "x-kde-passwordmanagerhint";

/// One clipboard entry. `ts` is milliseconds since the Unix epoch, exactly as in the JSON file
/// the 0.1.x extension wrote, so migrated rows keep their timestamps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String,
    pub text: String,
    pub ts: i64,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_app: Option<String>,
}

impl Entry {
    pub fn new(id: impl Into<String>, text: impl Into<String>, ts: i64, pinned: bool) -> Self {
        Self { id: id.into(), text: text.into(), ts, pinned, source_app: None }
    }

    /// Length used against `maxChars`: UTF-16 code units, the unit `String.length` used in the
    /// old extension, so a migrated setting keeps meaning the same thing.
    pub fn char_len(&self) -> usize {
        self.text.encode_utf16().count()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Limits {
    pub max_entries: i64,
    pub retention_days: i64,
    pub max_chars: i64,
}

impl Default for Limits {
    fn default() -> Self {
        Self { max_entries: DEFAULT_MAX_ENTRIES, retention_days: 0, max_chars: DEFAULT_MAX_CHARS }
    }
}

impl Limits {
    /// Clamps every field into the schema range. Never fails: bad input becomes a usable value.
    pub fn clamped(self) -> Self {
        Self {
            max_entries: self.max_entries.clamp(MIN_MAX_ENTRIES, MAX_MAX_ENTRIES),
            retention_days: self.retention_days.clamp(MIN_RETENTION_DAYS, MAX_RETENTION_DAYS),
            max_chars: self.max_chars.clamp(MIN_MAX_CHARS, MAX_MAX_CHARS),
        }
    }
}

/// Behaviour settings owned by the daemon. The extension mirrors the GSettings preferences here;
/// the values are also enforced server side so a buggy client cannot bypass privacy rules.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub limits: Limits,
    pub monitoring_enabled: bool,
    pub private_mode: bool,
    pub detect_password_hints: bool,
    pub excluded_apps: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            limits: Limits::default(),
            monitoring_enabled: true,
            private_mode: false,
            detect_password_hints: true,
            excluded_apps: Vec::new(),
        }
    }
}

impl Settings {
    /// Normalises app ids the same way the extension always has: lower case, no `.desktop`.
    /// Duplicates and empty values are dropped so comparisons stay cheap and predictable.
    pub fn normalized(mut self) -> Self {
        self.limits = self.limits.clamped();
        let mut apps: Vec<String> = self
            .excluded_apps
            .drain(..)
            .map(|a| policy::normalize_app_id(&a))
            .filter(|a| !a.is_empty())
            .collect();
        apps.sort();
        apps.dedup();
        self.excluded_apps = apps;
        self
    }
}

/// Why a clipboard event was not stored. Empty string means "stored".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CaptureReason {
    #[serde(rename = "")]
    Stored,
    Duplicate,
    Bumped,
    Empty,
    TooLong,
    Paused,
    Private,
    SensitiveHint,
    ExcludedApp,
}

impl CaptureReason {
    pub fn as_str(self) -> &'static str {
        match self {
            CaptureReason::Stored => "",
            CaptureReason::Duplicate => "duplicate",
            CaptureReason::Bumped => "bumped",
            CaptureReason::Empty => "empty",
            CaptureReason::TooLong => "too-long",
            CaptureReason::Paused => "paused",
            CaptureReason::Private => "private",
            CaptureReason::SensitiveHint => "sensitive-hint",
            CaptureReason::ExcludedApp => "excluded-app",
        }
    }
}

impl std::fmt::Display for CaptureReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One clipboard event sent by the extension. `event_id` makes retries idempotent: the extension
/// generates it once per copy and reuses it while retrying, so reconnects cannot duplicate rows.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AddRequest {
    pub text: String,
    pub event_id: Option<String>,
    pub source_app: Option<String>,
    pub mime_types: Vec<String>,
    pub app_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddResult {
    pub accepted: bool,
    pub reason: String,
    pub entry_id: Option<String>,
    pub pruned: i64,
}

impl AddResult {
    pub fn rejected(reason: CaptureReason) -> Self {
        Self { accepted: false, reason: reason.as_str().to_string(), entry_id: None, pruned: 0 }
    }

    pub fn stored(reason: CaptureReason, entry_id: String, pruned: i64) -> Self {
        Self { accepted: true, reason: reason.as_str().to_string(), entry_id: Some(entry_id), pruned }
    }
}

/// Answer to `Status()`. `healthy` is false when the database had to be quarantined.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Status {
    pub protocol: u32,
    pub version: String,
    pub pid: u32,
    pub uptime_seconds: u64,
    pub entries: i64,
    pub pinned: i64,
    pub db_path: String,
    pub healthy: bool,
    pub note: Option<String>,
    pub migrated: bool,
    pub started_at_ms: i64,
}

/// Answer to `Stats()`: aggregate numbers for the dashboard, computed by SQLite.
///
/// The desktop application must not count or aggregate history itself, so every number the
/// dashboard shows comes from here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub entries: i64,
    pub pinned: i64,
    /// Entries copied in the last 24 hours.
    pub recent_entries: i64,
    /// Total characters stored (not bytes).
    pub total_chars: i64,
    /// Timestamp of the newest entry, if any.
    pub last_ts: Option<i64>,
    /// When these numbers were computed.
    pub generated_at: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_clamp_into_schema_range() {
        let l = Limits { max_entries: 0, retention_days: -5, max_chars: 1 }.clamped();
        assert_eq!(l.max_entries, MIN_MAX_ENTRIES);
        assert_eq!(l.retention_days, 0);
        assert_eq!(l.max_chars, MIN_MAX_CHARS);

        let l = Limits { max_entries: 99_999, retention_days: 99_999, max_chars: 99_999_999 }.clamped();
        assert_eq!(l.max_entries, MAX_MAX_ENTRIES);
        assert_eq!(l.retention_days, MAX_RETENTION_DAYS);
        assert_eq!(l.max_chars, MAX_MAX_CHARS);
    }

    #[test]
    fn settings_normalisation_matches_extension_rules() {
        let s = Settings {
            excluded_apps: vec![
                "org.keepassxc.KeePassXC.desktop".into(),
                "  org.keepassxc.keepassxc.DESKTOP ".into(),
                "".into(),
                "thunderbird".into(),
            ],
            ..Default::default()
        }
        .normalized();
        assert_eq!(s.excluded_apps, vec!["org.keepassxc.keepassxc", "thunderbird"]);
    }

    #[test]
    fn char_len_counts_utf16_units_like_javascript() {
        assert_eq!(Entry::new("i", "abc", 0, false).char_len(), 3);
        // Emoji outside the BMP are two UTF-16 units, matching String.length.
        assert_eq!(Entry::new("i", "🌿", 0, false).char_len(), 2);
        assert_eq!(Entry::new("i", "دنیا", 0, false).char_len(), 4);
    }

    #[test]
    fn json_shape_is_camel_case_for_the_extension() {
        let e = Entry::new("id1", "text", 5, true);
        let j = serde_json::to_string(&e).unwrap();
        assert_eq!(j, r#"{"id":"id1","text":"text","ts":5,"pinned":true}"#);

        let s = Settings::default();
        let j = serde_json::to_value(&s).unwrap();
        assert_eq!(j["limits"]["maxEntries"], 200);
        assert_eq!(j["limits"]["maxChars"], 100_000);
        assert_eq!(j["monitoringEnabled"], true);
        assert_eq!(j["detectPasswordHints"], true);
        assert!(j["excludedApps"].as_array().unwrap().is_empty());
    }
}
