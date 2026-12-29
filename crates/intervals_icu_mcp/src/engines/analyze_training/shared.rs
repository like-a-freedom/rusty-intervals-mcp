use crate::content::date::NA;
use crate::domains::coach::EtvsMetrics;
use crate::domains::interval_detection::{
    IntervalDetectionResult, RawStream, SessionKind, detect_intervals,
};
use crate::domains::interval_segment::SportPresentation;
use crate::engines::analysis::PeriodSummary;
use crate::engines::analysis_fetch::{FetchedAnalysisData, SourceFetchState, activity_load};
use crate::engines::interval_analysis::upstream_segment_windows;
use crate::engines::metric_streams::parse_metric_streams;
use intervals_icu_client::{ActivityCandidate, ActivitySummary};
use serde_json::Value;
use std::collections::HashMap;

/// Transport-independent result of a training analysis.
pub enum AnalyzeReport {
    SingleEmpty {
        date: String,
        filter: Option<String>,
    },
    SingleMultiple {
        date: String,
        filter: Option<String>,
        activities: Vec<ActivityCandidate>,
    },
    Single(SingleReport),
    PeriodEmpty {
        start: String,
        end: String,
        events: Vec<intervals_icu_client::Event>,
        facts: Value,
    },
    Period(PeriodReport),
    Comparison(ComparisonReport),
}

/// Data needed to present a single-workout analysis.
pub struct SingleReport {
    pub date: String,
    pub activity_id: String,
    pub activity_name: String,
    pub mode: SingleAnalysisMode,
    pub requested: Vec<String>,
    pub include_hist: bool,
    pub fetched: crate::engines::analysis_fetch::FetchedAnalysisData,
    pub context: crate::domains::coach::CoachContext,
    pub metrics: crate::engines::analysis::WorkoutMetrics,
    pub grade: crate::engines::analysis::WorkoutGrade,
    pub(crate) intervals: Option<SingleIntervalAnalysis>,
    pub(crate) grade_basis: GradeBasis,
    pub(crate) plan_comparison: Option<Box<crate::engines::plan_comparison::PlanComparison>>,
    pub(crate) workout_evidence: Option<Box<crate::engines::analysis_fetch::WorkoutEvidence>>,
}

/// Evidence used by the single-workout grade when no plan is compared.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GradeBasis {
    HeartRateDrift(f32),
    AerobicDecoupling(f32),
    DefaultNoEvidence,
}

/// Comparison of matching power durations in two adjacent windows.
pub(crate) enum PowerComparison {
    NotRequested,
    Unavailable(String),
    Compared {
        deltas: HashMap<String, f64>,
        rotation: Option<f64>,
        statuses: HashMap<String, String>,
    },
}

/// Data needed to present a period analysis.
pub struct PeriodReport {
    pub start: String,
    pub end: String,
    pub analysis_type: String,
    pub include_sessions: bool,
    pub filter: Option<String>,
    pub requested: Vec<String>,
    pub fetched: crate::engines::analysis_fetch::FetchedAnalysisData,
    pub period: Vec<ActivitySummary>,
    pub(crate) power: PowerComparison,
    pub(crate) facts: Box<crate::engines::analysis_fetch::PeriodFacts>,
    pub events: Vec<intervals_icu_client::Event>,
    pub context: crate::domains::coach::CoachContext,
    pub snapshot: crate::engines::coach_metrics::TrendSnapshot,
    pub window: crate::domains::coach::AnalysisWindow,
    pub period_ids: Vec<String>,
    pub weekly_hrs: f64,
}

/// Data needed to present a like-for-like comparison.
pub struct ComparisonReport {
    pub later_label: String,
    pub earlier_label: String,
    pub later_stats: PeriodStats,
    pub earlier_stats: PeriodStats,
    pub comparison: crate::engines::analysis::LikeForLikeComparison,
    pub trend: crate::domains::coach::TrendMetrics,
    pub later_volume: crate::domains::coach::VolumeMetrics,
    pub later_consistency: crate::domains::coach::ConsistencyMetrics,
    pub earlier_consistency: crate::domains::coach::ConsistencyMetrics,
    pub fitness_metrics: Option<crate::domains::coach::FitnessMetrics>,
    pub guidance: crate::domains::coach::CoachGuidance,
    pub requested: Vec<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SingleAnalysisMode {
    Summary,
    Detailed,
    Intervals,
    Streams,
}

impl SingleAnalysisMode {
    pub(crate) fn parse(value: Option<&str>) -> Self {
        match value.unwrap_or("summary") {
            "detailed" => Self::Detailed,
            "intervals" => Self::Intervals,
            "streams" => Self::Streams,
            _ => Self::Summary,
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::Detailed => "detailed",
            Self::Intervals => "intervals",
            Self::Streams => "streams",
        }
    }

    pub(crate) fn include_intervals(self) -> bool {
        matches!(self, Self::Intervals)
    }

    pub(crate) fn include_streams(self) -> bool {
        matches!(self, Self::Detailed | Self::Intervals | Self::Streams)
    }

    pub(crate) fn show_execution_context(self) -> bool {
        matches!(self, Self::Detailed | Self::Streams)
    }

    pub(crate) fn show_interval_section(self) -> bool {
        matches!(self, Self::Intervals)
    }

    pub(crate) fn show_stream_section(self) -> bool {
        matches!(self, Self::Streams)
    }

    pub(crate) fn show_quality_findings(self) -> bool {
        matches!(self, Self::Detailed | Self::Streams)
    }

    pub(crate) fn show_data_availability(self) -> bool {
        matches!(self, Self::Detailed | Self::Streams)
    }

    pub(crate) fn show_detailed_breakdown(self) -> bool {
        matches!(self, Self::Detailed)
    }
}

pub(crate) fn build_local_raw_stream(streams: &Value) -> Option<RawStream> {
    let aligned = parse_metric_streams(streams)?;
    Some(RawStream {
        time_s: aligned.time_s,
        speed: aligned.speed_mps.unwrap_or_default(),
        heartrate: aligned.heartrate_bpm.unwrap_or_default(),
        power: aligned.power_w,
    })
}

/// The selected source of interval observations for a single workout.
pub(crate) enum SingleIntervalAnalysis {
    Local(IntervalDetectionResult),
    Upstream {
        intervals: Vec<Value>,
        reason: String,
    },
    Unavailable(String),
}

/// Recorded interval boundaries with explicit provenance and an elapsed-time basis.
pub(crate) fn interval_facts(
    selection: Option<&SingleIntervalAnalysis>,
    fetched: &FetchedAnalysisData,
) -> Vec<Value> {
    match selection {
        Some(SingleIntervalAnalysis::Local(result)) => {
            let (efforts, recoveries, kind) = result
                .fartlek_series
                .as_ref()
                .map(|series| {
                    (
                        &series.effort_segments,
                        &series.recovery_segments,
                        "local_fartlek",
                    )
                })
                .unwrap_or((
                    &result.work_segments,
                    &result.recovery_segments,
                    "local_structured",
                ));
            efforts.iter().map(|segment|(segment,"work")).chain(recoveries.iter().map(|segment|(segment,"recovery")))
                .take(100).map(|(segment,role)|serde_json::json!({"role":role,"source":kind,
                    "start_s":segment.range.start,"end_s":segment.range.end,"time_basis":"elapsed_recording_seconds",
                    "execution_confirmed":false})).collect()
        }
        Some(SingleIntervalAnalysis::Upstream { intervals, .. }) => {
            let streams = fetched.streams.as_ref().and_then(parse_metric_streams);
            intervals.iter().take(100).map(|interval| {
                let window = streams.as_ref().and_then(|streams|
                    upstream_segment_windows(std::slice::from_ref(interval),&streams.time_s).first().copied());
                serde_json::json!({"role":interval["type"],"source":"intervals_icu",
                    "start_index":interval["start_index"],"end_index":interval["end_index"],
                    "start_s":window.map(|w|w.range.start),"end_s":window.map(|w|w.range.end),
                    "time_basis":if window.is_some(){"elapsed_recording_seconds"}else{"sample_indices_only"},
                    "execution_confirmed":false})
            }).collect()
        }
        _ => Vec::new(),
    }
}

impl SingleIntervalAnalysis {
    pub(crate) fn select(fetched: &FetchedAnalysisData) -> Self {
        let streams = fetched
            .streams
            .as_ref()
            .filter(|_| fetched.streams_state == SourceFetchState::Available);
        let raw = streams.and_then(build_local_raw_stream);
        let reason = match &raw {
            Some(raw) => {
                let result = detect_intervals(raw);
                if result.session_kind != SessionKind::InsufficientData {
                    return Self::Local(result);
                }
                result.reasons.join(" ")
            }
            None if streams.is_some() => {
                "elapsed timestamps are missing, invalid, or not strictly increasing".into()
            }
            None => "recorded streams are unavailable".into(),
        };

        let intervals = fetched
            .intervals
            .as_ref()
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|row| {
                ["moving_time", "elapsed_time"].iter().any(|key| {
                    row.get(*key)
                        .and_then(Value::as_f64)
                        .is_some_and(|duration| duration > 0.0)
                }) || raw.as_ref().is_some_and(|raw| {
                    !upstream_segment_windows(std::slice::from_ref(*row), &raw.time_s).is_empty()
                })
            })
            .cloned()
            .collect::<Vec<_>>();
        if intervals.is_empty() {
            Self::Unavailable(reason)
        } else {
            Self::Upstream { intervals, reason }
        }
    }

    pub(crate) fn work_count(&self) -> Option<usize> {
        match self {
            Self::Local(result) if result.session_kind == SessionKind::StructuredIntervals => {
                Some(result.work_segments.len())
            }
            _ => None,
        }
    }
}

pub(crate) fn sport_presentation(workout_detail: Option<&Value>) -> SportPresentation {
    let type_val = workout_detail
        .and_then(Value::as_object)
        .and_then(|obj| obj.get("type"))
        .and_then(Value::as_str);

    match type_val {
        Some("Run" | "TrailRun" | "VirtualRun" | "Walk" | "Hike") => SportPresentation::Pace,
        Some("Ride" | "VirtualRide" | "MountainBikeRide" | "GravelRide" | "EBikeRide") => {
            SportPresentation::Speed
        }
        _ => SportPresentation::Unknown,
    }
}

/// Aggregated data for one side of a comparison.
pub struct PeriodStats {
    pub(crate) facts: Option<crate::engines::analysis_fetch::PeriodFacts>,
    pub snapshot: crate::engines::coach_metrics::TrendSnapshot,
    pub window_days: i64,
    pub activities: Vec<ActivitySummary>,
    pub activity_details: HashMap<String, Value>,
    pub planned_count: usize,
    pub etvs: Option<EtvsMetrics>,
}

pub(crate) fn build_period_summary(stats: &PeriodStats) -> PeriodSummary {
    let total_tss: f32 = stats
        .activities
        .iter()
        .filter_map(|activity| {
            let detail = stats.activity_details.get(&activity.id);
            activity_load(activity, detail).map(|obs| obs.value as f32)
        })
        .sum::<f32>();

    let total_time_hours = stats.snapshot.total_time_secs as f32 / 3600.0;
    let weeks = (stats.window_days.max(1) as f32 / 7.0).max(1.0);

    PeriodSummary {
        workout_count: stats.snapshot.activity_count as u32,
        total_time_hours,
        total_distance_km: stats.snapshot.total_distance_m as f32 / 1000.0,
        total_elevation_m: stats.snapshot.total_elevation_m as f32,
        avg_weekly_hours: total_time_hours / weeks,
        total_tss,
        avg_tss_per_week: total_tss / weeks,
    }
}

pub(crate) fn matches_workout_type(activity: &ActivitySummary, filter: &str) -> bool {
    let Some(name) = activity.name.as_ref() else {
        return false;
    };
    let name = name.to_lowercase();
    match filter.to_lowercase().as_str() {
        "intervals" => name.contains("interval"),
        "tempo" => name.contains("tempo"),
        "long_run" | "long run" => name.contains("long"),
        other => name.contains(other),
    }
}

pub(crate) fn complete_period_load(stats: &PeriodStats) -> Option<f64> {
    stats.activities.iter().try_fold(0.0, |sum, activity| {
        activity_load(activity, stats.activity_details.get(&activity.id))
            .map(|load| sum + load.value)
    })
}

pub(crate) fn requested_metric_value(metric: &str, stats: &PeriodStats) -> (String, String) {
    match metric {
        "volume" => (
            format!("{:.1} h", stats.snapshot.total_time_secs as f64 / 3600.0),
            "derived from total moving time".into(),
        ),
        "pace" => {
            if stats.snapshot.total_distance_m > 0.0 && stats.snapshot.total_time_secs > 0 {
                let secs_per_km = stats.snapshot.total_time_secs as f64
                    / (stats.snapshot.total_distance_m / 1000.0);
                let rounded = secs_per_km.round() as i64;
                (
                    format!("{}:{:02} /km", rounded / 60, rounded % 60),
                    "derived".into(),
                )
            } else {
                (NA.into(), "distance/time unavailable".into())
            }
        }
        "hr" => {
            let values = stats
                .activities
                .iter()
                .filter_map(|activity| {
                    stats
                        .activity_details
                        .get(&activity.id)
                        .and_then(|detail| detail.get("average_heartrate"))
                        .and_then(|value| value.as_f64())
                })
                .collect::<Vec<_>>();
            if values.is_empty() {
                (NA.into(), "average HR unavailable".into())
            } else {
                let avg = values.iter().sum::<f64>() / values.len() as f64;
                (
                    format!("{avg:.0} bpm"),
                    "average of activity HR values".into(),
                )
            }
        }
        "tss" => complete_period_load(stats)
            .map(|total| {
                (
                    format!("{total:.1}"),
                    "sum of recorded training load".into(),
                )
            })
            .unwrap_or_else(|| {
                (
                    NA.into(),
                    "training load unavailable for some recorded sessions".into(),
                )
            }),
        "intensity" => complete_period_load(stats)
            .map(|total| {
                let weeks = (stats.window_days as f64 / 7.0).max(1.0);
                (
                    format!("{:.0} TSS/wk", total / weeks),
                    "weekly average recorded training load".into(),
                )
            })
            .unwrap_or_else(|| {
                (
                    NA.into(),
                    "training load unavailable for some recorded sessions".into(),
                )
            }),
        "zones" => {
            let mut zone_totals: HashMap<String, i64> = HashMap::new();
            for activity in &stats.activities {
                if let Some(detail) = stats.activity_details.get(&activity.id)
                    && let Some(zone_times) =
                        detail.get("icu_zone_times").and_then(|v| v.as_array())
                {
                    for zt in zone_times {
                        if let (Some(id), Some(secs)) = (
                            zt.get("id").and_then(|v| v.as_str()),
                            zt.get("secs").and_then(|v| v.as_i64()),
                        ) {
                            *zone_totals.entry(id.to_string()).or_default() += secs;
                        }
                    }
                }
            }
            if zone_totals.is_empty() {
                (NA.into(), "zone times unavailable".into())
            } else {
                let mut sorted: Vec<_> = zone_totals.into_iter().collect();
                sorted.sort_by(|a, b| a.0.cmp(&b.0));
                let parts: Vec<String> = sorted
                    .iter()
                    .map(|(id, secs)| {
                        let mins = *secs as f64 / 60.0;
                        format!("{}: {:.0}m", id, mins)
                    })
                    .collect();
                (parts.join(", "), "aggregated from icu_zone_times".into())
            }
        }
        "etvs" => stats
            .etvs
            .as_ref()
            .map(|metrics| {
                let coverage = metrics
                    .coverage_ratio
                    .map(|ratio| format!("{:.1}%", ratio * 100.0))
                    .unwrap_or_else(|| "unknown".into());
                (
                    format!("{:.1} weighted min", metrics.score_weighted_minutes),
                    format!(
                        "{} coverage ({}/{} activities)",
                        coverage, metrics.activities_with_zone_data, metrics.activities_total,
                    ),
                )
            })
            .unwrap_or_else(|| (NA.into(), "zone times unavailable".into())),
        other => (NA.into(), format!("metric '{}' not yet modeled", other)),
    }
}

pub(crate) fn requested_metric_label(metric: &str) -> String {
    match metric {
        "hr" => "HR".to_string(),
        "tss" => "TSS".to_string(),
        "pace" => "Pace".to_string(),
        "volume" => "Volume".to_string(),
        "zones" => "Zones".to_string(),
        "intensity" => "Intensity".to_string(),
        "etvs" => "ETVS".to_string(),
        other => other.replace('_', " ").to_uppercase(),
    }
}

pub fn requested_metrics(input: &Value) -> Vec<String> {
    input
        .get("metrics")
        .and_then(Value::as_array)
        .map_or_default(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_lowercase)
                .collect::<Vec<_>>()
        })
}
