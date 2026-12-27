use super::{PlanInputs, events};
use crate::content::date::parse_date;
use crate::domains::events::{validate_and_prepare_event, validation_error_to_string};
use crate::domains::workout_validator::validate_workout_description;
use crate::intents::handlers::ModifyTrainingHandler;
use crate::intents::{ContentBlock, IntentError};
use chrono::Datelike;
use intervals_icu_client::{Event, IntervalsClient};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
pub(super) struct PlannedSession {
    /// Athlete-local date and time, YYYY-MM-DDTHH:MM:SS.
    local_start: String,
    /// Explicit sport, for example Ride, Run, Swim or WeightTraining.
    #[serde(skip_serializing_if = "Option::is_none")]
    sport: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// Planned duration in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_s: Option<i64>,
    /// Copy an existing library workout, with its current content bound to the preview.
    #[serde(skip_serializing_if = "Option::is_none")]
    library_workout_id: Option<i64>,
    /// Agreed Workout Builder steps. Numeric targets must include their units.
    #[serde(skip_serializing_if = "Option::is_none")]
    steps_text: Option<String>,
}

pub(super) async fn build_draft(
    input: &Value,
    inputs: &PlanInputs,
    client: &dyn IntervalsClient,
) -> Result<(Vec<Event>, Vec<Value>), IntentError> {
    let needs_library = input
        .get("sessions")
        .and_then(Value::as_array)
        .is_some_and(|sessions| {
            sessions
                .iter()
                .any(|session| session.get("library_workout_id").is_some())
        });
    let library = if needs_library {
        client.get_workout_library().await.map_err(|_| {
            IntentError::api("Could not read the selected workout library; no events were created.")
        })?
    } else {
        Vec::new()
    };
    let mut sources = Vec::new();
    let mut draft = if let Some(sessions) = input.get("sessions") {
        let sessions: Vec<PlannedSession> = serde_json::from_value(sessions.clone())
            .map_err(|error| IntentError::validation(format!("Invalid sessions: {error}")))?;
        if sessions.is_empty() {
            return Err(IntentError::validation(
                "sessions must contain at least one agreed session.",
            ));
        }
        sessions.into_iter().map(|session| {
            let mut request = json!({"new_date":session.local_start});
            if let Some(name) = session.name { request["new_name"] = json!(name); }
            if let Some(sport) = session.sport { request["new_type"] = json!(sport); }
            if let Some(duration) = session.duration_s { request["new_duration_s"] = json!(duration); }
            if let Some(steps) = session.steps_text { request["new_description"] = json!(steps); }
            if let Some(id) = session.library_workout_id { request["library_workout_id"] = json!(id); }
            let resolved = ModifyTrainingHandler::resolve_library_template(&request, &library)?;
            if let Some(source) = resolved.get("_library_source") { sources.push(source.clone()); }
            let event = ModifyTrainingHandler::prepare_create_event(&resolved)?;
            let seconds = event.moving_time.filter(|seconds|*seconds > 0).ok_or_else(|| IntentError::validation("Each session needs a positive duration_s or a library workout with a known duration."))?;
            if let Some(steps) = &event.description {
                let expected = u32::try_from(seconds).map_err(|_| IntentError::validation("Session duration is too large."))?;
                let validation = validate_workout_description(steps, Some(expected));
                if validation.total_step_seconds > 0 && validation.total_step_seconds != expected {
                    return Err(IntentError::validation("Session duration_s differs from the total duration of its Workout Builder steps."));
                }
            }
            Ok(event)
        }).collect::<Result<Vec<_>, IntentError>>()?
    } else {
        events::generate_events(inputs.start_date, inputs.focus, inputs.weeks)
            .into_iter()
            .map(|mut event| {
                let date = event
                    .start_date_local
                    .get(..10)
                    .and_then(|date| parse_date(date, "local_start").ok());
                let week = date.map_or(0, |date| (date - inputs.start_date).num_days() / 7);
                let recovery = week % 4 == 3;
                let share = if event.name.starts_with("Long") {
                    0.4
                } else {
                    0.2
                };
                let reduction = if recovery { 0.5 } else { 1.0 };
                event.moving_time =
                    Some((inputs.max_hours * 3600.0 * 0.8 * share * reduction).round() as i64);
                event.r#type = Some(
                    if event.name.contains("Strength") {
                        "WeightTraining"
                    } else {
                        "Run"
                    }
                    .into(),
                );
                if recovery {
                    event.name = format!("Recovery: {}", event.name);
                }
                event
            })
            .collect()
    };
    draft = draft
        .into_iter()
        .map(validate_and_prepare_event)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| IntentError::validation(validation_error_to_string(error)))?;
    draft.retain(|event| {
        event
            .start_date_local
            .get(..10)
            .and_then(|date| parse_date(date, "local_start").ok())
            .is_some_and(|date| date >= inputs.start_date && date <= inputs.end_date)
    });
    if input
        .get("sessions")
        .and_then(Value::as_array)
        .is_some_and(|sessions| sessions.len() != draft.len())
    {
        return Err(IntentError::validation(
            "Every session must fall inside period_start..period_end.",
        ));
    }
    draft.sort_by(|left, right| {
        left.start_date_local
            .cmp(&right.start_date_local)
            .then(left.name.cmp(&right.name))
    });
    if draft
        .windows(2)
        .any(|pair| pair[0].start_date_local == pair[1].start_date_local)
    {
        return Err(IntentError::validation(
            "Two sessions have the same local start time. Resolve the collision before applying.",
        ));
    }
    let facts = draft_facts(&draft);
    if facts["weeks"].as_array().is_some_and(|weeks| {
        weeks.iter().any(|week| {
            week["seconds"]
                .as_i64()
                .is_some_and(|seconds| seconds as f64 > inputs.max_hours * 3600.0)
        })
    }) {
        return Err(IntentError::validation(
            "The agreed sessions exceed max_hours_per_week.",
        ));
    }
    Ok((draft, sources))
}

pub(super) fn draft_facts(events: &[Event]) -> Value {
    let mut weeks = BTreeMap::<String, i64>::new();
    for event in events {
        if let Some(date) = event
            .start_date_local
            .get(..10)
            .and_then(|date| parse_date(date, "local_start").ok())
        {
            let week = date.iso_week();
            *weeks
                .entry(format!("{}-W{:02}", week.year(), week.week()))
                .or_default() += event.moving_time.unwrap_or(0);
        }
    }
    json!({"total_seconds":events.iter().filter_map(|event| event.moving_time).sum::<i64>(),
        "weeks":weeks.into_iter().map(|(week,seconds)|json!({"week":week,"seconds":seconds})).collect::<Vec<_>>(),
        "unknowns":["session_training_load","threshold_provenance"]})
}

pub(super) fn render_draft(events: &[Event]) -> Vec<ContentBlock> {
    vec![ContentBlock::table(
        vec![
            "Local start".into(),
            "Session".into(),
            "Sport".into(),
            "Seconds".into(),
            "Steps".into(),
        ],
        events
            .iter()
            .map(|event| {
                vec![
                    event.start_date_local.clone(),
                    event.name.clone(),
                    event.r#type.clone().unwrap_or_default(),
                    event
                        .moving_time
                        .map(|value| value.to_string())
                        .unwrap_or_else(|| "unknown".into()),
                    event.description.clone().unwrap_or_default(),
                ]
            })
            .collect(),
    )]
}
