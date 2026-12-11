use super::*;
use crate::test_support::mock::MockIntervalsClient;
use std::sync::Arc;

/// Handler must delegate the comparison work to `compare_periods` and
/// surface a successful `IntentOutput` for valid input. Confirms the
/// wiring (Arc<dyn IntervalsClient>, IdempotencyCache None) works.
#[tokio::test]
async fn compare_periods_handler_delegates_successfully() {
    let handler = ComparePeriodsHandler::new();
    let client = Arc::new(MockIntervalsClient::default());
    let input = json!({
        "period_a_start": "2026-03-01",
        "period_a_end": "2026-03-07",
        "period_b_start": "2026-03-08",
        "period_b_end": "2026-03-14",
    });
    let result = handler.execute(input, client, None).await;
    assert!(result.is_ok(), "expected Ok, got: {result:?}");
}

/// Handler must surface validation errors when required fields are missing
/// (per input_schema's `required` list).
#[tokio::test]
async fn compare_periods_handler_missing_required_field() {
    let handler = ComparePeriodsHandler::new();
    let client = Arc::new(MockIntervalsClient::default());
    // period_b_start omitted on purpose
    let input = json!({
        "period_a_start": "2026-03-01",
        "period_a_end": "2026-03-07",
        "period_b_end": "2026-03-14",
    });
    let result = handler.execute(input, client, None).await;
    assert!(result.is_err(), "expected validation error");
}

/// Handler must reject input where a period's start is after its end
/// before any data is fetched.
#[tokio::test]
async fn compare_periods_handler_validates_date_range() {
    let handler = ComparePeriodsHandler::new();
    let client = Arc::new(MockIntervalsClient::default());
    let input = json!({
        "period_a_start": "2026-02-01",
        "period_a_end": "2026-01-01",
        "period_b_start": "2026-02-01",
        "period_b_end": "2026-02-28",
    });
    let result = handler.execute(input, client, None).await;
    assert!(result.is_err(), "expected validation error");
}

/// Handler must reject input missing multiple required fields (only the
/// first period start present) before any data is fetched.
#[tokio::test]
async fn compare_periods_handler_missing_several_required_fields() {
    let handler = ComparePeriodsHandler::new();
    let client = Arc::new(MockIntervalsClient::default());
    let input = json!({
        "period_a_start": "2026-01-01",
    });
    let result = handler.execute(input, client, None).await;
    assert!(result.is_err(), "expected validation error");
}

#[tokio::test]
async fn compare_periods_execute_with_context_cancels_and_reports_progress() {
    use crate::content::{CancellationSignal, ExecutionContext, ProgressReporter};
    use std::future::Future;
    use std::pin::Pin;
    use std::sync::Mutex;

    struct RecordingProgress(Arc<Mutex<Vec<f64>>>);

    impl ProgressReporter for RecordingProgress {
        fn report<'a>(
            &'a self,
            progress: f64,
            _total: Option<f64>,
            _message: Option<&'a str>,
        ) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
            let events = Arc::clone(&self.0);
            Box::pin(async move {
                events.lock().unwrap().push(progress);
            })
        }
    }

    let handler = ComparePeriodsHandler::new();
    let client = Arc::new(MockIntervalsClient::default());
    let input = json!({
        "period_a_start": "2026-03-01",
        "period_a_end": "2026-03-07",
        "period_b_start": "2026-03-08",
        "period_b_end": "2026-03-14",
    });

    let cancel = CancellationSignal::new();
    cancel.cancel();
    let cancelled_ctx = ExecutionContext::new(
        cancel,
        Arc::new(RecordingProgress(Arc::new(Mutex::new(Vec::new())))),
    );
    let err = handler
        .execute_with_context(input.clone(), client.clone(), None, &cancelled_ctx)
        .await
        .expect_err("cancelled ExecutionContext must abort compare_periods");
    std::assert_matches!(err, IntentError::Cancelled(_));

    let events = Arc::new(Mutex::new(Vec::new()));
    let active_ctx = ExecutionContext::new(
        CancellationSignal::new(),
        Arc::new(RecordingProgress(Arc::clone(&events))),
    );
    handler
        .execute_with_context(input, client, None, &active_ctx)
        .await
        .expect("compare_periods should succeed");
    let events = events.lock().unwrap();
    assert!(!events.is_empty());
    assert!(
        events.array_windows::<2>().all(|pair| pair[0] < pair[1]),
        "{events:?}"
    );
}
