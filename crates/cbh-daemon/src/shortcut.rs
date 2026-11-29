//! Reading and writing the GNOME toggle shortcut.
//!
//! The shortcut lives in GSettings, which is the existing preference mechanism the extension
//! watches for changes. This module only shells out to `gsettings`; it owns no state.
//!
//! Non-Unix builds expose the same API but report that the platform is unsupported, so the D-Bus
//! interface stays identical everywhere.

#[cfg(unix)]
mod platform {
    use std::process::Command;

    pub const EXTENSION_SCHEMA: &str = "org.gnome.shell.extensions.clipboard-history-manager";
    pub const SHELL_SCHEMA: &str = "org.gnome.shell.keybindings";
    pub const SHORTCUT_KEY: &str = "toggle-shortcut";
    pub const DEFAULT_SHORTCUT: &str = "<Super>v";

    fn run(args: &[&str]) -> Result<String, String> {
        let output = Command::new("gsettings")
            .args(args)
            .output()
            .map_err(|err| format!("cannot run gsettings: {err}"))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if stderr.is_empty() {
                format!("gsettings {} failed", args.join(" "))
            } else {
                stderr
            });
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// GVariant literal for a single-element string array, e.g. `['<Super>v']`.
    pub fn shortcut_variant(accelerator: &str) -> String {
        format!("['{}']", accelerator.replace(['\'', '\\'], ""))
    }

    /// Never fails: an unavailable schema or a malformed value falls back to the default, so the
    /// UI always has something to show and can still offer "use default".
    pub fn read() -> String {
        let Ok(raw) = run(&["get", EXTENSION_SCHEMA, SHORTCUT_KEY]) else {
            return DEFAULT_SHORTCUT.to_string();
        };
        let Some(values) = crate::legacy_settings::parse_string_array(&raw) else {
            return DEFAULT_SHORTCUT.to_string();
        };
        values.into_iter().next().unwrap_or_else(|| DEFAULT_SHORTCUT.to_string())
    }

    pub fn write(accelerator: &str) -> Result<(), String> {
        run(&[
            "set",
            EXTENSION_SCHEMA,
            SHORTCUT_KEY,
            &shortcut_variant(accelerator),
        ])
        .map(|_| ())
    }

    /// Shell keybindings that already use this accelerator, as key names.
    pub fn conflicts(accelerator: &str) -> Result<Vec<String>, String> {
        let keys = run(&["list-keys", SHELL_SCHEMA])?;
        let mut found = Vec::new();
        for key in keys.lines().map(str::trim).filter(|key| !key.is_empty()) {
            let Ok(raw) = run(&["get", SHELL_SCHEMA, key]) else {
                continue;
            };
            let Some(values) = crate::legacy_settings::parse_string_array(&raw) else {
                continue;
            };
            if values
                .iter()
                .any(|value| cbh_core::shortcut::same_accelerator(value, accelerator))
            {
                found.push(key.to_string());
            }
        }
        Ok(found)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn variant_is_a_single_element_string_array() {
            assert_eq!(shortcut_variant("<Super>v"), "['<Super>v']");
            assert_eq!(shortcut_variant("<Control><Alt>t"), "['<Control><Alt>t']");
        }

        #[test]
        fn variant_cannot_be_broken_out_of_its_quotes() {
            assert_eq!(shortcut_variant("<Super>v'"), "['<Super>v']");
            assert_eq!(shortcut_variant("<Super>v\\"), "['<Super>v']");
        }
    }
}

#[cfg(not(unix))]
mod platform {
    pub const DEFAULT_SHORTCUT: &str = "<Super>v";

    /// Non-Unix: report the default instead of failing the call.
    pub fn read() -> String {
        DEFAULT_SHORTCUT.to_string()
    }

    pub fn write(_accelerator: &str) -> Result<(), String> {
        Err("changing the GNOME shortcut is only supported on Linux".to_string())
    }

    pub fn conflicts(_accelerator: &str) -> Result<Vec<String>, String> {
        Err("changing the GNOME shortcut is only supported on Linux".to_string())
    }
}

pub use platform::*;
