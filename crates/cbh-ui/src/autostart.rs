//! "Launch at login" for the desktop application.
//!
//! This is an application-level concern, so it lives here rather than in the daemon: it writes a
//! standard XDG autostart entry for the running binary. It never touches system directories.

use std::path::{Path, PathBuf};

pub const DESKTOP_FILE: &str = "cbh-ui.desktop";

fn config_home() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config"))
}

pub fn path_in(config_home: &Path) -> PathBuf {
    config_home.join("autostart").join(DESKTOP_FILE)
}

pub fn path() -> Option<PathBuf> {
    config_home().map(|home| path_in(&home))
}

pub fn is_enabled() -> bool {
    path().map(|path| path.exists()).unwrap_or(false)
}

/// Writes or removes the autostart entry. The entry starts the application hidden, because the
/// window is opened on demand.
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let Some(config) = config_home() else {
        return Err("cannot find the configuration directory (HOME is not set)".to_string());
    };
    set_enabled_in(&config, enabled, &std::env::current_exe().map_err(|err| err.to_string())?)
}

pub fn set_enabled_in(config_home: &Path, enabled: bool, executable: &Path) -> Result<(), String> {
    let path = path_in(config_home);
    if !enabled {
        if path.exists() {
            std::fs::remove_file(&path).map_err(|err| format!("cannot remove {}: {err}", path.display()))?;
        }
        return Ok(());
    }

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
    }
    let quote = |value: &Path| {
        let text = value.display().to_string();
        if text.contains(' ') {
            format!("\"{text}\"")
        } else {
            text
        }
    };
    let contents = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Clipboard History\n\
         Comment=Start Clipboard History at login\n\
         Exec={} --hidden\n\
         Icon=cbh-ui\n\
         Terminal=false\n\
         X-GNOME-Autostart-enabled=true\n\
         NoDisplay=true\n",
        quote(executable)
    );
    std::fs::write(&path, contents).map_err(|err| format!("cannot write {}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn enabling_then_disabling_writes_and_removes_the_entry() {
        let dir = tempfile::tempdir().unwrap();
        let exe = Path::new("/opt/clipboard history/cbh-ui");

        set_enabled_in(dir.path(), true, exe).unwrap();
        let path = path_in(dir.path());
        assert!(path.exists());
        let contents = std::fs::read_to_string(&path).unwrap();
        assert!(contents.contains("Exec=\"/opt/clipboard history/cbh-ui\" --hidden"), "{contents}");
        assert!(contents.contains("X-GNOME-Autostart-enabled=true"));

        set_enabled_in(dir.path(), false, exe).unwrap();
        assert!(!path.exists());
        // Removing twice is not an error.
        set_enabled_in(dir.path(), false, exe).unwrap();
    }

    #[test]
    fn paths_without_spaces_are_not_quoted() {
        let dir = tempfile::tempdir().unwrap();
        set_enabled_in(dir.path(), true, Path::new("/usr/local/bin/cbh-ui")).unwrap();
        let contents = std::fs::read_to_string(path_in(dir.path())).unwrap();
        assert!(contents.contains("Exec=/usr/local/bin/cbh-ui --hidden"), "{contents}");
    }
}
