//! Modify-training actions: resolve_target_scope + the three action handlers.
//!
//! Extracted from `modify_training.rs` so the orchestrator
//! (`impl IntentHandler`) can stay focused on dispatch.
//!
//! Every method is a `pub(super)` member of [`super::ModifyTrainingHandler`];
//! they call back into the helpers defined in the parent module
//! (notably `find_matching_events`, `fetch_events_*`,
//! `event_matches_description`, and `parse_duration_to_seconds`).

use crate::content::ExecutionContext;
use crate::content::date::{parse_date, validate_date_range};
use crate::domains::events::{validate_and_prepare_event, validation_error_to_string};
use crate::domains::workout_validator::{format_duration_short, validate_workout_description};
use crate::intents::{ContentBlock, IntentError, IntentOutput, OutputMetadata};
use intervals_icu_client::IntervalsClient;
use serde_json::Value;
use std::collections::HashSet;

use super::TargetScope;

mod modify;

impl super::ModifyTrainingHandler {
    pub(super) fn resolve_target_scope(input: &Value) -> Result<TargetScope, IntentError> {
        let target_date = input.get("target_date").and_then(Value::as_str);
        let target_date_from = input.get("target_date_from").and_then(Value::as_str);
        let target_date_to = input.get("target_date_to").and_then(Value::as_str);

        match (target_date, target_date_from, target_date_to) {
            (Some(date), _, _) => {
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
        dry_run: bool,
        ctx: &ExecutionContext,
    ) -> Result<IntentOutput, IntentError> {
        modify::modify_training_with_context(self, input, client, dry_run, ctx).await
    }

    pub(super) fn prepare_create_event(
        input: &Value,
    ) -> Result<intervals_icu_client::Event, IntentError> {
        let new_date = input
            .get("new_date")
            .or_else(|| input.get("target_date"))
            .and_then(Value::as_str)
            .ok_or_else(|| {
                IntentError::validation("Missing required field for create: new_date")
            })?;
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

        validate_and_prepare_event(intervals_icu_client::Event {
            moving_time: input
                .get("new_duration")
                .and_then(Value::as_str)
                .map(super::ModifyTrainingHandler::parse_duration_to_seconds)
                .transpose()?,
            id: None,
            start_date_local: new_date.to_string(),
            name: new_name.to_string(),
            category: event_category,
            description: new_description,
            r#type: new_type,
        })
        .map_err(|e| IntentError::validation(validation_error_to_string(e)))
    }

    pub(super) async fn create_training(
        &self,
        input: &Value,
        client: &dyn IntervalsClient,
        dry_run: bool,
    ) -> Result<IntentOutput, IntentError> {
        let new_event = Self::prepare_create_event(input)?;
        let new_date = input
            .get("new_date")
            .or_else(|| input.get("target_date"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let new_name = input
            .get("new_name")
            .and_then(Value::as_str)
            .unwrap_or("New Workout");
        let new_duration = input
            .get("new_duration")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                new_event
                    .moving_time
                    .map(|seconds| format_duration_short(seconds as u32))
            })
            .unwrap_or_else(|| "unspecified".into());

        if !dry_run {
            let _created = client
                .create_event(new_event.clone())
                .await
                .map_err(|_| IntentError::mutation_outcome_unknown(0, 1, 0))?;
        }

        let mut content = Vec::new();
        let mode = if dry_run {
            "Preview (dry_run)"
        } else {
            "Created"
        };
        content.push(ContentBlock::markdown(format!(
            "# Create Training - {}\n\nName: {}\nDate: {}\nDuration: {}",
            mode, new_name, new_date, new_duration
        )));

        // Workout Builder validation: run syntax checks on new_description
        if let Some(desc) = input.get("new_description").and_then(Value::as_str) {
            let expected_secs = input
                .get("new_duration")
                .and_then(Value::as_str)
                .and_then(|d| super::ModifyTrainingHandler::parse_duration_to_seconds(d).ok())
                .map(|s| s as u32);
            let validation = validate_workout_description(desc, expected_secs);

            if !validation.warnings.is_empty() {
                let mut warn_lines = vec!["⚠️ **Workout Builder Warnings:**".to_string()];
                for w in &validation.warnings {
                    warn_lines.push(format!("- **{}:** {}", w.category, w.message));
                }
                if validation.total_step_seconds > 0 {
                    warn_lines.push(format!(
                        "\nSteps: {}, total duration: {}",
                        validation.step_count,
                        format_duration_short(validation.total_step_seconds)
                    ));
                }
                content.push(ContentBlock::markdown(warn_lines.join("\n")));
            }
        }

        let suggestions = if dry_run {
            vec![
                "Ready to create. Call again without dry_run to apply.".into(),
                "Reuse the same idempotency_token only for the exact apply retry of this preview."
                    .into(),
            ]
        } else {
            vec!["Training created successfully.".into()]
        };

        let next_actions = if dry_run {
            vec![
                "To apply this exact create: call again without dry_run using the same payload and idempotency_token".into(),
                "To change the workout type or date: adjust new_type/new_date and use a new idempotency_token".into(),
                "To inspect the day first: analyze_training with target_type: period".into(),
            ]
        } else {
            vec![
                "To view the new workout: analyze_training with target_type: period".into(),
                "To modify it: modify_training with action: modify".into(),
            ]
        };

        Ok(IntentOutput::new(content)
            .with_suggestions(suggestions)
            .with_next_actions(next_actions)
            .with_metadata(OutputMetadata {
                events_created: Some(u32::from(!dry_run)),
                extra: std::collections::HashMap::from([
                    ("changes".into(), serde_json::json!([new_event])),
                    ("would_create".into(), serde_json::json!(1)),
                ]),
                ..Default::default()
            }))
    }

    pub(super) async fn delete_training_with_context(
        &self,
        input: &Value,
        client: &dyn IntervalsClient,
        dry_run: bool,
        ctx: &ExecutionContext,
    ) -> Result<IntentOutput, IntentError> {
        let desc_filter = input
            .get("target_description_contains")
            .and_then(Value::as_str);
        let target_scope = super::ModifyTrainingHandler::resolve_target_scope(input)?;
        let (mut matching, target_label) = self.find_matching_events(client, &target_scope).await?;

        if let Some(desc) = desc_filter {
            matching.retain(|e| super::ModifyTrainingHandler::event_matches_description(e, desc));
        }

        let count = matching.len();

        if !dry_run {
            if count > 1 {
                ctx.report_progress(
                    0.0,
                    Some(count as f64),
                    Some(&format!("Deleting {count} matching calendar events")),
                )
                .await;
            }
            let ids = modify::matched_event_ids(&matching)?;
            match ids.as_slice() {
                [] => (),
                [id] => client
                    .delete_event(id)
                    .await
                    .map_err(|_| IntentError::mutation_outcome_unknown(0, 1, 0))?,
                _ => {
                    // The bulk endpoint sends numeric IDs; reject aliases such as `1` and `01`.
                    let mut numeric_ids = HashSet::with_capacity(ids.len());
                    for id in &ids {
                        if !id.parse::<i32>().is_ok_and(|id| numeric_ids.insert(id)) {
                            return Err(IntentError::api(
                                "Bulk delete matched an invalid or duplicate numeric ID; no changes were made.",
                            ));
                        }
                    }
                    client
                        .bulk_delete_events(ids.into_iter().map(str::to_owned).collect())
                        .await
                        .map_err(|_| IntentError::mutation_outcome_unknown(0, count, 0))?;
                }
            }
            if count > 1 {
                ctx.report_progress(
                    count as f64,
                    Some(count as f64),
                    Some(&format!("Deleted {count} calendar events")),
                )
                .await;
            }
        }

        let mut content = Vec::new();
        let mode = if dry_run {
            "Preview (dry_run)"
        } else {
            "Deleted"
        };
        content.push(ContentBlock::markdown(format!(
            "# Delete Training - {}\n\nTarget: {}\nEvents to delete: {}",
            mode, target_label, count
        )));

        let suggestions = if dry_run {
            vec![format!(
                "{} event(s) will be deleted. Call again without dry_run to confirm.",
                count
            )]
        } else {
            vec!["Training deleted successfully.".into()]
        };

        let next_actions = vec![
            "To create replacement: modify_training with action: create".into(),
            "To view calendar: analyze_training with target_type: period".into(),
        ];

        Ok(IntentOutput::new(content)
            .with_suggestions(suggestions)
            .with_next_actions(next_actions)
            .with_metadata(OutputMetadata {
                events_deleted: Some(count as u32),
                ..Default::default()
            }))
    }
}
