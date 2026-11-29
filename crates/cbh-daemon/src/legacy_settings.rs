//! Best-effort import of the extension's GSettings on the daemon's very first start.
//!
//! The extension is authoritative: on every enable it pushes its settings through
//! `UpdateSettings`. This module only makes sure that a daemon started *before* the shell has sane
//! limits and privacy rules instead of the built-in defaults.
//!
//! Everything here is defensive: a missing `gsettings` binary, a locked dconf or an unexpected
//! value shape simply leaves the defaults in place. No clipboard data is involved.

#![cfg(unix)]

use cbh_core::Store;
use std::process::Command;

pub const SCHEMA: &str = "org.gnome.shell.extensions.clipboard-history-manager";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct GSettingsSnapshot {
    pub max_entries: Option<i64>,
    pub retention_days: Option<i64>,
    pub max_chars: Option<i64>,
    pub excluded_apps: Option<Vec<String>>,
    pub detect_password_hints: Option<bool>,
    pub monitoring_enabled: Option<bool>,
}

/// Reads one key with `gsettings get`. Returns None when the binary or the key is unavailable.
fn get(key: &str) -> Option<String> {
    let output = Command::new("gsettings").args(["get", SCHEMA, key]).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let text = text.trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

pub fn read_snapshot() -> GSettingsSnapshot {
    GSettingsSnapshot {
        max_entries: get("max-entries").and_then(|v| parse_int(&v)),
        retention_days: get("retention-days").and_then(|v| parse_int(&v)),
        max_chars: get("max-entry-chars").and_then(|v| parse_int(&v)),
        excluded_apps: get("excluded-apps").and_then(|v| parse_string_array(&v)),
        detect_password_hints: get("detect-password-hints").and_then(|v| parse_bool(&v)),
        monitoring_enabled: get("monitoring-enabled").and_then(|v| parse_bool(&v)),
    }
}

/// Applies the current GSettings values to the database. Returns a note for the journal when
/// something was imported.
///
/// GSettings is the preference UI, so it stays authoritative across daemon restarts: a restart
/// re-reads it instead of resurrecting older values from the database. The extension pushes the
/// same values on every enable and on every change, so both paths agree.
pub fn import_settings(store: &mut Store) -> Option<String> {
    let snapshot = read_snapshot();
    if snapshot == GSettingsSnapshot::default() {
        // Either everything is still at its default, or `gsettings` is unavailable. Not marking
        // anything means the next start tries again, which is what we want.
        return None;
    }

    let mut settings = store.settings().ok()?;
    let mut imported = Vec::new();
    if let Some(value) = snapshot.max_entries {
        settings.limits.max_entries = value;
        imported.push("max-entries");
    }
    if let Some(value) = snapshot.retention_days {
        settings.limits.retention_days = value;
        imported.push("retention-days");
    }
    if let Some(value) = snapshot.max_chars {
        settings.limits.max_chars = value;
        imported.push("max-entry-chars");
    }
    if let Some(value) = snapshot.excluded_apps {
        settings.excluded_apps = value;
        imported.push("excluded-apps");
    }
    if let Some(value) = snapshot.detect_password_hints {
        settings.detect_password_hints = value;
        imported.push("detect-password-hints");
    }
    if let Some(value) = snapshot.monitoring_enabled {
        settings.monitoring_enabled = value;
        imported.push("monitoring-enabled");
    }
    // `private-mode` is intentionally not imported: it is a short-lived choice, not a preference
    // that should survive a logout.

    match store.update_settings(settings) {
        Ok(_) => Some(format!("applied GSettings: {}", imported.join(", "))),
        Err(err) => Some(format!("could not apply GSettings ({err}); keeping stored values")),
    }
}

pub fn parse_int(raw: &str) -> Option<i64> {
    raw.trim().parse::<i64>().ok()
}

pub fn parse_bool(raw: &str) -> Option<bool> {
    match raw.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// Parses a GVariant `as` value such as `['a', 'b']` or `@as []` or `[]`.
pub(crate) fn parse_string_array(raw: &str) -> Option<Vec<String>> {
    let raw = raw.trim();
    let open = raw.find('[')?;
    let close = raw.rfind(']')?;
    if close < open {
        return None;
    }
    let inner = &raw[open + 1..close];
    let mut values = Vec::new();
    let mut current = String::new();
    let mut in_quote = false;
    let mut chars = inner.chars();

    while let Some(ch) = chars.next() {
        match (in_quote, ch) {
            (true, '\'') => in_quote = false,
            (true, '\\') => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            (true, other) => current.push(other),
            (false, '\'') => in_quote = true,
            (false, ',') => {
                let value = current.trim().trim_matches('"').to_string();
                if !value.is_empty() {
                    values.push(value);
                }
                current.clear();
            }
            (false, other) => current.push(other),
        }
    }
    if in_quote {
        return None;
    }
    let last = current.trim().trim_matches('"').to_string();
    if !last.is_empty() {
        values.push(last);
    }
    Some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gvariant_scalars() {
        assert_eq!(parse_int("200"), Some(200));
        assert_eq!(parse_int(" 3650 "), Some(3650));
        assert_eq!(parse_int(""), None);
        assert_eq!(parse_bool("true"), Some(true));
        assert_eq!(parse_bool("false"), Some(false));
        assert_eq!(parse_bool("yes"), None);
    }

    #[test]
    fn parses_gvariant_string_arrays() {
        assert_eq!(parse_string_array("[]"), Some(vec![]));
        assert_eq!(parse_string_array("@as []"), Some(vec![]));
        assert_eq!(
            parse_string_array("['org.keepassxc.KeePassXC.desktop', 'thunderbird']"),
            Some(vec!["org.keepassxc.KeePassXC.desktop".into(), "thunderbird".into()])
        );
        assert_eq!(parse_string_array("['it\\'s']"), Some(vec!["it's".into()]));
        assert_eq!(parse_string_array("['a',]"), Some(vec!["a".into()]));
        assert_eq!(parse_string_array("not a list"), None);
    }
}
