//! Modify-training actions: resolve_target_scope + the three action handlers.
//!
//! Extracted from `modify_training.rs` so the orchestrator
//! (`impl IntentHandler`) can stay focused on dispatch.
//!
//! Every method is a `pub(super)` member of [`super::ModifyTrainingHandler`];
//! they call back into the helpers defined in the parent module
//! for calendar selection and to the events domain for preparation.

use crate::content::ExecutionContext;
use crate::content::date::{parse_date, validate_date_range};
use crate::domains::workout_validator::{format_duration_short, validate_workout_description};
use crate::intents::idempotency::rejected_before_dispatch;
use crate::intents::{ContentBlock, IntentError, IntentOutput, OutputMetadata};
use intervals_icu_client::{Event, IntervalsClient};
use serde_json::Value;
use std::collections::HashSet;

use super::TargetScope;

mod modify;

// Explicit selectors and calendar results both become one upstream URL path segment.
fn valid_event_id(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
        && !id.contains(['/', '\\', '?', '#', '%'])
        && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

fn deletion_ids(events: &[Event]) -> Result<Vec<&str>, IntentError> {
    let ids = modify::matched_event_ids(events)?;
    if ids.len() > 1 {
        // The bulk endpoint sends numeric IDs. Reject aliases such as `1` and `01`.
        let mut numeric_ids = HashSet::with_capacity(ids.len());
        for id in &ids {
            if !id.parse::<i32>().is_ok_and(|id| numeric_ids.insert(id)) {
                return Err(IntentError::api(
                    "Bulk delete matched an invalid or duplicate numeric ID; no changes were made.",
                ));
            }
        }
    }
    Ok(ids)
}

pub(super) fn check_timing(description: Option<&str>) -> Result<(), IntentError> {
    if description.is_some_and(crate::domains::workout_validator::has_invalid_timing) {
        return Err(IntentError::validation(
            "Workout Builder repeats and timed steps must be positive.",
        ));
    }
    Ok(())
}

fn render_workout_validation(description: Option<&str>) -> Option<ContentBlock> {
    // Exact duration agreement has already been checked on the effective fields.
    let validation = validate_workout_description(description?, None);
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

impl super::ModifyTrainingHandler {
    pub(super) fn resolve_target_scope(input: &Value) -> Result<TargetScope, IntentError> {
        if input
            .get("target_description_contains")
            .is_some_and(|value| value.as_str().is_none_or(|s| s.trim().is_empty()))
        {
            return Err(IntentError::validation(
                "Specify a non-empty target_description_contains or omit the filter.",
            ));
        }
        if let Some(ids) = input.get("target_event_ids") {
            if [
                "target_date",
                "target_date_from",
                "target_date_to",
                "target_description_contains",
            ]
            .iter()
            .any(|key| input.get(key).is_some_and(|value| !value.is_null()))
            {
                return Err(IntentError::validation(
                    "Use target_event_ids alone, without date or text selectors.",
                ));
            }
            let ids: Vec<String> = serde_json::from_value(ids.clone()).map_err(|_| {
                IntentError::validation("target_event_ids must be an array of event IDs.")
            })?;
            let mut unique = HashSet::new();
            if ids.is_empty()
                || ids.len() > 500
                || ids
                    .iter()
                    .any(|id| !valid_event_id(id) || !unique.insert(id))
            {
                return Err(IntentError::validation(
                    "Provide 1 to 500 distinct, valid target_event_ids.",
                ));
            }
            let mut ids = ids;
            ids.sort();
            return Ok(TargetScope::Ids(ids));
        }
        let target_date = input.get("target_date").and_then(Value::as_str);
        let target_date_from = input.get("target_date_from").and_then(Value::as_str);
        let target_date_to = input.get("target_date_to").and_then(Value::as_str);

        match (target_date, target_date_from, target_date_to) {
            (Some(_), Some(_), _) | (Some(_), _, Some(_)) => Err(IntentError::validation(
                "Use target_date or a range, not both.",
            )),
            (Some(date), None, None) => {
                let parsed = parse_date(date, "target_date")?;
                Ok(TargetScope::Single(parsed))
            }
            (None, Some(start), Some(end)) => {
                let start_date = parse_date(start, "target_date_from")?;
                let end_date = parse_date(end, "target_date_to")?;
                validate_date_range(&start_date, &end_date, None)?;
                Ok(TargetScope::Range(start_date, end_date))
            }
            (None, Some(_), None) | (None, None, Some(_)) => Err(IntentError::validation(
                "target_date_from and target_date_to must be provided together.".to_string(),
            )),
            (None, None, None) => Err(IntentError::validation(
                "Provide target_date or target_date_from/target_date_to.".to_string(),
            )),
        }
    }

    pub(super) async fn modify_training_with_context(
        &self,
        input: &Value,
        client: &dyn IntervalsClient,
        ctx: &ExecutionContext,
    ) -> Result<IntentOutput, IntentError> {
        modify::modify_training_with_context(self, input, client, ctx).await
    }

    pub(super) async fn create_training(
        &self,
        input: &Value,
        client: &dyn IntervalsClient,
        parsed: &super::ModifyTrainingInput,
    ) -> Result<IntentOutput, IntentError> {
        let dry_run = parsed.dry_run;
        let library = if parsed.library_workout_id.is_some() {
            client
                .get_workout_library()
                .await
                .map_err(|_| {
                    IntentError::api(
                        "Could not read the workout library; no calendar event was created.",
                    )
                })
                .map_err(rejected_before_dispatch)?
        } else {
            Vec::new()
        };
        let mut draft = parsed.event_draft().map_err(rejected_before_dispatch)?;
        let source = draft
            .inherit(parsed.library_workout_id, &library)
            .map_err(rejected_before_dispatch)?;
        check_timing(draft.description).map_err(rejected_before_dispatch)?;
        let new_date = draft.local_start;
        let new_event = draft.prepare().map_err(rejected_before_dispatch)?;
        let new_name = &new_event.name;
        let new_duration = new_event
            .moving_time
            .map(|seconds| format!("{seconds} seconds"))
            .unwrap_or_else(|| "unspecified".into());

        let render = |mode: &str, events_created| {
            let mut output = IntentOutput::markdown(format!(
                "# Create Training - {mode}\n\nName: {new_name}\nDate: {new_date}\nDuration: {new_duration}"
            ))
            .with_metadata(OutputMetadata {
                events_created: Some(events_created),
                extra: std::collections::HashMap::from([
                    ("changes".into(), serde_json::json!([new_event])),
                    ("would_create".into(), serde_json::json!(1)),
                ]),
                ..Default::default()
            });
            output
                .content
                .extend(render_workout_validation(new_event.description.as_deref()));
            if let Some(source) = &source {
                output
                    .metadata
                    .extra
                    .insert("library_source".into(), serde_json::json!(source));
            }
            output
        };

        if dry_run || input.get("preview_id").is_some() || parsed.library_workout_id.is_some() {
            let mut preview = render(
                if dry_run {
                    "Preview (dry_run)"
                } else {
                    "Proposed event"
                },
                0,
            );
            if dry_run {
                preview.suggestions = vec![
                    "Review this exact change, then apply with dry_run=false and the returned preview_id, preserving other arguments and idempotency_token.".into(),
                    "Reuse the same idempotency_token only for the exact apply retry of this preview.".into(),
                ];
                preview.next_actions = vec![
                    "To apply this exact create: set dry_run=false and pass preview_id with the same payload and idempotency_token".into(),
                    "To change the workout type or date: adjust new_type/new_date and use a new idempotency_token".into(),
                    "To inspect the day first: analyze_training with target_type: period".into(),
                ];
            }
            if let Some(preview) = crate::intents::preview::guard(
                input,
                &serde_json::json!({"event":new_event, "library_source":source}),
                preview,
            )? {
                return Ok(preview);
            }
        }

        let mut expected = serde_json::to_value(&new_event).map_err(|_| {
            rejected_before_dispatch(IntentError::internal("Could not encode calendar event."))
        })?;
        if new_event.category == intervals_icu_client::EventCategory::Plan
            && new_event.r#type.is_none()
        {
            // A calendar marker must not silently become a sport-specific guide.
            expected["type"] = Value::Null;
        }
        let created = client
            .create_event(new_event.clone())
            .await
            .map_err(|_| IntentError::mutation_outcome_unknown(0, 1, 0))?;
        expected["id"] = serde_json::json!(created.id);
        let mut output = render("Created", 1)
            .with_suggestions(vec!["Training created successfully.".into()])
            .with_next_actions(vec![
                "To view the new workout: analyze_training with target_type: period".into(),
                "To modify it: modify_training with action: modify".into(),
            ]);
        super::verification::attach_verification(client, &[expected], &mut output).await;
        Ok(output)
    }

    pub(super) async fn delete_training_with_context(
        &self,
        input: &Value,
        client: &dyn IntervalsClient,
        ctx: &ExecutionContext,
    ) -> Result<IntentOutput, IntentError> {
        let desc_filter = input
            .get("target_description_contains")
            .and_then(Value::as_str);
        let target_scope = super::ModifyTrainingHandler::resolve_target_scope(input)?;
        let (mut matching, target_label) = self
            .find_matching_events(client, &target_scope)
            .await
            .map_err(rejected_before_dispatch)?;

        if let Some(desc) = desc_filter {
            matching.retain(|e| super::ModifyTrainingHandler::event_matches_description(e, desc));
        }

        let count = matching.len();
        matching.sort_by(|left, right| left.id.cmp(&right.id));
        let mut preview = IntentOutput::markdown(format!(
            "Delete Training - Preview (dry_run)\nTarget: {target_label}\nEvents to delete: {count}"
        ))
        .with_metadata(OutputMetadata {
            events_deleted: Some(0),
            extra: std::collections::HashMap::from([
                ("would_delete".into(), serde_json::json!(count)),
                ("changes".into(), serde_json::json!(matching)),
            ]),
            ..Default::default()
        });
        let ids = match deletion_ids(&matching) {
            Ok(ids) => ids,
            Err(_) if input["dry_run"] == true => {
                preview
                    .metadata
                    .extra
                    .insert("status".into(), "blocked".into());
                preview.metadata.extra.insert("writes".into(), 0.into());
                preview.content.push(ContentBlock::markdown(
                    "Deletion blocked. Check the selected event IDs and preview again. Bulk deletion requires distinct numeric IDs.",
                ));
                return Ok(preview);
            }
            Err(error) => return Err(rejected_before_dispatch(error)),
        };
        if let Some(output) =
            crate::intents::preview::guard(input, &serde_json::json!(matching), preview)?
        {
            return Ok(output);
        }

        if count > 1 {
            ctx.report_progress(
                0.0,
                Some(count as f64),
                Some(&format!("Deleting {count} matching calendar events")),
            )
            .await;
        }
        match ids.as_slice() {
            [] => (),
            [id] => client
                .delete_event(id)
                .await
                .map_err(|_| IntentError::mutation_outcome_unknown(0, 1, 0))?,
            _ => client
                .bulk_delete_events(ids.iter().copied().map(str::to_owned).collect())
                .await
                .map_err(|_| IntentError::mutation_outcome_unknown(0, count, 0))?,
        }
        if count > 1 {
            ctx.report_progress(
                count as f64,
                Some(count as f64),
                Some(&format!(
                    "Deletion request accepted for {count} calendar events. Checking the calendar."
                )),
            )
            .await;
        }

        let verification = super::verification::verify_deletions(client, &ids).await;
        let confirmed = count > 0 && verification.events_deleted == Some(count as u32);
        let summary = if count == 0 {
            "No matching events. No changes were sent."
        } else if confirmed {
            "Deleted"
        } else {
            "Deletion was accepted, but absence could not be fully verified. Inspect mismatches before further changes."
        };
        let mut output = IntentOutput::markdown(format!(
            "# Delete Training - {summary}\n\nTarget: {target_label}\nEvents selected: {count}"
        ))
        .with_metadata(verification);
        if confirmed {
            output
                .suggestions
                .push("Training deleted successfully.".into());
            output
                .next_actions
                .push("To create replacement: modify_training with action: create".into());
        }
        output
            .next_actions
            .push("To view calendar: analyze_training with target_type: period".into());
        Ok(output)
    }
}
