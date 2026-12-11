use chrono::NaiveDate;
use intervals_icu_client::{Event, EventCategory, IntervalsClient};
use serde::Serialize;
use serde_json::Value;

use crate::domains::interval_detection::SessionKind;
use crate::domains::interval_segment::{SegmentRole, SegmentWindow};
use crate::engines::analyze_training::shared::SingleIntervalAnalysis;
use crate::engines::interval_segment_metrics::enrich_segments;
use crate::engines::metric_streams::parse_metric_streams;
use crate::engines::shared::parse_activity_date;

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
    Missing,
    Unavailable,
}

#[derive(Debug, Serialize)]
pub(crate) struct PlanEvent {
    pub id: String,
    pub name: String,
    pub local_start: String,
}

fn positive_event_id(value: &Value) -> Option<String> {
    let n = value.as_i64().or_else(|| value.as_str()?.parse().ok())?;
    (n > 0 && n <= i64::from(i32::MAX)).then(|| n.to_string())
}

pub(crate) async fn lookup(
    client: &dyn IntervalsClient,
    activity: Option<&Value>,
    day: Option<NaiveDate>,
    race: bool,
    selected_event_id: Option<i32>,
) -> PlanMatch {
    if let Some(id) = selected_event_id {
        return match day {
            Some(day) => lookup_event(client, id.to_string(), Some(day)).await,
            None => PlanMatch::Unavailable,
        };
    }
    if let Some(value) = activity.and_then(|activity| activity.get("paired_event_id"))
        && !value.is_null()
    {
        let Some(id) = positive_event_id(value) else {
            return PlanMatch::Unavailable;
        };
        return lookup_event(client, id, None).await;
    }

    let Some(day) = day else {
        return PlanMatch::Unavailable;
    };
    let Ok(events) = client.get_events_on(day).await else {
        return PlanMatch::Unavailable;
    };
    let expected_category = |event: &Event| {
        if race {
            matches!(
                event.category,
                EventCategory::RaceA | EventCategory::RaceB | EventCategory::RaceC
            )
        } else {
            event.category == EventCategory::Workout
        }
    };
    let mut ids = std::collections::HashSet::new();
    let mut candidates: Vec<_> = events
        .into_iter()
        .filter(|event| {
            expected_category(event) && parse_activity_date(&event.start_date_local) == Some(day)
        })
        .filter_map(|event| {
            let id = event.id?;
            ids.insert(id.clone()).then_some(PlanEvent {
                id,
                name: event.name,
                local_start: event.start_date_local,
            })
        })
        .collect();
    match candidates.len() {
        0 => PlanMatch::Missing,
        1 => PlanMatch::Inferred {
            candidate: candidates.remove(0),
        },
        candidate_count => {
            candidates.truncate(10);
            PlanMatch::Ambiguous {
                candidates,
                candidate_count,
            }
        }
    }
}

async fn lookup_event(
    client: &dyn IntervalsClient,
    id: String,
    selected_day: Option<NaiveDate>,
) -> PlanMatch {
    let raw = match client.get_event_details(&id).await {
        Ok(raw) if raw.get("id").and_then(positive_event_id).as_deref() == Some(id.as_str()) => raw,
        Err(error) if error.is_not_found() => return PlanMatch::Missing,
        _ => return PlanMatch::Unavailable,
    };
    let (Some(name), Some(local_start)) = (raw["name"].as_str(), raw["start_date_local"].as_str())
    else {
        return PlanMatch::Unavailable;
    };
    if let Some(day) = selected_day
        && (parse_activity_date(local_start) != Some(day) || raw["category"] != "WORKOUT")
    {
        return PlanMatch::Missing;
    }
    let event = PlanEvent {
        id,
        name: name.into(),
        local_start: local_start.into(),
    };
    let workout = raw
        .get("workout_doc")
        .filter(|doc| doc.is_object())
        .cloned();
    if selected_day.is_some() {
        PlanMatch::Selected { event, workout }
    } else {
        PlanMatch::Paired { event, workout }
    }
}

#[derive(Serialize)]
pub(crate) struct PlanComparison {
    pub matching: PlanMatch,
    pub coverage: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub planned_set: Option<PlannedSet>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boundary_source: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub observed_efforts: Vec<ObservedEffort>,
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
    pub unit: &'static str,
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
        "secs/km" if metric == "pace" => "s/km",
        "watts" | "W" | "w" if metric == "power" => "W",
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
            "s/km" => effort.max < easy.min,
            _ => effort.min > easy.max,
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
            (local.work_segments.as_slice(), Some("local_structured"))
        }
        Some(SingleIntervalAnalysis::Local(local)) if local.fartlek_series.is_some() => (
            local
                .fartlek_series
                .as_ref()
                .map_or(&[][..], |v| v.effort_segments.as_slice()),
            Some("local_observed"),
        ),
        _ => (&[][..], None),
    };
    let by_order = boundary_source == Some("local_structured")
        && planned_set
            .as_ref()
            .is_some_and(|plan| plan.repetitions == work.len() as u64);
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
                    let observed = if plan.target.unit == "s/km" {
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
        Vec::new()
    };
    let coverage = if planned_set.is_none() {
        "targets_unavailable"
    } else if !by_order || observed_efforts.is_empty() {
        "efforts_unmatched"
    } else if observed_efforts
        .iter()
        .all(|effort| effort.in_target_range.is_some())
    {
        "target_checked_by_order"
    } else {
        "partial"
    };
    PlanComparison {
        matching,
        coverage,
        planned_set,
        boundary_source,
        observed_efforts,
    }
}
