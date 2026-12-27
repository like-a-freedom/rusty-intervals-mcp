use super::context::PlanningContext;
use crate::engines::shared::parse_activity_date;
use intervals_icu_client::{Event, EventCategory};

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
) -> Vec<Event> {
    context
        .past_events
        .iter()
        .filter(|event| event.category != EventCategory::Note)
        .filter(|event| {
            if !explicit_sessions && !is_race_category(&event.category) {
                return true;
            }
            let date = parse_activity_date(&event.start_date_local);
            draft
                .iter()
                .any(|session| parse_activity_date(&session.start_date_local) == date)
        })
        .filter(|event| {
            parse_activity_date(&event.start_date_local)
                .is_some_and(|date| date >= start_date && date <= end_date)
        })
        .cloned()
        .collect()
}

/// Collect race anchors from the requested calendar window.
pub(super) fn collect_race_anchors(
    context: &PlanningContext,
    start_date: chrono::NaiveDate,
    end_date: chrono::NaiveDate,
) -> Vec<RaceAnchor> {
    context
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
        .collect()
}

fn is_race_category(category: &EventCategory) -> bool {
    matches!(
        category,
        EventCategory::RaceA | EventCategory::RaceB | EventCategory::RaceC
    )
}
