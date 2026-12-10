use crate::content::date::NA;
use crate::domains::coach::EtvsMetrics;
use crate::domains::interval_detection::{
    IntervalDetectionResult, RawStream, SessionKind, detect_intervals,
};
use crate::domains::interval_segment::SportPresentation;
use crate::engines::analysis::PeriodSummary;
use crate::engines::analysis_fetch::{
    FetchedAnalysisData, SourceFetchState, activity_load, extract_activity_load,
};
use crate::engines::interval_analysis::upstream_segment_windows;
use crate::engines::metric_streams::parse_metric_streams;
use intervals_icu_client::ActivitySummary;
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
        activities: Vec<ActivitySummary>,
    },
    Single(SingleReport),
    PeriodEmpty {
        start: String,
        end: String,
        events: Vec<intervals_icu_client::Event>,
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
}

/// Evidence used by the single-workout grade when no plan is compared.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum GradeBasis {
    HeartRateDrift(f32),
    AerobicDecoupling(f32),
    DefaultNoEvidence,
}

/// Data needed to present a period analysis.
pub struct PeriodReport {
    pub start: String,
    pub end: String,
    pub analysis_type: String,
    pub filter: Option<String>,
    pub requested: Vec<String>,
    pub fetched: crate::engines::analysis_fetch::FetchedAnalysisData,
    pub period: Vec<ActivitySummary>,
    pub previous_period: Vec<ActivitySummary>,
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

pub(crate) fn numeric_series(streams: &Value, keys: &[&str]) -> Option<Vec<f64>> {
    keys.iter().find_map(|key| {
        streams
            .get(*key)
            .and_then(Value::as_array)
            .and_then(|values| values.iter().map(Value::as_f64).collect::<Option<Vec<_>>>())
    })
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

impl SingleIntervalAnalysis {
    pub(crate) fn select(fetched: &FetchedAnalysisData) -> Self {
        let streams = fetched
            .streams
            .as_ref()
            .filter(|_| fetched.streams_state == SourceFetchState::Available);
        let reason = match streams {
            Some(streams) => match build_local_raw_stream(streams) {
                Some(raw) => {
                    let result = detect_intervals(&raw);
                    if result.session_kind != SessionKind::InsufficientData {
                        return Self::Local(result);
                    }
                    result.reasons.join(" ")
                }
                None => {
                    "elapsed timestamps are missing, invalid, or not strictly increasing".into()
                }
            },
            None => "recorded streams are unavailable".into(),
        };

        let time = streams
            .and_then(|payload| numeric_series(payload, &["time", "time_s"]))
            .filter(|time| {
                time.array_windows::<2>()
                    .all(|pair| pair[0] >= 0.0 && pair[1] > pair[0])
            });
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
                }) || time.as_ref().is_some_and(|time| {
                    !upstream_segment_windows(std::slice::from_ref(*row), time).is_empty()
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
        "tss" => {
            let sum = stats
                .activities
                .iter()
                .filter_map(|activity| {
                    stats
                        .activity_details
                        .get(&activity.id)
                        .and_then(|detail| extract_activity_load(Some(detail)))
                        .map(|obs| obs.value)
                })
                .sum::<f64>();
            (format!("{sum:.1}"), "sum of training load".into())
        }
        "intensity" => {
            let total_tss: f64 = stats
                .activities
                .iter()
                .filter_map(|activity| {
                    stats
                        .activity_details
                        .get(&activity.id)
                        .and_then(|detail| extract_activity_load(Some(detail)))
                        .map(|obs| obs.value)
                })
                .sum();
            let weeks = (stats.window_days as f64 / 7.0).max(1.0);
            let weekly_avg = total_tss / weeks;
            (
                format!("{weekly_avg:.0} TSS/wk"),
                "weekly average training load".into(),
            )
        }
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
