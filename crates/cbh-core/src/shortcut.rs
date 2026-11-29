//! Validation for the GNOME toggle shortcut.
//!
//! The shortcut itself lives in GSettings (`toggle-shortcut`), which is the existing mechanism the
//! extension watches. The daemon validates and writes it; the UI never invents its own store.

/// Modifiers accepted in an accelerator, in the canonical order used when normalising.
pub const MODIFIERS: &[&str] = &["Control", "Alt", "Shift", "Super"];

/// Normalises and validates a GTK-style accelerator such as `<Super>v` or `<Control><Alt>t`.
///
/// Rules (deliberately conservative, because a bad value would break the extension's keybinding):
/// * exactly one accelerator, no whitespace;
/// * at least one modifier, at most one of each;
/// * exactly one non-modifier key, 1..=20 characters, no `<`, `>`, quote or backslash.
pub fn normalize_accelerator(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("the shortcut is empty".to_string());
    }
    if trimmed.chars().any(char::is_whitespace) {
        return Err("a shortcut must be a single accelerator without spaces".to_string());
    }

    let mut rest = trimmed;
    let mut seen: Vec<&'static str> = Vec::new();
    while let Some(after) = rest.strip_prefix('<') {
        let Some(end) = after.find('>') else {
            return Err("unterminated modifier: expected '>'".to_string());
        };
        let name = &after[..end];
        let canonical = MODIFIERS
            .iter()
            .find(|candidate| candidate.eq_ignore_ascii_case(name))
            .copied()
            .ok_or_else(|| format!("unsupported modifier <{name}>"))?;
        if seen.contains(&canonical) {
            return Err(format!("modifier <{canonical}> is repeated"));
        }
        seen.push(canonical);
        rest = &after[end + 1..];
    }

    if seen.is_empty() {
        return Err("the shortcut needs at least one modifier such as <Super>".to_string());
    }
    if rest.is_empty() {
        return Err("the shortcut has modifiers but no key".to_string());
    }
    if rest.chars().count() > 20 {
        return Err("the key part of the shortcut is too long".to_string());
    }
    if rest
        .chars()
        .any(|c| c == '<' || c == '>' || c == '\'' || c == '"' || c == '\\')
    {
        return Err("the key part contains characters that cannot be stored".to_string());
    }

    let mut normalized = String::new();
    for modifier in MODIFIERS {
        if seen.contains(modifier) {
            normalized.push('<');
            normalized.push_str(modifier);
            normalized.push('>');
        }
    }
    normalized.push_str(rest);
    Ok(normalized)
}

/// True when two accelerators are the same after normalisation. Unparseable values never collide.
pub fn same_accelerator(a: &str, b: &str) -> bool {
    match (normalize_accelerator(a), normalize_accelerator(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_and_canonicalises_common_shortcuts() {
        assert_eq!(normalize_accelerator("<Super>v").unwrap(), "<Super>v");
        assert_eq!(normalize_accelerator("  <Super>v ").unwrap(), "<Super>v");
        assert_eq!(
            normalize_accelerator("<super><SHIFT>V").unwrap(),
            "<Shift><Super>V"
        );
        assert_eq!(
            normalize_accelerator("<Control><Alt>t").unwrap(),
            "<Control><Alt>t"
        );
        assert_eq!(normalize_accelerator("<Super>F1").unwrap(), "<Super>F1");
    }

    #[test]
    fn rejects_values_that_would_break_the_keybinding() {
        for bad in [
            "",
            "   ",
            "v",
            "<Super>",
            "<Super>a b",
            "<Super><Super>v",
            "<Hyper>v",
            "<Super",
            "<Super>v<x>",
            "<Super>'",
            "<Super>\\",
        ] {
            assert!(normalize_accelerator(bad).is_err(), "should reject: {bad:?}");
        }
    }

    #[test]
    fn comparison_ignores_formatting_but_not_the_key() {
        assert!(same_accelerator("<super>v", "<Super>v"));
        assert!(!same_accelerator("<Super>v", "<Super>V"));
        assert!(!same_accelerator("<Super>v", "<Control>v"));
        assert!(!same_accelerator("broken", "<Super>v"));
    }
}
