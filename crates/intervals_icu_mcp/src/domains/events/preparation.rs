//! Shared calendar rules for single-event changes and planned sessions.
use super::{validate_and_prepare_event, validation_error_to_string};
use crate::content::IntentError;
use crate::domains::workout_validator::{has_distance_step, sum_step_durations_with_repeats};
use intervals_icu_client::{Event, EventCategory, domains::workout::WorkoutItem};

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

    if !(0..60).contains(&minutes) || hours < 0 || (hours == 0 && minutes == 0) {
        return Err(IntentError::validation(format!(
            "Invalid duration value: {}. Use a positive H:MM.",
            duration
        )));
    }

    hours
        .checked_mul(3600)
        .and_then(|seconds| seconds.checked_add(minutes * 60))
        .ok_or_else(|| IntentError::validation("Duration is too large to represent safely."))
}

/// Accept documented calendar labels and the corresponding Intervals.icu enum values.
pub(crate) fn parse_category(category: &str) -> Result<EventCategory, IntentError> {
    Ok(match category {
        "Workout" | "WORKOUT" => EventCategory::Workout,
        "RaceA" | "RACE_A" => EventCategory::RaceA,
        "RaceB" | "RACE_B" => EventCategory::RaceB,
        "RaceC" | "RACE_C" => EventCategory::RaceC,
        "Note" | "NOTE" => EventCategory::Note,
        "Plan" | "PLAN" => EventCategory::Plan,
        "Sick" | "SICK" => EventCategory::Sick,
        "Injured" | "INJURED" => EventCategory::Injured,
        "Holiday" | "HOLIDAY" => EventCategory::Holiday,
        "Target" | "TARGET" => EventCategory::Target,
        "SetEftp" | "SET_EFTP" => EventCategory::SetEftp,
        "FitnessDays" | "FITNESS_DAYS" => EventCategory::FitnessDays,
        "SeasonStart" | "SEASON_START" => EventCategory::SeasonStart,
        "SetFitness" | "SET_FITNESS" => EventCategory::SetFitness,
        _ => {
            return Err(IntentError::validation(
                "Unknown calendar category; use a documented category.",
            ));
        }
    })
}

/// Check the effective event, including any fields retained by a partial edit.
/// Only creation uses the inferred duration when no time was supplied.
pub(crate) fn workout_duration(
    description: Option<&str>,
    requested: Option<i64>,
) -> Result<Option<i64>, IntentError> {
    let Some(description) = description else {
        return Ok(requested);
    };
    let steps = i64::from(sum_step_durations_with_repeats(description));
    if steps == 0 {
        return Ok(requested);
    }
    let mixed = has_distance_step(description);
    let Some(requested) = requested else {
        return Ok((!mixed).then_some(steps));
    };
    if mixed && requested <= steps {
        return Err(IntentError::validation(format!(
            "The requested {requested}s must exceed the {steps}s of timed Workout Builder steps to leave time for distance steps."
        )));
    }
    if !mixed && requested != steps {
        return Err(IntentError::validation(format!(
            "The requested duration differs from Workout Builder steps. Requested {requested}s, parsed {steps}s. Correct the timed steps without dropping instructions."
        )));
    }
    Ok(Some(requested))
}

/// Calendar values supplied by one agreed session or a single create request.
pub(crate) struct EventDraft<'a> {
    pub local_start: &'a str,
    pub name: Option<&'a str>,
    pub category: Option<&'a str>,
    pub sport: Option<&'a str>,
    pub indoor: Option<bool>,
    pub distance_m: Option<f64>,
    pub description: Option<&'a str>,
    pub duration: Option<&'a str>,
    pub duration_s: Option<i64>,
}

#[derive(serde::Serialize)]
pub(crate) struct LibrarySource {
    id: i64,
    fingerprint: String,
}

impl<'a> EventDraft<'a> {
    /// Apply template defaults only where the caller supplied no override.
    pub(crate) fn inherit(
        &mut self,
        id: Option<i64>,
        library: &'a [WorkoutItem],
    ) -> Result<Option<LibrarySource>, IntentError> {
        use sha2::{Digest, Sha256};
        let Some(id) = id else {
            return Ok(None);
        };
        if id <= 0 {
            return Err(IntentError::validation(
                "library_workout_id must be a positive item ID.",
            ));
        }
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
        self.name = self.name.or(Some(&template.name));
        self.description = self.description.or(template.description.as_deref());
        self.indoor = self.indoor.or(template.indoor);
        self.distance_m = self.distance_m.or(template
            .distance_meters
            .filter(|meters| meters.is_finite() && *meters > 0.0));
        self.sport = self.sport.or_else(|| template.sport_type());
        if self.duration.is_none() && self.duration_s.is_none() {
            self.duration_s = template
                .duration_seconds
                .filter(|s| s.is_finite() && *s > 0.0 && *s <= i64::MAX as f64)
                .map(|s| s.round() as i64);
        }
        let bytes = serde_json::to_vec(template)
            .map_err(|_| IntentError::internal("Could not encode the selected library workout."))?;
        Ok(Some(LibrarySource {
            id,
            fingerprint: hex::encode(Sha256::digest(bytes)),
        }))
    }

    pub(crate) fn prepare(self) -> Result<Event, IntentError> {
        let event_category = parse_category(self.category.unwrap_or("Workout"))?;
        if event_category == EventCategory::Workout
            && self.sport.is_none_or(|sport| sport.trim().is_empty())
        {
            return Err(IntentError::validation(
                "Specify new_type (Run, Ride, Swim, etc.) for a Workout; the sport cannot be inferred safely.",
            ));
        }

        let duration = self.duration.map(parse_duration_to_seconds).transpose()?;
        let exact_duration = self.duration_s;
        if exact_duration.is_some_and(|seconds| seconds <= 0)
            || duration
                .zip(exact_duration)
                .is_some_and(|(left, right)| left != right)
        {
            return Err(IntentError::validation(
                "Duration must be positive; new_duration and new_duration_s must agree when both are supplied.",
            ));
        }
        let moving_time = workout_duration(self.description, exact_duration.or(duration)).map_err(
            |error| match (error, self.description) {
                (IntentError::ValidationError(message), Some(description)) => {
                    let fragment: String = description.chars().take(160).collect();
                    IntentError::validation(format!("{message} Steps: {fragment:?}"))
                }
                (error, _) => error,
            },
        )?;
        validate_and_prepare_event(intervals_icu_client::Event {
            distance: self.distance_m,
            indoor: self.indoor,
            moving_time,
            id: None,
            start_date_local: self.local_start.to_owned(),
            name: self.name.unwrap_or("New Workout").to_owned(),
            category: event_category,
            description: self.description.map(str::to_owned),
            r#type: self.sport.map(str::to_owned),
        })
        .map_err(|e| IntentError::validation(validation_error_to_string(e)))
    }
}
