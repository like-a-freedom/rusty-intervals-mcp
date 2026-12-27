use serde_json::Value;

use crate::content::IntentError;
use crate::content::date::{parse_date, validate_date_range};
use crate::domains::coach::AnalysisWindow;
use crate::engines::analysis_fetch::build_previous_window;
use crate::engines::analyze_training::shared::requested_metrics;

/// Parsed and validated inputs for one period analysis.
pub(super) struct PeriodRequest {
    pub(super) start: String,
    pub(super) end: String,
    pub(super) requested: Vec<String>,
    pub(super) analysis_type: String,
    pub(super) include_sessions: bool,
    pub(super) description_filter: Option<String>,
    pub(super) window: AnalysisWindow,
    pub(super) previous_window: AnalysisWindow,
    pub(super) sport: Option<String>,
}

/// Parse and validate the JSON request for a period analysis.
pub(super) fn parse_period_request(input: &Value) -> Result<PeriodRequest, IntentError> {
    let start = input
        .get("period_start")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            IntentError::validation(
                "target_type=\"period\" requires period_start and period_end; do not use start_date/end_date".to_string(),
            )
        })?
        .to_string();
    let end = input
        .get("period_end")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            IntentError::validation(
                "target_type=\"period\" requires period_start and period_end; do not use start_date/end_date".to_string(),
            )
        })?
        .to_string();
    let requested = requested_metrics(input);
    let analysis_type = input
        .get("analysis_type")
        .and_then(Value::as_str)
        .unwrap_or("detailed")
        .to_string();
    let include_sessions = input
        .get("include_sessions")
        .and_then(Value::as_bool)
        .unwrap_or_else(|| analysis_type == "detailed");
    let include_histograms = input
        .get("include_histograms")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if include_histograms {
        return Err(IntentError::validation(
            "include_histograms is only supported for target_type: single".to_string(),
        ));
    }

    let start_date = parse_date(&start, "period_start")?;
    let end_date = parse_date(&end, "period_end")?;
    validate_date_range(&start_date, &end_date, None)?;
    let window = AnalysisWindow::new(start_date, end_date);
    let previous_window = build_previous_window(&window);
    let description_filter = input
        .get("description_contains")
        .and_then(Value::as_str)
        .map(str::to_string);

    Ok(PeriodRequest {
        start,
        end,
        requested,
        analysis_type,
        include_sessions,
        description_filter,
        window,
        previous_window,
        sport: input
            .get("sport")
            .and_then(Value::as_str)
            .map(str::to_owned),
    })
}
