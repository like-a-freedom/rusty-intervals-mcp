//! Request-scoped logging correlation.
//!
//! [`RequestScope`] owns the correlation identity for one HTTP or STDIO
//! request: it validates or generates the request ID, opens a tracing span
//! carrying the scope fields (`request_id`, `client_ip`, `surface`,
//! `athlete_id`, `tool`, `session_id`), and instruments the request future so
//! all downstream events inherit those fields.

use std::future::Future;

/// Name of the tracing span carrying request scope fields.
pub(crate) const REQUEST_SCOPE_SPAN_NAME: &str = "request_scope";

tokio::task_local! {
    /// Request scope for the currently executing future, if any.
    static CURRENT_SCOPE: Option<RequestScope>;
}

/// Transport surface that created a request scope.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Surface {
    Http,
    Stdio,
}

impl Surface {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Stdio => "stdio",
        }
    }
}

/// Correlation identity and tracing span for one request.
#[derive(Clone, Debug)]
pub(crate) struct RequestScope {
    span: tracing::Span,
    request_id: String,
}

impl RequestScope {
    /// Keep only sane inbound correlation IDs (bounded length, visible ASCII);
    /// anything else falls back to local generation instead of trusting clients.
    pub(crate) fn normalize_inbound_request_id(value: Option<&str>) -> Option<&str> {
        let candidate = value?.trim();
        let usable = !candidate.is_empty()
            && candidate.len() <= 128
            && candidate
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
        usable.then_some(candidate)
    }

    pub(crate) fn new_request_id() -> String {
        uuid::Uuid::new_v4().simple().to_string()
    }

    /// Create an HTTP request scope, adopting a valid inbound `X-Request-ID`
    /// or generating a fresh ID.
    pub(crate) fn http(inbound_request_id: Option<&str>, client_ip: &str) -> Self {
        let request_id = Self::normalize_inbound_request_id(inbound_request_id)
            .map(str::to_string)
            .unwrap_or_else(Self::new_request_id);
        Self::open(request_id, Some(client_ip), Surface::Http)
    }

    /// Create a fresh STDIO request scope with a generated ID.
    pub(crate) fn stdio() -> Self {
        Self::open(Self::new_request_id(), None, Surface::Stdio)
    }

    fn open(request_id: String, client_ip: Option<&str>, surface: Surface) -> Self {
        let span = tracing::info_span!(
            REQUEST_SCOPE_SPAN_NAME,
            request_id = %request_id,
            client_ip = tracing::field::Empty,
            surface = %surface.as_str(),
            athlete_id = tracing::field::Empty,
            tool = tracing::field::Empty,
            session_id = tracing::field::Empty,
        );
        if let Some(client_ip) = client_ip {
            span.record("client_ip", client_ip);
        }
        Self { span, request_id }
    }

    pub(crate) fn request_id(&self) -> &str {
        &self.request_id
    }

    pub(crate) fn annotate_athlete(&self, athlete_id: &str) {
        self.span
            .record("athlete_id", crate::safe_log_text::free_text(athlete_id));
    }

    pub(crate) fn annotate_tool(&self, tool: &str) {
        self.span
            .record("tool", crate::safe_log_text::free_text(tool));
    }

    pub(crate) fn annotate_session(&self, session_id: &str) {
        self.span
            .record("session_id", crate::safe_log_text::free_text(session_id));
    }

    /// Instrument an async future with this scope.
    pub(crate) fn instrument<F>(&self, future: F) -> impl Future<Output = F::Output>
    where
        F: Future,
    {
        CURRENT_SCOPE.scope(
            Some(self.clone()),
            tracing::Instrument::instrument(future, self.span.clone()),
        )
    }

    /// Run synchronous work inside this scope.
    pub(crate) fn in_scope<T>(&self, f: impl FnOnce() -> T) -> T {
        self.span
            .in_scope(|| CURRENT_SCOPE.sync_scope(Some(self.clone()), f))
    }

    /// Current request scope, if execution is inside an instrumented scope.
    pub(crate) fn current() -> Option<Self> {
        CURRENT_SCOPE.try_with(Clone::clone).ok().flatten()
    }

    /// Propagate the current request scope (or current tracing span) into a
    /// future that outlives the request handler, such as a spawned task.
    pub(crate) fn propagate<F>(future: F) -> impl Future<Output = F::Output>
    where
        F: Future,
    {
        let scope = Self::current();
        let current_span = tracing::Span::current();
        let span = match (&scope, current_span.is_disabled()) {
            (_, false) => current_span,
            (Some(scope), true) => scope.span.clone(),
            (None, true) => current_span,
        };
        CURRENT_SCOPE.scope(scope, tracing::Instrument::instrument(future, span))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::logging::LogCapture;

    #[test]
    fn inbound_request_id_is_adopted_when_well_formed() {
        assert_eq!(
            RequestScope::normalize_inbound_request_id(Some("req-7F21_abc.9")),
            Some("req-7F21_abc.9")
        );
        assert_eq!(
            RequestScope::normalize_inbound_request_id(Some("  padded-id ")),
            Some("padded-id")
        );
    }

    #[test]
    fn inbound_request_id_is_rejected_when_unusable() {
        assert_eq!(RequestScope::normalize_inbound_request_id(None), None);
        assert_eq!(RequestScope::normalize_inbound_request_id(Some("")), None);
        assert_eq!(
            RequestScope::normalize_inbound_request_id(Some("   ")),
            None
        );
        assert_eq!(
            RequestScope::normalize_inbound_request_id(Some("bad id!")),
            None
        );
        assert_eq!(
            RequestScope::normalize_inbound_request_id(Some("\u{1f600}id")),
            None
        );
        let too_long = "a".repeat(129);
        assert_eq!(
            RequestScope::normalize_inbound_request_id(Some(&too_long)),
            None
        );
    }

    #[test]
    fn generated_request_ids_are_unique_and_well_formed() {
        let first = RequestScope::new_request_id();
        let second = RequestScope::new_request_id();
        assert_ne!(first, second);
        assert_eq!(first.len(), 32);
        assert!(RequestScope::normalize_inbound_request_id(Some(&first)).is_some());
    }

    #[test]
    fn http_scope_adopts_valid_id_or_generates_fallback() {
        let adopted = RequestScope::http(Some("  req-42  "), "203.0.113.7");
        assert_eq!(adopted.request_id(), "req-42");

        let generated = RequestScope::http(Some("bad id!"), "203.0.113.7");
        assert_eq!(generated.request_id().len(), 32);
        assert_ne!(generated.request_id(), "bad id!");

        let missing = RequestScope::http(None, "203.0.113.7");
        assert_eq!(missing.request_id().len(), 32);
    }

    #[test]
    fn stdio_scope_generates_unique_ids() {
        let first = RequestScope::stdio();
        let second = RequestScope::stdio();
        assert_eq!(first.request_id().len(), 32);
        assert_ne!(first.request_id(), second.request_id());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn http_scope_fields_are_inherited_by_events() {
        let logs = LogCapture::new();
        let _guard = logs.install();

        let scope = RequestScope::http(Some("req-42"), "203.0.113.7");
        scope.annotate_athlete("i42");
        scope.annotate_tool("track_progress");
        scope.annotate_session("sess-1");
        scope
            .instrument(async {
                tokio::task::yield_now().await;
                tracing::info!(outcome = "ok", "tool call completed");
            })
            .await;

        let line = logs.single_event();
        assert_eq!(line["level"], "INFO");
        assert_eq!(line["message"], "tool call completed");
        assert_eq!(line["outcome"], "ok");
        let span = &line["spans"][0];
        assert_eq!(span["name"], REQUEST_SCOPE_SPAN_NAME);
        assert_eq!(span["request_id"], "req-42");
        assert_eq!(span["client_ip"], "203.0.113.7");
        assert_eq!(span["surface"], "http");
        assert_eq!(span["athlete_id"], "i42");
        assert_eq!(span["tool"], "track_progress");
        assert_eq!(span["session_id"], "sess-1");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stdio_scope_records_generated_id_and_surface_without_client_ip() {
        let logs = LogCapture::new();
        let _guard = logs.install();

        let scope = RequestScope::stdio();
        let request_id = scope.request_id().to_string();
        scope
            .instrument(async {
                tracing::info!("stdio request");
            })
            .await;

        let line = logs.single_event();
        let span = &line["spans"][0];
        assert_eq!(span["name"], REQUEST_SCOPE_SPAN_NAME);
        assert_eq!(span["request_id"], request_id);
        assert_eq!(span["surface"], "stdio");
        assert!(span.get("client_ip").is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn annotations_after_creation_update_span_for_later_events() {
        let logs = LogCapture::new();
        let _guard = logs.install();

        let scope = RequestScope::http(Some("req-late"), "127.0.0.1");
        scope
            .instrument(async {
                tracing::info!("before");
                let current = RequestScope::current().expect("current scope");
                current.annotate_tool("late_tool");
                current.annotate_athlete("late_athlete");
                tracing::info!("after");
            })
            .await;

        let lines = logs.events();
        assert_eq!(lines.len(), 2);
        assert!(lines[0]["spans"][0].get("tool").is_none());
        assert!(lines[0]["spans"][0].get("athlete_id").is_none());
        assert_eq!(lines[1]["spans"][0]["tool"], "late_tool");
        assert_eq!(lines[1]["spans"][0]["athlete_id"], "late_athlete");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn current_scope_is_available_inside_instrumented_future() {
        let scope = RequestScope::http(Some("req-current"), "127.0.0.1");
        assert!(RequestScope::current().is_none());

        scope
            .instrument(async {
                assert_eq!(
                    RequestScope::current().expect("scope").request_id(),
                    "req-current"
                );
                tokio::task::yield_now().await;
                assert_eq!(
                    RequestScope::current().expect("scope").request_id(),
                    "req-current"
                );
            })
            .await;

        assert!(RequestScope::current().is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn synchronous_scope_sets_span_and_current_id() {
        let logs = LogCapture::new();
        let _guard = logs.install();

        let scope = RequestScope::http(Some("req-sync"), "127.0.0.1");
        let seen = scope.in_scope(|| {
            tracing::warn!(error_kind = "test", "sync failure");
            RequestScope::current().map(|current| current.request_id().to_owned())
        });
        assert_eq!(seen.as_deref(), Some("req-sync"));
        assert!(RequestScope::current().is_none());

        let line = logs.single_event();
        assert_eq!(line["level"], "WARN");
        assert_eq!(line["spans"][0]["request_id"], "req-sync");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn propagated_spawned_task_retains_scope_fields() {
        let logs = LogCapture::new();
        let _guard = logs.install();

        let scope = RequestScope::http(Some("req-spawn"), "127.0.0.1");
        scope.annotate_tool("analyze_training");
        scope
            .instrument(async {
                tokio::spawn(RequestScope::propagate(async {
                    tokio::task::yield_now().await;
                    assert_eq!(
                        RequestScope::current().expect("scope").request_id(),
                        "req-spawn"
                    );
                    tracing::info!("spawned work");
                }))
                .await
                .expect("spawned task completes");
            })
            .await;

        let line = logs.single_event();
        assert_eq!(line["message"], "spawned work");
        let span = &line["spans"][0];
        assert_eq!(span["request_id"], "req-spawn");
        assert_eq!(span["tool"], "analyze_training");
    }
}
