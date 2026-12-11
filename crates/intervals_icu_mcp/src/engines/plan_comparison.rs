use serde::Serialize;
use serde_json::Value;

use crate::domains::interval_detection::SessionKind;
use crate::domains::interval_segment::{SegmentRole, SegmentWindow};
use crate::engines::analyze_training::shared::SingleIntervalAnalysis;
use crate::engines::interval_segment_metrics::enrich_segments;
use crate::engines::metric_streams::parse_metric_streams;

#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub(crate) enum PlanMatch {
    Paired {
        event: PlanEvent,
        #[serde(skip)]
        workout: Option<Value>,
    },
    Selected {
        event: PlanEvent,
        #[serde(skip)]
        workout: Option<Value>,
    },
    Inferred {
        candidate: PlanEvent,
    },
    Ambiguous {
        candidates: Vec<PlanEvent>,
        candidate_count: usize,
    },
    Missing {
        #[serde(skip_serializing_if = "Option::is_none")]
        event_id: Option<String>,
    },
    Unavailable {
        #[serde(skip_serializing_if = "Option::is_none")]
        event_id: Option<String>,
        #[serde(skip)]
        athlete_selected: bool,
    },
}

impl PlanMatch {
    pub(crate) fn missing() -> Self {
        Self::Missing { event_id: None }
    }

    pub(crate) fn unavailable() -> Self {
        Self::Unavailable {
            event_id: None,
            athlete_selected: false,
        }
    }
}

#[derive(Debug, Serialize)]
pub(crate) struct PlanEvent {
    pub id: String,
    pub name: String,
    pub local_start: String,
}

#[derive(Serialize)]
pub(crate) struct PlanComparison {
    pub matching: PlanMatch,
    pub coverage: ComparisonCoverage,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub planned_set: Option<PlannedSet>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boundary_source: Option<BoundarySource>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub observed_efforts: Vec<ObservedEffort>,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ComparisonCoverage {
    TargetsUnavailable,
    EffortsUnmatched,
    TargetCheckedByOrder,
    Partial,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BoundarySource {
    LocalStructured,
    LocalObserved,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
pub(crate) enum TargetUnit {
    #[serde(rename = "s/km")]
    Pace,
    #[serde(rename = "W")]
    Power,
}

impl TargetUnit {
    pub(crate) fn symbol(self) -> &'static str {
        match self {
            Self::Pace => "s/km",
            Self::Power => "W",
        }
    }
}

#[derive(Serialize)]
pub(crate) struct PlannedSet {
    pub repetitions: u64,
    pub effort_duration_s: f64,
    pub recovery_duration_s: f64,
    pub target: Target,
}

#[derive(Serialize)]
pub(crate) struct Target {
    pub unit: TargetUnit,
    pub min: f64,
    pub max: f64,
}

#[derive(Serialize)]
pub(crate) struct ObservedEffort {
    pub start_s: f64,
    pub duration_s: f64,
    pub recorded_pace_s_per_km: Option<f64>,
    pub recorded_power_w: Option<f64>,
    pub speed_coverage: Option<f64>,
    pub power_coverage: Option<f64>,
    /// Ordinal association is available only for equal-sized, structured sets.
    pub planned_effort: Option<usize>,
    pub in_target_range: Option<bool>,
}

fn positive(value: &Value) -> Option<f64> {
    value.as_f64().filter(|v| v.is_finite() && *v > 0.0)
}

fn target(step: &Value, metric: &str) -> Option<Target> {
    let value = step.get(metric)?;
    let unit = match value["units"].as_str()? {
        "secs/km" if metric == "pace" => TargetUnit::Pace,
        "watts" | "W" | "w" if metric == "power" => TargetUnit::Power,
        _ => return None,
    };
    let (a, b) = if let Some(exact) = positive(&value["value"]) {
        (exact, exact)
    } else {
        (positive(&value["start"])?, positive(&value["end"])?)
    };
    Some(Target {
        unit,
        min: a.min(b),
        max: a.max(b),
    })
}

fn repeat_set(doc: &Value) -> Option<PlannedSet> {
    let steps = doc["steps"].as_array()?;
    let mut groups = steps
        .iter()
        .filter(|step| step.get("reps").is_some() || step.get("steps").is_some());
    let group = groups.next()?;
    if groups.next().is_some() {
        return None;
    }
    let reps = group["reps"].as_u64().filter(|v| (2..=100).contains(v))?;
    let [work, recovery] = group["steps"].as_array()?.as_slice() else {
        return None;
    };
    // A distance-based step's duration in workout_doc can be an estimate.
    if positive(&work["distance"]).is_some() || positive(&recovery["distance"]).is_some() {
        return None;
    }
    let target = ["pace", "power"].into_iter().find_map(|metric| {
        let effort = target(work, metric)?;
        let easy = target(recovery, metric)?;
        let distinct = match effort.unit {
            TargetUnit::Pace => effort.max < easy.min,
            TargetUnit::Power => effort.min > easy.max,
        };
        distinct.then_some(effort)
    })?;
    Some(PlannedSet {
        repetitions: reps,
        effort_duration_s: positive(&work["duration"])?,
        recovery_duration_s: positive(&recovery["duration"])?,
        target,
    })
}

pub(crate) fn compare(
    matching: PlanMatch,
    intervals: Option<&SingleIntervalAnalysis>,
    streams: Option<&Value>,
) -> PlanComparison {
    let planned_set = match &matching {
        PlanMatch::Paired {
            workout: Some(doc), ..
        }
        | PlanMatch::Selected {
            workout: Some(doc), ..
        } => repeat_set(doc),
        _ => None,
    };
    let (work, boundary_source) = match intervals {
        Some(SingleIntervalAnalysis::Local(local))
            if local.session_kind == SessionKind::StructuredIntervals =>
        {
            (
                local.work_segments.as_slice(),
                Some(BoundarySource::LocalStructured),
            )
        }
        Some(SingleIntervalAnalysis::Local(local)) if local.fartlek_series.is_some() => (
            local
                .fartlek_series
                .as_ref()
                .map_or(&[][..], |v| v.effort_segments.as_slice()),
            Some(BoundarySource::LocalObserved),
        ),
        _ => (&[][..], None),
    };
    let by_order = boundary_source == Some(BoundarySource::LocalStructured)
        && planned_set.as_ref().is_some_and(|plan| {
            let tolerance_s = (plan.effort_duration_s * 0.2).max(5.0);
            plan.repetitions == work.len() as u64
                && work.iter().all(|effort| {
                    let observed_s = effort.range.end - effort.range.start;
                    (observed_s - plan.effort_duration_s).abs() <= tolerance_s
                })
        });
    let streams = streams.and_then(parse_metric_streams);
    let observed_efforts = if let Some(streams) = streams {
        let windows: Vec<_> = work
            .iter()
            .map(|effort| SegmentWindow {
                role: SegmentRole::Work,
                range: effort.range,
            })
            .collect();
        enrich_segments(&streams, &windows)
            .into_iter()
            .enumerate()
            .map(|(index, effort)| {
                let m = effort.metrics;
                let pace = m.avg_speed_mps.filter(|v| *v > 0.0).map(|v| 1000.0 / v);
                let in_target_range = planned_set.as_ref().filter(|_| by_order).and_then(|plan| {
                    let observed = if plan.target.unit == TargetUnit::Pace {
                        pace
                    } else {
                        m.avg_power_w
                    }?;
                    Some((plan.target.min..=plan.target.max).contains(&observed))
                });
                ObservedEffort {
                    start_s: effort.window.range.start,
                    duration_s: m.duration_s,
                    recorded_pace_s_per_km: pace,
                    recorded_power_w: m.avg_power_w,
                    speed_coverage: streams.speed_mps.as_ref().map(|_| m.speed_coverage.ratio),
                    power_coverage: streams.power_w.as_ref().map(|_| m.power_coverage.ratio),
                    planned_effort: by_order.then_some(index + 1),
                    in_target_range,
                }
            })
            .collect::<Vec<_>>()
    } else {
        work.iter()
            .enumerate()
            .map(|(index, effort)| ObservedEffort {
                start_s: effort.range.start,
                duration_s: effort.range.end - effort.range.start,
                recorded_pace_s_per_km: None,
                recorded_power_w: None,
                speed_coverage: None,
                power_coverage: None,
                planned_effort: by_order.then_some(index + 1),
                in_target_range: None,
            })
            .collect()
    };
    let coverage = if planned_set.is_none() {
        ComparisonCoverage::TargetsUnavailable
    } else if !by_order || observed_efforts.is_empty() {
        ComparisonCoverage::EffortsUnmatched
    } else if observed_efforts
        .iter()
        .all(|effort| effort.in_target_range.is_some())
    {
        ComparisonCoverage::TargetCheckedByOrder
    } else {
        ComparisonCoverage::Partial
    };
    PlanComparison {
        matching,
        coverage,
        planned_set,
        boundary_source,
        observed_efforts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domains::interval_detection::{RawStream, detect_intervals};

    #[test]
    fn known_efforts_survive_missing_metric_samples() {
        let local = SingleIntervalAnalysis::Local(detect_intervals(&RawStream {
            time_s: (0..2399).map(f64::from).collect(),
            speed: (0..2399)
                .map(|t| {
                    if [600, 840, 1080, 1320]
                        .iter()
                        .any(|&start| (start..start + 120).contains(&t))
                    {
                        4.0
                    } else {
                        2.4
                    }
                })
                .collect(),
            heartrate: Vec::new(),
            power: None,
        }));
        let evidence = compare(PlanMatch::missing(), Some(&local), None);
        let effort_bounds: Vec<_> = evidence
            .observed_efforts
            .iter()
            .map(|work| (work.start_s, work.duration_s))
            .collect();
        assert_eq!(
            effort_bounds,
            [
                (600.0, 120.0),
                (840.0, 120.0),
                (1080.0, 120.0),
                (1320.0, 120.0)
            ]
        );
        assert!(evidence.observed_efforts.iter().all(|work|
            work.recorded_pace_s_per_km.is_none() && work.in_target_range.is_none()
        ));
    }
}
