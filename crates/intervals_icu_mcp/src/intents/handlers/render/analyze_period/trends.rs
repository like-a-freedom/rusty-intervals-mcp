use super::super::presentation::*;
use crate::domains::coach::CoachContext;
use crate::engines::analysis::AnalysisEngine;
use crate::engines::analysis_fetch::{FetchedAnalysisData, extract_activity_load};
use crate::engines::shared::parse_activity_date;
use intervals_icu_client::ActivitySummary;

/// Append the period trend context and linear trend insights.
pub(super) fn append_trend_sections(
    content: &mut Vec<crate::intents::ContentBlock>,
    period_context: &CoachContext,
    period: &[ActivitySummary],
    fetched: &FetchedAnalysisData,
) {
    if let Some(trend) = &period_context.metrics.trend {
        content.push(trend_context_block(trend));
    }

    let mut tss_series: Vec<(chrono::NaiveDate, f32)> = Vec::new();
    let mut distance_series: Vec<(chrono::NaiveDate, f32)> = Vec::new();
    let mut time_series: Vec<(chrono::NaiveDate, f32)> = Vec::new();

    for activity in period {
        if let Some(date) = parse_activity_date(&activity.start_date_local)
            && let Some(detail) = fetched.activity_details.get(&activity.id)
            && let Some(details) = detail.as_object()
        {
            if let Some(observation) = extract_activity_load(Some(detail)) {
                tss_series.push((date, observation.value as f32));
            }
            if let Some(distance) = details.get("distance").and_then(|value| value.as_f64()) {
                distance_series.push((date, distance as f32 / 1000.0));
            }
            if let Some(moving_time) = details.get("moving_time").and_then(|value| {
                value
                    .as_i64()
                    .or_else(|| value.as_f64().map(|number| number as i64))
            }) {
                time_series.push((date, moving_time as f32 / 3600.0));
            }
        }
    }

    let mut trend_insights = Vec::new();
    if let Some(insight) = AnalysisEngine::analyze_trend(
        &tss_series,
        crate::engines::analysis::TrendWindows::MEDIUM,
        "TSS",
    ) {
        trend_insights.push(insight);
    }
    if let Some(insight) = AnalysisEngine::analyze_trend(
        &distance_series,
        crate::engines::analysis::TrendWindows::MEDIUM,
        "Distance",
    ) {
        trend_insights.push(insight);
    }
    if let Some(insight) = AnalysisEngine::analyze_trend(
        &time_series,
        crate::engines::analysis::TrendWindows::MEDIUM,
        "Duration",
    ) {
        trend_insights.push(insight);
    }

    let insight_descriptions = trend_insights
        .iter()
        .map(|insight| insight.description.clone())
        .collect::<Vec<_>>();
    if let Some(block) = linear_trends_block(&insight_descriptions) {
        content.push(block);
    }
}
