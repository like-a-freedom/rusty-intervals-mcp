//! Protocol-agnostic execution control port for cooperative cancellation and
//! progress reporting inside domain engines and intent handlers.
//!
//! Keeps inner layers (`engines/`, `intents/`) free of `rmcp` and `tokio-util`
//! dependencies while letting the MCP transport adapter (`lib.rs`) wire
//! `RequestContext::ct` and `Peer::notify_progress` cleanly.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

/// Cooperative cancellation signal built on std/tokio primitives (zero extra
/// crate dependencies). Clones share the same underlying state.
#[derive(Clone, Default, Debug)]
pub struct CancellationSignal {
    cancelled: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl CancellationSignal {
    /// Create a fresh, uncancelled signal.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Signal cancellation and wake all current and future waiters.
    pub fn cancel(&self) {
        if !self.cancelled.swap(true, Ordering::SeqCst) {
            self.notify.notify_waiters();
        }
    }

    /// Returns `true` once [`Self::cancel`] has been called.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Wait until [`Self::cancel`] is called. Returns immediately if already
    /// cancelled.
    pub async fn cancelled(&self) {
        if self.is_cancelled() {
            return;
        }
        let notified = self.notify.notified();
        // Re-check after registering the waiter to avoid missing a concurrent cancel().
        if self.is_cancelled() {
            return;
        }
        notified.await;
    }
}

/// Protocol-agnostic progress reporter trait (dependency inversion port).
pub trait ProgressReporter: Send + Sync {
    fn report<'a>(
        &'a self,
        progress: f64,
        total: Option<f64>,
        message: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>>;
}

/// No-op progress reporter used when clients do not supply a `progressToken`
/// or in unit tests.
#[derive(Debug, Default)]
pub struct NoopProgressReporter;

impl ProgressReporter for NoopProgressReporter {
    fn report<'a>(
        &'a self,
        _progress: f64,
        _total: Option<f64>,
        _message: Option<&'a str>,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async {})
    }
}

/// Execution context passed from the MCP transport layer down into intent
/// execution and multi-step fetch loops.
#[derive(Clone)]
pub struct ExecutionContext {
    pub cancel: CancellationSignal,
    pub progress: Arc<dyn ProgressReporter>,
}

impl ExecutionContext {
    /// Create a no-op context that never cancels and drops progress reports.
    #[must_use]
    pub fn noop() -> Self {
        Self {
            cancel: CancellationSignal::new(),
            progress: Arc::new(NoopProgressReporter),
        }
    }

    /// Create a context with the supplied cancellation signal and progress reporter.
    #[must_use]
    pub fn new(cancel: CancellationSignal, progress: Arc<dyn ProgressReporter>) -> Self {
        Self { cancel, progress }
    }

    /// Convenience helper to report progress without boilerplate.
    pub async fn report_progress(&self, progress: f64, total: Option<f64>, message: Option<&str>) {
        self.progress.report(progress, total, message).await;
    }

    /// Convenience helper to check whether cancellation was requested.
    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

impl Default for ExecutionContext {
    fn default() -> Self {
        Self::noop()
    }
}

impl std::fmt::Debug for ExecutionContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecutionContext")
            .field("cancelled", &self.cancel.is_cancelled())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    type RecordedProgress = Vec<(f64, Option<f64>, Option<String>)>;

    struct RecordingProgress {
        events: Arc<Mutex<RecordedProgress>>,
    }

    impl ProgressReporter for RecordingProgress {
        fn report<'a>(
            &'a self,
            progress: f64,
            total: Option<f64>,
            message: Option<&'a str>,
        ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
            let events = Arc::clone(&self.events);
            let msg = message.map(ToOwned::to_owned);
            Box::pin(async move {
                events.lock().unwrap().push((progress, total, msg));
            })
        }
    }

    #[tokio::test]
    async fn cancellation_signal_wakes_waiters_and_shares_state_across_clones() {
        let signal = CancellationSignal::new();
        let clone = signal.clone();
        assert!(!signal.is_cancelled());

        let waiter = tokio::spawn(async move {
            clone.cancelled().await;
            clone.is_cancelled()
        });

        tokio::task::yield_now().await;
        signal.cancel();
        assert!(signal.is_cancelled());
        assert!(waiter.await.unwrap());

        // Subsequent awaits resolve immediately.
        signal.cancelled().await;
    }

    #[tokio::test]
    async fn noop_context_never_cancels_and_accepts_progress() {
        let ctx = ExecutionContext::noop();
        assert!(!ctx.is_cancelled());
        ctx.report_progress(1.0, Some(3.0), Some("step")).await;
        assert!(!ctx.is_cancelled());
    }

    #[tokio::test]
    async fn recording_progress_captures_events() {
        let events = Arc::new(Mutex::new(Vec::new()));
        let ctx = ExecutionContext::new(
            CancellationSignal::new(),
            Arc::new(RecordingProgress {
                events: Arc::clone(&events),
            }),
        );
        ctx.report_progress(2.0, Some(5.0), Some("fetching")).await;
        let recorded = events.lock().unwrap().clone();
        assert_eq!(recorded, vec![(2.0, Some(5.0), Some("fetching".into()))]);
    }
}
