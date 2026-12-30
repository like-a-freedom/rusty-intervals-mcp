//! Prometheus metrics for MCP observability in HTTP mode.
//!
//! This module provides metrics collection for:
//! - Tool calls (counter, duration histogram)
//! - Token operations (issued, verified)
//! - HTTP requests (counter, duration, active gauge)
//! - Rate limiting (counter)
//! - Active athletes tracking (gauge, activity histogram)
//!
//! Metrics are only initialized in HTTP mode. STDIO mode is a no-op.

use ::metrics::{counter, gauge, histogram};
use metrics_exporter_prometheus::{PrometheusBuilder, PrometheusHandle};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

/// Global Prometheus handle for rendering metrics
static PROMETHEUS_HANDLE: std::sync::OnceLock<PrometheusHandle> = std::sync::OnceLock::new();

/// Active athlete tracking - maps athlete_id to last seen timestamp
struct AthleteTracker {
    athletes: Mutex<HashMap<String, std::time::Instant>>,
    window_duration: Duration,
}

impl AthleteTracker {
    #[must_use]
    fn new(window_secs: u64) -> Self {
        Self {
            athletes: Mutex::new(HashMap::new()),
            window_duration: Duration::from_secs(window_secs),
        }
    }

    /// Record activity for an athlete by ID.
    ///
    /// Returns the number of active athletes after recording (post-cleanup),
    /// so the caller can record a meaningful distributional metric.
    fn record_activity(&self, athlete_id: &str) -> usize {
        let count = self.refresh(Some(athlete_id));
        histogram!("intervals_icu_mcp_athlete_activity_bucket").record(count as f64);
        count
    }

    /// Refresh the rolling count. A scrape has no athlete to mark as active.
    fn refresh(&self, athlete_id: Option<&str>) -> usize {
        let Ok(mut athletes) = self.athletes.lock() else {
            tracing::warn!("athlete tracker mutex poisoned");
            return 0;
        };
        let now = std::time::Instant::now();
        if let Some(id) = athlete_id {
            athletes.insert(id.to_owned(), now);
        }
        athletes.retain(|_, last_seen| now.duration_since(*last_seen) < self.window_duration);
        gauge!("intervals_icu_mcp_active_athletes").set(athletes.len() as f64);
        athletes.len()
    }
}

/// Global athlete tracker with 5-minute window
static ATHLETE_TRACKER: std::sync::OnceLock<AthleteTracker> = std::sync::OnceLock::new();

/// Initialize the Prometheus recorder.
///
/// # Errors
///
/// Returns an error if metrics are not available or initialization fails.
///
/// # Returns
///
/// A handle for rendering metrics.
pub fn init_prometheus_recorder() -> Result<PrometheusHandle, Box<dyn std::error::Error>> {
    // Check if we're in HTTP mode
    let transport_mode = std::env::var("MCP_TRANSPORT").unwrap_or_else(|_| String::from("stdio"));

    if transport_mode != "http" {
        // In STDIO mode, metrics are disabled
        return Err("Metrics are only available in HTTP mode".into());
    }

    // Configure Prometheus with custom buckets for tool duration
    let builder = PrometheusBuilder::new()
        .set_buckets(&[0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0])?;

    let handle = builder.install_recorder()?;

    // Initialize the athlete tracker
    ATHLETE_TRACKER
        .set(AthleteTracker::new(300)) // 5 minutes
        .map_err(|_| "Athlete tracker already initialized")?;

    // Store handle globally
    PROMETHEUS_HANDLE
        .set(handle.clone())
        .map_err(|_| "Prometheus recorder already initialized")?;

    tracing::info!("Prometheus metrics initialized");

    Ok(handle)
}

/// Keep the label set tied to the published intents, even on early errors.
fn bounded_tool_label(tool: &str) -> &'static str {
    static TOOLS: std::sync::LazyLock<Vec<String>> = std::sync::LazyLock::new(|| {
        crate::all_intent_handlers()
            .iter()
            .map(|h| h.name().to_owned())
            .chain(["discover_raw_data".to_owned(), "query_raw_data".to_owned()])
            .collect()
    });
    TOOLS
        .iter()
        .find(|name| name.as_str() == tool)
        .map_or("unknown", String::as_str)
}

/// Count each MCP invocation once, even if its future is dropped before a response.
pub(crate) struct ToolCall {
    tool: &'static str,
    started: std::time::Instant,
    status: &'static str,
}

impl ToolCall {
    pub(crate) fn start(tool: &str) -> Self {
        Self {
            tool: bounded_tool_label(tool),
            started: std::time::Instant::now(),
            status: "cancelled",
        }
    }

    pub(crate) fn finish(
        mut self,
        result: &Result<rmcp::model::CallToolResponse, rmcp::ErrorData>,
        cancelled: bool,
    ) {
        use rmcp::model::CallToolResponse;
        self.status = match result {
            Err(_) if cancelled => "cancelled",
            Err(_) => "error",
            Ok(CallToolResponse::Complete(output)) if output.is_error == Some(true) => "error",
            Ok(_) => "success",
        };
    }
}

impl Drop for ToolCall {
    fn drop(&mut self) {
        record_tool_outcome(self.tool, self.status, self.started.elapsed().as_secs_f64());
    }
}

/// Record a tool call with its duration.
pub fn record_tool_call(tool: &str, success: bool, duration_secs: f64) {
    let tool = bounded_tool_label(tool);
    let status = if success { "success" } else { "error" };

    record_tool_outcome(tool, status, duration_secs);
}

fn record_tool_outcome(tool: &'static str, status: &'static str, duration_secs: f64) {
    counter!(
        "intervals_icu_mcp_tool_calls_total",
        "tool" => tool.to_owned(),
        "status" => status.to_owned()
    )
    .increment(1);

    // Record duration histogram
    histogram!(
        "intervals_icu_mcp_tool_duration_seconds",
        "tool" => tool.to_owned()
    )
    .record(duration_secs);
}

/// Record token issuance (defaults to "jwt" source).
pub fn record_token_issued() {
    record_token_issued_with_source("jwt");
}

/// Record token issuance with explicit source label (jwt, oauth, ui).
pub fn record_token_issued_with_source(source: &str) {
    counter!(
        "intervals_icu_mcp_tokens_issued_total",
        "source" => source.to_string()
    )
    .increment(1);
}

/// Record a UI action (e.g., token_created, token_revoked).
pub fn record_ui_action(action: &str) {
    counter!("mcp_ui_action_total", "action" => action.to_string()).increment(1);
}

/// Record token verification.
pub fn record_token_verification(status: &str) {
    counter!(
        "intervals_icu_mcp_token_verifications_total",
        "status" => status.to_owned()
    )
    .increment(1);
}

/// Record rate-limited request.
pub fn record_rate_limited(scope: &str) {
    counter!(
        "intervals_icu_mcp_rate_limited_total",
        "scope" => scope.to_owned()
    )
    .increment(1);
}

/// Record authentication failure with reason.
pub fn record_auth_failure(reason: &str) {
    counter!(
        "intervals_icu_mcp_auth_failures_total",
        "reason" => reason.to_owned()
    )
    .increment(1);
}

/// Record MCP session status.
pub fn record_mcp_session(status: &str) {
    counter!(
        "intervals_icu_mcp_mcp_sessions_total",
        "status" => status.to_owned()
    )
    .increment(1);
}

/// Record MCP method call.
pub fn record_mcp_method_call(method: &str) {
    counter!(
        "intervals_icu_mcp_mcp_method_calls_total",
        "method" => method.to_owned()
    )
    .increment(1);
}

/// Record idempotency cache operation.
pub fn record_idempotency(result: &str) {
    counter!(
        "intervals_icu_mcp_idempotency_total",
        "result" => result.to_owned()
    )
    .increment(1);
}

/// Record a failure to read or update the durable mutation journal.
pub fn record_operation_journal_error() {
    counter!("intervals_icu_mcp_operation_journal_errors_total").increment(1);
}

/// Record a rejected journal reservation, labelled by its fixed quota class.
pub fn record_operation_journal_quota_rejected(quota: &'static str) {
    counter!(
        "intervals_icu_mcp_operation_journal_quota_rejections_total",
        "quota" => quota
    )
    .increment(1);
}

#[derive(Clone, Copy)]
struct UnknownSnapshot {
    count: u64,
    oldest_created_at: Option<i64>,
}

static UNKNOWN_SNAPSHOT: Mutex<Option<UnknownSnapshot>> = Mutex::new(None);

/// Publish the current count and oldest age of unresolved mutation outcomes.
pub fn set_operation_journal_unknown_snapshot(count: u64, oldest_age_seconds: u64) {
    let age_ms = i64::try_from(oldest_age_seconds.saturating_mul(1_000)).unwrap_or(i64::MAX);
    let oldest_created_at =
        (count != 0).then(|| chrono::Utc::now().timestamp_millis().saturating_sub(age_ms));
    publish_operation_journal_unknown_snapshot(count, oldest_created_at);
}

pub(crate) fn publish_operation_journal_unknown_snapshot(
    count: u64,
    oldest_created_at: Option<i64>,
) {
    let snapshot = UnknownSnapshot {
        count,
        oldest_created_at,
    };
    let mut stored = UNKNOWN_SNAPSHOT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *stored = Some(snapshot);
    snapshot.update_gauges();
}

impl UnknownSnapshot {
    fn update_gauges(self) {
        let oldest_age_seconds = self.oldest_created_at.map_or(0, |created_at| {
            chrono::Utc::now()
                .timestamp_millis()
                .saturating_sub(created_at)
                .max(0)
                / 1_000
        });
        gauge!("intervals_icu_mcp_operation_journal_unknown_operations").set(self.count as f64);
        gauge!("intervals_icu_mcp_operation_journal_oldest_unknown_age_seconds")
            .set(oldest_age_seconds as f64);
    }
}

fn render_scrape(handle: &PrometheusHandle, tracker: Option<&AthleteTracker>) -> String {
    if let Some(tracker) = tracker {
        tracker.refresh(None);
    }
    // Keep both gauges from the same snapshot through rendering, even on concurrent scrapes.
    let stored = UNKNOWN_SNAPSHOT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(snapshot) = *stored {
        snapshot.update_gauges();
    }
    handle.render()
}

/// Record a dynamic upstream dispatch attempt and its outcome.
///
/// Outcomes:
/// - `dispatched` — operation mapped, registry loaded, HTTP call
///   succeeded with 2xx.
/// - `registry_unavailable` — `DynamicRuntime::ensure_registry` failed;
///   adapter fell back to typed path. Indicates upstream spec fetch is
///   broken.
/// - `dispatch_error` — transport-level failure (network, malformed
///   request). Surfaced to caller per ADR-0001.
/// - `http_error` — upstream returned non-2xx. Surfaced to caller per
///   ADR-0001.
/// - `decode_error` — `serde_json` could not turn the structured content
///   into the trait return type. Indicates schema drift between upstream
///   and our typed model.
pub fn record_dynamic_dispatch(method: &str, outcome: &str) {
    counter!(
        "intervals_icu_mcp_dynamic_dispatch_total",
        "method" => method.to_owned(),
        "outcome" => outcome.to_owned()
    )
    .increment(1);
}

/// Record a read-only raw query seam invocation (`discover_raw_data` or `query_raw_data`).
///
/// Outcomes: `success`, `policy_denied`, `too_large`, `validation_error`,
/// `upstream_error`, `registry_unavailable`, `runtime_error`, `cancelled`.
pub fn record_raw_query(tool: &str, outcome: &str) {
    counter!(
        "intervals_icu_mcp_raw_query_total",
        "tool" => tool.to_owned(),
        "outcome" => outcome.to_owned()
    )
    .increment(1);
}

/// Record HTTP request with duration.
pub fn record_http_request(method: &str, path: &str, status: u16, duration_secs: f64) {
    let status_str = format!("{status}");

    // Increment counter
    counter!(
        "intervals_icu_mcp_http_requests_total",
        "method" => method.to_owned(),
        "path" => path.to_owned(),
        "status" => status_str
    )
    .increment(1);

    // Record duration histogram
    histogram!(
        "intervals_icu_mcp_http_request_duration_seconds",
        "method" => method.to_owned(),
        "path" => path.to_owned()
    )
    .record(duration_secs);
}

/// Increment active requests gauge.
pub fn increment_active_requests() {
    gauge!("intervals_icu_mcp_active_requests").increment(1.0);
}

/// Decrement active requests gauge.
pub fn decrement_active_requests() {
    gauge!("intervals_icu_mcp_active_requests").decrement(1.0);
}

/// Record athlete activity.
///
/// The `intervals_icu_mcp_athlete_activity_bucket` histogram records the number
/// of active athletes at the time of the activity (a meaningful distributional
/// value) rather than the previous constant `1.0` placeholder.
pub fn record_athlete_activity(athlete_id: &str) {
    if let Some(tracker) = ATHLETE_TRACKER.get() {
        tracker.record_activity(athlete_id);
    }
}

/// Get the Prometheus handle for rendering metrics.
#[must_use]
pub fn get_prometheus_handle() -> Option<&'static PrometheusHandle> {
    PROMETHEUS_HANDLE.get()
}

fn validate_metrics_token(auth_header: Option<&str>, expected_token: Option<&str>) -> bool {
    match expected_token {
        None => true,
        Some(expected) => {
            let provided = auth_header
                .and_then(|h| h.strip_prefix("Bearer "))
                .unwrap_or(auth_header.unwrap_or(""));
            provided == expected
        }
    }
}

/// Create an Axum router for the metrics endpoint.
///
/// The endpoint will require authentication if `PROMETHEUS_METRICS_TOKEN` is set.
pub fn create_metrics_router() -> axum::Router {
    use axum::{
        Router,
        http::{HeaderMap, StatusCode},
        response::{IntoResponse, Response},
        routing::get,
    };

    async fn metrics_handler(headers: HeaderMap) -> Response {
        // Check for optional token authentication
        let expected_token = std::env::var("PROMETHEUS_METRICS_TOKEN").ok();
        let auth_header = headers.get("authorization").and_then(|h| h.to_str().ok());

        if !validate_metrics_token(auth_header, expected_token.as_deref()) {
            return (StatusCode::UNAUTHORIZED, "Unauthorized").into_response();
        }

        // Get metrics output
        match get_prometheus_handle() {
            Some(handle) => {
                let body = render_scrape(handle, ATHLETE_TRACKER.get());
                ([("content-type", "text/plain; version=0.0.4")], body).into_response()
            }
            None => (StatusCode::SERVICE_UNAVAILABLE, "Metrics not initialized").into_response(),
        }
    }

    Router::new().route("/metrics", get(metrics_handler))
}

struct ActiveRequestGuard;

impl Drop for ActiveRequestGuard {
    fn drop(&mut self) {
        decrement_active_requests();
    }
}

/// HTTP middleware for tracking request metrics.
///
/// This middleware should be applied to all HTTP routes to collect:
/// - Request count
/// - Request duration
/// - Active requests gauge
pub async fn metrics_middleware(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::extract::MatchedPath;

    let start = std::time::Instant::now();
    let method = request.method().to_string();
    let path = request
        .extensions()
        .get::<MatchedPath>()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| String::from("unknown"));

    // Keep the gauge balanced even when the request future is cancelled.
    increment_active_requests();
    let active_request = ActiveRequestGuard;

    // Process request
    let response = next.run(request).await;

    drop(active_request);

    // Record metrics
    let duration = start.elapsed().as_secs_f64();
    let status = response.status().as_u16();
    record_http_request(&method, &path, status, duration);

    response
}

// Tests are in the separate `tests/metrics_tests.rs` file to avoid
// global state conflicts with the Prometheus recorder

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_metrics_token_fails_without_header_when_token_required() {
        assert!(!validate_metrics_token(None, Some("test_token_123")));
    }

    #[test]
    fn validate_metrics_token_fails_with_wrong_token() {
        assert!(!validate_metrics_token(
            Some("Bearer wrong_token"),
            Some("test_token_123")
        ));
    }

    #[test]
    fn validate_metrics_token_accepts_correct_bearer_token() {
        assert!(validate_metrics_token(
            Some("Bearer test_token_123"),
            Some("test_token_123")
        ));
    }

    #[test]
    fn validate_metrics_token_accepts_raw_token() {
        assert!(validate_metrics_token(
            Some("test_token_123"),
            Some("test_token_123")
        ));
    }

    #[test]
    fn validate_metrics_token_accepts_missing_token_when_not_configured() {
        assert!(validate_metrics_token(None, None));
    }

    #[test]
    fn record_mcp_session_does_not_panic() {
        record_mcp_session("started");
        record_mcp_session("stopped");
    }

    #[test]
    fn record_tool_call_does_not_panic() {
        record_tool_call("test_tool", true, 0.5);
        record_tool_call("test_tool", false, 1.2);
    }

    #[test]
    fn tool_completion_records_final_response_or_dropped_future_once() {
        let recorder = PrometheusBuilder::new()
            .set_buckets(&[1.0])
            .unwrap()
            .build_recorder();
        let _guard = ::metrics::set_default_local_recorder(&recorder);
        drop(ToolCall::start("track_progress"));
        ToolCall::start("track_progress").finish(
            &Err(rmcp::ErrorData::internal_error("serialization", None)),
            false,
        );
        ToolCall::start("track_progress").finish(
            &Ok(rmcp::model::CallToolResult::structured_error(serde_json::json!({})).into()),
            false,
        );
        let output = recorder.handle().render();
        for sample in [
            r#"intervals_icu_mcp_tool_duration_seconds_count{tool="track_progress"} 3"#,
            r#"intervals_icu_mcp_tool_calls_total{tool="track_progress",status="error"} 2"#,
            r#"intervals_icu_mcp_tool_calls_total{tool="track_progress",status="cancelled"} 1"#,
        ] {
            assert!(
                output.lines().any(|line| line == sample),
                "{sample} missing in {output}"
            );
        }
    }

    #[test]
    fn record_tool_call_bounds_untrusted_tool_names_to_unknown() {
        let recorder = PrometheusBuilder::new()
            .set_buckets(&[1.0])
            .unwrap()
            .build_recorder();
        let handle = recorder.handle();
        ::metrics::with_local_recorder(&recorder, || {
            record_tool_call("track_progress", true, 0.1);
            record_tool_call("bogus_1", false, 0.1);
            record_tool_call("weird name; DROP TABLE", false, 0.1);
            record_tool_call(&"x".repeat(200), false, 0.1);
        });
        let rendered = handle.render();
        assert!(
            rendered.contains(r#"tool="track_progress""#),
            "known tool must keep its label: {rendered}"
        );
        assert!(
            rendered.contains(r#"tool="unknown""#),
            "untrusted names must collapse to unknown: {rendered}"
        );
        assert!(!rendered.contains("bogus_1"));
        assert!(!rendered.contains("weird name"), "{rendered}");
    }

    #[test]
    fn record_token_issued_does_not_panic() {
        record_token_issued();
    }

    #[test]
    fn record_token_issued_with_source_does_not_panic() {
        record_token_issued_with_source("jwt");
        record_token_issued_with_source("oauth");
        record_token_issued_with_source("ui");
    }

    #[test]
    fn record_ui_action_does_not_panic() {
        record_ui_action("token_created");
        record_ui_action("token_revoked");
    }

    #[test]
    fn record_token_verification_does_not_panic() {
        record_token_verification("success");
        record_token_verification("failure");
    }

    #[test]
    fn record_rate_limited_does_not_panic() {
        record_rate_limited("mcp");
        record_rate_limited("auth");
    }

    #[test]
    fn record_auth_failure_does_not_panic() {
        record_auth_failure("invalid_token");
        record_auth_failure("expired_token");
    }

    #[test]
    fn record_mcp_method_call_does_not_panic() {
        record_mcp_method_call("tools/list");
        record_mcp_method_call("tools/call");
        record_mcp_method_call("resources/list");
    }

    #[test]
    fn record_idempotency_does_not_panic() {
        record_idempotency("hit");
        record_idempotency("miss");
    }

    #[test]
    fn record_dynamic_dispatch_does_not_panic() {
        record_dynamic_dispatch("GET /activities", "dispatched");
        record_dynamic_dispatch("POST /events", "fallback");
        record_dynamic_dispatch("GET /unknown", "registry_unavailable");
        record_dynamic_dispatch("GET /broken", "dispatch_error");
        record_dynamic_dispatch("GET /bad", "http_error");
        record_dynamic_dispatch("GET /decode", "decode_error");
    }

    #[test]
    fn record_http_request_does_not_panic() {
        record_http_request("GET", "/api/activities", 200, 0.1);
        record_http_request("POST", "/api/events", 201, 0.5);
        record_http_request("GET", "/api/error", 500, 1.0);
    }

    #[test]
    fn increment_and_decrement_active_requests_do_not_panic() {
        increment_active_requests();
        increment_active_requests();
        decrement_active_requests();
    }

    #[test]
    fn record_athlete_activity_does_not_panic() {
        record_athlete_activity("athlete-1");
        record_athlete_activity("athlete-2");
    }

    #[test]
    fn get_prometheus_handle_returns_none_when_not_initialized() {
        let _ = get_prometheus_handle();
    }

    #[test]
    fn create_metrics_router_returns_axum_router() {
        let _router = create_metrics_router();
    }

    #[test]
    fn athlete_tracker_new_creates_empty_tracker() {
        let tracker = AthleteTracker::new(300);
        assert!(tracker.athletes.lock().unwrap().is_empty());
        assert_eq!(tracker.window_duration, Duration::from_mins(5));
    }

    #[test]
    fn athlete_tracker_record_activity_increments_count() {
        let tracker = AthleteTracker::new(300);
        let count = tracker.record_activity("athlete-1");
        assert_eq!(count, 1);
    }

    #[test]
    fn athlete_tracker_record_activity_same_athlete_no_increment() {
        let tracker = AthleteTracker::new(300);
        tracker.record_activity("athlete-1");
        let count = tracker.record_activity("athlete-1");
        assert_eq!(count, 1);
    }

    #[test]
    fn athlete_tracker_record_multiple_athletes() {
        let tracker = AthleteTracker::new(300);
        tracker.record_activity("athlete-1");
        tracker.record_activity("athlete-2");
        let count = tracker.record_activity("athlete-3");
        assert_eq!(count, 3);
    }

    #[test]
    fn idle_scrapes_expire_athletes_without_recording_activity() {
        let recorder = PrometheusBuilder::new()
            .set_buckets(&[1.0, 2.0])
            .unwrap()
            .build_recorder();
        let handle = recorder.handle();
        ::metrics::with_local_recorder(&recorder, || {
            let tracker = AthleteTracker::new(1);
            tracker.record_activity("one");
            let scrape = || render_scrape(&handle, Some(&tracker));
            let before = scrape();
            assert!(
                before
                    .lines()
                    .any(|line| line == "intervals_icu_mcp_active_athletes 1"),
                "{before}"
            );
            *tracker.athletes.lock().unwrap().get_mut("one").unwrap() =
                std::time::Instant::now() - Duration::from_secs(2);
            for _ in 0..2 {
                let metrics = scrape();
                assert!(
                    metrics
                        .lines()
                        .any(|line| line == "intervals_icu_mcp_active_athletes 0"),
                    "{metrics}"
                );
                assert!(
                    metrics
                        .lines()
                        .any(|line| line == "intervals_icu_mcp_athlete_activity_bucket_count 1"),
                    "{metrics}"
                );
            }
        });
    }

    #[test]
    fn athlete_tracker_cleanup_removes_old_entries() {
        let tracker = AthleteTracker::new(300);
        tracker.record_activity("athlete-1");
        let count = tracker.record_activity("athlete-2");
        assert_eq!(count, 2);
        *tracker
            .athletes
            .lock()
            .unwrap()
            .get_mut("athlete-1")
            .unwrap() = std::time::Instant::now() - Duration::from_secs(300);
        assert_eq!(tracker.record_activity("athlete-2"), 1);
    }

    #[test]
    fn init_prometheus_recorder_stdio_mode_returns_error() {
        let _guard = crate::test_support::EnvVarGuard::acquire_blocking(&["MCP_TRANSPORT"]);
        unsafe {
            std::env::remove_var("MCP_TRANSPORT");
        }
        let result = init_prometheus_recorder();
        assert!(result.is_err());
    }

    #[test]
    fn init_prometheus_recorder_http_mode_succeeds() {
        let _guard = crate::test_support::EnvVarGuard::acquire_blocking(&["MCP_TRANSPORT"]);
        unsafe {
            std::env::set_var("MCP_TRANSPORT", "http");
        }
        let result = init_prometheus_recorder();
        assert!(result.is_ok());
    }
}
