use intervals_icu_client::IntervalsClient;
use serde_json::Value;

use super::shared::*;
use crate::content::date::{filter_activities_by_range, filter_events_by_range};
use crate::content::{ExecutionContext, IntentError};
#[cfg(test)]
use crate::domains::coach::AnalysisWindow;
use crate::domains::coach::{AnalysisKind, CoachContext};
use crate::engines::analysis_audit::build_data_audit;
use crate::engines::analysis_fetch::{PeriodFetchRequest, fetch_period_data_with_context};
use crate::engines::coach_metrics::{
    aggregate_period_etvs, build_trend_snapshot, compute_load_management_metrics,
};
use crate::engines::fetch_error::FetchError;
#[cfg(test)]
use intervals_icu_client::EventCategory;

mod metrics;
mod request;

fn period_load_management(
    loads: &[f64],
    wellness: Option<&crate::domains::coach::WellnessMetrics>,
) -> Option<crate::domains::coach::LoadManagementMetrics> {
    compute_load_management_metrics(
        loads,
        wellness.and_then(|w| w.baseline_relative_recovery_index()),
    )
}

#[cfg(test)]
mod recovery_scale_tests {
    use super::*;
    use crate::domains::coach::WellnessMetrics;

    #[test]
    fn fatigue_index_requires_both_baselines() {
        let loads = vec![25.0; 28];
        for (hrv_baseline, resting_hr_baseline, expected) in [
            (None, None, None),
            (Some(60.0), None, None),
            (None, Some(50.0), None),
            (Some(60.0), Some(50.0), Some(350.0)),
        ] {
            let wellness = WellnessMetrics {
                hrv_baseline,
                resting_hr_baseline,
                recovery_index: Some(0.5),
                ..Default::default()
            };
            let result = period_load_management(&loads, Some(&wellness)).unwrap();
            assert_eq!(result.fatigue_index, expected);
            assert!(result.stress_tolerance.is_some());
        }
    }
}

pub(crate) async fn fetch_period_stats_with_context(
    client: &dyn IntervalsClient,
    window: crate::domains::coach::AnalysisWindow,
    workout_type: Option<&str>,
    sport: Option<&str>,
    ctx: &ExecutionContext,
) -> Result<PeriodStats, IntentError> {
    if ctx.is_cancelled() {
        return Err(IntentError::cancelled("period stats fetch cancelled"));
    }
    let start_date = window.start_date;
    let end_date = window.end_date;

    let fetched = crate::engines::analysis_fetch::fetch_period_for_sport(
        client,
        &PeriodFetchRequest {
            window: window.clone(),
            include_activity_details: true,
            include_comparison_window: false,
            include_endurance_evidence: false,
            include_power_curves: false,
        },
        ctx,
        sport,
    )
    .await
    .map_err(|e| match e {
        FetchError::Cancelled(msg) => IntentError::cancelled(msg),
        other => IntentError::api(other.to_string()),
    })?;

    let period = filter_activities_by_range(&fetched.activities, &start_date, &end_date);

    let events = filter_events_by_range(&fetched.calendar_events, &start_date, &end_date)
        .into_iter()
        .filter(|event| sport.is_none_or(|sport| event.r#type.as_deref() == Some(sport)))
        .collect::<Vec<_>>();
    let period = period
        .into_iter()
        .filter(|activity| {
            sport.is_none_or(|sport| {
                fetched
                    .activity_details
                    .get(&activity.id)
                    .and_then(|d| d["type"].as_str())
                    == Some(sport)
            })
        })
        .collect::<Vec<_>>();

    let period = if let Some(filter) = workout_type {
        period
            .into_iter()
            .filter(|activity| matches_workout_type(activity, filter))
            .collect::<Vec<_>>()
    } else {
        period
    };

    let activity_ids = period
        .iter()
        .map(|activity| activity.id.clone())
        .collect::<std::collections::HashSet<_>>();
    let activity_details = fetched
        .activity_details
        .into_iter()
        .filter(|(id, _)| activity_ids.contains(id))
        .collect::<HashMap<_, _>>();

    let snapshot = if period.is_empty() {
        crate::engines::coach_metrics::TrendSnapshot {
            activity_count: 0,
            total_time_secs: 0,
            total_distance_m: 0.0,
            total_elevation_m: 0.0,
        }
    } else {
        build_trend_snapshot(&period, &activity_details)
    };

    let etvs = aggregate_period_etvs(&period, &activity_details);

    let mut facts = crate::engines::analysis_fetch::period_facts(
        &period,
        &events,
        &activity_details,
        &window,
        chrono::Local::now().date_naive(),
    );
    if fetched
        .fetch_warnings
        .iter()
        .any(|warning| warning == crate::engines::analysis_fetch::CALENDAR_UNAVAILABLE_WARNING)
    {
        facts.unknowns.push("calendar_coverage".into());
    }
    let planned_count = facts.adherence.due;
    Ok(PeriodStats {
        facts: Some(facts),
        snapshot,
        window_days: window.window_days(),
        activities: period.into_iter().cloned().collect(),
        activity_details,
        planned_count,
        etvs,
    })
}

pub async fn analyze_period_with_context(
    input: &Value,
    client: &dyn IntervalsClient,
    ctx: &ExecutionContext,
) -> Result<AnalyzeReport, IntentError> {
    if ctx.is_cancelled() {
        return Err(IntentError::cancelled("analyze_training period cancelled"));
    }
    let request = request::parse_period_request(input)?;
    let window = request.window.clone();
    let previous_window = request.previous_window.clone();
    let wellness_for_end_date =
        if matches!(request.analysis_type.as_str(), "summary" | "coach_review") {
            None
        } else {
            client
                .get_wellness_for_date(&window.end_date.to_string())
                .await
                .ok()
        };

    let fetched = fetch_period_data_with_context(
        client,
        &PeriodFetchRequest {
            window: window.clone(),
            include_activity_details: !matches!(
                request.analysis_type.as_str(),
                "summary" | "coach_review"
            ) || request.requested.iter().any(|metric| metric == "etvs"),
            include_comparison_window: !matches!(
                request.analysis_type.as_str(),
                "summary" | "coach_review"
            ),
            include_endurance_evidence: !matches!(
                request.analysis_type.as_str(),
                "summary" | "coach_review"
            ),
            include_power_curves: !matches!(
                request.analysis_type.as_str(),
                "summary" | "coach_review"
            ),
        },
        ctx,
    )
    .await
    .map_err(|error| match error {
        crate::engines::fetch_error::FetchError::Cancelled(msg) => IntentError::cancelled(msg),
        other => IntentError::api(other.to_string()),
    })?;
    let fitness_context = if matches!(request.analysis_type.as_str(), "summary" | "coach_review") {
        crate::engines::fitness_context::FitnessContext::empty()
    } else {
        crate::engines::fitness_context::FitnessContext::load(client).await
    };

    ctx.report_progress(
        fetched.activities.len() as f64 + 1.0,
        None,
        Some("Preparing period analysis report"),
    )
    .await;

    let period =
        filter_activities_by_range(&fetched.activities, &window.start_date, &window.end_date);
    let previous_period = filter_activities_by_range(
        &fetched.comparison_activities,
        &previous_window.start_date,
        &previous_window.end_date,
    );
    let calendar_events = filter_events_by_range(
        &fetched.calendar_events,
        &window.start_date,
        &window.end_date,
    );

    let period = period
        .into_iter()
        .filter(|activity| {
            request.sport.as_deref().is_none_or(|sport| {
                fetched
                    .activity_details
                    .get(&activity.id)
                    .and_then(|d| d["type"].as_str())
                    == Some(sport)
            })
        })
        .collect::<Vec<_>>();
    let previous_period = previous_period
        .into_iter()
        .filter(|activity| {
            request.sport.as_deref().is_none_or(|sport| {
                fetched
                    .activity_details
                    .get(&activity.id)
                    .and_then(|d| d["type"].as_str())
                    == Some(sport)
            })
        })
        .collect::<Vec<_>>();
    let calendar_events = calendar_events
        .into_iter()
        .filter(|event| {
            request
                .sport
                .as_deref()
                .is_none_or(|sport| event.r#type.as_deref() == Some(sport))
        })
        .collect::<Vec<_>>();
    let description_filter = request.description_filter.as_deref();
    let period: Vec<_> = if let Some(description) = description_filter {
        let description = description.to_lowercase();
        period
            .into_iter()
            .filter(|activity| {
                activity
                    .name
                    .as_ref()
                    .is_some_and(|name| name.to_lowercase().contains(&description))
            })
            .collect()
    } else {
        period
    };

    if period.is_empty() && calendar_events.is_empty() {
        let mut facts = crate::engines::analysis_fetch::period_facts(
            &period,
            &calendar_events,
            &fetched.activity_details,
            &window,
            chrono::Local::now().date_naive(),
        );
        if fetched
            .fetch_warnings
            .iter()
            .any(|warning| warning == crate::engines::analysis_fetch::CALENDAR_UNAVAILABLE_WARNING)
        {
            facts.unknowns.push("calendar_coverage".into());
        }
        facts.unknowns.extend([
            "training_goal".into(),
            "available_training_time".into(),
            "athlete_feedback".into(),
        ]);
        return Ok(AnalyzeReport::PeriodEmpty {
            start: request.start,
            end: request.end,
            events: Vec::new(),
            facts: serde_json::json!(facts),
        });
    }

    let mut period_context = CoachContext::new(AnalysisKind::TrainingPeriod, window.clone());
    period_context.audit = build_data_audit(&fetched);
    let period_snapshot = build_trend_snapshot(&period, &fetched.activity_details);
    let previous_snapshot = build_trend_snapshot(&previous_period, &fetched.activity_details);
    let period_ids: Vec<String> = period.iter().map(|activity| activity.id.clone()).collect();
    let metric_context = metrics::PeriodMetricContext {
        fetched: &fetched,
        period: &period,
        period_ids: &period_ids,
        calendar_events: &calendar_events,
        window: &window,
        wellness_for_end_date: wellness_for_end_date.as_ref(),
        fitness_context: &fitness_context,
        period_snapshot,
        previous_snapshot,
    };
    metric_context.populate_load_metrics(&mut period_context);
    metric_context.populate_power_metrics(&mut period_context);
    metric_context.populate_consistency_and_guidance(&mut period_context);

    let weekly_hrs = period_context
        .metrics
        .volume
        .as_ref()
        .map_or_default(|volume| volume.weekly_avg_hours);
    let period = period.into_iter().cloned().collect();
    let previous_period = previous_period.into_iter().cloned().collect();
    let events = calendar_events.into_iter().cloned().collect();
    Ok(AnalyzeReport::Period(PeriodReport {
        start: request.start,
        end: request.end,
        analysis_type: request.analysis_type,
        include_sessions: request.include_sessions,
        filter: request.description_filter,
        requested: request.requested,
        fetched,
        period,
        previous_period,
        events,
        context: period_context,
        snapshot: period_snapshot,
        window,
        period_ids,
        weekly_hrs,
    }))
}

// ═══════════════════════════════════════════════════════════════════════════
// compare_periods — like-for-like comparison of two training windows
// ═══════════════════════════════════════════════════════════════════════════

use std::collections::HashMap;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::mock::MockIntervalsClient;
    use chrono::{Duration, Utc};
    use intervals_icu_client::Event;

    #[tokio::test]
    async fn fetch_period_stats_counts_calendar_timestamps_within_period() {
        let end = Utc::now().date_naive() - Duration::days(1);
        let start = end - Duration::days(2);
        let event = |id: &str, date: String| Event {
            indoor: None,
            moving_time: None,
            id: Some(id.into()),
            start_date_local: date,
            name: "Workout".into(),
            category: EventCategory::Workout,
            description: None,
            r#type: None,
        };
        let client = MockIntervalsClient::builder().with_events(vec![
            event("start", format!("{start}T08:30:00")),
            event("date-only", (start + Duration::days(1)).to_string()),
            event("end", format!("{end}T23:59:59")),
            event("before", format!("{}T23:59:59", start - Duration::days(1))),
            event("after", format!("{}T00:00:00", end + Duration::days(1))),
            event("invalid", "invalid".into()),
        ]);

        let stats = fetch_period_stats_with_context(
            &client,
            AnalysisWindow::new(start, end),
            None,
            None,
            &ExecutionContext::noop(),
        )
        .await
        .expect("period stats");
        assert_eq!(stats.planned_count, 3);
    }
}
