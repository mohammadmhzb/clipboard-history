//! Theme resolution: the user picks system/light/dark, and "system" is resolved by asking the
//! desktop's own settings once at start-up.

use std::process::Command;

use cbh_core::ThemePreference;

/// Best effort detection of the desktop's colour scheme. It never fails: an unknown environment
/// means "light".
pub fn system_prefers_dark() -> bool {
    if let Ok(output) = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .output()
    {
        if output.status.success() {
            return String::from_utf8_lossy(&output.stdout).contains("prefer-dark");
        }
    }
    match std::env::var("GTK_THEME") {
        Ok(theme) => theme.to_ascii_lowercase().contains("dark"),
        Err(_) => false,
    }
}

pub fn is_dark(preference: ThemePreference, system_dark: bool) -> bool {
    match preference {
        ThemePreference::System => system_dark,
        ThemePreference::Light => false,
        ThemePreference::Dark => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_choices_win_over_the_system() {
        assert!(!is_dark(ThemePreference::Light, true));
        assert!(is_dark(ThemePreference::Dark, false));
        assert!(is_dark(ThemePreference::System, true));
        assert!(!is_dark(ThemePreference::System, false));
    }
}
