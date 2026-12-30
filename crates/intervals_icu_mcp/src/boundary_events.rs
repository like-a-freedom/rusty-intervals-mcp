//! Typed boundary/audit log events.
//!
//! This module is the single owner of the level, canonical message and field
//! names for the request-scoped boundary surfaces: HTTP access, authentication
//! and UI token actions, MCP tool/raw-query audit lines, rate limiting and
//! session lifecycle. Call sites supply typed facts and never choose the level
//! or hand-format correlation fields themselves; request correlation
//! (`request_id`, `client_ip`, ...) is inherited from the ambient
//! [`crate::request_scope`] span.
//!
//! Process bootstrap/shutdown lines are intentionally left at their call sites:
//! they are single-site, already structured, and carry no request policy.

use std::fmt;
use std::time::Duration;

use axum::http::HeaderValue;

/// Tool calls at or above this latency are reported as `warn "tool call slow"`.
pub(crate) const SLOW_TOOL_CALL_MS: u64 = 10_000;

/// Canonical `outcome` values shared by tool audit events.
pub(crate) const OUTCOME_OK: &str = "ok";
pub(crate) const OUTCOME_ERROR: &str = "error";
pub(crate) const OUTCOME_SLOW: &str = "slow";

/// Tool calls at or above the slow-call threshold are audited as `warn`.
pub(crate) fn tool_call_is_slow(latency_ms: u64) -> bool {
    latency_ms >= SLOW_TOOL_CALL_MS
}

// ── HTTP access ────────────────────────────────────────────────────────────

/// One completed HTTP request. Level and the `user_agent` field follow the
/// documented policy: `warn` for 5xx, `info` for 4xx (with UA), `debug`
/// otherwise (without UA).
pub(crate) struct HttpAccess<'a> {
    pub method: &'a str,
    pub path: &'a str,
    pub status: u16,
    pub latency: Duration,
    pub user_agent: Option<&'a HeaderValue>,
}

impl HttpAccess<'_> {
    pub(crate) fn emit(self) {
        let latency_ms = self.latency.as_millis() as u64;
        if self.status >= 500 {
            tracing::warn!(
                method = %self.method,
                path = %self.path,
                user_agent = %crate::safe_log_text::user_agent(self.user_agent),
                status = self.status,
                latency_ms,
                "http request failed"
            );
        } else if self.status >= 400 {
            tracing::info!(
                method = %self.method,
                path = %self.path,
                user_agent = %crate::safe_log_text::user_agent(self.user_agent),
                status = self.status,
                latency_ms,
                "http request completed"
            );
        } else {
            tracing::debug!(
                method = %self.method,
                path = %self.path,
                status = self.status,
                latency_ms,
                "http request completed"
            );
        }
    }
}

// ── Authentication and UI token actions ────────────────────────────────────

/// A JWT was issued by the `/auth` endpoint.
pub(crate) fn auth_token_issued(athlete_id: &str, jti: &str) {
    tracing::info!(
        athlete_id = %crate::safe_log_text::free_text(athlete_id),
        jti = %jti,
        "Issued JWT token"
    );
}

/// Client creation failed while handling `/auth`.
pub(crate) fn auth_client_creation_failed(athlete_id: &str, error: &dyn fmt::Display) {
    tracing::warn!(
        athlete_id = %crate::safe_log_text::free_text(athlete_id),
        error = %error,
        "Failed to create client at /auth"
    );
}

/// Credential validation against Intervals.icu failed at `/auth`.
pub(crate) fn auth_invalid_credentials(athlete_id: &str, error: &dyn fmt::Display) {
    tracing::warn!(
        athlete_id = %crate::safe_log_text::free_text(athlete_id),
        error = %error,
        "Invalid credentials at /auth"
    );
}

/// A bearer token was rejected by the auth middleware. `error_kind` is the
/// stable machine-readable rejection class (`expired`, `revoked`, ...).
pub(crate) fn auth_token_rejected(
    athlete_id: Option<&str>,
    error_kind: &str,
    error: &dyn fmt::Display,
) {
    tracing::warn!(
        athlete_id = %crate::safe_log_text::free_text(athlete_id.unwrap_or("unknown")),
        error_kind,
        error = %error,
        "Failed JWT verification"
    );
}

/// A request reached the auth middleware without an Authorization header.
pub(crate) fn auth_missing_header() {
    tracing::warn!("Missing Authorization header");
}

/// A token was created through the operator UI.
pub(crate) fn ui_token_created(athlete_id: &str, jti: &str) {
    tracing::info!(
        athlete_id = %crate::safe_log_text::free_text(athlete_id),
        jti = %jti,
        ui_action = "token_created",
        "Token created via web UI"
    );
}

/// Persisting a UI-created token failed. The internal error is logged, never
/// interpolated into the redirect URL.
pub(crate) fn ui_token_generation_failed(error: &dyn fmt::Display) {
    tracing::warn!(%error, "token generation failed in UI");
}

// ── MCP tool-call audit ────────────────────────────────────────────────────

/// Identity and clock shared by curated and raw calls, including early exits.
pub(crate) struct ToolAuditContext<'a> {
    pub tool: &'a str,
    pub athlete_id: Option<&'a str>,
    pub client_name: &'a str,
    pub client_version: &'a str,
    pub started: std::time::Instant,
}

impl ToolAuditContext<'_> {
    pub(crate) fn emit(&self, outcome: ToolCallOutcome<'_>) {
        ToolCallAudit {
            tool: self.tool,
            athlete_id: self.athlete_id.unwrap_or("unknown"),
            client_name: self.client_name,
            client_version: self.client_version,
            latency_ms: self.started.elapsed().as_millis() as u64,
            outcome,
        }
        .emit();
    }

    pub(crate) fn raw(&self, elapsed: Duration, outcome: RawQueryOutcome<'_>) {
        RawQueryAudit {
            tool: self.tool,
            athlete_id: self.athlete_id.unwrap_or("unknown"),
            client_name: self.client_name,
            client_version: self.client_version,
            latency_ms: elapsed.as_millis() as u64,
            outcome,
        }
        .emit();
    }

    pub(crate) fn internal_error(
        &self,
        error_kind: &'static str,
        message: impl Into<String>,
    ) -> rmcp::ErrorData {
        let error = rmcp::ErrorData::internal_error(message.into(), None);
        self.emit(ToolCallOutcome::Failed {
            error_kind,
            error: &error,
        });
        error
    }
}

/// How a tool call ended, carrying the outcome-specific fields.
pub(crate) enum ToolCallOutcome<'a> {
    /// Successful call. The event level depends on elapsed time.
    Completed { response_bytes: usize },
    /// Intent execution failed with a classified error.
    Failed {
        error_kind: &'a str,
        error: &'a dyn fmt::Debug,
    },
    /// The intent output could not be serialized to a tool result.
    SerializationFailed { error: &'a dyn fmt::Debug },
}

/// The single business audit line emitted once per `tools/call`.
pub(crate) struct ToolCallAudit<'a> {
    pub tool: &'a str,
    pub athlete_id: &'a str,
    pub client_name: &'a str,
    pub client_version: &'a str,
    pub latency_ms: u64,
    pub outcome: ToolCallOutcome<'a>,
}

impl ToolCallAudit<'_> {
    pub(crate) fn emit(self) {
        match self.outcome {
            ToolCallOutcome::Completed { response_bytes }
                if !tool_call_is_slow(self.latency_ms) =>
            {
                tracing::info!(
                    athlete_id = %crate::safe_log_text::free_text(self.athlete_id),
                    client_name = %self.client_name,
                    client_version = %self.client_version,
                    tool = %crate::safe_log_text::free_text(self.tool),
                    outcome = OUTCOME_OK,
                    latency_ms = self.latency_ms,
                    response_bytes,
                    "tool call completed"
                )
            }
            ToolCallOutcome::Completed { response_bytes } => tracing::warn!(
                athlete_id = %crate::safe_log_text::free_text(self.athlete_id),
                client_name = %self.client_name,
                client_version = %self.client_version,
                tool = %crate::safe_log_text::free_text(self.tool),
                outcome = OUTCOME_SLOW,
                latency_ms = self.latency_ms,
                response_bytes,
                "tool call slow"
            ),
            ToolCallOutcome::Failed { error_kind, error } => tracing::warn!(
                athlete_id = %crate::safe_log_text::free_text(self.athlete_id),
                client_name = %self.client_name,
                client_version = %self.client_version,
                tool = %crate::safe_log_text::free_text(self.tool),
                outcome = OUTCOME_ERROR,
                error_kind,
                latency_ms = self.latency_ms,
                error = ?error,
                "tool call completed"
            ),
            ToolCallOutcome::SerializationFailed { error } => tracing::warn!(
                athlete_id = %crate::safe_log_text::free_text(self.athlete_id),
                client_name = %self.client_name,
                client_version = %self.client_version,
                tool = %crate::safe_log_text::free_text(self.tool),
                outcome = OUTCOME_ERROR,
                error_kind = "serialization",
                latency_ms = self.latency_ms,
                error = ?error,
                "tool call failed to serialize response"
            ),
        }
    }
}

// ── Raw-query audit ────────────────────────────────────────────────────────

/// Outcome-specific fields for a `discover_raw_data` / `query_raw_data` call.
pub(crate) enum RawQueryOutcome<'a> {
    /// The dynamic OpenAPI registry could not be loaded.
    RegistryUnavailable { error: &'a dyn fmt::Debug },
    /// `discover_raw_data` produced a response.
    DiscoverCompleted {
        spec_source: &'a str,
        outcome: &'a str,
        response_bytes: usize,
    },
    /// `discover_raw_data` failed before producing a response.
    DiscoverFailed {
        spec_source: &'a str,
        outcome: &'a str,
        error: &'a dyn fmt::Debug,
    },
    /// `query_raw_data` produced a response. Level is `info` only when the
    /// call succeeded and stayed under the slow threshold.
    QueryCompleted {
        spec_source: &'a str,
        outcome: &'a str,
        operation_id: &'a str,
        response_bytes: usize,
        redacted_count: usize,
    },
    /// `query_raw_data` failed before producing a response.
    QueryFailed {
        spec_source: &'a str,
        outcome: &'a str,
        error: &'a dyn fmt::Debug,
    },
}

/// Audit line for the read-only raw-data seam.
pub(crate) struct RawQueryAudit<'a> {
    pub tool: &'a str,
    pub athlete_id: &'a str,
    pub client_name: &'a str,
    pub client_version: &'a str,
    pub latency_ms: u64,
    pub outcome: RawQueryOutcome<'a>,
}

impl RawQueryAudit<'_> {
    fn completed(
        &self,
        spec_source: &str,
        outcome: &str,
        response_bytes: usize,
        operation_id: Option<&str>,
        redacted_count: Option<usize>,
    ) {
        macro_rules! completed {
            ($level:expr) => {
                tracing::event!(
                    $level,
                    athlete_id = %crate::safe_log_text::free_text(self.athlete_id),
                    client_name = %self.client_name,
                    client_version = %self.client_version,
                    tool = %crate::safe_log_text::free_text(self.tool),
                    operation_id,
                    spec_source = %spec_source,
                    outcome,
                    latency_ms = self.latency_ms,
                    response_bytes,
                    redacted_count,
                    "raw query tool completed"
                )
            };
        }
        if outcome == "success" && !tool_call_is_slow(self.latency_ms) {
            completed!(tracing::Level::INFO);
        } else {
            completed!(tracing::Level::WARN);
        }
    }

    pub(crate) fn emit(&self) {
        match self.outcome {
            RawQueryOutcome::RegistryUnavailable { error } => tracing::warn!(
                athlete_id = %crate::safe_log_text::free_text(self.athlete_id),
                client_name = %self.client_name,
                client_version = %self.client_version,
                tool = %crate::safe_log_text::free_text(self.tool),
                outcome = "registry_unavailable",
                latency_ms = self.latency_ms,
                error = ?error,
                "raw query registry load failed"
            ),
            RawQueryOutcome::DiscoverCompleted {
                spec_source,
                outcome,
                response_bytes,
            } => {
                self.completed(spec_source, outcome, response_bytes, None, None);
            }
            RawQueryOutcome::DiscoverFailed {
                spec_source,
                outcome,
                error,
            } => tracing::warn!(
                athlete_id = %crate::safe_log_text::free_text(self.athlete_id),
                client_name = %self.client_name,
                client_version = %self.client_version,
                tool = %crate::safe_log_text::free_text(self.tool),
                spec_source = %spec_source,
                outcome,
                latency_ms = self.latency_ms,
                error = ?error,
                "raw query tool failed"
            ),
            RawQueryOutcome::QueryCompleted {
                spec_source,
                outcome,
                operation_id,
                response_bytes,
                redacted_count,
            } => {
                self.completed(
                    spec_source,
                    outcome,
                    response_bytes,
                    Some(operation_id),
                    Some(redacted_count),
                );
            }
            RawQueryOutcome::QueryFailed {
                spec_source,
                outcome,
                error,
            } => tracing::warn!(
                athlete_id = %crate::safe_log_text::free_text(self.athlete_id),
                client_name = %self.client_name,
                client_version = %self.client_version,
                tool = %crate::safe_log_text::free_text(self.tool),
                spec_source = %spec_source,
                outcome,
                latency_ms = self.latency_ms,
                error = ?error,
                "raw query tool failed"
            ),
        }
    }
}

// ── Rate limiting and sessions ─────────────────────────────────────────────

/// The per-athlete `/mcp` governor rejected a request with HTTP 429.
pub(crate) fn mcp_rate_limited(retry_after: Option<&HeaderValue>) {
    tracing::warn!(
        wait_time = ?retry_after,
        "MCP rate limit exceeded"
    );
}

/// An MCP session was closed by the client/transport.
pub(crate) fn session_closed(
    session_id: &str,
    client_name: &str,
    client_version: &str,
    lifetime_ms: u64,
) {
    tracing::info!(
        session_id = %session_id,
        client_name = %client_name,
        client_version = %client_version,
        lifetime_ms,
        "MCP session closed"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::logging::{LogCapture, request_scope_span};

    fn capture() -> (LogCapture, tracing::subscriber::DefaultGuard) {
        let logs = LogCapture::new();
        let guard = logs.install();
        (logs, guard)
    }

    #[test]
    fn access_event_levels_and_user_agent_follow_status_policy() {
        let (logs, _guard) = capture();

        HttpAccess {
            method: "GET",
            path: "/x",
            status: 503,
            latency: Duration::from_millis(12),
            user_agent: Some(&HeaderValue::from_static("ua")),
        }
        .emit();
        HttpAccess {
            method: "GET",
            path: "/x",
            status: 404,
            latency: Duration::from_millis(3),
            user_agent: Some(&HeaderValue::from_static("ua")),
        }
        .emit();
        HttpAccess {
            method: "GET",
            path: "/health",
            status: 200,
            latency: Duration::from_millis(1),
            user_agent: Some(&HeaderValue::from_static("ua")),
        }
        .emit();

        let events = logs.events();
        assert_eq!(events.len(), 3);

        assert_eq!(events[0]["level"], "WARN");
        assert_eq!(events[0]["message"], "http request failed");
        assert_eq!(events[0]["status"], 503);
        assert_eq!(events[0]["user_agent"], "ua");
        assert_eq!(events[0]["latency_ms"], 12);

        assert_eq!(events[1]["level"], "INFO");
        assert_eq!(events[1]["message"], "http request completed");
        assert_eq!(events[1]["status"], 404);
        assert_eq!(events[1]["user_agent"], "ua");

        assert_eq!(events[2]["level"], "DEBUG");
        assert_eq!(events[2]["message"], "http request completed");
        assert!(events[2].get("user_agent").is_none());
    }

    #[test]
    fn auth_events_use_stable_levels_and_fields() {
        let (logs, _guard) = capture();

        auth_token_issued("i1", "jti-1");
        auth_token_rejected(Some("i1"), "expired", &"token expired");
        auth_token_rejected(None, "invalid", &"bad");
        auth_missing_header();
        ui_token_generation_failed(&"db down");

        let events = logs.events();
        assert_eq!(events.len(), 5);

        assert_eq!(events[0]["level"], "INFO");
        assert_eq!(events[0]["message"], "Issued JWT token");
        assert_eq!(events[0]["athlete_id"], "i1");
        assert_eq!(events[0]["jti"], "jti-1");

        assert_eq!(events[1]["level"], "WARN");
        assert_eq!(events[1]["error_kind"], "expired");
        assert_eq!(events[1]["athlete_id"], "i1");

        assert_eq!(events[2]["athlete_id"], "unknown");
        assert_eq!(events[2]["error_kind"], "invalid");

        assert_eq!(events[3]["message"], "Missing Authorization header");
        assert_eq!(events[4]["message"], "token generation failed in UI");
    }

    #[test]
    fn tool_audit_maps_outcomes_to_levels_and_fields() {
        let (logs, _guard) = capture();

        let common = |outcome: ToolCallOutcome<'static>| ToolCallAudit {
            tool: "track_progress",
            athlete_id: "i1",
            client_name: "codex",
            client_version: "1.0",
            latency_ms: 5,
            outcome,
        };

        common(ToolCallOutcome::Completed { response_bytes: 42 }).emit();
        ToolCallAudit {
            latency_ms: SLOW_TOOL_CALL_MS,
            ..common(ToolCallOutcome::Completed { response_bytes: 42 })
        }
        .emit();
        common(ToolCallOutcome::Failed {
            error_kind: "validation",
            error: &"bad args",
        })
        .emit();
        common(ToolCallOutcome::SerializationFailed { error: &"boom" }).emit();

        let events = logs.events();
        assert_eq!(events.len(), 4);

        assert_eq!(events[0]["level"], "INFO");
        assert_eq!(events[0]["outcome"], "ok");
        assert_eq!(events[0]["response_bytes"], 42);

        assert_eq!(events[1]["level"], "WARN");
        assert_eq!(events[1]["outcome"], "slow");
        assert_eq!(events[1]["message"], "tool call slow");

        assert_eq!(events[2]["level"], "WARN");
        assert_eq!(events[2]["outcome"], "error");
        assert_eq!(events[2]["error_kind"], "validation");
        assert_eq!(events[2]["message"], "tool call completed");

        assert_eq!(events[3]["error_kind"], "serialization");
        assert_eq!(
            events[3]["message"],
            "tool call failed to serialize response"
        );
    }

    #[test]
    fn early_failure_is_audited_once_with_bounded_identifiers() {
        let (logs, _guard) = capture();
        let tool = "bad\n".to_owned() + &"x".repeat(500);
        let audit = ToolAuditContext {
            tool: &tool,
            athlete_id: Some("i\u{202e}42"),
            client_name: "c",
            client_version: "v",
            started: std::time::Instant::now(),
        };
        let error = audit.internal_error("cancelled", "cancelled probe");
        assert_eq!(error.message, "cancelled probe");
        let event = logs.single_event();
        assert_eq!(event["level"], "WARN");
        assert_eq!(event["error_kind"], "cancelled");
        assert_eq!(event["athlete_id"], "i 42");
        assert_eq!(event["tool"], "bad ".to_owned() + &"x".repeat(196));
    }

    #[test]
    fn discovery_warns_on_denial_and_slow_success() {
        let (logs, _guard) = capture();
        let audit = ToolAuditContext {
            tool: "discover_raw_data",
            athlete_id: None,
            client_name: "c",
            client_version: "v",
            started: std::time::Instant::now(),
        };
        for (ms, outcome) in [
            (0, "policy_denied"),
            (SLOW_TOOL_CALL_MS, "success"),
            (1, "success"),
        ] {
            audit.raw(
                Duration::from_millis(ms),
                RawQueryOutcome::DiscoverCompleted {
                    spec_source: "openapi",
                    outcome,
                    response_bytes: 1,
                },
            );
        }
        let events = logs.events();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0]["level"], "WARN");
        assert_eq!(events[1]["level"], "WARN");
        assert_eq!(events[2]["level"], "INFO");
    }

    #[test]
    fn raw_query_completed_level_depends_on_success_and_latency() {
        let (logs, _guard) = capture();

        let completed = |latency_ms: u64| RawQueryAudit {
            tool: "query_raw_data",
            athlete_id: "i1",
            client_name: "c",
            client_version: "v",
            latency_ms,
            outcome: RawQueryOutcome::QueryCompleted {
                spec_source: "openapi",
                outcome: "success",
                operation_id: "op",
                response_bytes: 7,
                redacted_count: 0,
            },
        };

        completed(1).emit();
        completed(SLOW_TOOL_CALL_MS + 1).emit();

        let events = logs.events();
        assert_eq!(events[0]["level"], "INFO");
        assert_eq!(events[1]["level"], "WARN");
        assert_eq!(events[0]["spec_source"], "openapi");
        assert_eq!(events[0]["operation_id"], "op");
        assert_eq!(events[0]["redacted_count"], 0);
    }

    #[test]
    fn rate_limit_and_session_events_emit_expected_fields() {
        let (logs, _guard) = capture();

        let header = HeaderValue::from_static("2");
        mcp_rate_limited(Some(&header));
        session_closed("sess-1", "codex", "9.9", 1234);

        let events = logs.events();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0]["level"], "WARN");
        assert_eq!(events[0]["message"], "MCP rate limit exceeded");
        assert_eq!(events[1]["level"], "INFO");
        assert_eq!(events[1]["message"], "MCP session closed");
        assert_eq!(events[1]["session_id"], "sess-1");
        assert_eq!(events[1]["lifetime_ms"], 1234);
    }

    #[test]
    fn events_inside_a_scope_inherit_correlation_span() {
        let (logs, _guard) = capture();
        let scope = crate::request_scope::RequestScope::http(Some("req-bev"), "127.0.0.1");
        scope.in_scope(|| {
            auth_missing_header();
        });

        let event = logs.single_event();
        let span = request_scope_span(&event).expect("scope span inherited");
        assert_eq!(span["request_id"], "req-bev");
        assert_eq!(span["surface"], "http");
    }

    #[test]
    fn slow_tool_threshold_is_inclusive() {
        assert!(!tool_call_is_slow(SLOW_TOOL_CALL_MS - 1));
        assert!(tool_call_is_slow(SLOW_TOOL_CALL_MS));
        assert!(tool_call_is_slow(SLOW_TOOL_CALL_MS + 1));
    }

    #[test]
    fn raw_query_completed_warns_when_unsuccessful_or_at_threshold() {
        let (logs, _guard) = capture();

        let completed = |latency_ms: u64, successful: bool| RawQueryAudit {
            tool: "query_raw_data",
            athlete_id: "i1",
            client_name: "c",
            client_version: "v",
            latency_ms,
            outcome: RawQueryOutcome::QueryCompleted {
                spec_source: "openapi",
                outcome: if successful {
                    "success"
                } else {
                    "policy_denied"
                },
                operation_id: "op",
                response_bytes: 1,
                redacted_count: 0,
            },
        };

        completed(1, false).emit();
        completed(SLOW_TOOL_CALL_MS, true).emit();
        completed(SLOW_TOOL_CALL_MS - 1, true).emit();

        let events = logs.events();
        assert_eq!(events[0]["level"], "WARN", "unsuccessful fast call warns");
        assert_eq!(
            events[1]["level"], "WARN",
            "threshold is strict below for info"
        );
        assert_eq!(events[2]["level"], "INFO", "fast successful call is info");
    }
}
