//! Filesystem locations, matching what the 0.1.x extension used so user data is found where the
//! user left it.

use std::path::PathBuf;

/// UUID of the GNOME extension; the data directory is named after it.
pub const EXTENSION_UUID: &str = "clipboard-history-manager@local";

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

fn data_home() -> PathBuf {
    match std::env::var_os("XDG_DATA_HOME") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir),
        _ => home().join(".local/share"),
    }
}

/// `~/.local/share/clipboard-history-manager@local` — the directory the old extension wrote to.
pub fn data_dir() -> PathBuf {
    data_home().join(EXTENSION_UUID)
}

/// SQLite database. Kept next to the legacy JSON, so users find everything in one place.
pub fn default_db_path() -> PathBuf {
    data_dir().join("history.sqlite3")
}

/// The read-only migration source.
pub fn default_legacy_json_path() -> PathBuf {
    data_dir().join("history.json")
}

/// Where the single-instance lock lives. Prefers the per-session runtime directory.
pub fn runtime_lock_path() -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) if !dir.is_empty() => PathBuf::from(dir).join("cbh-daemon.lock"),
        _ => std::env::temp_dir().join(format!("cbh-daemon-{}.lock", std::process::id())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_dir_ends_with_the_extension_uuid() {
        assert!(data_dir().ends_with(EXTENSION_UUID));
        assert!(default_db_path().ends_with("history.sqlite3"));
        assert!(default_legacy_json_path().ends_with("history.json"));
    }
}
