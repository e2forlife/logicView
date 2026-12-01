//! Match sniffed payloads against user trigger / search patterns.

use crate::{SerialDirection, SerialEvent};

/// Parses a user pattern into bytes.
///
/// Accepts printable text, or hex forms such as `A0-10-5A`, `A0 10 5A`, or
/// `A0105A`. Hex wins when every token is valid hex; otherwise the raw UTF-8
/// of the trimmed string is used.
pub fn pattern_bytes(pattern: &str) -> Vec<u8> {
    let trimmed = pattern.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if let Some(bytes) = parse_hex_pattern(trimmed) {
        return bytes;
    }
    trimmed.as_bytes().to_vec()
}

/// Reports whether `haystack` contains the pattern bytes.
pub fn pattern_matches(haystack: &[u8], pattern: &str) -> bool {
    let needle = pattern_bytes(pattern);
    if needle.is_empty() {
        return false;
    }
    haystack
        .windows(needle.len())
        .any(|window| window == needle.as_slice())
}

/// Matches a serial event against an optional port/direction filter and pattern.
pub fn event_matches_pattern(
    event: &SerialEvent,
    pattern: &str,
    port: Option<&str>,
    direction: Option<SerialDirection>,
) -> bool {
    if event.direction == SerialDirection::Control {
        return false;
    }
    if port.is_some_and(|want| event.port != want) {
        return false;
    }
    if direction.is_some_and(|want| event.direction != want) {
        return false;
    }
    let Some(bytes) = event.payload.as_bytes() else {
        return false;
    };
    pattern_matches(bytes, pattern)
}

fn parse_hex_pattern(text: &str) -> Option<Vec<u8>> {
    let cleaned: String = text
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '-' && *ch != ':' && *ch != ',')
        .collect();
    if cleaned.is_empty() || !cleaned.len().is_multiple_of(2) {
        return None;
    }
    if !cleaned.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    // Prefer hex only when the text looks intentionally hex-like (separators
    // or all hex with even length and no letters outside a-f alone as words).
    let looks_hex = text.contains(['-', ':', ',', ' '])
        || (cleaned.len() >= 2 && cleaned.bytes().all(|b| b.is_ascii_hexdigit()));
    if !looks_hex {
        return None;
    }
    // Ambiguous short ASCII such as "ab" stays text unless separators present.
    if !text.contains(['-', ':', ',', ' ']) && cleaned.bytes().all(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    let bytes = cleaned.as_bytes();
    let mut out = Vec::with_capacity(cleaned.len() / 2);
    let mut i = 0;
    while i + 1 < bytes.len() {
        let hi = from_hex(bytes[i])?;
        let lo = from_hex(bytes[i + 1])?;
        out.push((hi << 4) | lo);
        i += 2;
    }
    Some(out)
}

fn from_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SerialPayload;

    #[test]
    fn text_and_hex_patterns_match() {
        assert!(pattern_matches(b"hello CMD\n", "CMD"));
        assert!(pattern_matches(&[0xA0, 0x10, 0x5A], "A0-10-5A"));
        assert!(pattern_matches(&[0xA0, 0x10], "A0 10"));
        assert!(!pattern_matches(b"hello", "CMD"));
    }

    #[test]
    fn event_filter_respects_direction() {
        let event = SerialEvent {
            id: 1,
            port: "demo-serial".into(),
            direction: SerialDirection::Sent,
            host_time_ns: 10,
            payload: SerialPayload::bytes(b"PING"),
        };
        assert!(event_matches_pattern(
            &event,
            "PING",
            Some("demo-serial"),
            Some(SerialDirection::Sent)
        ));
        assert!(!event_matches_pattern(
            &event,
            "PING",
            None,
            Some(SerialDirection::Received)
        ));
    }
}
