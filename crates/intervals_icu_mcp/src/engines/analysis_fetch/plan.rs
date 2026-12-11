use chrono::NaiveDate;
use intervals_icu_client::{Event, EventCategory, IntervalsClient};
use serde_json::Value;

use crate::engines::plan_comparison::{PlanEvent, PlanMatch};
use crate::engines::shared::parse_activity_date;

fn positive_event_id(value: &Value) -> Option<String> {
    let n = value.as_i64().or_else(|| value.as_str()?.parse().ok())?;
    (n > 0 && n <= i64::from(i32::MAX)).then(|| n.to_string())
}

pub(crate) async fn fetch_plan_match(
    client: &dyn IntervalsClient,
    activity: Option<&Value>,
    day: Option<NaiveDate>,
    race: bool,
    selected_event_id: Option<i32>,
) -> PlanMatch {
    if let Some(id) = selected_event_id {
        return match day {
            Some(day) => lookup_event(client, id.to_string(), Some(day)).await,
            None => PlanMatch::unavailable(),
        };
    }
    if let Some(value) = activity.and_then(|activity| activity.get("paired_event_id"))
        && !value.is_null()
    {
        let Some(id) = positive_event_id(value) else {
            return PlanMatch::unavailable();
        };
        return lookup_event(client, id, None).await;
    }

    let Some(day) = day else {
        return PlanMatch::unavailable();
    };
    let Ok(events) = client.get_events_on(day).await else {
        return PlanMatch::unavailable();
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
        0 => PlanMatch::missing(),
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
    let unavailable = || PlanMatch::Unavailable {
        event_id: Some(id.clone()),
        athlete_selected: selected_day.is_some(),
    };
    let missing = || PlanMatch::Missing {
        event_id: Some(id.clone()),
    };
    let raw = match client.get_event_details(&id).await {
        Ok(raw) if raw.get("id").and_then(positive_event_id).as_deref() == Some(id.as_str()) => raw,
        Err(error) if error.is_not_found() => return missing(),
        _ => return unavailable(),
    };
    let (Some(name), Some(local_start)) = (raw["name"].as_str(), raw["start_date_local"].as_str())
    else {
        return unavailable();
    };
    if let Some(day) = selected_day
        && (parse_activity_date(local_start) != Some(day) || raw["category"] != "WORKOUT")
    {
        return missing();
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
