//! Utility functions for date/time normalization and other common operations.

use std::fmt::Display;

/// Parse a positive workout-library folder ID as documented by Intervals.icu.
pub fn parse_workout_folder_id(id: &str) -> crate::Result<i32> {
    id.parse::<i32>().ok().filter(|id| *id > 0).ok_or_else(|| {
        crate::ValidationError::InvalidFormat {
            field: "folder_id".into(),
            value: "expected a positive folder ID".into(),
        }
        .into()
    })
}

/// Validate a single opaque activity ID for a path parameter that also accepts ID lists.
pub fn validate_single_activity_id(activity_id: &str) -> crate::Result<()> {
    if activity_id.is_empty()
        || matches!(activity_id, "." | "..")
        || !activity_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
    {
        return Err(crate::IntervalsError::Validation(
            crate::ValidationError::InvalidFormat {
                field: "activity_id".into(),
                value: "expected one recorded activity ID".into(),
            },
        ));
    }
    Ok(())
}

/// Bound an activities list by local timestamps. Calendar event date bounds differ.
pub fn activity_day_bounds(date: chrono::NaiveDate) -> [(&'static str, String); 2] {
    [
        ("oldest", format!("{date}T00:00:00")),
        ("newest", format!("{date}T23:59:59.999")),
    ]
}

/// Builder for constructing query parameter vectors.
///
/// This utility implements the **DRY** principle by eliminating repetitive
/// patterns for building `Vec<(&str, &str)>` query parameters throughout
/// the codebase.
///
/// # Example
/// ```rust
/// use intervals_icu_client::utils::QueryBuilder;
///
/// let query = QueryBuilder::new()
///     .add("oldest", "2024-01-01")
///     .add("newest", "2024-01-31")
///     .add_opt("limit", Some("50"))
///     .build_owned();
/// assert_eq!(query.len(), 3);
/// ```
#[derive(Debug, Default)]
pub struct QueryBuilder<'a> {
    params: Vec<(&'a str, String)>,
}

impl<'a> QueryBuilder<'a> {
    /// Create a new empty query builder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a required parameter.
    ///
    /// # Arguments
    /// * `key` - Parameter name
    /// * `value` - Parameter value (anything that implements `Display`)
    #[must_use]
    pub fn add(mut self, key: &'a str, value: impl Display) -> Self {
        self.params.push((key, value.to_string()));
        self
    }

    /// Add an optional parameter (only if `Some`).
    ///
    /// # Arguments
    /// * `key` - Parameter name
    /// * `opt` - Optional value
    #[must_use]
    pub fn add_opt(mut self, key: &'a str, opt: Option<impl Display>) -> Self {
        if let Some(value) = opt {
            self.params.push((key, value.to_string()));
        }
        self
    }

    /// Add multiple parameters at once.
    #[must_use]
    pub fn extend<I>(mut self, params: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, String)>,
    {
        self.params.extend(params);
        self
    }

    /// Build the query parameter vector with owned strings.
    ///
    /// Returns a `Vec<(&'a str, String)>` which owns the values.
    #[must_use]
    pub fn build_owned(self) -> Vec<(&'a str, String)> {
        self.params
    }
}

/// Normalize `start_date_local` for events: preserve time when provided;
/// if only date is given, set time to 00:00:00.
///
/// Accepts:
/// - YYYY-MM-DD -> YYYY-MM-DDT00:00:00
/// - RFC3339 datetime -> YYYY-MM-DDTHH:MM:SS
/// - Naive datetime YYYY-MM-DDTHH:MM:SS -> YYYY-MM-DDTHH:MM:SS
#[must_use]
pub fn normalize_event_start(s: &str) -> Option<String> {
    if chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok() {
        return Some(format!("{s}T00:00:00"));
    }
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(s) {
        return Some(dt.naive_local().format("%Y-%m-%dT%H:%M:%S").to_string());
    }
    if let Ok(ndt) = chrono::NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S") {
        return Some(ndt.format("%Y-%m-%dT%H:%M:%S").to_string());
    }
    None
}

/// Normalize lazily so short previews never allocate a copy of the full body.
fn normalized_chars(value: &str) -> impl Iterator<Item = char> + '_ {
    value.split(|c: char| c.is_whitespace() || c.is_control() ||
        matches!(c, '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .filter(|word| !word.is_empty())
        .flat_map(|word| std::iter::once(' ').chain(word.chars()))
        .skip(1)
}

pub(crate) fn single_line(value: &str, max_chars: usize) -> String {
    normalized_chars(value).take(max_chars).collect()
}

/// Mark truncation only when another normalized character exists.
pub(crate) fn log_preview(value: &str, max_chars: usize) -> String {
    let mut chars = normalized_chars(value);
    let mut preview: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        preview.push('…');
    }
    preview
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_builder_empty() {
        let query = QueryBuilder::new().build_owned();
        assert!(query.is_empty());
    }

    #[test]
    fn query_builder_add_required() {
        let query = QueryBuilder::new()
            .add("key", "value")
            .add("num", 42)
            .build_owned();
        assert_eq!(query.len(), 2);
        assert_eq!(query[0], ("key", "value".to_string()));
        assert_eq!(query[1], ("num", "42".to_string()));
    }

    #[test]
    fn query_builder_add_optional_some() {
        let query = QueryBuilder::new()
            .add("required", "value")
            .add_opt("optional", Some(123))
            .build_owned();
        assert_eq!(query.len(), 2);
        assert_eq!(query[1], ("optional", "123".to_string()));
    }

    #[test]
    fn query_builder_add_optional_none() {
        let query = QueryBuilder::new()
            .add("required", "value")
            .add_opt("optional", None::<i32>)
            .build_owned();
        assert_eq!(query.len(), 1);
        assert_eq!(query[0], ("required", "value".to_string()));
    }

    #[test]
    fn query_builder_extend() {
        let extra = vec![("extra1", "val1".to_string())];
        let query = QueryBuilder::new()
            .add("base", "value")
            .extend(extra)
            .build_owned();
        assert_eq!(query.len(), 2);
    }

    #[test]
    fn normalize_event_start_accepts_date_only() {
        let result = normalize_event_start("2025-12-15");
        assert_eq!(result.unwrap(), "2025-12-15T00:00:00");
    }

    #[test]
    fn normalize_event_start_preserves_datetime() {
        let result = normalize_event_start("2025-12-15T10:30:00");
        assert_eq!(result.unwrap(), "2025-12-15T10:30:00");
    }

    #[test]
    fn normalize_event_start_preserves_rfc3339() {
        let result = normalize_event_start("2025-12-15T10:30:00Z");
        assert_eq!(result.unwrap(), "2025-12-15T10:30:00");
    }

    #[test]
    fn normalize_event_start_rejects_invalid() {
        let result = normalize_event_start("not-a-date");
        assert!(result.is_none());
    }

    #[test]
    fn log_preview_collapses_and_bounds_untrusted_body() {
        let body = "line1\nline2\r\n\t\u{0000}  ".to_owned() + &"x".repeat(1000);
        let preview = log_preview(&body, 100);
        assert!(!preview.contains('\n'));
        assert!(!preview.contains('\r'));
        assert!(!preview.contains('\u{0000}'));
        assert!(preview.chars().count() <= 101);
        assert!(preview.ends_with('…'));
        assert_eq!(log_preview("short", 100), "short");
        assert_eq!(log_preview("a\u{202e}b \n", 3), "a b");
        assert_eq!(log_preview("🏃\u{200f}x", 1), "🏃…");
        assert_eq!(single_line("a\u{2067}b", 3), "a b");
        assert_eq!(log_preview("", 100), "");
    }
}
