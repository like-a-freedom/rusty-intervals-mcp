use intervals_icu_client::IntervalsClient;
use serde_json::Value;

use super::shared::*;
use crate::content::date::parse_period_range;
use crate::content::{ExecutionContext, IntentError, NoopProgressReporter};
use crate::domains::coach::CoachMetrics;
use crate::engines::analysis::AnalysisEngine;
use crate::engines::coach_guidance::{build_alerts, build_guidance};
use crate::engines::coach_metrics::{
    compute_consistency_index, derive_trend_metrics, derive_volume_metrics,
};
use crate::engines::fitness_context::FitnessContext;

#[cfg(test)]
async fn compare_periods(
    input: &Value,
    client: &dyn IntervalsClient,
) -> Result<AnalyzeReport, IntentError> {
    compare_periods_with_context(input, client, &ExecutionContext::noop()).await
}

pub async fn compare_periods_with_context(
    input: &Value,
    client: &dyn IntervalsClient,
    ctx: &ExecutionContext,
) -> Result<AnalyzeReport, IntentError> {
    if ctx.is_cancelled() {
        return Err(IntentError::cancelled("compare_periods cancelled"));
    }
    let (a_start_date, a_end_date) = parse_period_range(input, "period_a")?;
    let (b_start_date, b_end_date) = parse_period_range(input, "period_b")?;

    let a_label = input
        .get("period_a_label")
        .and_then(Value::as_str)
        .unwrap_or("Period A");
    let b_label = input
        .get("period_b_label")
        .and_then(Value::as_str)
        .unwrap_or("Period B");
    let workout_type = input.get("workout_type").and_then(Value::as_str);
    let sport = input.get("sport").and_then(Value::as_str);
    let requested = input
        .get("metrics")
        .and_then(Value::as_array)
        .map_or_default(|items| items.iter().filter_map(Value::as_str).collect::<Vec<_>>());

    debug_assert!(
        a_start_date <= a_end_date,
        "period_a range must be start <= end (validated during parsing)"
    );
    debug_assert!(
        b_start_date <= b_end_date,
        "period_b range must be start <= end (validated during parsing)"
    );

    let a_window = crate::domains::coach::AnalysisWindow::new(a_start_date, a_end_date);
    let b_window = crate::domains::coach::AnalysisWindow::new(b_start_date, b_end_date);

    ctx.report_progress(0.0, Some(2.0), Some("Fetching period A and period B data"))
        .await;

    // The comparison owns progress milestones. Nested concurrent fetches share
    // cancellation but must not reset the request's progress to zero.
    let fetch_ctx = ExecutionContext::new(
        ctx.cancel.clone(),
        std::sync::Arc::new(NoopProgressReporter),
    );
    let observed_at = chrono::Local::now().naive_local();
    let (a_stats, b_stats) = tokio::try_join!(
        super::period::fetch_period_stats_with_context(
            client,
            a_window,
            workout_type,
            sport,
            observed_at,
            &fetch_ctx
        ),
        super::period::fetch_period_stats_with_context(
            client,
            b_window,
            workout_type,
            sport,
            observed_at,
            &fetch_ctx
        ),
    )?;
    if ctx.is_cancelled() {
        return Err(IntentError::cancelled(
            "compare_periods cancelled after fetching periods",
        ));
    }
    ctx.report_progress(1.0, Some(2.0), Some("Computing period comparison deltas"))
        .await;

    // Delta convention: "later period relative to earlier period". The Δ
    // column always reports `(later) - (earlier)`, so a positive value means
    // the later period grew vs the earlier one. This is invariant to whether
    // the caller labelled the newer period as A or B; otherwise users who put
    // "this year" as `period_b` would see inverted (negative) signs.
    //
    // The downstream engines `derive_trend_metrics` and
    // `AnalysisEngine::compare_periods` both treat their first argument as
    // the reference period and subtract the second argument from it. So we
    // swap (stats, summary, label) together so the later period always lands
    // in the first position, and the rendered table reads
    // `[later_label, earlier_label, Δ]` with the same sign semantics.
    //
    // Tiebreak by `end_date` so identical start dates resolve deterministically.
    let a_is_later =
        a_start_date > b_start_date || (a_start_date == b_start_date && a_end_date >= b_end_date);
    let (later_stats, earlier_stats, later_label, earlier_label) = if a_is_later {
        (a_stats, b_stats, a_label, b_label)
    } else {
        (b_stats, a_stats, b_label, a_label)
    };

    let trend = derive_trend_metrics(later_stats.snapshot, earlier_stats.snapshot);
    let later_volume = derive_volume_metrics(
        later_stats.window_days,
        later_stats.snapshot.total_time_secs,
        later_stats.snapshot.total_distance_m,
        later_stats.snapshot.total_elevation_m,
        later_stats.snapshot.activity_count,
    );

    let later_consistency = compute_consistency_index(
        later_stats
            .facts
            .as_ref()
            .map_or(later_stats.snapshot.activity_count, |facts| {
                facts.adherence.linked
            }),
        later_stats.planned_count,
    );
    let earlier_consistency = compute_consistency_index(
        earlier_stats
            .facts
            .as_ref()
            .map_or(earlier_stats.snapshot.activity_count, |facts| {
                facts.adherence.linked
            }),
        earlier_stats.planned_count,
    );

    let later_summary = build_period_summary(&later_stats);
    let earlier_summary = build_period_summary(&earlier_stats);
    let mut comparison = AnalysisEngine::compare_periods(
        &later_summary,
        &earlier_summary,
        later_label,
        earlier_label,
    );

    if complete_period_load(&later_stats).is_none()
        || complete_period_load(&earlier_stats).is_none()
    {
        comparison.metrics.retain(|metric| metric.name != "TSS");
    }

    let fitness_context = FitnessContext::load(client).await;
    let fitness_metrics = fitness_context.metrics().cloned();

    let metrics_for_guidance = CoachMetrics {
        consistency: Some(later_consistency.clone()),
        fitness: fitness_metrics.clone(),
        volume: Some(later_volume.clone()),
        ..Default::default()
    };
    let alerts = build_alerts(&metrics_for_guidance);
    let guidance = build_guidance(&metrics_for_guidance, &alerts);
    ctx.report_progress(2.0, Some(2.0), Some("Completed period comparison"))
        .await;

    Ok(AnalyzeReport::Comparison(ComparisonReport {
        later_label: later_label.to_owned(),
        earlier_label: earlier_label.to_owned(),
        later_stats,
        earlier_stats,
        comparison,
        trend,
        later_volume,
        later_consistency,
        earlier_consistency,
        fitness_metrics,
        guidance,
        requested: requested.into_iter().map(str::to_owned).collect(),
    }))
}

#[cfg(test)]
mod compare_tests {
    use super::*;
    use crate::test_support::mock::MockIntervalsClient;
    use intervals_icu_client::ActivitySummary;
    use std::collections::HashMap;

    fn make_activity(
        id: &str,
        name: &str,
        date: &str,
        moving_time: Option<i32>,
    ) -> ActivitySummary {
        ActivitySummary {
            id: id.to_string(),
            name: Some(name.to_string()),
            start_date_local: date.to_string(),
            moving_time,
            ..Default::default()
        }
    }

    #[test]
    fn test_matches_workout_type_intervals() {
        let a = make_activity("a1", "Interval Training", "2026-03-01", None);
        assert!(matches_workout_type(&a, "intervals"));
    }

    #[test]
    fn test_matches_workout_type_tempo() {
        let a = make_activity("a1", "Tempo Run", "2026-03-01", None);
        assert!(matches_workout_type(&a, "tempo"));
    }

    #[test]
    fn test_matches_workout_type_long_run() {
        let a = make_activity("a1", "Long Run", "2026-03-01", None);
        assert!(matches_workout_type(&a, "long_run"));
    }

    #[test]
    fn test_matches_workout_type_no_name() {
        let a = ActivitySummary {
            id: "a1".to_string(),
            name: None,
            start_date_local: "2026-03-01".to_string(),
            ..Default::default()
        };
        assert!(!matches_workout_type(&a, "intervals"));
    }

    #[test]
    fn test_matches_workout_type_no_match() {
        let a = make_activity("a1", "Easy Run", "2026-03-01", None);
        assert!(!matches_workout_type(&a, "intervals"));
    }

    #[test]
    fn test_matches_workout_type_case_insensitive() {
        let a = make_activity("a1", "INTERVAL SESSION", "2026-03-01", None);
        assert!(matches_workout_type(&a, "intervals"));
    }

    #[test]
    fn test_requested_metric_value_volume() {
        let stats = PeriodStats {
            facts: None,
            snapshot: crate::engines::coach_metrics::TrendSnapshot {
                activity_count: 5,
                total_time_secs: 18000,
                total_distance_m: 50000.0,
                total_elevation_m: 500.0,
            },
            window_days: 14,
            activities: Vec::new(),
            activity_details: std::collections::HashMap::new(),
            planned_count: 5,
            etvs: None,
        };
        let (value, note) = requested_metric_value("volume", &stats);
        assert_eq!(value, "5.0 h");
        assert!(note.contains("moving time"));
    }

    #[test]
    fn test_requested_metric_value_pace() {
        let stats = PeriodStats {
            facts: None,
            snapshot: crate::engines::coach_metrics::TrendSnapshot {
                activity_count: 3,
                total_time_secs: 7200,
                total_distance_m: 36000.0,
                total_elevation_m: 200.0,
            },
            window_days: 7,
            activities: Vec::new(),
            activity_details: std::collections::HashMap::new(),
            planned_count: 3,
            etvs: None,
        };
        let (value, _note) = requested_metric_value("pace", &stats);
        assert!(value.contains("/km"));
    }

    /// Regression test (F-8): an activity that exposes load only as `tss`
    /// (canonical alias) should still contribute to the period "tss" and
    /// "intensity" metrics. Prior implementation hard-coded `icu_training_load`
    /// and silently dropped `tss`/`training_load`/`icuTrainingLoad` aliases.
    #[test]
    fn test_requested_metric_value_tss_picks_up_tss_alias() {
        let mut details = std::collections::HashMap::new();
        details.insert("a1".to_string(), serde_json::json!({"tss": 100.0}));
        let stats = PeriodStats {
            facts: None,
            snapshot: crate::engines::coach_metrics::TrendSnapshot {
                activity_count: 1,
                total_time_secs: 3600,
                total_distance_m: 10000.0,
                total_elevation_m: 50.0,
            },
            window_days: 7,
            activities: vec![make_activity("a1", "Long Run", "2026-03-01", Some(3600))],
            activity_details: details,
            planned_count: 1,
            etvs: None,
        };
        let (value, _) = requested_metric_value("tss", &stats);
        assert_eq!(value, "100.0", "tss-only detail should be picked up");
    }

    #[test]
    fn test_requested_metric_value_intensity_picks_up_training_load_alias() {
        let mut details = std::collections::HashMap::new();
        details.insert("a1".to_string(), serde_json::json!({"training_load": 70.0}));
        let stats = PeriodStats {
            facts: None,
            snapshot: crate::engines::coach_metrics::TrendSnapshot {
                activity_count: 1,
                total_time_secs: 3600,
                total_distance_m: 10000.0,
                total_elevation_m: 50.0,
            },
            window_days: 7,
            activities: vec![make_activity("a1", "Tempo", "2026-03-01", Some(3600))],
            activity_details: details,
            planned_count: 1,
            etvs: None,
        };
        let (value, _) = requested_metric_value("intensity", &stats);
        assert!(value.contains("TSS/wk"), "got: {value}");
        // 70 TSS / 1 week = 70 TSS/wk
        assert!(value.starts_with("70"), "expected ~70 TSS/wk, got: {value}");
    }

    #[test]
    fn test_requested_metric_value_intensity_prefers_canonical_over_alias() {
        let mut details = std::collections::HashMap::new();
        details.insert(
            "a1".to_string(),
            serde_json::json!({"icu_training_load": 88.0, "training_load": 65.0, "tss": 73.0}),
        );
        let stats = PeriodStats {
            facts: None,
            snapshot: crate::engines::coach_metrics::TrendSnapshot {
                activity_count: 1,
                total_time_secs: 3600,
                total_distance_m: 10000.0,
                total_elevation_m: 50.0,
            },
            window_days: 7,
            activities: vec![make_activity("a1", "Run", "2026-03-01", Some(3600))],
            activity_details: details,
            planned_count: 1,
            etvs: None,
        };
        let (value, _) = requested_metric_value("intensity", &stats);
        // canonical icu_training_load wins → 88 TSS/wk
        assert!(value.starts_with("88"), "got: {value}");
    }

    #[test]
    fn test_requested_metric_label() {
        assert_eq!(requested_metric_label("hr"), "HR");
        assert_eq!(requested_metric_label("tss"), "TSS");
        assert_eq!(requested_metric_label("pace"), "Pace");
        assert_eq!(requested_metric_label("volume"), "Volume");
        assert_eq!(requested_metric_label("zones"), "Zones");
        assert_eq!(requested_metric_label("intensity"), "Intensity");
        assert_eq!(requested_metric_label("etvs"), "ETVS");
    }

    #[test]
    fn test_build_period_summary_basic() {
        let stats = PeriodStats {
            facts: None,
            snapshot: crate::engines::coach_metrics::TrendSnapshot {
                activity_count: 10,
                total_time_secs: 36000,
                total_distance_m: 100000.0,
                total_elevation_m: 1000.0,
            },
            window_days: 28,
            activities: Vec::new(),
            activity_details: std::collections::HashMap::new(),
            planned_count: 10,
            etvs: None,
        };
        let summary = build_period_summary(&stats);
        assert_eq!(summary.workout_count, 10);
        assert!((summary.total_time_hours - 10.0).abs() < 0.1);
        assert!((summary.total_distance_km - 100.0).abs() < 0.1);
    }

    #[tokio::test]
    async fn test_compare_periods_empty_periods() {
        let client = MockIntervalsClient::builder();
        let input = serde_json::json!({
            "period_a_start": "2026-01-01",
            "period_a_end": "2026-01-31",
            "period_b_start": "2026-02-01",
            "period_b_end": "2026-02-28"
        });
        let result = compare_periods(&input, &client).await;
        assert!(result.is_ok());
        let report = result.unwrap();
        let AnalyzeReport::Comparison(comparison) = &report else {
            panic!("expected a comparison report");
        };
        assert_eq!(comparison.later_label, "Period B");
        assert_eq!(comparison.earlier_label, "Period A");
        assert_eq!(comparison.later_stats.snapshot.activity_count, 0);
        assert!(
            !crate::intents::handlers::render::analyze_report(report)
                .content
                .is_empty()
        );
    }

    #[tokio::test]
    async fn test_compare_periods_with_metrics() {
        let client = MockIntervalsClient::builder();
        let input = serde_json::json!({
            "period_a_start": "2026-01-01",
            "period_a_end": "2026-01-31",
            "period_b_start": "2026-02-01",
            "period_b_end": "2026-02-28",
            "metrics": ["volume", "pace", "hr"]
        });
        let result = compare_periods(&input, &client).await;
        assert!(result.is_ok());
    }

    /// Regression: when the caller labels the older period as `period_a`
    /// and the newer period as `period_b`, the Δ column must still report
    /// `(later) - (earlier)`. Before the fix, the engine computed
    /// `period_a - period_b` positionally, inverting the sign for users who
    /// put "this year" in the second slot.
    #[tokio::test]
    async fn test_compare_periods_delta_is_invariant_to_label_order() {
        // The later period (March) carries 2 activities; the earlier
        // period (February) carries 1. activity_details applies 5400s,
        // 15000m, 300m to each activity, so the asymmetry surfaces as a
        // detectable Δ sign.
        let client = MockIntervalsClient::builder()
            .with_activities(vec![
                make_activity("mar-1", "Mar Run 1", "2026-03-01", Some(5400)),
                make_activity("mar-2", "Mar Run 2", "2026-03-03", Some(5400)),
                make_activity("feb-1", "Feb Run", "2026-02-25", Some(5400)),
            ])
            .with_activity_details_map(HashMap::from([
                (
                    "mar-1".to_string(),
                    serde_json::json!({
                        "moving_time": 5400,
                        "distance": 15000.0,
                        "total_elevation_gain": 300.0
                    }),
                ),
                (
                    "mar-2".to_string(),
                    serde_json::json!({
                        "moving_time": 5400,
                        "distance": 15000.0,
                        "total_elevation_gain": 300.0
                    }),
                ),
                (
                    "feb-1".to_string(),
                    serde_json::json!({
                        "moving_time": 5400,
                        "distance": 15000.0,
                        "total_elevation_gain": 300.0
                    }),
                ),
            ]));

        // Caller labels the OLDER period as A.
        let input = serde_json::json!({
            "period_a_start": "2026-02-24",
            "period_a_end": "2026-02-28",
            "period_b_start": "2026-03-01",
            "period_b_end": "2026-03-07"
        });
        let report = compare_periods(&input, &client).await.unwrap();
        let rendered = format!(
            "{:?}",
            crate::intents::handlers::render::analyze_report(report).content
        );

        // The header shows the later period (Period B in caller input)
        // first, because delta is anchored to the later period.
        assert!(
            rendered.contains("Comparison: Period B vs Period A"),
            "later period (Period B in caller input) should appear first; got:\n{rendered}"
        );
        // The Trend Context reports +1 (later period gained one activity).
        assert!(
            rendered.contains("Activity delta: +1"),
            "activity delta must be +1 (later period has 1 more activity); got:\n{rendered}"
        );
    }
}
