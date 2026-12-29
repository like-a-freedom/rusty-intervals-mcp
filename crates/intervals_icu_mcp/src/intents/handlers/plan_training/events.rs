use std::collections::HashSet;

use chrono::Datelike;

use super::TrainingFocus;
use crate::content::ExecutionContext;
use crate::domains::events::validate_and_prepare_event;
use crate::intents::{ContentBlock, IntentError};
use intervals_icu_client::{Event, IntervalsClient};

/// Result of creating the generated workout events.
#[must_use]
pub(super) struct CreatedWorkouts {
    pub(super) count: u32,
    pub(super) content: Vec<ContentBlock>,
    pub(super) verification: std::collections::HashMap<String, serde_json::Value>,
}

/// Generate the recurring workout events for one training focus.
#[must_use]
pub(super) fn generate_events(
    start_date: chrono::NaiveDate,
    focus: TrainingFocus,
    weeks: u32,
) -> Vec<Event> {
    let mut events = Vec::new();
    let workout_names: Vec<(&str, &str)> = match focus {
        TrainingFocus::AerobicBase => vec![
            ("Easy Run Z1-Z2", "Easy aerobic run, conversational pace"),
            ("Endurance Run Z2", "Steady aerobic effort"),
            ("Recovery Run Z1", "Very easy, active recovery"),
            ("Long Run Z2", "Progressive long aerobic run"),
        ],
        TrainingFocus::Intensity => vec![
            ("Threshold Session", "Zone 3-4 intervals"),
            ("VO2max Intervals", "Short, hard intervals Z4-Z5"),
            ("Easy Aerobic", "Recovery between sessions"),
            (
                "Long Aerobic + Strides",
                "Aerobic with neuromuscular finish",
            ),
        ],
        TrainingFocus::Specific => vec![
            ("Race-Pace Intervals", "Sustained race-specific effort"),
            ("Specific Workout", "Terrain and fueling rehearsal"),
            ("Easy Maintenance", "Aerobic maintenance, low load"),
            ("Long Race-Specific", "Full dress rehearsal"),
        ],
        TrainingFocus::Taper => vec![
            ("Sharpening", "Short pickups, maintain sharpness"),
            ("Race-Pace Activation", "Brief race-pace effort"),
            ("Easy Aerobic", "Very easy, preserve freshness"),
            ("Pre-Race Opener", "Short leg opener"),
        ],
        TrainingFocus::Recovery => vec![
            ("Easy Aerobic", "Gentle aerobic, no intensity"),
            ("Mobility + Strength", "Maintenance strength work"),
            ("Easy Run + Strides", "Light jog with optional strides"),
            ("Cross-Training", "Low-impact activity"),
        ],
    };

    let days_of_week = [
        chrono::Weekday::Tue,
        chrono::Weekday::Thu,
        chrono::Weekday::Sat,
        chrono::Weekday::Sun,
    ];

    for week in 0..weeks {
        let week_start = start_date + chrono::Duration::weeks(week as i64);
        for (index, day_offset) in days_of_week.iter().enumerate() {
            let mut current = week_start;
            while current.weekday() != *day_offset {
                current += chrono::Duration::days(1);
            }
            let (name, description) = &workout_names[index % workout_names.len()];
            events.push(Event {
                distance: None,
                indoor: None,
                moving_time: None,
                id: None,
                start_date_local: current.format("%Y-%m-%d").to_string(),
                name: name.to_string(),
                category: intervals_icu_client::EventCategory::Workout,
                description: Some(description.to_string()),
                r#type: None,
            });
        }
    }

    events
}

/// Generate, validate, and create the workout events for one plan.
pub(super) async fn create_planned_workouts_with_context(
    client: &dyn IntervalsClient,
    events_to_create: Vec<Event>,
    ctx: &ExecutionContext,
) -> Result<CreatedWorkouts, IntentError> {
    let count = u32::try_from(events_to_create.len()).unwrap_or(0);

    let validated_events = events_to_create
        .into_iter()
        .map(validate_and_prepare_event)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| IntentError::api(format!("Failed to validate events: {error}")))?;

    if validated_events.is_empty() {
        return Ok(CreatedWorkouts {
            count,
            verification: std::collections::HashMap::new(),
            content: vec![ContentBlock::markdown(
                "No workouts generated for the selected period; no events were created.",
            )],
        });
    }

    let expected_event_count = validated_events.len();
    if expected_event_count > 1 {
        ctx.report_progress(
            1.0,
            Some(2.0),
            Some(&format!("Creating {expected_event_count} planned workouts")),
        )
        .await;
    }
    let expected_events = validated_events.clone();
    let created_events = client
        .bulk_create_events(validated_events)
        .await
        .map_err(|_| IntentError::mutation_outcome_unknown(0, expected_event_count, 0))?;

    let created_ids: HashSet<_> = created_events
        .iter()
        .filter_map(|event| event.id.as_deref())
        .filter(|id| !id.is_empty() && *id == id.trim())
        .collect();
    if created_events.len() != expected_event_count || created_ids.len() != expected_event_count {
        // An oversized response cannot be reliably attributed to this batch.
        let confirmed = if created_events.len() > expected_event_count {
            0
        } else {
            created_ids.len()
        };
        return Err(IntentError::mutation_outcome_unknown(
            confirmed,
            expected_event_count,
            0,
        ));
    }

    let expected = expected_events
        .iter()
        .map(|event| {
            let accepted = created_events.iter().find(|created| {
                created.start_date_local == event.start_date_local
                    && created.name == event.name
                    && created.r#type == event.r#type
            });
            let mut value = serde_json::to_value(event).unwrap_or_default();
            value["id"] = serde_json::json!(accepted.and_then(|event| event.id.as_deref()));
            value
        })
        .collect::<Vec<_>>();
    let verification =
        super::super::modify_training::verification::verify_writes(client, &expected).await;
    let outcome = if verification
        .get("status")
        .and_then(serde_json::Value::as_str)
        == Some("verified")
    {
        "Saved calendar fields verified by readback."
    } else {
        "API accepted the events. Calendar fields remain unverified. Inspect the event IDs and mismatches before further changes. Do not retry creation."
    };
    Ok(CreatedWorkouts {
        count,
        verification,
        content: vec![ContentBlock::markdown(format!(
            "Created Events: {} workouts\n{outcome}",
            created_events.len()
        ))],
    })
}
