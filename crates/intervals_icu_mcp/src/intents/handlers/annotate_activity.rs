//! Annotate Activity Intent Handler.
//!
//! Orchestrates validation, activity resolution, Strava preflight checks,
//! timeline/interval alignment (delegated to `domains::lactate`), upstream writes,
//! and presentation (delegated to `annotate_activity/render.rs`).

use async_trait::async_trait;
use intervals_icu_client::IntervalsClient;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::sync::Arc;

use crate::content::ExecutionContext;
use crate::content::date::parse_date;
use crate::domains::lactate::{
    LactateSampleInput, MAX_CLOCK_OFFSET_SECS, align_lactate_samples, build_timeline_context,
    format_lactate_block, is_strava_source, merge_lactate_blocks, upsert_lactate_block,
    validate_custom_activity_fields, validate_general_note, validate_lactate_sample_batch,
};
use crate::engines::analysis_fetch::fetch_activity_streams;
use crate::engines::analyze_training::single::{SingleActivityResolution, resolve_single_activity};
use crate::intents::idempotency::rejected_before_dispatch;
use crate::intents::{IdempotencyCache, IntentError, IntentHandler, IntentOutput};

mod manual;
mod render;

use render::{AnnotationView, render_applied, render_preview, render_unresolved_activity};

/// Target surface on the recorded Intervals.icu activity.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum AnnotationTarget {
    #[default]
    Description,
    Comment,
    Both,
}

impl AnnotationTarget {
    pub(super) const fn writes_activity(self) -> bool {
        matches!(self, Self::Description | Self::Both)
    }

    pub(super) const fn writes_comment(self) -> bool {
        matches!(self, Self::Comment | Self::Both)
    }

    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Description => "description",
            Self::Comment => "comment",
            Self::Both => "both",
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
struct LactateSampleDto {
    /// mmol/L (0.1..=30.0).
    #[schemars(range(min = 0.1, max = 30.0))]
    mmol_l: f64,
    /// Local time (ISO, MM/DD/YYYY HH:MM, or HH:MM).
    #[serde(skip_serializing_if = "Option::is_none")]
    timestamp: Option<String>,
    /// Elapsed seconds from start.
    #[serde(skip_serializing_if = "Option::is_none")]
    elapsed_s: Option<i64>,
    /// 1-based interval index.
    #[schemars(range(min = 1))]
    #[serde(skip_serializing_if = "Option::is_none")]
    interval_index: Option<usize>,
    /// Sample note.
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
}

impl From<&LactateSampleDto> for LactateSampleInput {
    fn from(dto: &LactateSampleDto) -> Self {
        Self {
            mmol_l: dto.mmol_l,
            timestamp: dto.timestamp.clone(),
            elapsed_s: dto.elapsed_s,
            interval_index: dto.interval_index,
            note: dto.note.clone(),
        }
    }
}

#[derive(Debug, Deserialize, Serialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct AnnotateActivityInput {
    /// Current local offset from UTC for mark_done_event_id.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min=-720,max=840))]
    utc_offset_minutes: Option<i16>,
    /// Preview a completed workout without a recording.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    mark_done_event_id: Option<i32>,
    /// Activity ID (or use `date`).
    #[serde(skip_serializing_if = "Option::is_none")]
    activity_id: Option<String>,
    /// Local date (YYYY-MM-DD).
    #[serde(skip_serializing_if = "Option::is_none")]
    date: Option<String>,
    /// Filter with `date`.
    #[serde(skip_serializing_if = "Option::is_none")]
    description_contains: Option<String>,
    /// Blood lactate samples (1..=50).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(length(min = 1, max = 50))]
    lactate_samples: Option<Vec<LactateSampleDto>>,
    /// Clock offset (s) for `timestamp`.
    #[serde(default)]
    #[schemars(range(min = -43200, max = 43200))]
    clock_offset_s: i64,
    /// Meter/device ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    device: Option<String>,
    /// Athlete-reported exertion, 1..10. Do not infer this from sensors.
    #[schemars(range(min = 1, max = 10))]
    #[serde(skip_serializing_if = "Option::is_none")]
    icu_rpe: Option<u8>,
    /// Athlete-reported feeling, 1 strongest to 5 weakest.
    #[schemars(range(min = 1, max = 5))]
    #[serde(skip_serializing_if = "Option::is_none")]
    feel: Option<u8>,
    /// Reuse the dry_run receipt when saving ratings or targeting by date.
    #[serde(skip_serializing_if = "Option::is_none")]
    preview_id: Option<String>,
    /// Workout note.
    #[serde(skip_serializing_if = "Option::is_none")]
    note: Option<String>,
    /// Target: description, comment, or both.
    #[serde(default)]
    target: AnnotationTarget,
    /// Merge with existing lactate block.
    #[serde(default)]
    merge_existing: bool,
    /// Custom activity fields (scalars).
    #[serde(skip_serializing_if = "Option::is_none")]
    custom_fields: Option<Map<String, Value>>,
    /// Preview only.
    #[serde(default)]
    dry_run: bool,
    /// Idempotency token.
    #[serde(default)]
    #[schemars(required)]
    idempotency_token: String,
}

/// Curated intent handler for annotating completed Intervals.icu activities.
pub struct AnnotateActivityHandler;

impl AnnotateActivityHandler {
    pub fn new() -> Self {
        Self
    }

    pub(crate) fn validate_before_write(input: &Value) -> Result<(), IntentError> {
        let needs_preview = if input.get("mark_done_event_id").is_some() {
            manual::validate(input)?;
            true
        } else {
            let parsed = decode_and_validate_input(input)?;
            parsed.date.is_some() || parsed.icu_rpe.is_some() || parsed.feel.is_some()
        };
        if needs_preview
            && input["preview_id"]
                .as_str()
                .is_none_or(|id| id.trim().is_empty())
        {
            return Err(IntentError::validation(
                "Preview the selected activity with dry_run=true first. After approval pass the returned preview_id with the same arguments and key.",
            ));
        }
        Ok(())
    }
}

impl Default for AnnotateActivityHandler {
    fn default() -> Self {
        Self::new()
    }
}

fn decode_and_validate_input(input: &Value) -> Result<AnnotateActivityInput, IntentError> {
    if input.get("utc_offset_minutes").is_some() && input.get("mark_done_event_id").is_none() {
        return Err(IntentError::validation(
            "utc_offset_minutes requires mark_done_event_id",
        ));
    }
    let normalized = crate::intents::schema::decode_input::<AnnotateActivityInput>(input.clone())
        .map_err(|error| {
        IntentError::validation(format!("Invalid annotate_activity input: {error}"))
    })?;
    let parsed: AnnotateActivityInput = serde_json::from_value(normalized).map_err(|error| {
        IntentError::validation(format!("Invalid annotate_activity input: {error}"))
    })?;

    validate_target_selector(&parsed)?;
    validate_mutation_payload(&parsed)?;

    Ok(parsed)
}

fn validate_target_selector(parsed: &AnnotateActivityInput) -> Result<(), IntentError> {
    match (parsed.activity_id.as_deref(), parsed.date.as_deref()) {
        (Some(id), None) => {
            if parsed.description_contains.is_some() {
                return Err(IntentError::validation(
                    "Use activity_id alone, or date with an optional description_contains filter.",
                ));
            }
            if id.trim().is_empty()
                || intervals_icu_client::utils::validate_single_activity_id(id).is_err()
            {
                return Err(IntentError::validation(
                    "Supply one recorded activity ID from this athlete's activity list.",
                ));
            }
            Ok(())
        }
        (None, Some(date)) => parse_date(date, "date").map(|_| ()),
        (Some(_), Some(_)) => Err(IntentError::validation(
            "Use activity_id alone, or date with an optional description_contains filter.",
        )),
        (None, None) => Err(IntentError::validation(
            "Provide either activity_id or date to identify the recorded activity.",
        )),
    }
}

fn validate_mutation_payload(parsed: &AnnotateActivityInput) -> Result<(), IntentError> {
    let has_lactate = parsed
        .lactate_samples
        .as_ref()
        .is_some_and(|samples| !samples.is_empty());
    let has_note = parsed
        .note
        .as_deref()
        .is_some_and(|note| !note.trim().is_empty());
    let has_custom = parsed
        .custom_fields
        .as_ref()
        .is_some_and(|fields| !fields.is_empty());

    let ratings = parsed.icu_rpe.is_some() || parsed.feel.is_some();
    if ratings
        && (!parsed.target.writes_activity()
            || parsed.icu_rpe.is_some_and(|v| !(1..=10).contains(&v))
            || parsed.feel.is_some_and(|v| !(1..=5).contains(&v)))
    {
        return Err(IntentError::validation(
            "Use icu_rpe 1..10 and feel 1 (strong) to 5 (weak) on the activity.",
        ));
    }
    if parsed.custom_fields.as_ref().is_some_and(|map| {
        map.keys()
            .any(|k| matches!(k.to_lowercase().as_str(), "icu_rpe" | "feel"))
    }) {
        return Err(IntentError::validation(
            "Use the standard icu_rpe and feel arguments.",
        ));
    }
    if !has_lactate && !has_note && !has_custom && !ratings {
        return Err(IntentError::validation(
            "Provide at least one of: lactate_samples, note, custom_fields, icu_rpe or feel.",
        ));
    }

    if parsed.clock_offset_s.abs() > MAX_CLOCK_OFFSET_SECS {
        return Err(IntentError::validation(format!(
            "clock_offset_s must be within ±{MAX_CLOCK_OFFSET_SECS} seconds."
        )));
    }

    if parsed.merge_existing && !parsed.target.writes_activity() {
        return Err(IntentError::validation(
            "merge_existing requires target 'description' or 'both' (activity comments are append-only).",
        ));
    }

    if let Some(note) = parsed.note.as_deref() {
        validate_general_note(note).map_err(IntentError::validation)?;
    }

    if let Some(samples) = parsed.lactate_samples.as_ref() {
        let domain_inputs: Vec<LactateSampleInput> =
            samples.iter().map(LactateSampleInput::from).collect();
        validate_lactate_sample_batch(&domain_inputs, parsed.clock_offset_s)
            .map_err(IntentError::validation)?;
    }

    if let Some(fields) = parsed.custom_fields.as_ref() {
        if !parsed.target.writes_activity() && !fields.is_empty() {
            return Err(IntentError::validation(
                "custom_fields require target 'description' or 'both' (comments cannot set custom activity fields).",
            ));
        }
        validate_custom_activity_fields(fields).map_err(IntentError::validation)?;
    }

    Ok(())
}

fn build_resolve_input(parsed: &AnnotateActivityInput) -> Value {
    match (parsed.activity_id.as_deref(), parsed.date.as_deref()) {
        (Some(id), _) => json!({ "activity_id": id }),
        (None, Some(date)) => {
            let mut map = Map::new();
            map.insert("date".to_string(), Value::String(date.to_string()));
            if let Some(filter) = parsed.description_contains.as_deref() {
                map.insert(
                    "description_contains".to_string(),
                    Value::String(filter.to_string()),
                );
            }
            Value::Object(map)
        }
        (None, None) => unreachable!("validated by validate_target_selector"),
    }
}

#[async_trait]
impl IntentHandler for AnnotateActivityHandler {
    fn name(&self) -> &'static str {
        "annotate_activity"
    }

    fn title(&self) -> &'static str {
        "Annotate Recorded Activity"
    }

    fn annotations(&self) -> crate::intents::ToolAnnotationsSpec {
        crate::intents::ToolAnnotationsSpec::destructive_open_world()
    }

    fn description(&self) -> &'static str {
        "Annotate a recording with reported ratings, blood lactate, notes or custom fields. Strava is read-only. For a completed workout without a recording use mark_done_event_id alone. Preview with dry_run: true and idempotency_token. Confirm before saving. Guide: skill://intervals-annotate-activity/SKILL.md"
    }

    fn input_schema(&self) -> Value {
        let mut schema = crate::intents::schema::journaled_input_schema::<AnnotateActivityInput>();
        schema["oneOf"] = serde_json::json!([{"required":["activity_id"]},{"required":["date"]},{"required":["mark_done_event_id"],
              "propertyNames":{"enum":["mark_done_event_id","utc_offset_minutes","idempotency_token","preview_id","dry_run"]}}]);
        schema["dependentRequired"] =
            serde_json::json!({"utc_offset_minutes":["mark_done_event_id"]});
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
        if input.get("mark_done_event_id").is_some() {
            return manual::complete(&input, client.as_ref()).await;
        }
        let parsed = decode_and_validate_input(&input)?;
        let resolve_input = build_resolve_input(&parsed);

        let (date, activity, prefetched_detail) =
            match resolve_single_activity(&resolve_input, client.as_ref())
                .await
                .map_err(rejected_before_dispatch)?
            {
                SingleActivityResolution::Selected {
                    date,
                    activity,
                    prefetched_detail,
                    ..
                } => (date, activity, prefetched_detail),
                SingleActivityResolution::Unresolved(report) => {
                    return Ok(render_unresolved_activity(*report));
                }
            };

        if ctx.is_cancelled() {
            return Err(IntentError::cancelled(
                "annotate_activity cancelled before fetching activity detail",
            ));
        }

        let workout_detail = match prefetched_detail {
            Some(detail) => detail,
            None => client
                .get_activity_details(&activity.id)
                .await
                .map_err(|e| IntentError::api(format!("Failed to fetch activity details: {e}")))
                .map_err(rejected_before_dispatch)?,
        };

        let source = workout_detail
            .get("source")
            .and_then(Value::as_str)
            .unwrap_or("UNKNOWN");
        if is_strava_source(source) {
            return Err(rejected_before_dispatch(IntentError::validation(format!(
                "Activity '{}' ({date}) comes from STRAVA, which Intervals.icu marks read-only via the API. \
                 Sync workouts directly from Suunto/Garmin/Coros/Wahoo or upload the FIT file to annotate them.",
                activity.id
            ))));
        }

        let existing_description = workout_detail.get("description").and_then(Value::as_str);

        let aligned_samples = if let Some(raw_samples) = parsed.lactate_samples.as_ref() {
            let intervals_payload = client.get_activity_intervals(&activity.id).await.ok();
            let streams_payload = fetch_activity_streams(client.as_ref(), &activity.id)
                .await
                .ok();
            let timeline_ctx =
                build_timeline_context(Some(&workout_detail), intervals_payload.as_ref());
            let domain_inputs: Vec<LactateSampleInput> =
                raw_samples.iter().map(LactateSampleInput::from).collect();

            Some(
                align_lactate_samples(
                    &domain_inputs,
                    &timeline_ctx,
                    streams_payload.as_ref(),
                    parsed.clock_offset_s,
                )
                .map_err(IntentError::validation)
                .map_err(rejected_before_dispatch)?,
            )
        } else {
            None
        };

        let raw_lactate_block = aligned_samples
            .as_deref()
            .map(|samples| format_lactate_block(parsed.device.as_deref(), samples));

        let final_lactate_block = raw_lactate_block.as_deref().map(|block| {
            if parsed.merge_existing {
                merge_lactate_blocks(existing_description, block)
            } else {
                block.to_string()
            }
        });

        let updated_description = if parsed.target.writes_activity()
            && (final_lactate_block.is_some() || parsed.note.is_some())
        {
            Some(upsert_lactate_block(
                existing_description,
                final_lactate_block.as_deref(),
                parsed.note.as_deref(),
            ))
        } else {
            None
        };

        let comment_content = if parsed.target.writes_comment() {
            let mut parts = Vec::new();
            if let Some(note) = parsed
                .note
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                parts.push(note.to_string());
            }
            if let Some(block) = raw_lactate_block.as_deref() {
                parts.push(block.to_string());
            }
            (!parts.is_empty()).then(|| parts.join("\n\n"))
        } else {
            None
        };

        let mut activity_update_payload = Map::new();
        if let Some(desc) = updated_description.as_ref() {
            activity_update_payload.insert("description".to_string(), Value::String(desc.clone()));
        }
        if let Some(custom) = parsed.custom_fields.as_ref() {
            for (k, v) in custom {
                activity_update_payload.insert(k.clone(), v.clone());
            }
        }

        let ratings = parsed.icu_rpe.is_some() || parsed.feel.is_some();
        for (field, v) in [("icu_rpe", parsed.icu_rpe), ("feel", parsed.feel)] {
            if let Some(v) = v {
                activity_update_payload.insert(field.into(), json!(v));
            }
        }
        let activity_name = activity
            .name
            .as_deref()
            .or_else(|| workout_detail.get("name").and_then(Value::as_str))
            .unwrap_or("Activity");

        let warnings: Vec<String> = aligned_samples
            .as_deref()
            .into_iter()
            .flatten()
            .flat_map(|s| s.warnings.iter().cloned())
            .collect();

        let view = AnnotationView {
            activity_name,
            activity_id: &activity.id,
            date: &date,
            source,
            target: parsed.target,
            device: parsed.device.as_deref(),
            aligned_samples: aligned_samples.as_deref(),
            lactate_block: final_lactate_block.as_deref(),
            updated_description: updated_description.as_deref(),
            comment_content: comment_content.as_deref(),
            custom_fields: parsed.custom_fields.as_ref(),
            warnings: &warnings,
        };

        if parsed.dry_run || parsed.preview_id.is_some() || ratings || parsed.date.is_some() {
            let mut out = render_preview(&view);
            out.metadata
                .extra
                .insert("changes".into(), json!(activity_update_payload));
            let original: Map<_, _> = activity_update_payload
                .keys()
                .map(|k| (k.clone(), workout_detail[k].clone()))
                .collect();
            let evidence = json!([
                activity.id,
                original,
                activity_update_payload,
                comment_content
            ]);
            if let Some(preview) = crate::intents::preview::guard(&input, &evidence, out)? {
                return Ok(preview);
            }
        }

        let mut written_targets = Vec::new();
        let mut steps = Map::new();
        let mut verified = None;
        if !activity_update_payload.is_empty() {
            client
                .update_activity(
                    &activity.id,
                    &Value::Object(activity_update_payload.clone()),
                )
                .await
                .map_err(|e| IntentError::api(format!("Failed to update activity: {e}")))?;
            steps.insert("activity".into(), json!("accepted"));
            if ratings {
                written_targets.push("athlete feedback".into());
                let saved = client.get_activity_details(&activity.id).await.ok();
                verified = Some(saved.is_some_and(|v| {
                    v["id"] == activity.id
                        && activity_update_payload
                            .iter()
                            .all(|(k, expected)| v.get(k) == Some(expected))
                }));
            }
            if updated_description.is_some() {
                written_targets.push("activity description".to_string());
            }
            if let Some(custom) = parsed.custom_fields.as_ref()
                && !custom.is_empty()
            {
                written_targets.push(format!("{} custom field(s)", custom.len()));
            }
        }

        if let Some(comment) = comment_content.as_deref() {
            client
                .send_activity_message(&activity.id, comment)
                .await
                .map_err(|e| {
                    if !written_targets.is_empty() {
                        tracing::warn!(activity_id = %activity.id,"Activity accepted, comment outcome unknown");
                        IntentError::PartialAnnotation {operation_id: None, activity_id:activity.id.clone(),written:written_targets.join(" and ")}
                    } else {
                        IntentError::api(format!("Failed to post activity comment: {e}"))
                    }
                })?;
            steps.insert("comment".into(), json!("accepted"));
            written_targets.push("activity comment".to_string());
        }

        let mut out = render_applied(&view, &written_targets);
        out.metadata
            .extra
            .insert("activity_id".into(), json!(activity.id));
        out.metadata.extra.insert("steps".into(), json!(steps));
        if let Some(verified) = verified {
            out.metadata.extra.insert(
                "verification".into(),
                json!(if verified { "verified" } else { "unverified" }),
            );
            out.metadata
                .extra
                .insert("source".into(), json!("athlete_report"));
        }
        Ok(out)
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

#[cfg(test)]
#[path = "annotate_activity/tests.rs"]
mod tests;
