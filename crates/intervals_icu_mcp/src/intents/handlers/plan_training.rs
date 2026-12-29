use crate::content::ExecutionContext;
use crate::intents::idempotency::rejected_before_dispatch;
use crate::intents::{IdempotencyCache, IntentError, IntentHandler, IntentOutput, OutputMetadata};
use async_trait::async_trait;
use intervals_icu_client::IntervalsClient;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
/// Plan Training Intent Handler
///
/// Plans training across various horizons (microcycle to annual plan).
use std::sync::Arc;

use crate::content::date::{parse_date, validate_date_range};

mod context;
mod draft;
mod events;
mod report;
mod schedule;

#[cfg(test)]
use crate::domains::events::validate_and_prepare_event;
#[cfg(test)]
use context::{ExtractedSportSettings, WellnessSnapshot};
#[cfg(test)]
use events::generate_events;
#[cfg(test)]
use report::Phase;

pub struct PlanTrainingHandler;
impl PlanTrainingHandler {
    #[must_use]
    pub fn new() -> Self {
        Self
    }

    /// Only a single dated session determines its own unambiguous window.
    pub(crate) fn with_session_day(mut input: Value) -> Value {
        if input.get("period_start").is_none()
            && input.get("period_end").is_none()
            && let Some([session]) = input["sessions"].as_array().map(Vec::as_slice)
            && let Some(day) = session["local_start"]
                .as_str()
                .and_then(|v| v.get(..10))
                .map(str::to_owned)
        {
            input["period_start"] = serde_json::json!(day);
            input["period_end"] = serde_json::json!(day);
        }
        input
    }

    pub(crate) fn validate_before_write(input: &Value) -> Result<(), IntentError> {
        if input
            .get("preview_id")
            .and_then(Value::as_str)
            .is_none_or(|id| id.trim().is_empty())
        {
            return Err(IntentError::validation(
                "Preview required before writing a training block. Run dry_run=true, then pass preview_id with the same arguments and idempotency_token.",
            ));
        }
        Self::parse_plan_inputs(input).map(|_| ())
    }

    pub(crate) async fn add_live_context(output: &mut IntentOutput, client: &dyn IntervalsClient) {
        use crate::engines::analysis_fetch::{PlanAssignment, fetch_plan_assignment};
        use std::time::Duration;

        let assignment =
            tokio::time::timeout(Duration::from_secs(2), fetch_plan_assignment(client))
                .await
                .unwrap_or(PlanAssignment::Unavailable);
        super::render::plan_context::append_assignment(output, &assignment);
    }

    /// Parse and validate the JSON input for the plan_training intent.
    ///
    /// Extracts the required `period_start` / `period_end` strings, parses
    /// them into `NaiveDate` values, and resolves the optional `focus`,
    /// `max_hours_per_week`, and `adaptive` fields. Returns a fully-typed
    /// `PlanInputs` value or an `IntentError::validation` describing the
    /// first problem found.
    fn parse_plan_inputs(input: &Value) -> Result<PlanInputs, IntentError> {
        let request: PlanTrainingInput = serde_json::from_value(input.clone())
            .map_err(|error| IntentError::validation(error.to_string()))?;
        if input.get("sessions").is_some() && request.sessions.is_none() {
            return Err(IntentError::validation("sessions must be an array."));
        }
        let max_hours = request.max_hours_per_week.unwrap_or(10.0);
        if request
            .min_recovery_hours
            .is_some_and(|hours| !(0.0..=168.0).contains(&hours))
        {
            return Err(IntentError::validation(
                "min_recovery_hours must be between 0 and 168.",
            ));
        }
        if request.max_sessions_per_week == Some(0) {
            return Err(IntentError::validation(
                "max_sessions_per_week must be positive.",
            ));
        }
        if !max_hours.is_finite() || !(0.0..=168.0).contains(&max_hours) || max_hours == 0.0 {
            return Err(IntentError::validation(
                "max_hours_per_week must be positive and no greater than 168.",
            ));
        }
        let start_date = parse_date(&request.period_start, "period_start")?;
        let end_date = parse_date(&request.period_end, "period_end")?;

        // The draft includes every calendar date, including days without a session.
        validate_date_range(&start_date, &end_date, Some(365))?;

        let weeks: u32 = u32::try_from((end_date - start_date).num_days() / 7 + 1).unwrap_or(0);

        Ok(PlanInputs {
            period_start: request.period_start,
            period_end: request.period_end,
            sessions: request.sessions,
            start_date,
            end_date,
            focus: request.focus.unwrap_or(TrainingFocus::AerobicBase),
            max_hours,
            max_sessions_per_week: request.max_sessions_per_week,
            min_recovery_hours: request.min_recovery_hours.filter(|h| *h > 0.0),
            adaptive: request.adaptive,
            weeks,
        })
    }
}

#[must_use]
#[derive(
    Clone, Copy, Debug, Eq, PartialEq, serde::Deserialize, serde::Serialize, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
enum TrainingFocus {
    AerobicBase,
    Intensity,
    Specific,
    Taper,
    Recovery,
}

impl TrainingFocus {
    #[must_use]
    fn as_str(self) -> &'static str {
        match self {
            Self::AerobicBase => "aerobic_base",
            Self::Intensity => "intensity",
            Self::Specific => "specific",
            Self::Taper => "taper",
            Self::Recovery => "recovery",
        }
    }
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct PlanTrainingInput {
    /// One session can omit both dates. Blocks require both.
    #[serde(skip_serializing_if = "Option::is_none")]
    sessions: Option<Vec<draft::PlannedSession>>,
    /// Duplicate as table.
    #[serde(skip_serializing_if = "Option::is_none")]
    include_table: Option<bool>,
    /// Preview only.
    #[serde(default)]
    dry_run: bool,
    /// Receipt for this draft.
    #[serde(skip_serializing_if = "Option::is_none")]
    preview_id: Option<String>,
    /// Period start (YYYY-MM-DD or 'next_monday')
    period_start: String,
    /// Inclusive end, up to 366 calendar days per block.
    period_end: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Running template emphasis.
    focus: Option<TrainingFocus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Race label for the template report.
    target_race: Option<String>,
    /// Maximum draft hours per ISO week
    #[serde(skip_serializing_if = "Option::is_none")]
    max_hours_per_week: Option<f64>,
    /// Draft and calendar workouts and races per ISO week.
    #[schemars(range(min = 1, max = 65535))]
    #[serde(
        default,
        deserialize_with = "crate::intents::schema::optional_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    max_sessions_per_week: Option<u16>,
    /// Local hours from finish to next start, including races. Zero disables.
    #[schemars(range(min = 0, max = 168))]
    #[serde(
        default,
        deserialize_with = "crate::intents::schema::optional_non_null",
        skip_serializing_if = "Option::is_none"
    )]
    min_recovery_hours: Option<f64>,
    /// Review recent fitness, wellness and volume.
    #[serde(default = "default_plan_adaptive")]
    adaptive: bool,
    #[serde(default)]
    #[schemars(required)]
    /// Reuse for the approved preview.
    idempotency_token: String,
}

fn default_plan_adaptive() -> bool {
    true
}

#[async_trait]
impl IntentHandler for PlanTrainingHandler {
    fn name(&self) -> &'static str {
        "plan_training"
    }

    fn title(&self) -> &'static str {
        "Plan Training Block"
    }

    fn annotations(&self) -> crate::intents::ToolAnnotationsSpec {
        // Replay protection expires; it does not guarantee unbounded idempotence.
        crate::intents::ToolAnnotationsSpec::new(false, false, false, true)
    }

    fn description(&self) -> &'static str {
        "Plans training from sessions or a periodized running template. Include recoveries in steps_text, mark key_session. Preview dry_run=true with idempotency_token. Show exact draft and wait for approval. Then send metadata.apply alone or repeat with preview_id and dry_run=false. Assignment: analyze_training include_plan_context. Step syntax: skill://intervals-plan-training/references/planning.md"
    }

    fn input_schema(&self) -> Value {
        let mut schema = crate::intents::schema::journaled_input_schema::<PlanTrainingInput>();
        schema["properties"]["action"] = serde_json::json!({"const":"apply","type":"string","description":"Only for metadata.apply."});
        schema["properties"]["sessions"]["minItems"] = serde_json::json!(1);
        schema["properties"]["max_hours_per_week"]["exclusiveMinimum"] = serde_json::json!(0);
        schema["properties"]["max_hours_per_week"]["maximum"] = serde_json::json!(168);
        schema["required"] = serde_json::json!(["idempotency_token"]);
        schema["if"] = serde_json::json!({"required":["action"]});
        schema["then"] = serde_json::json!({"required":["preview_id"],"maxProperties":4,"propertyNames":{"enum":["action","idempotency_token","preview_id","dry_run"]},"properties":{"dry_run":{"const":false}}});
        schema["else"] = serde_json::json!({"anyOf":[
            {"required":["period_start","period_end"]},
            {"required":["sessions"],"properties":{"sessions":{"minItems":1,"maxItems":1},"period_start":false,"period_end":false}}
        ]});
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
        let inputs = Self::parse_plan_inputs(&input)?;
        ctx.report_progress(0.0, Some(2.0), Some("Loading athlete planning context"))
            .await;
        let (mut draft, library_sources) = draft::build_draft(&inputs, client.as_ref())
            .await
            .map_err(rejected_before_dispatch)?;
        let context = context::load_planning_context(client.as_ref(), &inputs)
            .await
            .map_err(rejected_before_dispatch)?;
        let facts = draft::review(&draft, &inputs, &context).map_err(rejected_before_dispatch)?;
        let timers_added = draft::add_timers(&mut draft, inputs.sessions.is_none())
            .map_err(rejected_before_dispatch)?;
        let mut calendar = context.past_events.clone();
        calendar.extend_from_slice(&context.boundary_sessions);
        calendar.sort_by(|left, right| left.id.cmp(&right.id));
        let snapshot = serde_json::json!({"calendar": calendar, "draft": draft, "library_sources":library_sources});
        let dry_run = input.get("dry_run").and_then(Value::as_bool) == Some(true);
        let race_anchors =
            schedule::collect_race_anchors(&context, inputs.start_date, inputs.end_date);
        let conflicts = schedule::detect_schedule_conflicts(
            &context,
            &draft,
            inputs.sessions.is_some(),
            inputs.start_date,
            inputs.end_date,
        );
        let violation = schedule::limit_violation(&inputs, &calendar, &draft);
        if !conflicts.is_empty() || violation.is_some() {
            let mut output = if conflicts.is_empty() {
                IntentOutput::new(Vec::new())
                    .with_suggestions(vec![
                        "Review the schedule against the athlete's limits.".into(),
                    ])
                    .with_next_actions(vec![
                        "Adjust the proposed sessions and preview again.".into(),
                    ])
                    .with_metadata(OutputMetadata {
                        events_created: Some(0),
                        ..Default::default()
                    })
            } else {
                report::render_conflict_output(&conflicts, &race_anchors)
            };
            if let Some(reason) = violation {
                output
                    .content
                    .push(crate::content::ContentBlock::markdown(reason));
            }
            let targets = conflicts.iter().map(|event|serde_json::json!({"id":event.id,"category":event.category,"local_start":event.start_date_local,"name":event.name})).collect::<Vec<_>>();
            output
                .metadata
                .extra
                .insert("conflicts".into(), serde_json::Value::Array(targets));
            output
                .metadata
                .extra
                .insert("status".into(), serde_json::json!("blocked"));
            output
                .metadata
                .extra
                .insert("writes".into(), serde_json::json!(0));
            if !dry_run
                && input.get("preview_id").is_some()
                && let Some(stale) =
                    crate::intents::preview::guard(&input, &snapshot, output.clone())?
            {
                return Ok(stale);
            }
            return Ok(output);
        }

        let (phases, structure) =
            report::build_periodization(inputs.weeks, inputs.focus, inputs.max_hours);
        let target_race = input.get("target_race").and_then(|race| race.as_str());
        let mut content = if inputs.sessions.is_some() {
            vec![crate::content::ContentBlock::markdown(
                "Training Plan: exact agreed sessions. Load forecast is unavailable without session-specific loads.",
            )]
        } else {
            report::render_plan_report(&report::PlanReport {
                inputs: &inputs,
                context: &context,
                race_anchors: &race_anchors,
                phases: &phases,
                structure: &structure,
                target_race,
            })
        };
        if input["include_table"] == true || inputs.sessions.is_none() {
            content.extend(draft::render_draft(&draft));
        }
        if timers_added {
            content.push(crate::content::ContentBlock::markdown("No instructions for one or more sessions beyond a duration or template note. Each has one timer with no intensity target. Review metadata.changes before applying."));
        }
        let mut preview = IntentOutput::new(content.clone()).with_metadata(OutputMetadata {
            events_created: Some(0),
            extra: std::collections::HashMap::from([
                ("changes".into(), serde_json::json!(draft)),
                ("would_create".into(), serde_json::json!(draft.len())),
                ("facts".into(), facts.clone()),
                ("library_sources".into(), serde_json::json!(library_sources)),
            ]),
            ..Default::default()
        });
        if facts["missing_instructions"]
            .as_array()
            .is_some_and(|missing| !missing.is_empty())
        {
            preview.next_actions.push("Key sessions lack instructions. Put the full prescription in steps_text before requesting approval.".into());
        }
        if let Some(event) = draft.iter().find(|event| {
            !event
                .description
                .as_deref()
                .is_some_and(crate::domains::workout_validator::has_workout_step)
        }) {
            preview
                .metadata
                .extra
                .insert("status".into(), "blocked".into());
            preview.metadata.extra.insert("writes".into(), 0.into());
            preview
                .suggestions
                .push("Keep the full coaching instructions when adding structured steps.".into());
            preview.next_actions.push(format!(
                "Clarify steps_text for {}. Supply Workout Builder steps such as '- 10m Z2', keep coaching notes below them and preview again.",
                event.start_date_local));
            return Ok(preview);
        }
        preview.next_actions.push("Show only what changes contains. Include every agreed interval, warm-up, recovery and cool-down in steps_text. Put coaching notes after the steps. If any instructions change or disappear, show the revised draft and obtain fresh approval.".into());
        if let Some(output) = crate::intents::preview::guard(&input, &snapshot, preview)? {
            return Ok(output);
        }

        let created =
            events::create_planned_workouts_with_context(client.as_ref(), draft.clone(), ctx)
                .await?;
        content.extend(created.content);

        let suggestions = if inputs.sessions.is_some() {
            Vec::new()
        } else {
            report::build_plan_suggestions(&inputs, &context, &phases)
        };
        let verified = created
            .verification
            .get("status")
            .is_some_and(|s| s == "verified");
        let next_actions = if !verified {
            vec!["Inspect mismatches before further changes. Do not retry creation.".into()]
        } else if inputs.sessions.is_some() {
            vec![]
        } else {
            report::build_plan_next_actions(created.count)
        };
        ctx.report_progress(2.0, Some(2.0), Some("Completed training plan block"))
            .await;

        let mut output = IntentOutput::new(content)
            .with_suggestions(suggestions)
            .with_next_actions(next_actions)
            .with_metadata(OutputMetadata {
                events_created: Some(created.count),
                extra: std::collections::HashMap::from([
                    ("facts".into(), facts),
                    ("library_sources".into(), serde_json::json!(library_sources)),
                    ("changes".into(), serde_json::json!(draft)),
                ]),
                ..Default::default()
            });
        if verified && inputs.sessions.is_some() && input["include_table"] != true {
            output.metadata.extra.remove("changes");
        }
        output.metadata.extra.extend(created.verification);
        Ok(output)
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

    async fn enrich_output(&self, output: &mut IntentOutput, client: &dyn IntervalsClient) {
        Self::add_live_context(output, client).await;
    }
}

/// Parsed and validated input for the `plan_training` intent.
///
/// Built by [`PlanTrainingHandler::parse_plan_inputs`] from the raw JSON
/// `Value` produced by the MCP layer.
#[must_use]
#[derive(Clone, Debug)]
struct PlanInputs {
    sessions: Option<Vec<draft::PlannedSession>>,
    period_start: String,
    period_end: String,
    start_date: chrono::NaiveDate,
    end_date: chrono::NaiveDate,
    focus: TrainingFocus,
    max_hours: f64,
    max_sessions_per_week: Option<u16>,
    min_recovery_hours: Option<f64>,
    adaptive: bool,
    weeks: u32,
}

// --- Task 5: Event generation ---

#[cfg(test)]
impl PlanTrainingHandler {
    fn build_periodization(
        &self,
        weeks: u32,
        focus: TrainingFocus,
        max_hours: f64,
    ) -> (Vec<Phase>, String) {
        report::build_periodization(weeks, focus, max_hours)
    }

    fn build_sample_week(&self, focus: TrainingFocus, max_hours: f64, lthr: Option<f64>) -> String {
        report::build_sample_week(focus, max_hours, lthr)
    }
}

impl Default for PlanTrainingHandler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "plan_training/tests.rs"]
mod tests;
