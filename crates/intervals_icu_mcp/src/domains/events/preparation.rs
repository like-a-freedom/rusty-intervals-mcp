//! Shared calendar rules for single-event changes and planned sessions.
use super::{validate_and_prepare_event, validation_error_to_string};
use crate::content::IntentError;
use crate::domains::workout_validator::validate_workout_description;
use serde_json::Value;

pub(crate) fn parse_duration_to_seconds(duration: &str) -> Result<i64, IntentError> {
    let parts = duration.split(':').collect::<Vec<_>>();
    if parts.len() != 2 {
        return Err(IntentError::validation(format!(
            "Invalid duration format: {}. Use H:MM.",
            duration
        )));
    }

    let hours = parts[0]
        .parse::<i64>()
        .map_err(|_| IntentError::validation(format!("Invalid duration hours: {}", duration)))?;
    let minutes = parts[1]
        .parse::<i64>()
        .map_err(|_| IntentError::validation(format!("Invalid duration minutes: {}", duration)))?;

    if !(0..60).contains(&minutes) || hours < 0 {
        return Err(IntentError::validation(format!(
            "Invalid duration value: {}. Use H:MM.",
            duration
        )));
    }

    hours
        .checked_mul(3600)
        .and_then(|seconds| seconds.checked_add(minutes * 60))
        .ok_or_else(|| IntentError::validation("Duration is too large to represent safely."))
}

pub(crate) fn prepare_create_event(
    input: &Value,
) -> Result<intervals_icu_client::Event, IntentError> {
    let new_date = input
        .get("new_date")
        .or_else(|| input.get("target_date"))
        .and_then(Value::as_str)
        .ok_or_else(|| IntentError::validation("Missing required field for create: new_date"))?;
    let new_name = input
        .get("new_name")
        .and_then(Value::as_str)
        .unwrap_or("New Workout");
    let category = input
        .get("new_category")
        .or_else(|| input.get("category"))
        .and_then(Value::as_str)
        .unwrap_or("Workout");

    let new_description = input
        .get("new_description")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let new_type = input
        .get("new_type")
        .or_else(|| input.get("type"))
        .and_then(Value::as_str)
        .map(str::to_owned);

    let event_category = match category {
        "Workout" | "WORKOUT" => intervals_icu_client::EventCategory::Workout,
        "RaceA" | "RACE_A" => intervals_icu_client::EventCategory::RaceA,
        "RaceB" | "RACE_B" => intervals_icu_client::EventCategory::RaceB,
        "RaceC" | "RACE_C" => intervals_icu_client::EventCategory::RaceC,
        "Note" | "NOTE" => intervals_icu_client::EventCategory::Note,
        "Plan" | "PLAN" => intervals_icu_client::EventCategory::Plan,
        "Sick" | "SICK" => intervals_icu_client::EventCategory::Sick,
        "Injured" | "INJURED" => intervals_icu_client::EventCategory::Injured,
        "Holiday" | "HOLIDAY" => intervals_icu_client::EventCategory::Holiday,
        "Target" | "TARGET" => intervals_icu_client::EventCategory::Target,
        "SetEftp" | "SET_EFTP" => intervals_icu_client::EventCategory::SetEftp,
        "FitnessDays" | "FITNESS_DAYS" => intervals_icu_client::EventCategory::FitnessDays,
        "SeasonStart" | "SEASON_START" => intervals_icu_client::EventCategory::SeasonStart,
        "SetFitness" | "SET_FITNESS" => intervals_icu_client::EventCategory::SetFitness,
        _ => {
            return Err(IntentError::validation(
                "Unknown calendar category; use a documented category.",
            ));
        }
    };
    if event_category == intervals_icu_client::EventCategory::Workout
        && new_type
            .as_deref()
            .is_none_or(|sport| sport.trim().is_empty())
    {
        return Err(IntentError::validation(
            "Specify new_type (Run, Ride, Swim, etc.) for a Workout; the sport cannot be inferred safely.",
        ));
    }

    let duration = input
        .get("new_duration")
        .and_then(Value::as_str)
        .map(parse_duration_to_seconds)
        .transpose()?;
    let exact_duration = input.get("new_duration_s").and_then(Value::as_i64);
    if exact_duration.is_some_and(|seconds| seconds <= 0)
        || duration
            .zip(exact_duration)
            .is_some_and(|(left, right)| left != right)
    {
        return Err(IntentError::validation(
            "Duration must be positive; new_duration and new_duration_s must agree when both are supplied.",
        ));
    }
    let builder_duration = new_description
        .as_deref()
        .map(|description| validate_workout_description(description, None).total_step_seconds)
        .filter(|seconds| *seconds > 0)
        .map(i64::from);
    if let Some((requested, steps)) = exact_duration.or(duration).zip(builder_duration)
        && requested != steps
    {
        let fragment: String = new_description
            .as_deref()
            .unwrap_or_default()
            .chars()
            .take(160)
            .collect();
        return Err(IntentError::validation(format!(
            "The requested duration differs from Workout Builder steps. Requested {requested}s, parsed {steps}s in {fragment:?}. Correct the timed steps without dropping instructions."
        )));
    }
    validate_and_prepare_event(intervals_icu_client::Event {
        indoor: input.get("new_indoor").and_then(Value::as_bool),
        moving_time: exact_duration.or(duration).or(builder_duration),
        id: None,
        start_date_local: new_date.to_string(),
        name: new_name.to_string(),
        category: event_category,
        description: new_description,
        r#type: new_type,
    })
    .map_err(|e| IntentError::validation(validation_error_to_string(e)))
}

pub(crate) fn resolve_library_template(
    input: &Value,
    library: &[intervals_icu_client::domains::workout::WorkoutItem],
) -> Result<Value, IntentError> {
    use sha2::{Digest, Sha256};
    let Some(id) = input.get("library_workout_id") else {
        return Ok(input.clone());
    };
    let id = id
        .as_i64()
        .filter(|id| *id > 0)
        .ok_or_else(|| IntentError::validation("library_workout_id must be a positive item ID."))?;
    let mut candidates = library
        .iter()
        .filter(|item| item.id == id && !item.is_container());
    let template = candidates.next().ok_or_else(|| {
        IntentError::validation("Library workout was not found. Select an existing workout ID.")
    })?;
    if candidates.next().is_some() {
        return Err(IntentError::validation(
            "More than one library workout has this ID. Select a unique workout.",
        ));
    }
    let mut resolved = input.clone();
    let fields = resolved
        .as_object_mut()
        .ok_or_else(|| IntentError::validation("Expected object input."))?;
    fields
        .entry("new_name")
        .or_insert_with(|| serde_json::json!(template.name));
    if let Some(description) = &template.description {
        fields
            .entry("new_description")
            .or_insert_with(|| serde_json::json!(description));
    }
    if let Some(indoor) = template.indoor {
        fields.entry("new_indoor").or_insert(Value::Bool(indoor));
    }
    if let Some(sport) = template.sport_type() {
        fields
            .entry("new_type")
            .or_insert_with(|| serde_json::json!(sport));
    }
    if fields.get("new_duration").is_none()
        && fields.get("new_duration_s").is_none()
        && let Some(seconds) = template
            .duration_seconds
            .filter(|seconds| seconds.is_finite() && *seconds > 0.0 && *seconds <= i64::MAX as f64)
    {
        fields.insert(
            "new_duration_s".into(),
            serde_json::json!(seconds.round() as i64),
        );
    }
    let bytes = serde_json::to_vec(template)
        .map_err(|_| IntentError::internal("Could not encode the selected library workout."))?;
    fields.insert(
        "_library_source".into(),
        serde_json::json!({"id":id,"fingerprint":hex::encode(Sha256::digest(bytes))}),
    );
    Ok(resolved)
}
