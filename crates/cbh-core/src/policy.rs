//! Capture policy: the single place that decides whether a clipboard event may be stored.
//!
//! The extension makes the same decision *before* it reads the text (privacy first, read second),
//! and the daemon re-applies it on every `Add` call, so neither side can bypass the other by
//! accident. The rules and their order mirror `lib/privacy.js`.

use crate::model::{CaptureReason, Settings, SENSITIVE_MIME_HINT};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureDecision {
    Capture,
    Paused,
    Private,
    SensitiveHint,
    ExcludedApp,
}

impl CaptureDecision {
    pub fn allows(self) -> bool {
        matches!(self, CaptureDecision::Capture)
    }

    pub fn reason(self) -> CaptureReason {
        match self {
            CaptureDecision::Capture => CaptureReason::Stored,
            CaptureDecision::Paused => CaptureReason::Paused,
            CaptureDecision::Private => CaptureReason::Private,
            CaptureDecision::SensitiveHint => CaptureReason::SensitiveHint,
            CaptureDecision::ExcludedApp => CaptureReason::ExcludedApp,
        }
    }
}

/// Lower case, trimmed, without a trailing `.desktop`, as the extension has always compared them.
pub fn normalize_app_id(raw: &str) -> String {
    let lower = raw.trim().to_lowercase();
    match lower.strip_suffix(".desktop") {
        Some(stripped) => stripped.to_string(),
        None => lower,
    }
}

pub fn is_sensitive_mime(mime: &str) -> bool {
    mime.eq_ignore_ascii_case(SENSITIVE_MIME_HINT)
}

/// Evaluates in the documented order: paused, private mode, password-manager hint, excluded app.
pub fn evaluate(settings: &Settings, mime_types: &[String], app_ids: &[String]) -> CaptureDecision {
    if !settings.monitoring_enabled {
        return CaptureDecision::Paused;
    }
    if settings.private_mode {
        return CaptureDecision::Private;
    }
    if settings.detect_password_hints && mime_types.iter().any(|m| is_sensitive_mime(m)) {
        return CaptureDecision::SensitiveHint;
    }
    if !settings.excluded_apps.is_empty() {
        let excluded = &settings.excluded_apps;
        let hit = app_ids
            .iter()
            .map(|a| normalize_app_id(a))
            .any(|a| !a.is_empty() && excluded.iter().any(|e| e == &a));
        if hit {
            return CaptureDecision::ExcludedApp;
        }
    }
    CaptureDecision::Capture
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> Settings {
        Settings {
            excluded_apps: vec!["org.keepassxc.keepassxc".into()],
            ..Default::default()
        }
    }

    #[test]
    fn captures_by_default() {
        assert_eq!(evaluate(&settings(), &[], &[]), CaptureDecision::Capture);
    }

    #[test]
    fn password_hint_blocks_before_reading() {
        let mime = vec!["x-kde-passwordManagerHint".to_string()];
        assert_eq!(evaluate(&settings(), &mime, &[]), CaptureDecision::SensitiveHint);
        // The hint is only honoured while detection is enabled.
        let off = Settings { detect_password_hints: false, ..settings() };
        assert_eq!(evaluate(&off, &mime, &[]), CaptureDecision::Capture);
    }

    #[test]
    fn excluded_apps_match_desktop_suffix_and_case() {
        assert_eq!(
            evaluate(&settings(), &[], &["org.keepassxc.KeePassXC.desktop".into()]),
            CaptureDecision::ExcludedApp
        );
        assert_eq!(evaluate(&settings(), &[], &["org.gnome.Nautilus".into()]), CaptureDecision::Capture);
    }

    #[test]
    fn paused_and_private_win_over_everything() {
        let paused = Settings { monitoring_enabled: false, private_mode: true, ..settings() };
        assert_eq!(evaluate(&paused, &["x-kde-passwordManagerHint".into()], &["org.keepassxc.KeePassXC".into()]), CaptureDecision::Paused);

        let private = Settings { private_mode: true, ..settings() };
        assert_eq!(evaluate(&private, &["x-kde-passwordManagerHint".into()], &["org.keepassxc.KeePassXC".into()]), CaptureDecision::Private);
    }

    #[test]
    fn normalize_app_id_trims_and_strips_desktop() {
        assert_eq!(normalize_app_id("  org.KeePassXC.KeePassXC.DESKTOP "), "org.keepassxc.keepassxc");
        assert_eq!(normalize_app_id("thunderbird"), "thunderbird");
        assert_eq!(normalize_app_id(""), "");
    }
}
