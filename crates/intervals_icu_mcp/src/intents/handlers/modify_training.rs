use crate::content::ExecutionContext;
use crate::domains::events::normalize_event_start;
use crate::intents::{IdempotencyCache, IntentError, IntentHandler, IntentOutput};
use async_trait::async_trait;
use chrono::NaiveDate;
use intervals_icu_client::Event;
use intervals_icu_client::IntervalsClient;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
/// Modify Training Intent Handler
///
/// Modifies existing training (CRUD: modify, create, delete).
use std::sync::Arc;

use crate::content::date::{filter_events_by_date, filter_events_by_range, validate_date_range};
use crate::engines::dedupe::dedupe_and_sort_events;

pub struct ModifyTrainingHandler;

mod actions;
pub(super) mod verification;

const SINGLE_SCOPE_LIMIT: u32 = 200;
const RANGE_SCOPE_LIMIT: u32 = 500;

impl ModifyTrainingHandler {
    pub fn new() -> Self {
        Self
    }

    pub(crate) fn validate_before_write(input: &Value) -> Result<(), IntentError> {
        let input = crate::intents::schema::decode_input::<ModifyTrainingInput>(input.clone())?;
        let input = &input;
        let action = input
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| IntentError::validation("Missing required field: action"))?;
        if (matches!(action, "modify" | "delete") || input.get("library_workout_id").is_some())
            && input
                .get("preview_id")
                .and_then(Value::as_str)
                .is_none_or(|id| id.trim().is_empty())
        {
            return Err(IntentError::validation(
                "Preview required before writing. Run dry_run=true, then pass preview_id with the same arguments and idempotency_token.",
            ));
        }
        match action {
            "modify" => {
                Self::resolve_target_scope(input)?;
                Self::build_update_fields(input)?;
            }
            "delete" => {
                Self::resolve_target_scope(input)?;
            }
            "create" => {
                if let Some(id) = input.get("library_workout_id") {
                    if !id.as_i64().is_some_and(|id| id > 0) {
                        return Err(IntentError::validation(
                            "library_workout_id must be a positive library item ID.",
                        ));
                    }
                    let mut local = input.clone();
                    if local.get("new_type").is_none() {
                        local["new_type"] = serde_json::json!("LibraryTemplate");
                    }
                    Self::prepare_create_event(&local)?;
                } else {
                    Self::prepare_create_event(input)?;
                }
            }
            _ => {
                return Err(IntentError::validation(format!(
                    "Invalid action: {}. Must be 'modify', 'create', or 'delete'",
                    action
                )));
            }
        }
        Ok(())
    }

    async fn fetch_events_between(
        &self,
        client: &dyn IntervalsClient,
        start_date: &NaiveDate,
        end_date: &NaiveDate,
        _limit: u32,
    ) -> Result<Vec<Event>, IntentError> {
        client
            .get_events_range(*start_date, *end_date)
            .await
            .map_err(|e| IntentError::api(e.to_string()))
            .map(dedupe_and_sort_events)
    }

    async fn fetch_events_for_date(
        &self,
        client: &dyn IntervalsClient,
        target_date: &NaiveDate,
    ) -> Result<Vec<Event>, IntentError> {
        self.fetch_events_between(client, target_date, target_date, SINGLE_SCOPE_LIMIT)
            .await
    }

    async fn fetch_events_for_range(
        &self,
        client: &dyn IntervalsClient,
        start_date: &NaiveDate,
        end_date: &NaiveDate,
    ) -> Result<Vec<Event>, IntentError> {
        validate_date_range(start_date, end_date, None)?;

        self.fetch_events_between(client, start_date, end_date, RANGE_SCOPE_LIMIT)
            .await
    }

    async fn find_matching_events(
        &self,
        client: &dyn IntervalsClient,
        target_scope: &TargetScope,
    ) -> Result<(Vec<Event>, String), IntentError> {
        match target_scope {
            TargetScope::Ids(ids) => {
                let mut events = Vec::new();
                for id in ids {
                    let event = client.get_event(id).await.map_err(|error| {
                        IntentError::api(format!("Cannot resolve selected event: {error}"))
                    })?;
                    if event.id.as_deref() != Some(id.as_str()) {
                        return Err(IntentError::api(
                            "Selected event ID does not match the upstream response.",
                        ));
                    }
                    events.push(event);
                }
                Ok((
                    events,
                    format!("{} explicitly selected event(s)", ids.len()),
                ))
            }
            TargetScope::Single(target_date) => {
                let events = self.fetch_events_for_date(client, target_date).await?;
                let matching = filter_events_by_date(&events, target_date)
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>();
                Ok((matching, target_date.to_string()))
            }
            TargetScope::Range(start_date, end_date) => {
                let events = self
                    .fetch_events_for_range(client, start_date, end_date)
                    .await?;
                let matching = filter_events_by_range(&events, start_date, end_date)
                    .into_iter()
                    .cloned()
                    .collect::<Vec<_>>();
                Ok((matching, format!("{} to {}", start_date, end_date)))
            }
        }
    }

    fn event_matches_description(event: &Event, filter: &str) -> bool {
        let needle = filter.to_lowercase();
        event.name.to_lowercase().contains(&needle)
            || event
                .description
                .as_ref()
                .is_some_and(|description| description.to_lowercase().contains(&needle))
    }

    fn parse_duration_to_seconds(duration: &str) -> Result<i64, IntentError> {
        let parts = duration.split(':').collect::<Vec<_>>();
        if parts.len() != 2 {
            return Err(IntentError::validation(format!(
                "Invalid duration format: {}. Use H:MM.",
                duration
            )));
        }

        let hours = parts[0].parse::<i64>().map_err(|_| {
            IntentError::validation(format!("Invalid duration hours: {}", duration))
        })?;
        let minutes = parts[1].parse::<i64>().map_err(|_| {
            IntentError::validation(format!("Invalid duration minutes: {}", duration))
        })?;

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

    fn build_update_fields(input: &Value) -> Result<Value, IntentError> {
        let mut fields = serde_json::Map::new();

        if let Some(new_date) = input.get("new_date").and_then(Value::as_str) {
            let normalized = normalize_event_start(new_date).ok_or_else(|| {
                IntentError::validation(format!(
                    "Invalid date format: {}. Use YYYY-MM-DD or YYYY-MM-DDTHH:MM:SS.",
                    new_date
                ))
            })?;
            fields.insert("start_date_local".to_string(), Value::String(normalized));
        }
        if let Some(new_name) = input.get("new_name").and_then(Value::as_str) {
            fields.insert("name".to_string(), Value::String(new_name.to_string()));
        }
        if let Some(new_description) = input.get("new_description").and_then(Value::as_str) {
            fields.insert(
                "description".to_string(),
                Value::String(new_description.to_string()),
            );
        }
        if let Some(new_category) = input
            .get("new_category")
            .or_else(|| input.get("category"))
            .and_then(Value::as_str)
        {
            fields.insert(
                "category".to_string(),
                Value::String(new_category.to_string()),
            );
        }
        if let Some(new_type) = input
            .get("new_type")
            .or_else(|| input.get("type"))
            .and_then(Value::as_str)
        {
            fields.insert("type".to_string(), Value::String(new_type.to_string()));
        }
        if let Some(new_duration) = input.get("new_duration").and_then(Value::as_str) {
            fields.insert(
                "moving_time".to_string(),
                Value::from(Self::parse_duration_to_seconds(new_duration)?),
            );
        }

        if input.get("shift_days").is_some() && input.get("new_date").is_some() {
            return Err(IntentError::validation(
                "Use shift_days or new_date, not both.",
            ));
        }
        if let Some(seconds) = input.get("new_duration_s").and_then(Value::as_i64) {
            if seconds <= 0 {
                return Err(IntentError::validation("new_duration_s must be positive."));
            }
            if fields
                .get("moving_time")
                .and_then(Value::as_i64)
                .is_some_and(|duration| duration != seconds)
            {
                return Err(IntentError::validation(
                    "new_duration and new_duration_s must agree.",
                ));
            }
            fields.insert("moving_time".into(), serde_json::json!(seconds));
        }
        if fields.is_empty() && input.get("shift_days").is_none() {
            return Err(IntentError::validation(
                "Modify action requires at least one new_* field to change.".to_string(),
            ));
        }

        Ok(Value::Object(fields))
    }
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ModifyTrainingAction {
    Modify,
    Create,
    Delete,
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ModifyTrainingInput {
    /// Create, edit or remove calendar events.
    action: ModifyTrainingAction,
    /// Copy this library workout into the calendar. The original template is never edited.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    library_workout_id: Option<i64>,
    /// Exact calendar event IDs. Cannot be combined with date or text selectors.
    #[serde(skip_serializing_if = "Option::is_none")]
    target_event_ids: Option<Vec<String>>,
    /// Shift selected events by this many calendar days, preserving their local times and spacing.
    #[serde(skip_serializing_if = "Option::is_none")]
    shift_days: Option<i64>,
    /// The preview returned for the identical requested change.
    #[serde(skip_serializing_if = "Option::is_none")]
    preview_id: Option<String>,
    /// Target workout date (YYYY-MM-DD)
    #[serde(skip_serializing_if = "Option::is_none")]
    target_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Filter the selected date by description.
    target_description_contains: Option<String>,
    /// Range start for batch operations
    #[serde(skip_serializing_if = "Option::is_none")]
    target_date_from: Option<String>,
    /// Range end for batch operations
    #[serde(skip_serializing_if = "Option::is_none")]
    target_date_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Destination local date or date-time.
    new_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Calendar title.
    new_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Replacement notes or workout steps.
    new_description: Option<String>,
    /// New duration (e.g., '1:30')
    #[serde(skip_serializing_if = "Option::is_none")]
    new_duration: Option<String>,
    /// Exact planned seconds. Use instead of new_duration when seconds matter.
    #[serde(skip_serializing_if = "Option::is_none")]
    new_duration_s: Option<i64>,
    /// Calendar event category (usually 'Workout'; other values include RaceA, RaceB, RaceC, Sick, Injured, Note, Holiday, Plan, Target)
    #[serde(skip_serializing_if = "Option::is_none")]
    new_category: Option<String>,
    /// Explicit sport for Workout creation (Run, Ride, Swim, WeightTraining). Required unless supplied by a library template.
    #[serde(skip_serializing_if = "Option::is_none")]
    new_type: Option<String>,
    /// Preview changes only
    #[serde(default)]
    dry_run: bool,
    /// Idempotency token (required)
    #[serde(default)]
    #[schemars(required)]
    idempotency_token: String,
}

#[async_trait]
impl IntentHandler for ModifyTrainingHandler {
    fn name(&self) -> &'static str {
        "modify_training"
    }

    fn title(&self) -> &'static str {
        "Modify Training Calendar"
    }

    fn annotations(&self) -> crate::intents::ToolAnnotationsSpec {
        crate::intents::ToolAnnotationsSpec::destructive_open_world()
    }

    fn description(&self) -> &'static str {
        "Modifies or creates calendar training events (create, modify, delete). For create, target_date aliases new_date. Use new_type for workouts. Preview with dry_run: true and idempotency_token. After approval reuse preview_id. For recordings use annotate_activity. Batch edits: skill://intervals-modify-training/references/calendar.md"
    }

    fn input_schema(&self) -> Value {
        let mut schema = crate::intents::schema::journaled_input_schema::<ModifyTrainingInput>();
        schema["if"] = serde_json::json!({
            "properties":{"dry_run":{"const":false}},
            "anyOf":[{"properties":{"action":{"enum":["modify","delete"]}}},{"required":["library_workout_id"]}]
        });
        schema["then"] = serde_json::json!({"required":["preview_id"]});
        schema
    }

    async fn execute(
        &self,
        input: Value,
        client: Arc<dyn IntervalsClient>,
        cache: Option<&IdempotencyCache>,
    ) -> Result<IntentOutput, IntentError> {
        self.execute_with_context(input, client, cache, &ExecutionContext::noop())
            .await
    }

    async fn execute_with_context(
        &self,
        input: Value,
        client: Arc<dyn IntervalsClient>,
        _cache: Option<&IdempotencyCache>,
        ctx: &ExecutionContext,
    ) -> Result<IntentOutput, IntentError> {
        let input = crate::intents::schema::decode_input::<ModifyTrainingInput>(input).map_err(
            |error| IntentError::validation(format!("Invalid action or input: {error}")),
        )?;
        let action = input
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| IntentError::validation("Missing required field: action"))?;
        let dry_run = input
            .get("dry_run")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        match action {
            "modify" => {
                self.modify_training_with_context(&input, client.as_ref(), dry_run, ctx)
                    .await
            }
            "create" => self.create_training(&input, client.as_ref(), dry_run).await,
            "delete" => {
                self.delete_training_with_context(&input, client.as_ref(), dry_run, ctx)
                    .await
            }
            _ => Err(IntentError::validation(format!(
                "Invalid action: {}. Must be 'modify', 'create', or 'delete'",
                action
            ))),
        }
    }

    fn requires_idempotency_token(&self) -> bool {
        true
    }

    fn is_preview(&self, input: &Value) -> bool {
        input.get("dry_run").and_then(Value::as_bool) == Some(true)
    }

    fn validate_before_write(&self, input: &Value) -> Result<(), IntentError> {
        Self::validate_before_write(input)
    }
}

impl Default for ModifyTrainingHandler {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug)]
pub(super) enum TargetScope {
    Ids(Vec<String>),
    Single(NaiveDate),
    Range(NaiveDate, NaiveDate),
}

#[cfg(test)]
#[path = "modify_training/tests.rs"]
mod tests;
