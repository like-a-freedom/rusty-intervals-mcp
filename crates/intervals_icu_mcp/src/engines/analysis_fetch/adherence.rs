//! Recorded work and calendar obligations remain separate throughout period reviews.
use std::collections::HashMap;

use chrono::{NaiveDate, NaiveDateTime};
use intervals_icu_client::{ActivitySummary, Event, EventCategory};
use serde::Serialize;
use serde_json::Value;

use crate::domains::coach::AnalysisWindow;
use crate::engines::shared::parse_activity_date;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct PeriodFacts {
    pub as_of: NaiveDate,
    pub timezone: &'static str,
    pub window: AnalysisWindow,
    pub recorded: RecordedFacts,
    pub planned: PlannedFacts,
    pub adherence: AdherenceFacts,
    pub matches: Vec<RecordingMatch>,
    pub calendar: Vec<CalendarFact>,
    pub by_sport_week: Vec<SportWeekFacts>,
    pub load_coverage: Coverage,
    pub unknowns: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct CalendarFact {
    pub id: Option<String>,
    pub local_start: String,
    pub name: String,
    pub category: EventCategory,
    pub sport: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub indoor: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub distance_m: Option<f64>,
    pub duration_s: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub(crate) struct Coverage {
    pub observed: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize, Default)]
pub(crate) struct SportWeekFacts {
    pub week_start: String,
    pub sport: String,
    pub sessions: usize,
    pub moving_seconds: i64,
    pub load: Option<f64>,
    pub load_coverage: Coverage,
}

#[derive(Debug, Clone, Serialize, Default)]
pub(crate) struct RecordedFacts {
    pub sessions: usize,
    pub moving_seconds: i64,
    pub distance_meters: f64,
    pub duration_observed: usize,
    pub ignored_for_totals: usize,
}

#[derive(Debug, Clone, Serialize, Default)]
pub(crate) struct PlannedFacts {
    pub sessions: usize,
    pub known_duration_seconds: i64,
    pub not_due: usize,
}

#[derive(Debug, Clone, Serialize, Default)]
pub(crate) struct AdherenceFacts {
    pub due: usize,
    pub linked: usize,
    pub ratio: Option<f64>,
    pub basis: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct RecordingMatch {
    pub event_id: Option<String>,
    pub activity_ids: Vec<String>,
    pub candidate_activity_ids: Vec<String>,
    pub status: &'static str,
    pub execution_confirmed: bool,
}

pub(crate) fn period_facts(
    activities: &[&ActivitySummary],
    events: &[&Event],
    details: &HashMap<String, Value>,
    window: &AnalysisWindow,
    observed_at: NaiveDateTime,
    fetch_warnings: &[String],
) -> PeriodFacts {
    let as_of = observed_at.date();
    let mut recorded = RecordedFacts {
        sessions: activities.len(),
        ..Default::default()
    };
    for activity in activities {
        let detail = details.get(&activity.id);
        let ignored = detail
            .and_then(|d| d.get("icu_ignore_time"))
            .and_then(Value::as_bool)
            == Some(true);
        if ignored {
            recorded.ignored_for_totals += 1;
        }
        if let Some(seconds) = detail
            .and_then(|d| d.get("moving_time"))
            .and_then(Value::as_i64)
            .or(activity.moving_time.map(i64::from))
            .filter(|seconds| *seconds >= 0)
        {
            recorded.duration_observed += 1;
            if !ignored {
                recorded.moving_seconds += seconds;
            }
        }
        if !ignored {
            recorded.distance_meters += detail
                .and_then(|d| d.get("distance"))
                .and_then(Value::as_f64)
                .or(activity.distance)
                .filter(|n| n.is_finite() && *n >= 0.0)
                .unwrap_or_default();
        }
    }

    let mut weeks = std::collections::BTreeMap::<(String, String), SportWeekFacts>::new();
    let mut load_coverage = Coverage {
        total: activities.len(),
        ..Default::default()
    };
    for activity in activities {
        let Some(date) = parse_activity_date(&activity.start_date_local) else {
            continue;
        };
        let week = date
            - chrono::Duration::days(i64::from(
                chrono::Datelike::weekday(&date).num_days_from_monday(),
            ));
        let detail = details.get(&activity.id);
        let sport = detail
            .and_then(|d| d.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("unknown")
            .to_owned();
        let entry = weeks
            .entry((week.to_string(), sport.clone()))
            .or_insert_with(|| SportWeekFacts {
                week_start: week.to_string(),
                sport,
                ..Default::default()
            });
        entry.sessions += 1;
        entry.load_coverage.total += 1;
        if detail
            .and_then(|d| d.get("icu_ignore_time"))
            .and_then(Value::as_bool)
            != Some(true)
        {
            entry.moving_seconds += detail
                .and_then(|d| d.get("moving_time"))
                .and_then(Value::as_i64)
                .or(activity.moving_time.map(i64::from))
                .filter(|n| *n >= 0)
                .unwrap_or_default();
        }
        if let Some(load) = super::activity_load(activity, detail) {
            load_coverage.observed += 1;
            entry.load_coverage.observed += 1;
            *entry.load.get_or_insert(0.0) += load.value;
        }
    }
    let by_sport_week = weeks.into_values().collect();
    let mut planned = PlannedFacts::default();
    let mut adherence = AdherenceFacts {
        basis: "explicit_recording_link_not_execution",
        ..Default::default()
    };
    let mut matches = Vec::new();
    for event in events
        .iter()
        .filter(|e| e.category == EventCategory::Workout)
    {
        planned.sessions += 1;
        planned.known_duration_seconds += event.moving_time.filter(|v| *v >= 0).unwrap_or_default();
        let date = parse_activity_date(&event.start_date_local);
        let due = match NaiveDateTime::parse_from_str(&event.start_date_local, "%Y-%m-%dT%H:%M:%S")
        {
            Ok(start) => {
                let elapsed = observed_at.signed_duration_since(start);
                observed_at >= start
                    && elapsed.num_seconds() >= event.moving_time.unwrap_or(0).max(0)
            }
            Err(_) => date.is_some_and(|date| date < as_of),
        };
        let linked = activities
            .iter()
            .filter(|activity| {
                details
                    .get(&activity.id)
                    .and_then(|d| d.get("paired_event_id"))
                    .and_then(|id| {
                        id.as_i64()
                            .map(|id| id.to_string())
                            .or_else(|| id.as_str().map(str::to_owned))
                    })
                    .as_ref()
                    .is_some_and(|id| event.id.as_ref() == Some(id))
            })
            .map(|activity| activity.id.clone())
            .collect::<Vec<_>>();
        let candidates = if linked.is_empty() {
            activities
                .iter()
                .filter(|activity| parse_activity_date(&activity.start_date_local) == date)
                .filter(|activity| {
                    event
                        .r#type
                        .as_deref()
                        .zip(
                            details
                                .get(&activity.id)
                                .and_then(|d| d.get("type"))
                                .and_then(Value::as_str),
                        )
                        .is_some_and(|(planned, recorded)| planned == recorded)
                })
                .map(|activity| activity.id.clone())
                .collect()
        } else {
            Vec::new()
        };
        if due {
            adherence.due += 1;
            adherence.linked += usize::from(linked.len() == 1);
        } else {
            planned.not_due += 1;
        }
        let status = if !due {
            "not_due"
        } else if linked.len() == 1 {
            "linked_recording"
        } else if linked.len() > 1 || !candidates.is_empty() {
            "ambiguous"
        } else {
            "unmatched"
        };
        matches.push(RecordingMatch {
            event_id: event.id.clone(),
            activity_ids: linked,
            candidate_activity_ids: candidates,
            status,
            execution_confirmed: false,
        });
    }
    adherence.ratio = if adherence.due == 0 {
        None
    } else {
        Some(adherence.linked as f64 / adherence.due as f64)
    };
    let mut unknowns = vec![
        "athlete_timezone".into(),
        "key_work_execution_confirmation".into(),
    ];
    if recorded.duration_observed < recorded.sessions {
        unknowns.push("recorded_duration".into());
    }
    if fetch_warnings
        .iter()
        .any(|w| w == super::CALENDAR_UNAVAILABLE_WARNING)
    {
        unknowns.push("calendar_coverage".into());
    }
    PeriodFacts {
        as_of,
        timezone: "server_local_fallback",
        window: window.clone(),
        recorded,
        planned,
        adherence,
        matches,
        calendar: events
            .iter()
            .map(|event| CalendarFact {
                id: event.id.clone(),
                local_start: event.start_date_local.clone(),
                name: event.name.chars().take(160).collect(),
                category: event.category.clone(),
                sport: event.r#type.clone(),
                indoor: event.indoor,
                distance_m: event.distance,
                duration_s: event.moving_time,
            })
            .collect(),
        by_sport_week,
        load_coverage,
        unknowns,
    }
}

#[test]
fn report_cutoff_applies_to_every_event_at_its_scheduled_end() {
    let date = NaiveDate::from_ymd_opt(2024, 1, 1).unwrap();
    let window = AnalysisWindow::new(date, date);
    let event = Event {
        id: None,
        name: "Ride".into(),
        start_date_local: "2024-01-01T10:00:00".into(),
        category: EventCategory::Workout,
        moving_time: Some(3600),
        r#type: Some("Ride".into()),
        distance: None,
        indoor: None,
        description: None,
    };
    for (time, due) in [((10, 59, 59), 0), ((11, 0, 0), 2)] {
        let cutoff = date.and_hms_opt(time.0, time.1, time.2).unwrap();
        let report = period_facts(
            &[],
            &[&event, &event],
            &HashMap::new(),
            &window,
            cutoff,
            &[],
        );
        assert_eq!(report.as_of, date);
        assert_eq!(report.adherence.due, due);
        assert_eq!(report.planned.not_due, 2 - due);
    }
}
