//! User-visible text that the Rust side produces (the Slint file uses `@tr()` for its own labels).
//!
//! Keeping them here means a future translation pass only has to look at two places, and it avoids
//! scattering literals through the UI logic.

pub const OFFLINE_BANNER: &str = "The background service is not running. Clipboard monitoring keeps \
working in GNOME; the window reconnects automatically when the service is back.";

pub const COPY_REQUESTED: &str =
    "Copy requested — the GNOME extension puts it on the clipboard.";

pub const ENTRY_GONE: &str = "That entry no longer exists.";

pub const AUTOSTART_FAILED: &str = "Could not update the login item: ";

pub const SHORTCUT_SAVED: &str = "Shortcut updated. The GNOME extension applies it immediately.";

pub fn offline_banner(reason: &str) -> String {
    format!("{OFFLINE_BANNER} ({reason})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_banner_keeps_the_reason() {
        let text = offline_banner("no session bus");
        assert!(text.starts_with(OFFLINE_BANNER));
        assert!(text.contains("no session bus"));
    }
}
