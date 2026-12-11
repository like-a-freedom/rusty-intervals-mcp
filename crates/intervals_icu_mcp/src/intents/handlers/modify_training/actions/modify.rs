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

    let content = render_preview(input, &matching, &target_label, dry_run);
    if !dry_run {
        apply_updates(client, &matching, &update_fields, ctx).await?;
    }

    let mut suggestions = vec!["Changes ready to apply.".into()];
    let mut next_actions = vec![
        "To apply changes: call again without dry_run".into(),
        "To view calendar: analyze_training with target_type: period".into(),
    ];
    if !dry_run {
        suggestions = vec!["Training modified successfully.".into()];
        next_actions =
            vec!["To view updated calendar: analyze_training with target_type: period".into()];
    }

    Ok(IntentOutput::new(content)
        .with_suggestions(suggestions)
        .with_next_actions(next_actions)
        .with_metadata(OutputMetadata {
            events_modified: Some(matching.len() as u32),
            ..Default::default()
        }))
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
    update_fields: &Value,
    ctx: &ExecutionContext,
) -> Result<(), IntentError> {
    let event_ids = matched_event_ids(matching)?;
    let total = event_ids.len();
    for (index, event_id) in event_ids.into_iter().enumerate() {
        client
            .update_event(event_id, update_fields)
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
