//! Presentation helpers. Nothing here decides what is stored or how it is ordered: the daemon owns
//! that. These functions only make database values readable.

use cbh_core::Entry;

/// Characters shown in a row before eliding.
pub const PREVIEW_CHARS: usize = 180;

/// Collapses whitespace/newlines into one line and truncates on a character boundary, so Persian
/// and emoji are never cut in half.
pub fn preview(text: &str) -> String {
    let mut collapsed = String::with_capacity(text.len().min(PREVIEW_CHARS * 2));
    let mut last_was_space = true;
    for ch in text.chars() {
        let ch = if ch.is_whitespace() { ' ' } else { ch };
        if ch == ' ' {
            if last_was_space {
                continue;
            }
            last_was_space = true;
        } else {
            last_was_space = false;
        }
        if collapsed.chars().count() >= PREVIEW_CHARS {
            collapsed.push('…');
            break;
        }
        collapsed.push(ch);
    }
    collapsed.trim().to_string()
}

/// True when the first strong character is right-to-left (Arabic, Hebrew, Persian, ...).
///
/// This is only used to align individual entries; the surrounding layout stays left-to-right, so
/// the application does not claim full RTL support.
pub fn is_rtl(text: &str) -> bool {
    for ch in text.chars() {
        let code = ch as u32;
        let rtl = (0x0590..=0x05FF).contains(&code)      // Hebrew
            || (0x0600..=0x06FF).contains(&code)         // Arabic
            || (0x0700..=0x074F).contains(&code)         // Syriac
            || (0x0750..=0x077F).contains(&code)         // Arabic supplement
            || (0x08A0..=0x08FF).contains(&code)         // Arabic extended-A
            || (0xFB1D..=0xFDFF).contains(&code)         // Hebrew/Arabic presentation A
            || (0xFE70..=0xFEFF).contains(&code);        // Arabic presentation B
        if rtl {
            return true;
        }
        if ch.is_alphabetic() {
            return false;
        }
    }
    false
}

/// Human readable age of an entry. English only for now; the UI strings are translatable.
pub fn relative_time(ts: i64, now: i64) -> String {
    let delta_seconds = (now - ts).max(0) / 1000;
    if delta_seconds < 60 {
        "just now".to_string()
    } else if delta_seconds < 3_600 {
        format!("{} min ago", delta_seconds / 60)
    } else if delta_seconds < 86_400 {
        format!("{} h ago", delta_seconds / 3_600)
    } else if delta_seconds < 7 * 86_400 {
        format!("{} d ago", delta_seconds / 86_400)
    } else if delta_seconds < 30 * 86_400 {
        format!("{} w ago", delta_seconds / (7 * 86_400))
    } else if delta_seconds < 365 * 86_400 {
        format!("{} mo ago", delta_seconds / (30 * 86_400))
    } else {
        format!("{} y ago", delta_seconds / (365 * 86_400))
    }
}

/// Second line of a history row: size and age.
pub fn meta_line(entry: &Entry, now: i64) -> String {
    let chars = entry.text.chars().count();
    format!("{chars} chars · {}", relative_time(entry.ts, now))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(text: &str, ts: i64) -> Entry {
        Entry::new("id", text, ts, false)
    }

    #[test]
    fn preview_collapses_whitespace_and_keeps_persian() {
        assert_eq!(preview("a\n\n  b\tc"), "a b c");
        assert_eq!(preview("خط اول\nخط دوم"), "خط اول خط دوم");
        assert_eq!(preview("   "), "");
    }

    #[test]
    fn preview_truncates_on_a_character_boundary() {
        let long = "🌿".repeat(PREVIEW_CHARS + 20);
        let short = preview(&long);
        assert!(short.ends_with('…'));
        assert_eq!(short.chars().count(), PREVIEW_CHARS + 1);
        assert!(short.chars().all(|c| c == '🌿' || c == '…'));
    }

    #[test]
    fn rtl_detection_uses_the_first_strong_character() {
        assert!(is_rtl("سلام دنیا"));
        assert!(is_rtl("שלום"));
        assert!(!is_rtl("hello دنیا"));
        assert!(is_rtl("۱۲۳ سلام"));
        assert!(!is_rtl("12345"));
        assert!(!is_rtl(""));
        assert!(is_rtl("  \nسلام"));
    }

    #[test]
    fn relative_time_boundaries() {
        let now = 1_700_000_000_000;
        assert_eq!(relative_time(now, now), "just now");
        assert_eq!(relative_time(now - 59_000, now), "just now");
        assert_eq!(relative_time(now - 60_000, now), "1 min ago");
        assert_eq!(relative_time(now - 3_600_000, now), "1 h ago");
        assert_eq!(relative_time(now - 2 * 86_400_000, now), "2 d ago");
        assert_eq!(relative_time(now - 10 * 86_400_000, now), "1 w ago");
        assert_eq!(relative_time(now - 60 * 86_400_000, now), "2 mo ago");
        assert_eq!(relative_time(now - 400 * 86_400_000, now), "1 y ago");
        assert_eq!(relative_time(now + 5_000, now), "just now", "clock skew is clamped");
    }

    #[test]
    fn meta_line_mentions_size_and_age() {
        let line = meta_line(&entry("hello", 1_000), 61_000);
        assert_eq!(line, "5 chars · 1 min ago");
    }
}
