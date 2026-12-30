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

use axum::http::{HeaderMap, header::USER_AGENT};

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
    if max_chars == 0 || value.is_empty() {
        return String::new();
    }
    let without_controls: String = value
        .chars()
        .map(|c| if is_unsafe_log_char(c) { ' ' } else { c })
        .collect();
    let collapsed = without_controls
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    collapsed.chars().take(max_chars).collect()
}

/// Control characters plus the Unicode bidi formatting marks that can reorder
/// or spoof displayed text. Zero-width joiners used by legitimate scripts and
/// emoji are intentionally left intact.
fn is_unsafe_log_char(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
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
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_graphic() || c == ' ' {
                c
            } else {
                ' '
            }
        })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return String::new();
    }
    collapsed.chars().take(USER_AGENT_MAX_CHARS).collect()
}

/// Extract and sanitize the `User-Agent` header, using `"none"` when absent,
/// non-UTF-8, or containing no visible characters.
pub(crate) fn user_agent(headers: &HeaderMap) -> String {
    headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .map(user_agent_value)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "none".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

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
        assert_eq!(user_agent(&headers), "none");

        headers.insert(USER_AGENT, HeaderValue::from_static("  Agent/1.0  "));
        assert_eq!(user_agent(&headers), "Agent/1.0");

        // HTAB is a legal header byte but collapses to nothing after sanitizing.
        headers.insert(USER_AGENT, HeaderValue::from_static("\t"));
        assert_eq!(user_agent(&headers), "none");
    }
}
