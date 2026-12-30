//! Process observability bootstrap: tracing subscriber setup, panic hook,
//! and UTC RFC 3339 millisecond timestamp formatting for log records.

use tracing_subscriber::fmt::format::{Format, Json, Writer};
use tracing_subscriber::fmt::time::FormatTime;
use tracing_subscriber::registry::LookupSpan;

/// JSON event formatter that lifts `request_scope` span fields to the top
/// level of each record so correlation fields are queryable without walking
/// the nested span list.
struct ScopeJsonFormat<T> {
    inner: Format<Json, T>,
}

impl<T> ScopeJsonFormat<T> {
    fn new(inner: Format<Json, T>) -> Self {
        Self { inner }
    }
}

impl<S, N, T> tracing_subscriber::fmt::FormatEvent<S, N> for ScopeJsonFormat<T>
where
    S: tracing::Subscriber + for<'lookup> LookupSpan<'lookup>,
    N: for<'writer> tracing_subscriber::fmt::FormatFields<'writer> + 'static,
    T: FormatTime,
{
    fn format_event(
        &self,
        ctx: &tracing_subscriber::fmt::FmtContext<'_, S, N>,
        mut writer: Writer<'_>,
        event: &tracing::Event<'_>,
    ) -> std::fmt::Result {
        let mut buffer = String::new();
        let inner_writer = Writer::new(&mut buffer);
        self.inner.format_event(ctx, inner_writer, event)?;
        if let Some(flattened) = flatten_scope_fields(&buffer) {
            writer.write_str(&flattened)?;
            writer.write_str("\n")
        } else {
            writer.write_str(&buffer)
        }
    }
}

/// Merge `request_scope` span fields into a JSON log line's top level.
///
/// Existing event fields win over scope fields, and the original nested
/// `span`/`spans` objects stay untouched. Returns `None` when the line has no
/// scope span or is not a JSON object, letting the caller write it verbatim.
fn flatten_scope_fields(raw: &str) -> Option<String> {
    let mut record: serde_json::Value = serde_json::from_str(raw).ok()?;
    let record = record.as_object_mut()?;
    let scope_fields = collect_scope_fields(record);
    if scope_fields.is_empty() {
        return None;
    }
    for (key, value) in scope_fields {
        record.entry(key).or_insert(value);
    }
    serde_json::to_string(&record).ok()
}

fn collect_scope_fields(
    record: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    let mut fields = serde_json::Map::new();
    let mut merge_span = |span: &serde_json::Value| {
        let Some(span) = span.as_object() else {
            return;
        };
        if span.get("name").and_then(serde_json::Value::as_str)
            != Some(crate::request_scope::REQUEST_SCOPE_SPAN_NAME)
        {
            return;
        }
        for (key, value) in span {
            if key != "name" {
                fields.entry(key.clone()).or_insert_with(|| value.clone());
            }
        }
    };
    if let Some(span) = record.get("span") {
        merge_span(span);
    }
    if let Some(spans) = record.get("spans").and_then(serde_json::Value::as_array) {
        for span in spans {
            merge_span(span);
        }
    }
    fields
}

// Keep the correlation span even when only warnings or errors are enabled.
fn log_filter(log_env: &str) -> tracing_subscriber::EnvFilter {
    let combined =
        format!("{log_env},rmcp=warn,serve_inner=warn,intervals_icu_mcp::request_scope=info");
    tracing_subscriber::EnvFilter::try_new(combined)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info,rmcp=warn,serve_inner=warn"))
}

/// Initialize tracing/logging with sensible defaults.
///
/// Text mode (default): single-line compact events with UTC RFC 3339
/// millisecond timestamps, e.g.
/// `2026-10-09T03:56:15.073Z  WARN JWT verification failed athlete_id=i42 client_ip=... error=Token expired`.
///
/// Environment controls:
/// - `RUST_LOG`: standard directive filter (default `info`, noisy internal
///   targets pinned to `warn`).
/// - `RUST_LOG_FORMAT`: `json` for structured JSON records keyed off field
///   names, anything else for dense human-readable text.
/// - `RUST_LOG_COLOR`: `always`/`never` (or `1`/`0`); unset follows stderr
///   TTY detection.
///
/// Also installs a panic hook so thread panics surface as structured error
/// events. Panics are process-fatal incidents and must appear in the log.
pub fn init_tracing() {
    let log_env = std::env::var("RUST_LOG").unwrap_or_else(|_| "info".to_string());
    let env_filter = log_filter(&log_env);

    let json_output =
        std::env::var("RUST_LOG_FORMAT").is_ok_and(|v| v.eq_ignore_ascii_case("json"));
    let ansi = use_ansi_colors(
        std::env::var("RUST_LOG_COLOR").ok().as_deref(),
        std::io::IsTerminal::is_terminal(&std::io::stderr()),
    );

    if json_output {
        // Structured records: one JSON object per event with the event
        // fields and request-scope correlation fields flattened into the
        // record for pipeline-friendly querying.
        let format = ScopeJsonFormat::new(
            tracing_subscriber::fmt::format()
                .json()
                .flatten_event(true)
                .with_timer(UtcMillisTime)
                .with_ansi(false)
                .with_target(true),
        );
        tracing_subscriber::fmt()
            .json()
            .event_format(format)
            .with_writer(std::io::stderr)
            .with_env_filter(env_filter)
            .init();
    } else {
        let format = tracing_subscriber::fmt::format()
            .compact()
            .with_timer(UtcMillisTime)
            .with_ansi(ansi)
            .with_target(false);
        tracing_subscriber::fmt()
            .event_format(format)
            .with_writer(std::io::stderr)
            .with_env_filter(env_filter)
            .init();
    }

    install_panic_hook();
}

/// Record thread panics as structured `error` events while preserving the
/// default panic output for stderr consumers.
fn install_panic_hook() {
    static HOOK: std::sync::Once = std::sync::Once::new();
    HOOK.call_once(|| {
        let default_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let payload = info.payload();
            let message = payload
                .downcast_ref::<&str>()
                .map(|value| (*value).to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unstated panic payload".to_string());
            let location = info
                .location()
                .map(|loc| format!("{}:{}", loc.file(), loc.line()))
                .unwrap_or_else(|| "unknown".to_string());
            tracing::error!(panic_location = %location, error = %message, "thread panic");
            default_hook(info);
        }));
    });
}

/// Resolve ANSI color usage from `RUST_LOG_COLOR` (`always`/`never`, with
/// `1`/`0` accepted as aliases), falling back to stderr TTY detection.
fn use_ansi_colors(setting: Option<&str>, stderr_is_terminal: bool) -> bool {
    match setting.map(|v| v.trim().to_ascii_lowercase()).as_deref() {
        Some("1") | Some("always") => true,
        Some("0") | Some("never") => false,
        _ => stderr_is_terminal,
    }
}

/// Timestamps in UTC RFC 3339 with millisecond precision.
#[derive(Debug, Clone, Copy)]
struct UtcMillisTime;

impl tracing_subscriber::fmt::time::FormatTime for UtcMillisTime {
    fn format_time(&self, w: &mut tracing_subscriber::fmt::format::Writer<'_>) -> std::fmt::Result {
        let unix_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or_default(|elapsed| elapsed.as_millis() as u64);
        write_utc_rfc3339_millis(w, unix_ms)
    }
}

/// Render Unix epoch milliseconds as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
fn write_utc_rfc3339_millis(w: &mut impl std::fmt::Write, unix_ms: u64) -> std::fmt::Result {
    let secs_of_day = ((unix_ms / 1000) % 86_400) as u32;
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let second = secs_of_day % 60;
    let (year, month, day) = civil_from_days((unix_ms / 1000 / 86_400) as i64);
    write!(
        w,
        "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{:03}Z",
        unix_ms % 1000
    )
}

/// Convert days since the Unix epoch to a civil date (Howard Hinnant's
/// `civil_from_days` algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = (z - era * 146_097) as u64; // [0, 146_096]
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365; // [0, 399]
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100); // [0, 365]
    let shifted_month = (5 * day_of_year + 2) / 153; // [0, 11], March-first calendar
    let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32; // [1, 31]
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_millis(unix_ms: u64) -> String {
        let mut out = String::new();
        write_utc_rfc3339_millis(&mut out, unix_ms).expect("formatting should not fail");
        out
    }

    #[test]
    fn rfc3339_millis_renders_epoch_instant() {
        assert_eq!(render_millis(0), "1970-01-01T00:00:00.000Z");
    }

    #[test]
    fn rfc3339_millis_renders_known_instant() {
        assert_eq!(render_millis(1_760_000_000_000), "2025-10-09T08:53:20.000Z");
    }

    #[test]
    fn rfc3339_millis_keeps_millisecond_component() {
        assert_eq!(render_millis(1_760_000_000_073), "2025-10-09T08:53:20.073Z");
    }

    #[test]
    fn rfc3339_millis_handles_leap_days() {
        // 2024-02-29T00:00:00Z
        assert_eq!(render_millis(1_709_164_800_000), "2024-02-29T00:00:00.000Z");
        // 2000-02-29T00:00:00Z (century leap year rule).
        assert_eq!(render_millis(951_782_400_000), "2000-02-29T00:00:00.000Z");
    }

    #[test]
    fn ansi_colors_follow_explicit_setting() {
        for value in ["always", "ALWAYS", " always ", "1"] {
            assert!(
                use_ansi_colors(Some(value), false),
                "{value} should force on"
            );
            assert!(
                use_ansi_colors(Some(value), true),
                "{value} should force on"
            );
        }
        for value in ["never", "NEVER", "never ", "0"] {
            assert!(
                !use_ansi_colors(Some(value), true),
                "{value} should force off"
            );
            assert!(
                !use_ansi_colors(Some(value), false),
                "{value} should force off"
            );
        }
    }

    #[test]
    fn ansi_colors_fall_back_to_terminal_when_unset_or_unknown() {
        assert!(use_ansi_colors(None, true));
        assert!(!use_ansi_colors(None, false));
        assert!(use_ansi_colors(Some("rainbow"), true));
        assert!(!use_ansi_colors(Some("rainbow"), false));
    }

    #[test]
    fn flatten_scope_fields_handles_missing_scope_and_malformed_json() {
        assert!(flatten_scope_fields("not json").is_none());
        assert!(flatten_scope_fields("[]").is_none());
        assert!(
            flatten_scope_fields(r#"{"message":"plain event","spans":[{"name":"other"}]}"#)
                .is_none()
        );
    }

    #[test]
    fn flatten_scope_fields_merges_only_top_level_absent_fields() {
        let raw = r#"{"timestamp":"t","level":"INFO","message":"event","tool":"event_tool","span":{"name":"child","child_field":"x"},"spans":[{"name":"request_scope","request_id":"req-1","client_ip":"203.0.113.7","surface":"http","tool":"scope_tool"},{"name":"child","child_field":"x"}]}"#;
        let flattened: serde_json::Value =
            serde_json::from_str(&flatten_scope_fields(raw).expect("scope fields merged"))
                .expect("valid json");
        assert_eq!(flattened["request_id"], "req-1");
        assert_eq!(flattened["client_ip"], "203.0.113.7");
        assert_eq!(flattened["surface"], "http");
        assert_eq!(flattened["tool"], "event_tool");
        assert_eq!(flattened["message"], "event");
        assert_eq!(flattened["spans"][0]["name"], "request_scope");
        assert_eq!(flattened["spans"][0]["client_ip"], "203.0.113.7");
        assert_eq!(flattened["span"]["name"], "child");
        assert_eq!(flattened["spans"][1]["child_field"], "x");
    }

    #[derive(Clone, Default)]
    struct LogBuffer(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    struct LogWriter(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for LogWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("lock").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl LogBuffer {
        fn lines(&self) -> Vec<serde_json::Value> {
            let bytes = self.0.lock().expect("lock").clone();
            let text = String::from_utf8(bytes).expect("utf-8 log output");
            text.lines()
                .map(|line| serde_json::from_str(line).expect("valid json log line"))
                .collect()
        }

        fn single(&self) -> serde_json::Value {
            let lines = self.lines();
            assert_eq!(lines.len(), 1, "expected one log line, got {lines:?}");
            lines.into_iter().next().expect("line")
        }
    }

    fn scope_json_format() -> ScopeJsonFormat<UtcMillisTime> {
        ScopeJsonFormat::new(
            tracing_subscriber::fmt::format()
                .json()
                .flatten_event(true)
                .with_timer(UtcMillisTime)
                .with_ansi(false)
                .with_target(false),
        )
    }

    #[test]
    fn warnings_keep_scope_when_info_events_are_disabled() {
        let buffer = LogBuffer::default();
        let writer = buffer.0.clone();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .event_format(scope_json_format())
            .with_writer(move || LogWriter(writer.clone()))
            .with_env_filter(log_filter("warn"))
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        crate::request_scope::RequestScope::http(Some("req-warn"), "127.0.0.1").in_scope(|| {
            tracing::info!("filtered");
            crate::boundary_events::auth_missing_header();
        });
        let event = buffer.single();
        assert_eq!(event["request_id"], "req-warn");
        assert_eq!(event["client_ip"], "127.0.0.1");
        assert_eq!(event["level"], "WARN");
    }

    fn test_subscriber(buffer: &LogBuffer) -> impl tracing::Subscriber + Send + Sync + 'static {
        let buffer = std::sync::Arc::clone(&buffer.0);
        tracing_subscriber::fmt()
            .json()
            .event_format(scope_json_format())
            .with_writer(move || LogWriter(std::sync::Arc::clone(&buffer)))
            .with_max_level(tracing::Level::TRACE)
            .finish()
    }

    #[tokio::test(flavor = "current_thread")]
    async fn scope_fields_are_flattened_at_top_level_in_json_logs() {
        let buffer = LogBuffer::default();
        let _guard = tracing::subscriber::set_default(test_subscriber(&buffer));

        let scope = crate::request_scope::RequestScope::http(Some("req-json"), "203.0.113.7");
        scope.annotate_athlete("i42");
        scope.annotate_tool("scope_tool");
        scope.annotate_session("sess-1");
        scope
            .instrument(async {
                tracing::info!(tool = "event_tool", outcome = "ok", "tool call started");
            })
            .await;

        let line = buffer.single();
        assert_eq!(line["level"], "INFO");
        assert_eq!(line["message"], "tool call started");
        assert_eq!(line["outcome"], "ok");
        assert_eq!(line["request_id"], "req-json");
        assert_eq!(line["client_ip"], "203.0.113.7");
        assert_eq!(line["surface"], "http");
        assert_eq!(line["athlete_id"], "i42");
        assert_eq!(line["tool"], "event_tool");
        assert_eq!(line["session_id"], "sess-1");
        assert_eq!(line["spans"][0]["name"], "request_scope");
        assert_eq!(line["spans"][0]["tool"], "scope_tool");
        assert_eq!(line["span"]["name"], "request_scope");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn nested_spans_keep_scope_fields_flattened_and_span_list_intact() {
        let buffer = LogBuffer::default();
        let _guard = tracing::subscriber::set_default(test_subscriber(&buffer));

        let scope = crate::request_scope::RequestScope::http(Some("req-nested"), "127.0.0.1");
        scope
            .instrument(async {
                let child = tracing::info_span!("intent_dispatch", intent = "track_progress");
                child.in_scope(|| {
                    tracing::warn!(error_kind = "upstream", "intent failed");
                });
            })
            .await;

        let line = buffer.single();
        assert_eq!(line["level"], "WARN");
        assert_eq!(line["request_id"], "req-nested");
        assert_eq!(line["client_ip"], "127.0.0.1");
        assert_eq!(line["surface"], "http");
        assert_eq!(line["spans"][0]["name"], "request_scope");
        assert_eq!(line["spans"][1]["name"], "intent_dispatch");
        assert_eq!(line["spans"][1]["intent"], "track_progress");
        assert_eq!(line["span"]["name"], "intent_dispatch");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn events_outside_scope_keep_plain_json_shape() {
        let buffer = LogBuffer::default();
        let _guard = tracing::subscriber::set_default(test_subscriber(&buffer));

        tracing::info!(outcome = "ok", "standalone event");

        let line = buffer.single();
        assert_eq!(line["message"], "standalone event");
        assert_eq!(line["outcome"], "ok");
        assert!(line.get("request_id").is_none());
        assert!(line.get("spans").is_none());
        assert!(line.get("span").is_none());
    }
}
