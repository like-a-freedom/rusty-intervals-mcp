use super::context::PlanningContext;
use crate::engines::shared::parse_activity_date;
use intervals_icu_client::{Event, EventCategory};

/// Existing events and workouts that overlap the requested plan period.
#[must_use]
pub(super) struct ScheduleConflicts {
    pub(super) existing_events: Vec<Event>,
    pub(super) upcoming_workouts: Vec<String>,
}

/// A race event used to anchor periodization.
#[must_use]
pub(super) struct RaceAnchor {
    pub(super) date: String,
    pub(super) name: String,
    pub(super) category: String,
}

/// Keep calendar notes as context and protect dates with races or other commitments.
pub(super) fn detect_schedule_conflicts(
    context: &PlanningContext,
    draft: &[Event],
    explicit_sessions: bool,
    start_date: chrono::NaiveDate,
    end_date: chrono::NaiveDate,
) -> Option<ScheduleConflicts> {
    let existing_events: Vec<Event> = context
        .past_events
        .iter()
        .filter(|event| event.category != EventCategory::Note)
        .filter(|event| {
            if !explicit_sessions && !is_race_category(&event.category) { return true; }
            let date = parse_activity_date(&event.start_date_local);
            draft.iter().any(|session| parse_activity_date(&session.start_date_local)==date)
        })
        .filter(|event| {
            parse_activity_date(&event.start_date_local)
                .is_some_and(|date| date >= start_date && date <= end_date)
        })
        .cloned()
        .collect();

    let upcoming_workouts: Vec<String> = context
        .upcoming
        .as_ref()
        .and_then(|value| value.as_array())
        .map_or_default(|events| {
            events
                .iter()
                .filter_map(|workout| {
                    let date_string = workout
                        .get("start_date_local")
                        .and_then(|value| value.as_str())?;
                    let date = parse_activity_date(date_string)?;
                    if date >= start_date && date <= end_date {
                        let name = workout
                            .get("name")
                            .and_then(|value| value.as_str())
                            .unwrap_or("Workout");
                        Some(format!("{name} ({date_string})"))
                    } else {
                        None
                    }
                })
                .collect()
        });

    if existing_events.is_empty() && upcoming_workouts.is_empty() {
        None
    } else {
        Some(ScheduleConflicts {
            existing_events,
            upcoming_workouts,
        })
    }
}

/// Collect race anchors from existing and upcoming calendar events.
pub(super) fn collect_race_anchors(
    context: &PlanningContext,
    start_date: chrono::NaiveDate,
    end_date: chrono::NaiveDate,
) -> Vec<RaceAnchor> {
    let mut anchors: Vec<RaceAnchor> = context
        .past_events
        .iter()
        .filter(|event| is_race_category(&event.category))
        .filter(|event| {
            parse_activity_date(&event.start_date_local)
                .is_some_and(|date| date >= start_date && date <= end_date)
        })
        .map(|event| RaceAnchor {
            date: event.start_date_local.clone(),
            name: event.name.clone(),
            category: format!("{:?}", event.category),
        })
        .collect();

    if let Some(events) = context.upcoming.as_ref().and_then(|value| value.as_array()) {
        for event in events {
            let is_race = event
                .get("category")
                .and_then(|category| category.as_str())
                .is_some_and(|category| category == "RaceA" || category == "RaceB");
            if !is_race {
                continue;
            }
            if let Some(date_string) = event
                .get("start_date_local")
                .and_then(|value| value.as_str())
                && let Some(date) = parse_activity_date(date_string)
                && date >= start_date
                && date <= end_date
            {
                anchors.push(RaceAnchor {
                    date: date_string.to_string(),
                    name: event
                        .get("name")
                        .and_then(|value| value.as_str())
                        .unwrap_or("Race")
                        .to_string(),
                    category: event
                        .get("category")
                        .and_then(|value| value.as_str())
                        .unwrap_or("RaceA")
                        .to_string(),
                });
            }
        }
    }

    anchors
}

fn is_race_category(category: &EventCategory) -> bool {
    matches!(category, EventCategory::RaceA | EventCategory::RaceB)
}
