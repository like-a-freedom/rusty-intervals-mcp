use super::{PlanInputs, events};
use crate::content::date::parse_date;
use crate::domains::events::preparation::{EventDraft, LibrarySource};
use crate::domains::events::{validate_and_prepare_event, validation_error_to_string};
use crate::domains::workout_validator::validate_workout_syntax;
use crate::intents::{ContentBlock, IntentError};
use chrono::Datelike;
use intervals_icu_client::{Event, IntervalsClient};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct PlannedSession {
    /// Athlete-local date and time, YYYY-MM-DDTHH:MM:SS.
    local_start: String,
    /// Explicit sport, for example Ride, Run, Swim or WeightTraining.
    #[serde(skip_serializing_if = "Option::is_none")]
    sport: Option<String>,
    /// Set indoor or outdoor explicitly. Omit to keep the library or calendar default.
    #[serde(
        default,
        deserialize_with = "crate::intents::schema::optional_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    indoor: Option<bool>,
    /// Planned distance in meters. Duration still determines the weekly time budget.
    #[schemars(extend("exclusiveMinimum" = 0))]
    #[serde(
        default,
        deserialize_with = "crate::intents::schema::optional_distance_m",
        skip_serializing_if = "Option::is_none"
    )]
    distance_m: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Workout title.
    name: Option<String>,
    /// Planned duration in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 604800))]
    duration_s: Option<i64>,
    /// Copy an existing library workout, with its current content bound to the preview.
    #[serde(skip_serializing_if = "Option::is_none")]
    library_workout_id: Option<i64>,
    /// Use "- 5m Z2" lines for timed steps. A 3x header repeats the section.
    /// Include every recovery. Separate the next group with a blank line or heading.
    /// Omit for a duration-only timer. Put plain notes below the steps.
    #[serde(skip_serializing_if = "Option::is_none")]
    steps_text: Option<String>,
    /// Coach estimate in training-load points, for review only.
    #[serde(skip_serializing_if = "Option::is_none")]
    estimated_load: Option<f64>,
    /// Mark for spacing checks.
    #[serde(skip_serializing_if = "Option::is_none")]
    key_session: Option<bool>,
    /// Basis of prescribed zones or targets.
    #[serde(skip_serializing_if = "Option::is_none")]
    threshold_source: Option<String>,
}

fn validate_targets(steps: &str) -> Result<(), IntentError> {
    for line in steps
        .lines()
        .filter(|line| line.trim_start().starts_with('-'))
    {
        let bare_number = line
            .split_whitespace()
            .next_back()
            .is_some_and(|last| last.parse::<f64>().is_ok());
        if validate_workout_syntax(line).iter().any(|w| {
            w.category == "target_format" || (bare_number && w.category == "missing_target")
        }) {
            return Err(IntentError::validation(
                "A numeric workout target needs units, for example 250w or 90-95%.",
            ));
        }
    }
    Ok(())
}

pub(super) async fn build_draft(
    inputs: &PlanInputs,
    client: &dyn IntervalsClient,
) -> Result<(Vec<Event>, Vec<LibrarySource>), IntentError> {
    let needs_library = inputs.sessions.as_ref().is_some_and(|sessions| {
        sessions
            .iter()
            .any(|session| session.library_workout_id.is_some())
    });
    let library = if needs_library {
        client.get_workout_library().await.map_err(|_| {
            IntentError::api("Could not read the selected workout library; no events were created.")
        })?
    } else {
        Vec::new()
    };
    let mut sources = Vec::new();
    let mut draft = if let Some(sessions) = &inputs.sessions {
        if sessions.is_empty() {
            return Err(IntentError::validation(
                "sessions must contain at least one agreed session.",
            ));
        }
        let mut events = Vec::with_capacity(sessions.len());
        for (index, session) in sessions.iter().enumerate() {
            if session
                .estimated_load
                .is_some_and(|load| !load.is_finite() || load < 0.0)
            {
                return Err(IntentError::validation(
                    "estimated_load must be non-negative.",
                ));
            }
            if session
                .local_start
                .parse::<chrono::NaiveDateTime>()
                .is_err()
            {
                return Err(IntentError::validation(
                    "Use local_start YYYY-MM-DDTHH:MM:SS.",
                ));
            }
            let mut draft = EventDraft {
                local_start: &session.local_start,
                name: session.name.as_deref(),
                sport: session.sport.as_deref(),
                indoor: session.indoor,
                distance_m: session.distance_m,
                description: session.steps_text.as_deref(),
                duration_s: session.duration_s,
                duration: None,
                category: None,
            };
            if let Some(source) = draft.inherit(session.library_workout_id, &library)? {
                sources.push(source);
            }
            let event = draft.prepare().map_err(|error| {
                IntentError::validation(format!(
                    "sessions[{index}] ({}): {error}",
                    session.local_start
                ))
            })?;
            // Keep prose visible in a blocked preview even without a time estimate.
            let needs_steps = event.description.as_deref().is_some_and(|text| {
                !text.trim().is_empty()
                    && !crate::domains::workout_validator::has_workout_step(text)
            });
            if event
                .moving_time
                .map_or(!needs_steps, |seconds| seconds <= 0 || seconds > 604800)
            {
                return Err(IntentError::validation(
                    "Each session needs a positive duration within the weekly budget.",
                ));
            }
            if let Some(steps) = &event.description {
                validate_targets(steps)?;
            }
            events.push(event);
        }
        events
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
            .map(validate_and_prepare_event)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| IntentError::validation(validation_error_to_string(error)))?
    };
    draft.retain(|event| {
        event
            .start_date_local
            .get(..10)
            .and_then(|date| parse_date(date, "local_start").ok())
            .is_some_and(|date| date >= inputs.start_date && date <= inputs.end_date)
    });
    if inputs
        .sessions
        .as_ref()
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
        .array_windows::<2>()
        .any(|pair| pair[0].start_date_local == pair[1].start_date_local)
    {
        return Err(IntentError::validation(
            "Two sessions have the same local start time. Resolve the collision before applying.",
        ));
    }
    Ok((draft, sources))
}

/// Add a timer only after reviewing the coach's original instructions.
pub(super) fn add_timers(events: &mut [Event], template: bool) -> Result<bool, IntentError> {
    let mut added = false;
    for event in events {
        let note = event.description.as_deref().unwrap_or_default();
        if !template && !note.trim().is_empty() {
            continue;
        }
        let seconds = event.moving_time.filter(|s| *s > 0).ok_or_else(|| {
            IntentError::validation(
                "The time budget must allow a positive duration for each session.",
            )
        })?;
        event.description = Some(if note.trim().is_empty() {
            format!("- {seconds}s")
        } else {
            format!("- {seconds}s\n\n{note}")
        });
        added = true;
    }
    Ok(added)
}

/// Weekly totals describe this draft only. Missing load estimates stay unknown.
pub(super) fn review(
    events: &[Event],
    bounds: &PlanInputs,
    context: &super::context::PlanningContext,
) -> Result<Value, IntentError> {
    let prescriptions: BTreeMap<_, _> = bounds
        .sessions
        .iter()
        .flatten()
        .filter_map(|s| Some((s.local_start.parse::<chrono::NaiveDateTime>().ok()?, s)))
        .collect();
    let mut occupied: BTreeSet<_> = context
        .past_events
        .iter()
        .filter(|event| event.category != intervals_icu_client::EventCategory::Note)
        .filter_map(|event| crate::engines::shared::parse_activity_date(&event.start_date_local))
        .collect();
    let mut key_starts = Vec::new();
    let mut missing_instructions = Vec::new();
    let mut sources = Vec::new();
    let mut weeks = BTreeMap::new();
    let mut previous_end = None;
    for event in events {
        let start = event
            .start_date_local
            .parse::<chrono::NaiveDateTime>()
            .map_err(|_| IntentError::validation("Invalid local session start."))?;
        if previous_end.is_some_and(|end| start < end) {
            return Err(IntentError::validation(
                "Session times overlap. Adjust the dates or durations before confirming.",
            ));
        }
        previous_end = start.checked_add_signed(chrono::Duration::seconds(
            event.moving_time.unwrap_or_default(),
        ));
        occupied.insert(start.date());
        let week = start.iso_week();
        let entry = weeks
            .entry((week.year(), week.week()))
            .or_insert((0i64, Some(0.0)));
        entry.0 += event.moving_time.unwrap_or_default();
        let session = prescriptions.get(&start);
        entry.1 = entry
            .1
            .zip(session.and_then(|s| s.estimated_load))
            .map(|(sum, load)| sum + load);
        if session.is_some_and(|s| s.key_session == Some(true)) {
            key_starts.push(start);
            if event
                .description
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
            {
                missing_instructions.push(&event.start_date_local);
            }
        }
        if let Some(source) = session
            .and_then(|s| s.threshold_source.as_deref())
            .filter(|s| !s.trim().is_empty())
        {
            sources.push(json!({"local_start":event.start_date_local,"source":source}));
        }
    }
    let gaps = key_starts
        .array_windows::<2>()
        .map(|w| (w[1] - w[0]).num_seconds())
        .collect::<Vec<_>>();
    let mut rest = Vec::new();
    for date in bounds
        .start_date
        .iter_days()
        .take_while(|d| *d <= bounds.end_date)
    {
        let week = date.iso_week();
        weeks.entry((week.year(), week.week())).or_insert((0, None));
        if !occupied.contains(&date) {
            rest.push(date);
        }
    }
    let baseline = context
        .historical_volume
        .map(|h| (h.moving_avg_hours * 3600.0).round() as i64);
    let mut previous = None;
    let mut rows = Vec::new();
    let mut unknowns = Vec::new();
    if sources.len() != events.len() {
        unknowns.push("threshold_provenance");
    }
    if baseline.is_none() {
        unknowns.push("recent_weekly_moving_seconds");
    }
    for ((year, week), (seconds, load)) in weeks {
        if seconds as f64 > bounds.max_hours * 3600.0 {
            return Err(IntentError::validation(
                "The agreed sessions exceed max_hours_per_week.",
            ));
        }
        if seconds > 0 && load.is_none() && !unknowns.contains(&"session_training_load") {
            unknowns.push("session_training_load");
        }
        rows.push(
            json!({"week":format!("{year}-W{week:02}"),"seconds":seconds,"estimated_load":load,
            "change_seconds":previous.map(|prior:i64|seconds-prior),
            "vs_recent_average_seconds":baseline.map(|mean|seconds-mean)}),
        );
        previous = Some(seconds);
    }
    Ok(
        json!({"total_seconds":events.iter().filter_map(|e|e.moving_time).sum::<i64>(),
        "weeks":rows,"missing_instructions":missing_instructions,"rest_dates":rest,"key_start_gaps_s":gaps,"threshold_sources":sources,
        "estimated_load_source":"coach_input","recent_weekly_moving_seconds":baseline,"unknowns":unknowns}),
    )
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
                    event
                        .description
                        .clone()
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "No instructions".into()),
                ]
            })
            .collect(),
    )]
}
