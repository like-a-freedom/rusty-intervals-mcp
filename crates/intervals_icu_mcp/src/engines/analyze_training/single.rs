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
    FetchedAnalysisData, SingleWorkoutFetchRequest, extract_activity_load, fetch_plan_match,
    fetch_single_workout_data_with_detail, fetch_workout_evidence,
};
use crate::engines::coach_guidance::{build_alerts, build_guidance};
use crate::engines::coach_metrics::{
    derive_espe_metrics, derive_execution_metrics, derive_workout_metrics_context,
    enrich_anchors_from_activity, extract_sportinfo_anchors,
};
use crate::engines::fitness_context::FitnessContext;
use crate::engines::metric_streams::parse_metric_streams;
use crate::engines::plan_comparison;
use crate::engines::shared::parse_activity_date;

const MAX_SINGLE_LOOKBACK_DAYS: i64 = 1825;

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
    let (date, target_date, activity, prefetched_detail) =
        match resolve_single_activity(input, client).await? {
            SingleActivityResolution::Selected {
                date,
                target_date,
                activity,
                prefetched_detail,
            } => (date, target_date, activity, prefetched_detail),
            SingleActivityResolution::Unresolved(report) => return Ok(*report),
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

    let mut report = build_single_analysis(
        SingleAnalysisRequest {
            date: &date,
            target_date,
            activity: &activity,
            analysis_mode,
            requested,
            include_hist,
        },
        fetched,
        fitness_context.metrics().cloned(),
    );
    if analysis_mode == SingleAnalysisMode::Detailed
        && let Some(detail) = report.fetched.workout_detail.as_ref()
    {
        report.workout_evidence = fetch_workout_evidence(client, &activity.id, detail)
            .await
            .map(Box::new);
    }
    if input.get("compare_with_plan").and_then(Value::as_bool) == Some(true) {
        let matching = fetch_plan_match(
            client,
            report.fetched.workout_detail.as_ref(),
            Some(target_date),
            false,
            input
                .get("planned_event_id")
                .and_then(Value::as_i64)
                .and_then(|id| i32::try_from(id).ok()),
        )
        .await;
        let comparison_intervals;
        let intervals = if let Some(intervals) = &report.intervals {
            intervals
        } else {
            comparison_intervals = SingleIntervalAnalysis::select(&report.fetched);
            &comparison_intervals
        };
        report.plan_comparison = Some(Box::new(plan_comparison::compare(
            matching,
            Some(intervals),
            report.fetched.streams.as_ref(),
        )));
    }
    Ok(AnalyzeReport::Single(report))
}

/// Shared activity selection for summary and stream-window reads.
pub(crate) enum SingleActivityResolution {
    Selected {
        date: String,
        target_date: NaiveDate,
        activity: ActivitySummary,
        prefetched_detail: Option<Value>,
    },
    Unresolved(Box<AnalyzeReport>),
}

pub(crate) async fn resolve_single_activity(
    input: &Value,
    client: &dyn IntervalsClient,
) -> Result<SingleActivityResolution, IntentError> {
    if let Some(id) = input.get("activity_id") {
        if input.get("date").is_some() || input.get("description_contains").is_some() {
            return Err(IntentError::validation(
                "Use activity_id alone, or date with an optional description_contains filter.",
            ));
        }
        let id = id.as_str().filter(|id| !id.is_empty()).ok_or_else(|| {
            IntentError::validation("Supply one recorded activity ID as a string.")
        })?;
        intervals_icu_client::utils::validate_single_activity_id(id).map_err(|_| {
            IntentError::validation(
                "Supply one recorded activity ID from this athlete's activity list.",
            )
        })?;
        match client.get_athlete_activity(id).await {
            Ok(Some(activity)) => {
                let target_date =
                    parse_activity_date(&activity.start_date_local).ok_or_else(|| {
                        IntentError::api("The selected activity has no usable local start date.")
                    })?;
                return Ok(SingleActivityResolution::Selected {
                    date: target_date.to_string(),
                    target_date,
                    activity,
                    prefetched_detail: None,
                });
            }
            Ok(None) => {
                return Err(IntentError::validation(
                    "No matching activity for this athlete. Use analyze_training with a date to list candidates.",
                ));
            }
            Err(intervals_icu_client::IntervalsError::Config(
                intervals_icu_client::ConfigError::Unsupported { .. },
            )) => {
                let detail = client.get_activity_details(id).await.map_err(|e| {
                    IntentError::api(format!("Failed to fetch activity details: {}", e))
                })?;
                let (activity, date, target_date) =
                    summary_from_activity_detail(id, &detail, None, Utc::now().date_naive());
                return Ok(SingleActivityResolution::Selected {
                    date,
                    target_date,
                    activity,
                    prefetched_detail: Some(detail),
                });
            }
            Err(intervals_icu_client::IntervalsError::Validation(_)) => {
                return Err(IntentError::validation(
                    "Supply one recorded activity ID from this athlete's activity list.",
                ));
            }
            Err(_) => {
                return Err(IntentError::api(
                    "The requested activity could not be resolved for this athlete.",
                ));
            }
        }
    }
    let date = input
        .get("date")
        .and_then(Value::as_str)
        .ok_or_else(|| IntentError::validation("Missing required field for single: date"))?;
    let desc_filter = input.get("description_contains").and_then(Value::as_str);

    let target_date = parse_date(date, "date")?;
    let age_days = (Utc::now().date_naive() - target_date).num_days();
    if age_days > MAX_SINGLE_LOOKBACK_DAYS {
        return Err(IntentError::validation(format!(
            "Date '{}' is more than {} days old; pass `activity_id` directly to analyze older workouts",
            date, MAX_SINGLE_LOOKBACK_DAYS
        )));
    }

    let candidates = client
        .get_activity_candidates(target_date)
        .await
        .map_err(|e| IntentError::api(format!("Failed to fetch activities: {}", e)))?;
    let activities: Vec<_> = candidates
        .iter()
        .map(|candidate| candidate.summary.clone())
        .collect();

    tracing::debug!("Fetched {} activities", activities.len());
    for a in &activities {
        tracing::debug!(
            "Activity: id={}, name={}, date={}",
            a.id,
            crate::safe_log_text::free_text(a.name.as_deref().unwrap_or("N/A")),
            a.start_date_local
        );
    }

    Ok(
        match select_single_activity(&activities, &target_date, desc_filter) {
            SingleSelection::Empty => {
                SingleActivityResolution::Unresolved(Box::new(AnalyzeReport::SingleEmpty {
                    date: date.to_owned(),
                    filter: desc_filter.map(str::to_owned),
                }))
            }
            SingleSelection::Multiple(found) => {
                let ids: std::collections::HashSet<_> =
                    found.iter().map(|activity| &activity.id).collect();
                SingleActivityResolution::Unresolved(Box::new(AnalyzeReport::SingleMultiple {
                    date: date.to_owned(),
                    filter: desc_filter.map(str::to_owned),
                    activities: candidates
                        .into_iter()
                        .filter(|candidate| ids.contains(&candidate.summary.id))
                        .collect(),
                }))
            }
            SingleSelection::Single(activity) => SingleActivityResolution::Selected {
                date: date.to_owned(),
                target_date,
                activity,
                prefetched_detail: None,
            },
        },
    )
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
            crate::safe_log_text::free_text(desc),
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

/// Compare valid HR samples within the two halves of recorded elapsed time.
fn recorded_hr_drift(streams: &Value) -> Option<f32> {
    let aligned = parse_metric_streams(streams)?;
    let hr = aligned.heartrate_bpm?;
    let first = *aligned.time_s.first()?;
    let last = *aligned.time_s.last()?;
    let midpoint = first + (last - first) / 2.0;
    let mid = aligned.time_s.partition_point(|&time| time < midpoint);
    let valid_mean = |samples: &[f64]| {
        let (sum, count) = samples
            .iter()
            .filter(|value| value.is_finite())
            .fold((0.0, 0), |(sum, count), value| (sum + value, count + 1));
        (count > 0).then(|| sum / f64::from(count))
    };
    let first_half = valid_mean(&hr[..mid])?;
    let second_half = valid_mean(&hr[mid..])?;
    Some(((second_half - first_half) / first_half * 100.0) as f32)
}

/// Pure derivation of the display metrics (duration, distance, HR drift,
/// pace variance) from the already-fetched payload. No I/O.
fn derive_analysis_metrics(
    fetched: &FetchedAnalysisData,
    avg_hr: Option<f64>,
    avg_power: Option<f64>,
    workout_metrics: &WorkoutMetricsContext,
) -> (AnalysisWorkoutMetrics, GradeBasis) {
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

    let hr_drift_from_streams = fetched.streams.as_ref().and_then(recorded_hr_drift);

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

    let (hr_drift, grade_basis) = if let Some(drift) = hr_drift_from_streams {
        (Some(drift), GradeBasis::HeartRateDrift(drift))
    } else if let Some(decoupling) = &workout_metrics.aerobic_decoupling {
        let proxy = decoupling.decoupling_pct as f32;
        (Some(proxy), GradeBasis::AerobicDecoupling(proxy))
    } else {
        (None, GradeBasis::DefaultNoEvidence)
    };

    (
        AnalysisWorkoutMetrics {
            duration_minutes: (duration_secs / 60) as u32,
            distance_km: (distance_m / 1000.0) as f32,
            elevation_gain_m: elevation as f32,
            avg_hr: avg_hr.map(|v| v as u32),
            avg_power: avg_power.map(|v| v as f32),
            hr_drift_percent: hr_drift,
            pace_variance_percent: pace_variance,
            ..Default::default()
        },
        grade_basis,
    )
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
    let intervals = analysis_mode
        .show_interval_section()
        .then(|| SingleIntervalAnalysis::select(&fetched));
    let work_interval_count = intervals
        .as_ref()
        .and_then(SingleIntervalAnalysis::work_count);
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

    let (analysis_metrics, grade_basis) =
        derive_analysis_metrics(&fetched, avg_hr, avg_power, &workout_metrics);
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

    if analysis_mode.show_interval_section() {
        match intervals.as_ref() {
            Some(SingleIntervalAnalysis::Upstream { .. }) => workout_context.guidance.next_actions.push(
                "Treat Intervals.icu boundaries as reference only. Use aligned recorded speed or power to verify individual efforts.".into(),
            ),
            Some(SingleIntervalAnalysis::Unavailable(_)) => workout_context.guidance.next_actions.push(
                "Ask for the elapsed time and recorded speed or power around the main set to verify repetitions.".into(),
            ),
            Some(SingleIntervalAnalysis::Local(result)) if result.fartlek_series.is_some() => {
                workout_context.guidance.suggestions.push(
                    "Compare the observed surges and recoveries without assuming they matched a planned set.".into(),
                );
            }
            _ => {}
        }
    }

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
        grade_basis,
        intervals,
        plan_comparison: None,
        workout_evidence: None,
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

        let (metrics, _) = derive_analysis_metrics(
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
            streams: Some(json!({"time": [0, 1, 2, 3], "heartrate": [120.0, 120.0, 130.0, 130.0]})),
            ..Default::default()
        };
        let workout_metrics = WorkoutMetricsContext {
            aerobic_decoupling: Some(DecouplingMetrics {
                decoupling_pct: 4.2,
                ..Default::default()
            }),
            ..Default::default()
        };

        let (metrics, basis) = derive_analysis_metrics(&fetched, None, None, &workout_metrics);

        let drift = metrics.hr_drift_percent.expect("hr drift from streams");
        assert_eq!(basis, GradeBasis::HeartRateDrift(drift));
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

        let (metrics, basis) = derive_analysis_metrics(
            &FetchedAnalysisData::default(),
            None,
            None,
            &workout_metrics,
        );

        let drift = metrics.hr_drift_percent.expect("hr drift from decoupling");
        assert_eq!(basis, GradeBasis::AerobicDecoupling(drift));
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

        let (with_two, _) =
            derive_analysis_metrics(&two_samples, None, None, &WorkoutMetricsContext::default());
        let (with_one, _) =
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
            streams: Some(json!({"time": [0, 1, 2, 3], "heartrate": [120.0, 120.0, 130.0, 130.0]})),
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

    #[tokio::test]
    async fn resolve_single_activity_rejects_mixed_selectors_and_blank_activity_id() {
        let client = crate::test_support::mock::MockIntervalsClient::builder();
        let mixed = resolve_single_activity(
            &json!({"activity_id": "i42", "date": "2020-01-01"}),
            &client,
        )
        .await;
        assert!(mixed.is_err());

        let blank = resolve_single_activity(&json!({"activity_id": "   "}), &client).await;
        assert!(blank.is_err());
    }
}
