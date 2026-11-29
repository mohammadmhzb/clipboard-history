//! Preferences that belong to the desktop application rather than to the clipboard rules.
//!
//! They are stored by the daemon (its `meta` table) so there is exactly one persistent store, and
//! they are kept in a separate key from the core `Settings` so the GNOME extension's own pushes
//! cannot overwrite them.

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

/// What closing the window does. `Hide` keeps the process alive; the next launch shows the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CloseAction {
    Quit,
    Hide,
}

impl Default for CloseAction {
    fn default() -> Self {
        CloseAction::Quit
    }
}

/// Desktop-application preferences. Unknown values make `UpdateUiSettings` fail rather than being
/// silently replaced, so a typo in a client cannot reset a preference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UiSettings {
    pub theme: ThemePreference,
    pub close_action: CloseAction,
    pub start_hidden: bool,
    pub launch_at_login: bool,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme: ThemePreference::System,
            close_action: CloseAction::Quit,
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
        assert_eq!(settings.close_action, CloseAction::Quit);
        assert!(!settings.start_hidden);
        assert!(!settings.launch_at_login);
    }

    #[test]
    fn json_is_camel_case_and_roundtrips() {
        let settings = UiSettings {
            theme: ThemePreference::Dark,
            close_action: CloseAction::Hide,
            start_hidden: true,
            launch_at_login: true,
        };
        let json = settings.to_json();
        assert!(json.contains("\"theme\":\"dark\""), "{json}");
        assert!(json.contains("\"closeAction\":\"hide\""), "{json}");
        assert!(json.contains("\"launchAtLogin\":true"), "{json}");
        assert_eq!(serde_json::from_str::<UiSettings>(&json).unwrap(), settings);
    }

    #[test]
    fn unknown_enum_values_are_rejected_not_defaulted() {
        assert!(serde_json::from_str::<UiSettings>(r#"{"theme":"neon"}"#).is_err());
        assert!(serde_json::from_str::<UiSettings>(r#"{"closeAction":"explode"}"#).is_err());
    }

    #[test]
    fn partial_documents_use_defaults_for_missing_fields() {
        let settings: UiSettings = serde_json::from_str(r#"{"theme":"light"}"#).unwrap();
        assert_eq!(settings.theme, ThemePreference::Light);
        assert_eq!(settings.close_action, CloseAction::Quit);
    }
}
