use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

/// Current Unix timestamp in seconds.
pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Current Unix timestamp in milliseconds.
pub fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Truncate a string to at most `max_chars` Unicode scalar values, adding `…` if cut.
pub fn truncate_chars(input: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut iter = input.chars();
    let count = input.chars().count();
    if count <= max_chars {
        return input.to_string();
    }
    if max_chars == 1 {
        return "…".to_string();
    }
    let mut out: String = iter.by_ref().take(max_chars - 1).collect();
    out.push('…');
    out
}

/// Format an elapsed duration in seconds like Discord does (`0:05`, `12:34`, `1:05:09`).
pub fn format_elapsed(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// Minimal RFC 3986 percent-encoder for query parameters and form bodies.
pub fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 8);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            use std::fmt::Write;
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

/// Minimal percent-decoder for query parameters (`+` treated as space).
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = from_hex(bytes[i + 1]);
                let lo = from_hex(bytes[i + 2]);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push((h << 4) | l);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn from_hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Tiny bounded cache to keep memory strictly capped during long daemon runs.
#[derive(Debug)]
pub struct BoundedCache<K, V> {
    cap: usize,
    items: VecDeque<(K, V)>,
}

impl<K: Eq, V: Clone> BoundedCache<K, V> {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            items: VecDeque::new(),
        }
    }

    pub fn get(&mut self, key: &K) -> Option<V> {
        let idx = self.items.iter().position(|(k, _)| k == key)?;
        let entry = self.items.remove(idx)?;
        let val = entry.1.clone();
        self.items.push_back(entry);
        Some(val)
    }

    pub fn insert(&mut self, key: K, value: V) {
        if let Some(idx) = self.items.iter().position(|(k, _)| k == &key) {
            self.items.remove(idx);
        }
        while self.items.len() >= self.cap {
            self.items.pop_front();
        }
        self.items.push_back((key, value));
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }
}

/// Simple constant-time byte slice comparison for API key validation.
pub fn ct_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_truncate_chars_utf8() {
        assert_eq!(truncate_chars("Chainsmoker Cat — Nyan Nyan Factory", 128), "Chainsmoker Cat — Nyan Nyan Factory");
        assert_eq!(truncate_chars("あいうえおか", 4), "あいう…");
        assert_eq!(truncate_chars("hello", 0), "");
        assert_eq!(truncate_chars("hello", 1), "…");
    }

    #[test]
    fn test_format_elapsed() {
        assert_eq!(format_elapsed(5), "0:05");
        assert_eq!(format_elapsed(125), "2:05");
        assert_eq!(format_elapsed(3661), "1:01:01");
    }

    #[test]
    fn test_percent_codec() {
        let s = "http://127.0.0.1:8765/callback?a=1&b=hello world";
        assert_eq!(percent_decode(&percent_encode(s)), s);
    }

    #[test]
    fn test_bounded_cache_eviction() {
        let mut c = BoundedCache::new(2);
        c.insert("a", 1);
        c.insert("b", 2);
        assert_eq!(c.get(&"a"), Some(1)); // "a" is now MRU
        c.insert("c", 3); // evicts "b"
        assert_eq!(c.get(&"b"), None);
        assert_eq!(c.get(&"a"), Some(1));
        assert_eq!(c.get(&"c"), Some(3));
        assert_eq!(c.len(), 2);
    }
}
