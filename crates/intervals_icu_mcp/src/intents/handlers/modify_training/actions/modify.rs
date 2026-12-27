use crate::content::ExecutionContext;
use crate::domains::workout_validator::{format_duration_short, validate_workout_description};
use crate::intents::{ContentBlock, IntentError, IntentOutput, OutputMetadata};
use intervals_icu_client::{Event, IntervalsClient};
use serde_json::Value;

use super::super::ModifyTrainingHandler;

/// Execute the modify action while preserving matching, preview, and mutation order.
pub(super) async fn modify_training_with_context(
    handler: &ModifyTrainingHandler,
    input: &Value,
    client: &dyn IntervalsClient,
    dry_run: bool,
    ctx: &ExecutionContext,
) -> Result<IntentOutput, IntentError> {
    let description_filter = input
        .get("target_description_contains")
        .and_then(Value::as_str);
    let target_scope = ModifyTrainingHandler::resolve_target_scope(input)?;
    let update_fields = ModifyTrainingHandler::build_update_fields(input)?;

    let (mut matching, target_label) = handler.find_matching_events(client, &target_scope).await?;
    let events_before_filter = matching.len();

    if let Some(description) = description_filter {
        matching
            .retain(|event| ModifyTrainingHandler::event_matches_description(event, description));
        tracing::debug!(
            "After description filter '{}': {} events remain",
            description,
            matching.len()
        );
    }

    if matching.is_empty() {
        return Ok(render_no_matches(
            description_filter,
            events_before_filter,
            &target_label,
        ));
    }

    matching.sort_by(|left, right| left.id.cmp(&right.id));
    let mut per_event_fields = Vec::new();
    for event in &matching {
        let mut fields = update_fields.clone();
        if let Some(days) = input.get("shift_days").and_then(Value::as_i64) {
            let start = crate::domains::events::normalize_event_start(&event.start_date_local)
                .ok_or_else(|| {
                    IntentError::validation("Selected event has an invalid local start time.")
                })?;
            let date =
                chrono::NaiveDate::parse_from_str(&start[..10], "%Y-%m-%d").map_err(|_| {
                    IntentError::validation("Selected event has an invalid local date.")
                })?;
            let delta = chrono::Duration::try_days(days)
                .ok_or_else(|| IntentError::validation("shift_days is too large."))?;
            let shifted = date.checked_add_signed(delta).ok_or_else(|| {
                IntentError::validation("The shifted local date is out of range.")
            })?;
            fields["start_date_local"] = serde_json::json!(format!("{}{}", shifted, &start[10..]));
        }
        per_event_fields.push(fields);
    }
    let mut destination_calendar = Vec::new();
    let mut conflicts = Vec::new();
    if per_event_fields
        .iter()
        .any(|f| f.get("start_date_local").is_some() || f.get("moving_time").is_some())
    {
        let mut proposed = Vec::new();
        let mut dates = Vec::new();
        for (original, fields) in matching.iter().zip(&per_event_fields) {
            let mut event = original.clone();
            let start = fields["start_date_local"]
                .as_str()
                .unwrap_or(&original.start_date_local);
            event.start_date_local = crate::domains::events::normalize_event_start(start)
                .ok_or_else(|| IntentError::validation("Invalid local start"))?;
            event.moving_time = fields["moving_time"].as_i64().or(original.moving_time);
            let start =
                chrono::NaiveDateTime::parse_from_str(&event.start_date_local, "%Y-%m-%dT%H:%M:%S")
                    .map_err(|_| IntentError::validation("Invalid local time"))?;
            let end = chrono::Duration::try_seconds(event.moving_time.unwrap_or(0))
                .and_then(|d| start.checked_add_signed(d))
                .ok_or_else(|| IntentError::validation("Invalid event duration"))?;
            dates.extend([start.date(), end.date()]);
            proposed.push(event);
        }
        if let (Some(first), Some(last)) = (dates.iter().min(), dates.iter().max()) {
            destination_calendar = client
                .get_events_range(first.pred_opt().unwrap_or(*first), *last)
                .await
                .map_err(|_| {
                    IntentError::api(
                        "The destination calendar could not be verified; no changes were sent.",
                    )
                })?;
            destination_calendar.sort_by(|left, right| left.id.cmp(&right.id));
        }
        let unselected = destination_calendar
            .iter()
            .filter(|other| !matching.iter().any(|selected| selected.id == other.id));
        for (idx, event) in proposed.iter().enumerate() {
            for other in unselected
                .clone()
                .filter(|o| calendar_collision(event, o))
                .chain(
                    proposed[idx + 1..]
                        .iter()
                        .filter(|o| calendar_collision(event, o) || calendar_collision(o, event)),
                )
            {
                conflicts.push(serde_json::json!({"event_id":event.id,"conflicting_event_id":other.id,"local_start":other.start_date_local}));
            }
        }
    }
    let changes = matching
        .iter()
        .zip(&per_event_fields)
        .map(|(event, fields)| {
            let mut before = serde_json::json!(event);
            if let Some(fields_before) = before.as_object_mut() {
                fields_before.retain(|key, _| {
                    matches!(
                        key.as_str(),
                        "id" | "start_date_local" | "name" | "category" | "type"
                    ) || fields.get(key).is_some()
                });
            }
            serde_json::json!({"before":before,"fields":fields})
        })
        .collect::<Vec<_>>();
    let preview = IntentOutput::new(render_preview(input, &matching, &target_label, true))
        .with_metadata(OutputMetadata {
            events_modified: Some(0),
            extra: std::collections::HashMap::from([
                ("would_modify".into(), serde_json::json!(matching.len())),
                ("conflicts".into(), serde_json::json!(conflicts)),
                ("changes".into(), serde_json::json!(changes)),
            ]),
            ..Default::default()
        });
    let snapshot = serde_json::json!({"events": matching, "fields": per_event_fields,"destination_calendar":destination_calendar});
    if let Some(output) = crate::intents::preview::guard(input, &snapshot, preview)? {
        return Ok(output);
    }
    if !conflicts.is_empty() {
        return Ok(IntentOutput::markdown(
            "Calendar conflicts block this move. No changes were sent.",
        )
        .with_metadata(OutputMetadata {
            events_modified: Some(0),
            extra: std::collections::HashMap::from([
                ("status".into(), serde_json::json!("blocked")),
                ("writes".into(), serde_json::json!(0)),
                ("conflicts".into(), serde_json::json!(conflicts)),
            ]),
            ..Default::default()
        }));
    }
    let content = render_preview(input, &matching, &target_label, dry_run);
    if !dry_run {
        apply_updates(client, &matching, &per_event_fields, ctx).await?;
    }

    let mut suggestions = vec!["Changes ready to apply.".into()];
    let mut next_actions = vec![
        "To apply changes: set dry_run=false and pass preview_id with unchanged arguments and idempotency_token".into(),
        "To view calendar: analyze_training with target_type: period".into(),
    ];
    if !dry_run {
        suggestions = vec!["Training modified successfully.".into()];
        next_actions =
            vec!["To view updated calendar: analyze_training with target_type: period".into()];
    }

    let mut output = IntentOutput::new(content)
        .with_suggestions(suggestions)
        .with_next_actions(next_actions)
        .with_metadata(OutputMetadata {
            events_modified: Some(if dry_run { 0 } else { matching.len() as u32 }),
            extra: std::collections::HashMap::from([
                ("would_modify".into(), serde_json::json!(matching.len())),
                ("changes".into(), serde_json::json!(changes)),
            ]),
            ..Default::default()
        });
    let expected = matching
        .iter()
        .zip(&per_event_fields)
        .map(|(event, update_fields)| {
            let mut value = serde_json::to_value(event)
                .map_err(|_| IntentError::internal("Could not encode the changed event."))?;
            if let (Some(target), Some(fields)) = (value.as_object_mut(), update_fields.as_object())
            {
                target.extend(fields.clone());
            }
            Ok(value)
        })
        .collect::<Result<Vec<Value>, IntentError>>()?;
    super::super::verification::attach_verification(client, &expected, &mut output).await;
    Ok(output)
}

fn render_no_matches(
    description_filter: Option<&str>,
    events_before_filter: usize,
    target_label: &str,
) -> IntentOutput {
    let mut content = vec![ContentBlock::markdown(
        "# Modify Training\n\nStatus: No events found".to_string(),
    )];
    let mut summary = Vec::new();
    let mut suggestions = Vec::new();
    let mut next_actions = Vec::new();

    if let Some(description) = description_filter
        && events_before_filter > 0
    {
        summary.push("  No events matched the provided description filter".into());
        summary.push(format!(
            "  The date has scheduled training, but none matched '{description}'"
        ));
        summary.push(format!("  Search filter: '{description}'"));

        suggestions.push(
            "Try a broader description filter or omit it to see all events on that date".into(),
        );
        suggestions.push("Use analyze_training with target_type: period to inspect the scheduled workouts before modifying them".into());
        next_actions.push("To inspect the date: analyze_training with target_type: period".into());
        next_actions.push("To retry without the filter: modify_training with the same target_date and no target_description_contains".into());
        next_actions.push(
            "To create an additional workout instead: modify_training with action: create".into(),
        );
    } else {
        summary.push(format!("  No training events scheduled for {target_label}"));
        summary.push("  This date appears to be free".into());
        if let Some(description) = description_filter {
            summary.push(format!("  Search filter: '{description}'"));
        }

        suggestions.push("Check a different date for existing workouts".into());
        suggestions.push("Use action: create to add a new workout instead".into());
        suggestions.push("View your calendar to find scheduled workouts".into());
        next_actions
            .push("To modify a different date: modify_training with different target_date".into());
        next_actions
            .push("To view scheduled workouts: analyze_training with target_type: period".into());
        next_actions.push("To create a new workout: modify_training with action: create".into());
    }

    content.push(ContentBlock::markdown(summary.join("\n")));
    IntentOutput::new(content)
        .with_suggestions(suggestions)
        .with_next_actions(next_actions)
}

fn render_preview(
    input: &Value,
    matching: &[Event],
    target_label: &str,
    dry_run: bool,
) -> Vec<ContentBlock> {
    let mode = if dry_run {
        "Preview (dry_run)"
    } else {
        "Changes Applied"
    };
    let mut content = vec![ContentBlock::markdown(format!(
        "# Modify Training - {mode}\n\nAction: modify\nTarget: {target_label}\nAffected: {} event(s)",
        matching.len()
    ))];

    let new_date = input.get("new_date").and_then(Value::as_str);
    let mut rows = Vec::new();
    for event in matching {
        let event_title = event.name.clone();
        if let Some(new_date) = new_date {
            rows.push(vec![
                "Date".into(),
                event_title.clone(),
                new_date.to_string(),
            ]);
        }
        if let Some(new_name) = input.get("new_name").and_then(Value::as_str) {
            rows.push(vec![
                "Name".into(),
                event_title.clone(),
                new_name.to_string(),
            ]);
        }
        if let Some(new_description) = input.get("new_description").and_then(Value::as_str) {
            rows.push(vec![
                "Description".into(),
                event_title.clone(),
                new_description.to_string(),
            ]);
        }
        if let Some(new_duration) = input.get("new_duration").and_then(Value::as_str) {
            rows.push(vec![
                "Duration".into(),
                event_title.clone(),
                new_duration.to_string(),
            ]);
        }
    }
    if !rows.is_empty() {
        content.push(ContentBlock::table(
            vec!["Field".into(), "Event".into(), "New".into()],
            rows,
        ));
    }

    if let Some(block) = render_workout_validation(input) {
        content.push(block);
    }
    content
}

fn render_workout_validation(input: &Value) -> Option<ContentBlock> {
    let description = input.get("new_description").and_then(Value::as_str)?;
    let expected_seconds = input
        .get("new_duration")
        .and_then(Value::as_str)
        .and_then(|duration| ModifyTrainingHandler::parse_duration_to_seconds(duration).ok())
        .map(|seconds| seconds as u32);
    let validation = validate_workout_description(description, expected_seconds);
    if validation.warnings.is_empty() {
        return None;
    }

    let mut warning_lines = vec!["⚠️ **Workout Builder Warnings:**".to_string()];
    for warning in &validation.warnings {
        warning_lines.push(format!("- **{}:** {}", warning.category, warning.message));
    }
    if validation.total_step_seconds > 0 {
        warning_lines.push(format!(
            "\nSteps: {}, total duration: {}",
            validation.step_count,
            format_duration_short(validation.total_step_seconds)
        ));
    }
    Some(ContentBlock::markdown(warning_lines.join("\n")))
}

async fn apply_updates(
    client: &dyn IntervalsClient,
    matching: &[Event],
    update_fields: &[Value],
    ctx: &ExecutionContext,
) -> Result<(), IntentError> {
    let event_ids = matched_event_ids(matching)?;
    let total = event_ids.len();
    for (index, event_id) in event_ids.into_iter().enumerate() {
        client
            .update_event(event_id, &update_fields[index])
            .await
            .map_err(|_| {
                IntentError::mutation_outcome_unknown(
                    index,
                    matching.len(),
                    matching.len() - index - 1,
                )
            })?;
        if total > 1 {
            ctx.report_progress(
                (index + 1) as f64,
                Some(total as f64),
                Some(&format!("Updated {}/{total} events", index + 1)),
            )
            .await;
        }
    }
    Ok(())
}

pub(super) fn matched_event_ids(events: &[Event]) -> Result<Vec<&str>, IntentError> {
    events
        .iter()
        .map(|event| {
            event
                .id
                .as_deref()
                .filter(|id| !id.is_empty() && *id == id.trim() && !matches!(*id, "." | ".."))
                .ok_or_else(|| {
                    IntentError::api(
                        "Matched event has a missing or invalid ID; no changes were made.",
                    )
                })
        })
        .collect()
}

fn calendar_collision(event: &Event, other: &Event) -> bool {
    use intervals_icu_client::EventCategory;
    let start = &event.start_date_local;
    let Some(other_start) = crate::domains::events::normalize_event_start(&other.start_date_local)
    else {
        return true;
    };
    let (Some(day), Some(other_day)) = (start.get(..10), other_start.get(..10)) else {
        return true;
    };
    if day == other_day
        && matches!(
            other.category,
            EventCategory::RaceA
                | EventCategory::RaceB
                | EventCategory::RaceC
                | EventCategory::Sick
                | EventCategory::Injured
                | EventCategory::Holiday
        )
    {
        return true;
    }
    let (Some(left), Some(right)) = (
        start.get(..19).and_then(|value| {
            chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S").ok()
        }),
        other_start.get(..19).and_then(|value| {
            chrono::NaiveDateTime::parse_from_str(value, "%Y-%m-%dT%H:%M:%S").ok()
        }),
    ) else {
        return true;
    };
    if left == right {
        return true;
    }
    let (Some(left_seconds), Some(right_seconds)) = (event.moving_time, other.moving_time) else {
        return false;
    };
    let (Some(left_end), Some(right_end)) = (
        chrono::Duration::try_seconds(left_seconds)
            .and_then(|duration| left.checked_add_signed(duration)),
        chrono::Duration::try_seconds(right_seconds)
            .and_then(|duration| right.checked_add_signed(duration)),
    ) else {
        return true;
    };
    left < right_end && right < left_end
}
