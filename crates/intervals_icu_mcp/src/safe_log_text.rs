//! Value-level sanitization for untrusted text written to logs.
//!
//! Client-supplied metadata (MCP client name/version, `User-Agent`), activity
//! names and free-form filters are attacker-influenceable strings. In text
//! logging mode embedded newlines or control characters could forge additional
//! log lines; very long values inflate records. Every untrusted value therefore
//! crosses this seam before reaching a tracing field or message.
//!
//! Request IDs are correlation identity rather than free-form text; their
//! validation lives with [`crate::request_scope::RequestScope`].

use axum::http::HeaderValue;

/// Default visible character cap for one free-form log value.
pub(crate) const DEFAULT_TEXT_MAX_CHARS: usize = 200;

/// Cap for self-reported MCP client name/version fields.
pub(crate) const CLIENT_METADATA_MAX_CHARS: usize = 80;

/// Cap for the inbound `User-Agent` header in access logs.
pub(crate) const USER_AGENT_MAX_CHARS: usize = 160;

/// Reduce untrusted `value` to a single bounded line.
///
/// Control characters become spaces, Unicode whitespace runs (including
/// newlines and tabs) collapse to one space, the result is trimmed and
/// truncated on a character boundary to `max_chars`. Returns an empty string
/// when nothing visible remains.
pub(crate) fn single_line(value: &str, max_chars: usize) -> String {
    bounded_line(value, max_chars, |c| {
        c.is_control()
            || matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    })
}

fn bounded_line(value: &str, limit: usize, separator: impl Fn(char) -> bool) -> String {
    value
        .split(|c: char| c.is_whitespace() || separator(c))
        .filter(|word| !word.is_empty())
        .flat_map(|word| std::iter::once(' ').chain(word.chars()))
        .skip(1)
        .take(limit)
        .collect()
}

/// Sanitize self-reported MCP client metadata (name/version).
pub(crate) fn client_metadata(value: &str) -> String {
    single_line(value, CLIENT_METADATA_MAX_CHARS)
}

/// Sanitize client metadata while keeping the stable `"unknown"` dimension for
/// missing or entirely non-visible values.
pub(crate) fn client_identity(value: &str) -> String {
    let cleaned = client_metadata(value);
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

/// Sanitize a free-form activity/filter string for a debug message.
pub(crate) fn free_text(value: &str) -> String {
    single_line(value, DEFAULT_TEXT_MAX_CHARS)
}

/// Sanitize an inbound `User-Agent` header value for structured access logs.
///
/// Only printable ASCII and spaces survive; everything else (control
/// characters, newlines, non-ASCII bytes) becomes a space. The result is
/// whitespace-collapsed and capped. Returns an empty string when no visible
/// character remains.
pub(crate) fn user_agent_value(raw: &str) -> String {
    bounded_line(raw, USER_AGENT_MAX_CHARS, |c| !c.is_ascii_graphic())
}

/// Extract and sanitize the `User-Agent` header, using `"none"` when absent,
/// non-UTF-8, or containing no visible characters.
pub(crate) fn user_agent(value: Option<&HeaderValue>) -> String {
    value
        .and_then(|value| value.to_str().ok())
        .map(user_agent_value)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "none".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::{HeaderMap, header::USER_AGENT};

    #[test]
    fn single_line_strips_newlines_controls_and_collapses_whitespace() {
        let raw = "Morning Run\nINFO fake line\r\n\tname\u{0000}x  end";
        let clean = single_line(raw, 200);
        assert!(!clean.contains('\n'));
        assert!(!clean.contains('\r'));
        assert!(!clean.contains('\t'));
        assert!(!clean.contains('\u{0000}'));
        assert!(!clean.contains("  "));
        assert_eq!(clean, "Morning Run INFO fake line name x end");
    }

    #[test]
    fn single_line_preserves_unicode_but_bounds_length_on_char_boundary() {
        let raw = "🏃".repeat(300);
        let clean = single_line(&raw, 10);
        assert_eq!(clean.chars().count(), 10);
        assert!(clean.chars().all(|c| c == '🏃'));

        let unicode = "Анализ тренировки — темп";
        assert_eq!(single_line(unicode, 100), unicode);
    }

    #[test]
    fn single_line_handles_empty_and_control_only_input() {
        assert_eq!(single_line("", 10), "");
        assert_eq!(single_line("\n\t\r\u{0007}", 10), "");
        assert_eq!(single_line("abc", 0), "");
    }

    #[test]
    fn identifiers_strip_bidi_marks_and_preserve_joiners() {
        assert_eq!(
            free_text("a\u{061c}\u{200e}\u{200f}\u{202e}\u{2069}b"),
            "a b"
        );
        assert_eq!(client_identity("\u{202e}"), "unknown");
        assert_eq!(client_identity("👩‍💻"), "👩‍💻");
    }

    #[test]
    fn client_metadata_is_bounded_and_single_line() {
        let raw = "codex\nFAKE  ".to_owned() + &"x".repeat(200);
        let clean = client_metadata(&raw);
        assert!(!clean.contains('\n'));
        assert!(clean.chars().count() <= CLIENT_METADATA_MAX_CHARS);
        assert!(clean.starts_with("codex FAKE"));
    }

    #[test]
    fn free_text_uses_default_cap() {
        let raw = "y".repeat(500);
        assert_eq!(free_text(&raw).chars().count(), DEFAULT_TEXT_MAX_CHARS);
    }

    #[test]
    fn user_agent_value_keeps_printable_ascii_and_drops_the_rest() {
        let raw = "zeroclaw/0.9.1 reqwest/0.13\nFAKE 🏃";
        let clean = user_agent_value(raw);
        assert!(!clean.contains('\n'));
        assert!(!clean.contains('🏃'));
        assert!(clean.contains("zeroclaw/0.9.1 reqwest/0.13 FAKE"));
    }

    #[test]
    fn user_agent_value_caps_length_and_handles_empty() {
        let long = "x".repeat(220);
        assert_eq!(user_agent_value(&long).len(), USER_AGENT_MAX_CHARS);
        assert_eq!(user_agent_value("\n\t"), "");
    }

    #[test]
    fn user_agent_reads_header_and_defaults_to_none() {
        let mut headers = HeaderMap::new();
        assert_eq!(user_agent(headers.get(USER_AGENT)), "none");

        headers.insert(USER_AGENT, HeaderValue::from_static("  Agent/1.0  "));
        assert_eq!(user_agent(headers.get(USER_AGENT)), "Agent/1.0");

        // HTAB is a legal header byte but collapses to nothing after sanitizing.
        headers.insert(USER_AGENT, HeaderValue::from_static("\t"));
        assert_eq!(user_agent(headers.get(USER_AGENT)), "none");
    }
}
