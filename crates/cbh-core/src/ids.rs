use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const ALPHABET: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";

static SEQ: AtomicU64 = AtomicU64::new(0);

/// Milliseconds since the Unix epoch. Entries store this; it is the same unit the
/// 0.1.x extension used, so migrated timestamps keep their meaning.
pub fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_millis() as i64,
        Err(_) => 0,
    }
}

/// Base 36 without left padding, matching `Number.prototype.toString(36)` in the old extension.
pub fn base36(mut value: u64) -> String {
    if value == 0 {
        return "0".to_string();
    }
    let mut buf = [0u8; 13];
    let mut i = buf.len();
    while value > 0 {
        i -= 1;
        buf[i] = ALPHABET[(value % 36) as usize];
        value /= 36;
    }
    String::from_utf8_lossy(&buf[i..]).into_owned()
}

/// Same shape as the old extension (`<ts36>-<seq36>`), so IDs look familiar and stay unique
/// per process. The sequence makes collisions impossible within one daemon run.
pub fn new_entry_id(ts_ms: i64) -> String {
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{}-{}", base36(ts_ms.max(0) as u64), base36(seq))
}

/// Legacy documents occasionally carry empty or weird IDs; those get a fresh one on import.
pub fn is_usable_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.chars().all(|c| !c.is_control())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base36_matches_javascript() {
        assert_eq!(base36(0), "0");
        assert_eq!(base36(1), "1");
        assert_eq!(base36(35), "z");
        assert_eq!(base36(36), "10");
        assert_eq!(base36(1295), "zz");
        assert_eq!(base36(1296), "100");
        // (1700000000000).toString(36) === "loyw3v28" in JavaScript
        assert_eq!(base36(1_700_000_000_000), "loyw3v28");
    }

    #[test]
    fn ids_are_unique_and_keep_the_legacy_shape() {
        let a = new_entry_id(1_700_000_000_000);
        let b = new_entry_id(1_700_000_000_000);
        assert_ne!(a, b, "sequence keeps IDs unique inside one process");
        assert!(a.starts_with("loyw3v28-"));
        assert!(is_usable_id(&a));
        assert!(!is_usable_id(""));
        assert!(!is_usable_id(&"x".repeat(129)));
    }
}
