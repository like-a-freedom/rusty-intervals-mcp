use chrono::{NaiveDate, Utc};
use intervals_icu_client::{ActivitySummary, IntervalsClient};
use serde_json::Value;

use super::shared::*;
use crate::content::IntentError;
use crate::content::date::{filter_activities_by_date, parse_date};
use crate::domains::coach::{
    AnalysisKind, AnalysisWindow, CoachContext, FitnessMetrics, WorkoutMetricsContext,
};
use crate::engines::analysis::{AnalysisEngine, WorkoutMetrics as AnalysisWorkoutMetrics};
use crate::engines::analysis_audit::build_data_audit;
use crate::engines::analysis_fetch::{
    FetchedAnalysisData, SingleWorkoutFetchRequest, extract_activity_load,
    fetch_single_workout_data_with_detail,
};
use crate::engines::coach_guidance::{build_alerts, build_guidance};
use crate::engines::coach_metrics::{
    derive_espe_metrics, derive_execution_metrics, derive_workout_metrics_context,
    enrich_anchors_from_activity, extract_sportinfo_anchors,
};
use crate::engines::fitness_context::FitnessContext;
use crate::engines::interval_analysis::count_work_intervals;
use crate::engines::shared::parse_activity_date;

const DEFAULT_SINGLE_RECENT_DAYS: i32 = 30;
const DEFAULT_SINGLE_RECENT_LIMIT: u32 = 50;
const SINGLE_LOOKBACK_BUFFER_DAYS: i64 = 7;
const MAX_SINGLE_LOOKBACK_DAYS: i64 = 1825;

#[derive(Debug, PartialEq, Eq)]
enum SingleTarget {
    ActivityId(String),
    Date {
        raw_date: String,
        target_date: NaiveDate,
        days_back: i32,
        limit: Option<u32>,
    },
}

fn resolve_single_target(input: &Value, today: NaiveDate) -> Result<SingleTarget, IntentError> {
    if let Some(raw_id) = input.get("activity_id").and_then(Value::as_str) {
        let trimmed = raw_id.trim();
        if !trimmed.is_empty() {
            return Ok(SingleTarget::ActivityId(trimmed.to_string()));
        }
        if input.get("date").is_none() {
            return Err(IntentError::validation(
                "Invalid field for single: activity_id must not be empty",
            ));
        }
    }

    let date = input.get("date").and_then(Value::as_str).ok_or_else(|| {
        IntentError::validation("Missing required field for single: date or activity_id")
    })?;
    let target_date = parse_date(date, "date")?;
    let age_days = (today - target_date).num_days();
    if age_days > MAX_SINGLE_LOOKBACK_DAYS {
        return Err(IntentError::validation(format!(
            "Date '{}' is more than {} days old; pass `activity_id` directly to analyze older workouts",
            date, MAX_SINGLE_LOOKBACK_DAYS
        )));
    }

    let days_back = (age_days.max(0) + SINGLE_LOOKBACK_BUFFER_DAYS) as i32;
    let limit = if days_back > DEFAULT_SINGLE_RECENT_DAYS {
        None
    } else {
        Some(DEFAULT_SINGLE_RECENT_LIMIT)
    };

    Ok(SingleTarget::Date {
        raw_date: date.to_owned(),
        target_date,
        days_back,
        limit,
    })
}

fn summary_from_activity_detail(
    activity_id: &str,
    detail: &Value,
    fallback_date: Option<&str>,
    today: NaiveDate,
) -> (ActivitySummary, String, NaiveDate) {
    let obj = detail.as_object();
    let start_date_local = obj
        .and_then(|m| m.get("start_date_local"))
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| fallback_date.map(str::to_owned))
        .unwrap_or_else(|| today.format("%Y-%m-%d").to_string());

    let target_date = parse_activity_date(&start_date_local).unwrap_or(today);
    let display_date = start_date_local
        .split('T')
        .next()
        .unwrap_or(&start_date_local)
        .to_string();

    let summary = ActivitySummary {
        id: activity_id.to_string(),
        name: obj
            .and_then(|m| m.get("name"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        start_date_local,
        moving_time: obj
            .and_then(|m| m.get("moving_time"))
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok()),
        elapsed_time: obj
            .and_then(|m| m.get("elapsed_time"))
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok()),
        distance: obj.and_then(|m| m.get("distance")).and_then(Value::as_f64),
        training_load: extract_activity_load(Some(detail)).map(|obs| obs.value.round() as i32),
    };

    (summary, display_date, target_date)
}

pub async fn analyze_single(
    input: &Value,
    client: &dyn IntervalsClient,
) -> Result<AnalyzeReport, IntentError> {
    let today = Utc::now().date_naive();
    let desc_filter = input.get("description_contains").and_then(Value::as_str);

    let (display_date, target_date, activity, prefetched_detail) =
        match resolve_single_target(input, today)? {
            SingleTarget::ActivityId(activity_id) => {
                let detail = client
                    .get_activity_details(&activity_id)
                    .await
                    .map_err(|e| {
                        IntentError::api(format!("Failed to fetch activity details: {}", e))
                    })?;
                let (summary, display_date, target_date) = summary_from_activity_detail(
                    &activity_id,
                    &detail,
                    input.get("date").and_then(Value::as_str),
                    today,
                );
                (display_date, target_date, summary, Some(detail))
            }
            SingleTarget::Date {
                raw_date,
                target_date,
                days_back,
                limit,
            } => {
                let activities = client
                    .get_recent_activities(limit, Some(days_back))
                    .await
                    .map_err(|e| IntentError::api(format!("Failed to fetch activities: {}", e)))?;

                tracing::debug!("Fetched {} activities", activities.len());
                for a in &activities {
                    tracing::debug!(
                        "Activity: id={}, name={}, date={}",
                        a.id,
                        a.name.as_deref().unwrap_or("N/A"),
                        a.start_date_local
                    );
                }

                let activity = match select_single_activity(&activities, &target_date, desc_filter)
                {
                    SingleSelection::Empty => {
                        return Ok(AnalyzeReport::SingleEmpty {
                            date: raw_date,
                            filter: desc_filter.map(str::to_owned),
                        });
                    }
                    SingleSelection::Multiple(found) => {
                        return Ok(AnalyzeReport::SingleMultiple {
                            date: raw_date,
                            filter: desc_filter.map(str::to_owned),
                            activities: found,
                        });
                    }
                    SingleSelection::Single(activity) => activity,
                };

                (raw_date, target_date, activity, None)
            }
        };

    let analysis_mode =
        SingleAnalysisMode::parse(input.get("analysis_type").and_then(Value::as_str));
    let requested = requested_metrics(input);
    let include_best = input
        .get("include_best_efforts")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let include_hist = input
        .get("include_histograms")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let fetched = fetch_single_workout_data_with_detail(
        client,
        &SingleWorkoutFetchRequest {
            activity_id: activity.id.clone(),
            include_intervals: analysis_mode.include_intervals(),
            include_streams: analysis_mode.include_streams(),
            include_best_efforts: include_best,
            include_hr_histogram: include_hist,
            include_power_histogram: include_hist,
            include_pace_histogram: include_hist,
        },
        prefetched_detail,
    )
    .await
    .map_err(|e| IntentError::api(e.to_string()))?;
    let fitness_context = FitnessContext::load(client).await;

    Ok(AnalyzeReport::Single(build_single_analysis(
        SingleAnalysisRequest {
            date: &display_date,
            target_date,
            activity: &activity,
            analysis_mode,
            requested,
            include_hist,
        },
        fetched,
        fitness_context.metrics().cloned(),
    )))
}

/// Outcome of resolving which single activity to analyze.
#[derive(Debug)]
enum SingleSelection {
    /// No activity matched the date/description filters.
    Empty,
    /// More than one activity matched; the caller must disambiguate.
    Multiple(Vec<ActivitySummary>),
    /// Exactly one activity matched.
    Single(ActivitySummary),
}

/// Pure selection: date filter plus optional case-insensitive description
/// filter, classified into empty / multiple / single. No I/O.
fn select_single_activity(
    activities: &[ActivitySummary],
    target_date: &NaiveDate,
    desc_filter: Option<&str>,
) -> SingleSelection {
    let mut matching = filter_activities_by_date(activities, target_date);

    if let Some(desc) = desc_filter {
        let desc_lower = desc.to_lowercase();
        matching.retain(|a| {
            a.name
                .as_ref()
                .is_some_and(|n| n.to_lowercase().contains(&desc_lower))
        });
        tracing::debug!(
            "After description filter '{}': {} activities remain",
            desc,
            matching.len()
        );
    }

    tracing::debug!(
        "Found {} matching activities for {}",
        matching.len(),
        target_date
    );

    match matching.len() {
        0 => SingleSelection::Empty,
        1 => SingleSelection::Single(matching[0].clone()),
        _ => SingleSelection::Multiple(matching.into_iter().cloned().collect()),
    }
}

/// Pure derivation of the display metrics (duration, distance, HR drift,
/// pace variance) from the already-fetched payload. No I/O.
fn derive_analysis_metrics(
    fetched: &FetchedAnalysisData,
    avg_hr: Option<f64>,
    avg_power: Option<f64>,
    workout_metrics: &WorkoutMetricsContext,
) -> AnalysisWorkoutMetrics {
    let workout_detail = fetched.workout_detail.as_ref();
    let obj = workout_detail.and_then(Value::as_object);
    let duration_secs = obj
        .and_then(|o| o.get("moving_time"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let distance_m = obj
        .and_then(|o| o.get("distance"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let elevation = obj
        .and_then(|o| {
            o.get("total_elevation_gain")
                .or_else(|| o.get("elevation_gain"))
        })
        .and_then(Value::as_f64)
        .unwrap_or(0.0);

    let hr_drift_from_streams = fetched.streams.as_ref().and_then(|s| {
        let hr_vec = s
            .get("heartrate")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(|v| v.as_f64()).collect::<Vec<_>>())?;
        if hr_vec.len() < 2 {
            return None;
        }
        let mid = hr_vec.len() / 2;
        let first_half_avg = hr_vec[..mid].iter().sum::<f64>() / mid as f64;
        let second_half_avg = hr_vec[mid..].iter().sum::<f64>() / (hr_vec.len() - mid) as f64;
        let avg = hr_vec.iter().sum::<f64>() / hr_vec.len() as f64;
        Some(AnalysisEngine::calculate_hr_drift(
            avg as u32,
            first_half_avg as u32,
            second_half_avg as u32,
        ))
    });

    let pace_variance = fetched.streams.as_ref().and_then(|s| {
        let paces: Vec<f32> = s
            .get("velocity_smooth")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_f64())
                    .filter(|&v| v > 0.0)
                    .map(|v| (60.0 / (v * 60.0 / 1000.0)) as f32)
                    .collect()
            })?;
        if paces.len() < 2 {
            return None;
        }
        Some(AnalysisEngine::calculate_pace_variance(&paces))
    });

    let hr_drift = hr_drift_from_streams.or_else(|| {
        workout_metrics
            .aerobic_decoupling
            .as_ref()
            .map(|d| d.decoupling_pct as f32)
    });

    AnalysisWorkoutMetrics {
        duration_minutes: (duration_secs / 60) as u32,
        distance_km: (distance_m / 1000.0) as f32,
        elevation_gain_m: elevation as f32,
        avg_hr: avg_hr.map(|v| v as u32),
        avg_power: avg_power.map(|v| v as f32),
        hr_drift_percent: hr_drift,
        pace_variance_percent: pace_variance,
        ..Default::default()
    }
}

/// Pure assembly of a [`SingleReport`] from already-fetched data: coach
/// context, derived metrics, grade, eSPE/WDRM/ETVS, alerts and guidance.
/// No I/O — fetching happens in [`analyze_single`].
/// Request-side inputs for assembling a single-activity report: what the
/// caller asked for (date, mode, requested metrics, histogram flag) and which
/// activity was selected. Fetched data and fitness context are loaded data
/// and travel as separate parameters.
#[derive(Debug)]
struct SingleAnalysisRequest<'a> {
    date: &'a str,
    target_date: NaiveDate,
    activity: &'a ActivitySummary,
    analysis_mode: SingleAnalysisMode,
    requested: Vec<String>,
    include_hist: bool,
}

fn build_single_analysis(
    request: SingleAnalysisRequest<'_>,
    mut fetched: FetchedAnalysisData,
    fitness: Option<FitnessMetrics>,
) -> SingleReport {
    let SingleAnalysisRequest {
        date,
        target_date,
        activity,
        analysis_mode,
        requested,
        include_hist,
    } = request;

    fetched.activities = vec![activity.clone()];

    let activity_id = activity.id.clone();
    let activity_name = activity
        .name
        .as_deref()
        .unwrap_or("Unknown Activity")
        .to_string();

    let mut workout_context = CoachContext::new(
        AnalysisKind::TrainingSingle,
        AnalysisWindow::new(target_date, target_date),
    );
    workout_context.audit = build_data_audit(&fetched);
    workout_context.metrics.fitness = fitness;

    let workout_detail = fetched.workout_detail.as_ref();
    let work_interval_count = fetched
        .intervals
        .as_ref()
        .and_then(Value::as_array)
        .map(|items| count_work_intervals(items));
    let avg_hr = workout_detail
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("average_heartrate"))
        .and_then(Value::as_f64);
    let avg_power = workout_detail
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("average_watts"))
        .and_then(Value::as_f64);
    let mut execution_notes = Vec::new();
    if let Some(count) = work_interval_count
        && count > 0
    {
        execution_notes.push(format!(
            "Structured session with {} detected work intervals.",
            count
        ));
    }
    if analysis_mode.include_streams() {
        if workout_context.audit.streams_available {
            execution_notes.push("Stream data available for deeper execution review.".into());
        } else {
            execution_notes.push("Stream review requested; stream data unavailable.".into());
        }
    }
    let (efficiency_factor, aerobic_decoupling) =
        derive_execution_metrics(fetched.workout_detail.as_ref(), fetched.streams.as_ref());
    let workout_metrics = derive_workout_metrics_context(
        work_interval_count,
        avg_hr,
        avg_power,
        efficiency_factor,
        aerobic_decoupling,
        execution_notes,
    );

    let analysis_metrics = derive_analysis_metrics(&fetched, avg_hr, avg_power, &workout_metrics);
    let workout_grade = AnalysisEngine::grade_workout(&analysis_metrics, None);
    workout_context.metrics.workout = Some(workout_metrics);

    let mut espe_anchors = extract_sportinfo_anchors(fetched.wellness.as_ref());
    enrich_anchors_from_activity(&mut espe_anchors, fetched.workout_detail.as_ref());
    let wdrm = crate::engines::coach_metrics::compute_wdr_metrics(
        fetched.intervals.as_ref(),
        fetched.workout_detail.as_ref(),
        espe_anchors.w_prime,
    );
    let espe_derived = derive_espe_metrics(&espe_anchors, None, None, None, None);
    workout_context.metrics.espe_anchors = Some(espe_anchors);
    workout_context.metrics.espe_derived = Some(espe_derived);
    workout_context.metrics.wdrm = Some(wdrm);

    let moving_seconds = activity.moving_time.map(f64::from).or_else(|| {
        workout_detail
            .and_then(|detail| detail.get("moving_time"))
            .and_then(|value| value.as_f64().or_else(|| value.as_i64().map(|n| n as f64)))
    });
    workout_context.metrics.etvs = crate::engines::coach_metrics::compute_etvs(
        workout_detail.and_then(|detail| detail.get("icu_zone_times")),
        moving_seconds,
    );

    workout_context.alerts = build_alerts(&workout_context.metrics);
    workout_context.guidance = build_guidance(&workout_context.metrics, &workout_context.alerts);

    SingleReport {
        date: date.to_owned(),
        activity_id,
        activity_name,
        mode: analysis_mode,
        requested,
        include_hist,
        fetched,
        context: workout_context,
        metrics: analysis_metrics,
        grade: workout_grade,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domains::coach::{DecouplingMetrics, FitnessMetrics, WorkoutMetricsContext};
    use crate::engines::analysis::WorkoutGrade;
    use chrono::NaiveDate;
    use intervals_icu_client::ActivitySummary;
    use serde_json::json;

    fn activity(id: &str, date: &str, name: Option<&str>) -> ActivitySummary {
        ActivitySummary {
            id: id.to_string(),
            name: name.map(str::to_string),
            start_date_local: date.to_string(),
            ..Default::default()
        }
    }

    fn march_first() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 3, 1).expect("valid test date")
    }

    // --- select_single_activity -------------------------------------------------

    #[test]
    fn select_returns_empty_when_no_activity_matches_date() {
        let activities = vec![activity("1", "2026-03-02", Some("Other day"))];

        let selection = select_single_activity(&activities, &march_first(), None);

        std::assert_matches!(selection, SingleSelection::Empty);
    }

    #[test]
    fn select_returns_multiple_for_several_activities_on_date() {
        let activities = vec![
            activity("1", "2026-03-01", Some("Morning Run")),
            activity("2", "2026-03-01", Some("Evening Ride")),
            activity("3", "2026-03-02", Some("Next day")),
        ];

        let selection = select_single_activity(&activities, &march_first(), None);

        match selection {
            SingleSelection::Multiple(found) => {
                assert_eq!(found.len(), 2);
                assert!(found.iter().any(|a| a.id == "1"));
                assert!(found.iter().any(|a| a.id == "2"));
            }
            other => panic!("expected Multiple, got {other:?}"),
        }
    }

    #[test]
    fn select_returns_single_when_one_activity_matches() {
        let activities = vec![
            activity("1", "2026-03-01", Some("Morning Run")),
            activity("2", "2026-03-02", Some("Next day")),
        ];

        let selection = select_single_activity(&activities, &march_first(), None);

        match selection {
            SingleSelection::Single(found) => assert_eq!(found.id, "1"),
            other => panic!("expected Single, got {other:?}"),
        }
    }

    #[test]
    fn select_applies_case_insensitive_description_filter() {
        let activities = vec![
            activity("1", "2026-03-01", Some("Easy Run")),
            activity("2", "2026-03-01", Some("Tempo Run")),
        ];

        let selection = select_single_activity(&activities, &march_first(), Some("TEMPO"));

        match selection {
            SingleSelection::Single(found) => assert_eq!(found.id, "2"),
            other => panic!("expected Single, got {other:?}"),
        }
    }

    #[test]
    fn select_returns_empty_when_description_filter_excludes_all() {
        let activities = vec![
            activity("1", "2026-03-01", Some("Easy Run")),
            activity("2", "2026-03-01", Some("Tempo Run")),
        ];

        let selection = select_single_activity(&activities, &march_first(), Some("swim"));

        std::assert_matches!(selection, SingleSelection::Empty);
    }

    #[test]
    fn select_excludes_activities_without_name_when_filter_is_set() {
        let activities = vec![
            activity("1", "2026-03-01", None),
            activity("2", "2026-03-01", Some("Tempo Run")),
        ];

        let selection = select_single_activity(&activities, &march_first(), Some("run"));

        match selection {
            SingleSelection::Single(found) => assert_eq!(found.id, "2"),
            other => panic!("expected Single, got {other:?}"),
        }
    }

    // --- derive_analysis_metrics ------------------------------------------------

    #[test]
    fn derive_metrics_converts_duration_distance_elevation() {
        let fetched = FetchedAnalysisData {
            workout_detail: Some(json!({
                "moving_time": 3600,
                "distance": 10_000.0,
                "total_elevation_gain": 50.0
            })),
            ..Default::default()
        };

        let metrics = derive_analysis_metrics(
            &fetched,
            Some(152.6),
            Some(210.7),
            &WorkoutMetricsContext::default(),
        );

        assert_eq!(metrics.duration_minutes, 60);
        assert!((metrics.distance_km - 10.0).abs() < 0.001);
        assert!((metrics.elevation_gain_m - 50.0).abs() < 0.001);
        assert_eq!(metrics.avg_hr, Some(152));
        assert!(metrics.avg_power.is_some_and(|p| (p - 210.7).abs() < 0.01));
    }

    #[test]
    fn derive_hr_drift_prefers_streams_over_decoupling() {
        let fetched = FetchedAnalysisData {
            streams: Some(json!({"heartrate": [120.0, 120.0, 130.0, 130.0]})),
            ..Default::default()
        };
        let workout_metrics = WorkoutMetricsContext {
            aerobic_decoupling: Some(DecouplingMetrics {
                decoupling_pct: 4.2,
                ..Default::default()
            }),
            ..Default::default()
        };

        let metrics = derive_analysis_metrics(&fetched, None, None, &workout_metrics);

        let drift = metrics.hr_drift_percent.expect("hr drift from streams");
        assert!((drift - 8.333).abs() < 0.01, "expected ~8.33, got {drift}");
    }

    #[test]
    fn derive_hr_drift_falls_back_to_decoupling_without_streams() {
        let workout_metrics = WorkoutMetricsContext {
            aerobic_decoupling: Some(DecouplingMetrics {
                decoupling_pct: 4.2,
                ..Default::default()
            }),
            ..Default::default()
        };

        let metrics = derive_analysis_metrics(
            &FetchedAnalysisData::default(),
            None,
            None,
            &workout_metrics,
        );

        let drift = metrics.hr_drift_percent.expect("hr drift from decoupling");
        assert!((drift - 4.2).abs() < 0.001, "expected 4.2, got {drift}");
    }

    #[test]
    fn derive_pace_variance_needs_two_positive_velocity_samples() {
        let two_samples = FetchedAnalysisData {
            streams: Some(json!({"velocity_smooth": [2.5, 5.0]})),
            ..Default::default()
        };
        let one_sample = FetchedAnalysisData {
            streams: Some(json!({"velocity_smooth": [2.5]})),
            ..Default::default()
        };

        let with_two =
            derive_analysis_metrics(&two_samples, None, None, &WorkoutMetricsContext::default());
        let with_one =
            derive_analysis_metrics(&one_sample, None, None, &WorkoutMetricsContext::default());

        let variance = with_two
            .pace_variance_percent
            .expect("pace variance from two samples");
        assert!(
            (variance - 33.333).abs() < 0.01,
            "expected ~33.33, got {variance}"
        );
        assert!(with_one.pace_variance_percent.is_none());
    }

    // --- build_single_analysis --------------------------------------------------

    fn zone_times() -> Value {
        json!([
            {"id": "Z1", "secs": 600},
            {"id": "Z2", "secs": 600},
            {"id": "Z3", "secs": 600},
            {"id": "Z4", "secs": 600},
            {"id": "Z5", "secs": 600}
        ])
    }

    #[test]
    fn build_assembles_report_with_audit_metrics_and_alerts() {
        let activity = activity("42", "2026-03-01", Some("Morning Run"));
        let activity_with_time = ActivitySummary {
            moving_time: Some(3600),
            ..activity.clone()
        };
        let fetched = FetchedAnalysisData {
            workout_detail: Some(json!({
                "moving_time": 3600,
                "distance": 10_000.0,
                "icu_zone_times": zone_times()
            })),
            ..Default::default()
        };
        let fitness = FitnessMetrics {
            tsb: Some(-25.0),
            ..Default::default()
        };

        let report = build_single_analysis(
            SingleAnalysisRequest {
                date: "2026-03-01",
                target_date: march_first(),
                activity: &activity_with_time,
                analysis_mode: SingleAnalysisMode::Summary,
                requested: Vec::new(),
                include_hist: false,
            },
            fetched,
            Some(fitness.clone()),
        );

        assert_eq!(report.date, "2026-03-01");
        assert_eq!(report.activity_id, "42");
        assert_eq!(report.activity_name, "Morning Run");
        std::assert_matches!(report.mode, SingleAnalysisMode::Summary);
        assert!(!report.include_hist);
        assert_eq!(report.fetched.activities.len(), 1);
        assert_eq!(report.fetched.activities[0].id, "42");
        assert!(!report.context.audit.streams_available);
        assert_eq!(report.context.metrics.fitness, Some(fitness));
        assert_eq!(report.metrics.duration_minutes, 60);
        assert!((report.metrics.distance_km - 10.0).abs() < 0.001);

        let etvs = report
            .context
            .metrics
            .etvs
            .as_ref()
            .expect("etvs from icu_zone_times");
        assert_eq!(etvs.activities_with_zone_data, 1);
        let coverage = etvs.coverage_ratio.expect("coverage from moving_time");
        assert!(
            (coverage - 3000.0 / 3600.0).abs() < 0.01,
            "expected ~0.833, got {coverage}"
        );

        assert!(
            report
                .context
                .alerts
                .iter()
                .any(|alert| alert.code == "deep_fatigue"),
            "TSB -25 must raise deep_fatigue alert"
        );
        assert_eq!(report.grade, WorkoutGrade::B, "no hr drift defaults to B");
    }

    #[test]
    fn build_records_stream_note_when_streams_unavailable() {
        let activity = activity("42", "2026-03-01", Some("Morning Run"));
        let fetched = FetchedAnalysisData {
            workout_detail: Some(json!({"moving_time": 1800})),
            ..Default::default()
        };

        let report = build_single_analysis(
            SingleAnalysisRequest {
                date: "2026-03-01",
                target_date: march_first(),
                activity: &activity,
                analysis_mode: SingleAnalysisMode::Streams,
                requested: Vec::new(),
                include_hist: false,
            },
            fetched,
            None,
        );

        assert!(!report.context.audit.streams_available);
        let notes = &report
            .context
            .metrics
            .workout
            .as_ref()
            .expect("workout context")
            .execution_notes;
        assert!(
            notes
                .iter()
                .any(|note| note.contains("stream data unavailable")),
            "expected unavailable-stream note, got {notes:?}"
        );
    }

    #[test]
    fn build_marks_streams_available_and_prefers_stream_hr_drift() {
        let activity = activity("42", "2026-03-01", Some("Morning Run"));
        let fetched = FetchedAnalysisData {
            workout_detail: Some(json!({"moving_time": 1800})),
            streams: Some(json!({"heartrate": [120.0, 120.0, 130.0, 130.0]})),
            ..Default::default()
        };

        let report = build_single_analysis(
            SingleAnalysisRequest {
                date: "2026-03-01",
                target_date: march_first(),
                activity: &activity,
                analysis_mode: SingleAnalysisMode::Streams,
                requested: Vec::new(),
                include_hist: false,
            },
            fetched,
            None,
        );

        assert!(report.context.audit.streams_available);
        let notes = &report
            .context
            .metrics
            .workout
            .as_ref()
            .expect("workout context")
            .execution_notes;
        assert!(
            notes
                .iter()
                .any(|note| note.contains("Stream data available")),
            "expected available-stream note, got {notes:?}"
        );
        let drift = report
            .metrics
            .hr_drift_percent
            .expect("hr drift from streams");
        assert!((drift - 8.333).abs() < 0.01, "expected ~8.33, got {drift}");
    }

    #[test]
    fn build_derives_espe_anchors_from_wellness() {
        let activity = activity("42", "2026-03-01", Some("Morning Run"));
        let fetched = FetchedAnalysisData {
            wellness: Some(json!([{"eftp": 250.0, "wPrime": 18_000.0}])),
            ..Default::default()
        };

        let report = build_single_analysis(
            SingleAnalysisRequest {
                date: "2026-03-01",
                target_date: march_first(),
                activity: &activity,
                analysis_mode: SingleAnalysisMode::Summary,
                requested: Vec::new(),
                include_hist: false,
            },
            fetched,
            None,
        );

        let anchors = report
            .context
            .metrics
            .espe_anchors
            .as_ref()
            .expect("espe anchors");
        assert!(anchors.supported);
        assert_eq!(anchors.eftp, Some(250.0));
        assert_eq!(anchors.w_prime, Some(18_000.0));
        assert!(report.context.metrics.espe_derived.is_some());
    }

    #[test]
    fn build_propagates_requested_metrics_histogram_flag_and_window() {
        let activity = activity("42", "2026-03-01", Some("Morning Run"));
        let report = build_single_analysis(
            SingleAnalysisRequest {
                date: "2026-03-01",
                target_date: march_first(),
                activity: &activity,
                analysis_mode: SingleAnalysisMode::Summary,
                requested: vec!["duration".to_string(), "zones".to_string()],
                include_hist: true,
            },
            FetchedAnalysisData::default(),
            None,
        );

        assert_eq!(report.date, "2026-03-01");
        assert_eq!(
            report.requested,
            vec!["duration".to_string(), "zones".to_string()]
        );
        assert!(report.include_hist);
        assert_eq!(report.context.meta.window_start, march_first());
        assert_eq!(report.context.meta.window_end, march_first());
    }

    #[test]
    fn resolve_single_target_computes_dynamic_lookback_and_guards_future_dates() {
        let today = march_first();
        let future = resolve_single_target(&json!({"date": "2026-03-05"}), today).unwrap();
        assert_eq!(
            future,
            SingleTarget::Date {
                raw_date: "2026-03-05".into(),
                target_date: NaiveDate::from_ymd_opt(2026, 3, 5).unwrap(),
                days_back: 7,
                limit: Some(50),
            }
        );

        let older = resolve_single_target(&json!({"date": "2025-11-01"}), today).unwrap();
        assert_eq!(
            older,
            SingleTarget::Date {
                raw_date: "2025-11-01".into(),
                target_date: NaiveDate::from_ymd_opt(2025, 11, 1).unwrap(),
                days_back: 127,
                limit: None,
            }
        );
    }

    #[test]
    fn resolve_single_target_prefers_activity_id_and_rejects_blank() {
        let today = march_first();
        let by_id = resolve_single_target(
            &json!({"activity_id": "  i42  ", "date": "2020-01-01"}),
            today,
        )
        .unwrap();
        assert_eq!(by_id, SingleTarget::ActivityId("i42".into()));

        let err = resolve_single_target(&json!({"activity_id": "   "}), today).unwrap_err();
        assert!(err.to_string().contains("activity_id"));
    }
}
