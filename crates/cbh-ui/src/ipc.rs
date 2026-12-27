//! D-Bus payloads for the desktop application.
//!
//! The daemon speaks JSON; this module is the only place that knows the wire shape. Business rules
//! stay in `cbh-core`/`cbh-daemon`: here we only parse and format.

use cbh_core::{Entry, Settings, Stats, UiSettings};

pub const SERVICE_PATH: &str = "/org/clipboardhistory/Service";
pub const SERVICE_INTERFACE: &str = "org.clipboardhistory.Service";

/// Entries returned by `List`/`Search`. Invalid records are dropped instead of being rendered.
pub fn parse_entries(json: &str) -> Vec<Entry> {
    let Ok(array) = serde_json::from_str::<Vec<serde_json::Value>>(json) else {
        return Vec::new();
    };
    array
        .into_iter()
        .filter_map(|value| serde_json::from_value::<Entry>(value).ok())
        .filter(|entry| !entry.id.is_empty() && !entry.text.is_empty())
        .collect()
}

/// One entry as returned by `GetEntry`; `null` (or garbage) becomes `None`.
pub fn parse_entry(json: &str) -> Option<Entry> {
    serde_json::from_str::<Entry>(json)
        .ok()
        .filter(|entry| !entry.id.is_empty())
}

pub fn parse_stats(json: &str) -> Option<Stats> {
    serde_json::from_str(json).ok()
}

pub fn parse_settings(json: &str) -> Option<Settings> {
    serde_json::from_str(json).ok()
}

pub fn parse_ui_settings(json: &str) -> Option<UiSettings> {
    serde_json::from_str(json).ok()
}

/// `GetShortcut`/`SetShortcut` answer `{"shortcut": "…"}`.
pub fn parse_shortcut(json: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    value
        .get("shortcut")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

pub fn parse_shortcut_default(json: &str) -> Option<String> {
    let value: serde_json::Value = serde_json::from_str(json).ok()?;
    value
        .get("default")
        .and_then(serde_json::Value::as_str)
        .map(str::to_string)
}

pub fn settings_json(settings: &Settings) -> String {
    serde_json::to_string(settings).unwrap_or_else(|_| "{}".to_string())
}

pub fn ui_settings_json(settings: &UiSettings) -> String {
    settings.to_json()
}

/// Comma separated text as shown in the privacy field.
pub fn excluded_to_text(apps: &[String]) -> String {
    apps.join(", ")
}

/// The inverse. Empty items are dropped and duplicates removed (the daemon normalises further).
pub fn text_to_excluded(text: &str) -> Vec<String> {
    let mut out: Vec<String> = text
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_string)
        .collect();
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use cbh_core::Limits;

    #[test]
    fn entries_are_parsed_and_invalid_records_dropped() {
        let json = r#"[
            {"id":"a","text":"hello","ts":5,"pinned":true},
            {"id":"","text":"no id","ts":5},
            {"id":"c","text":"","ts":5},
            {"id":"d","text":"bad ts","ts":"x"},
            {"id":"e","text":"plain","ts":6}
        ]"#;
        let entries = parse_entries(json);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].text, "hello");
        assert!(entries[0].pinned);
        assert_eq!(entries[1].id, "e");
    }

    #[test]
    fn single_entry_payload_is_parsed() {
        let entry = parse_entry(r#"{"id":"a","text":"hello","ts":5,"pinned":false}"#).unwrap();
        assert_eq!(entry.text, "hello");
        assert!(parse_entry("null").is_none());
        assert!(parse_entry("not json").is_none());
    }

    #[test]
    fn broken_json_never_panics() {
        assert!(parse_entries("not json").is_empty());
        assert!(parse_entries("null").is_empty());
        assert_eq!(parse_stats("[]"), None);
        assert_eq!(parse_settings("{"), None);
        assert_eq!(parse_ui_settings("{\"theme\":\"neon\"}"), None);
    }

    #[test]
    fn stats_roundtrip() {
        let stats = Stats {
            entries: 3,
            pinned: 1,
            recent_entries: 2,
            total_chars: 42,
            last_ts: Some(99),
            generated_at: 100,
        };
        let json = serde_json::to_string(&stats).unwrap();
        assert!(json.contains("\"recentEntries\":2"));
        assert_eq!(parse_stats(&json).unwrap(), stats);
    }

    #[test]
    fn settings_roundtrip_uses_the_core_shape() {
        let settings = Settings {
            limits: Limits { max_entries: 50, retention_days: 3, max_chars: 5000 },
            monitoring_enabled: false,
            private_mode: true,
            detect_password_hints: false,
            excluded_apps: vec!["org.example.secret".into()],
        };
        let json = settings_json(&settings);
        assert!(json.contains("\"maxEntries\":50"));
        assert_eq!(parse_settings(&json).unwrap(), settings);
    }

    #[test]
    fn ui_settings_default_when_the_daemon_has_none() {
        let defaults = parse_ui_settings("{}").unwrap();
        assert_eq!(defaults, UiSettings::default());
    }

    #[test]
    fn shortcut_payload_is_parsed() {
        assert_eq!(
            parse_shortcut(r#"{"shortcut":"<Super>v","default":"<Super>v"}"#).as_deref(),
            Some("<Super>v")
        );
        assert_eq!(
            parse_shortcut_default(r#"{"shortcut":"<Super>v","default":"<Super>v"}"#).as_deref(),
            Some("<Super>v")
        );
        assert_eq!(parse_shortcut("{}"), None);
    }

    #[test]
    fn excluded_apps_text_roundtrip() {
        assert_eq!(excluded_to_text(&["a".into(), "b".into()]), "a, b");
        assert_eq!(text_to_excluded(" a , ,b, a "), vec!["a".to_string(), "b".to_string()]);
        assert!(text_to_excluded("   ").is_empty());
    }
}
