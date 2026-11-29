//! Preferences that belong to the desktop application rather than to the clipboard rules.
//!
//! They are stored by the daemon (its `meta` table) so there is exactly one persistent store, and
//! they are kept in a separate key from the core `Settings` so the GNOME extension's own pushes
//! cannot overwrite them.
//!
//! There is deliberately no "close action" here: Slint 1.x cannot intercept the window-close event,
//! so closing always quits. Keeping the application in the background is done with the explicit
//! "Hide window" action plus `startHidden`/`launchAtLogin`, and relaunching focuses the running
//! instance (single-instance lock + SIGUSR1).

use serde::{Deserialize, Serialize};

/// Which theme the desktop application should use. `System` follows the desktop's colour scheme.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePreference {
    System,
    Light,
    Dark,
}

impl Default for ThemePreference {
    fn default() -> Self {
        ThemePreference::System
    }
}

/// Desktop-application preferences. Unknown values make `UpdateUiSettings` fail rather than being
/// silently replaced, so a typo in a client cannot reset a preference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UiSettings {
    pub theme: ThemePreference,
    pub start_hidden: bool,
    pub launch_at_login: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme: ThemePreference::System,
            start_hidden: false,
            launch_at_login: false,
        }
    }
}

impl UiSettings {
    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_conservative() {
        let settings = UiSettings::default();
        assert_eq!(settings.theme, ThemePreference::System);
        assert!(!settings.start_hidden);
        assert!(!settings.launch_at_login);
    }

    #[test]
    fn json_is_camel_case_and_roundtrips() {
        let settings = UiSettings {
            theme: ThemePreference::Dark,
            start_hidden: true,
            launch_at_login: true,
        };
        let json = settings.to_json();
        assert!(json.contains("\"theme\":\"dark\""), "{json}");
        assert!(json.contains("\"launchAtLogin\":true"), "{json}");
        assert_eq!(serde_json::from_str::<UiSettings>(&json).unwrap(), settings);
    }

    #[test]
    fn unknown_enum_values_are_rejected_not_defaulted() {
        assert!(serde_json::from_str::<UiSettings>(r#"{"theme":"neon"}"#).is_err());
    }

    #[test]
    fn partial_documents_use_defaults_for_missing_fields() {
        let settings: UiSettings = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(settings.theme, ThemePreference::Light);
        assert!(!settings.start_hidden);
    }
}
