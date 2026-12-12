use crate::content::ExecutionContext;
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

    pub(crate) fn validate_before_write(input: &Value) -> Result<(), IntentError> {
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
        if input.get("dry_run").is_some_and(|value| value != false) {
            return Err(IntentError::validation(
                "dry_run is not supported by plan_training; no events were created",
            ));
        }
        let input = crate::intents::schema::decode_input::<PlanTrainingInput>(input.clone())?;
        let period_start = input
            .get("period_start")
            .and_then(Value::as_str)
            .ok_or_else(|| IntentError::validation("Missing required field: period_start"))?;
        let period_end = input
            .get("period_end")
            .and_then(Value::as_str)
            .ok_or_else(|| IntentError::validation("Missing required field: period_end"))?;
        let focus = TrainingFocus::parse(input.get("focus").and_then(Value::as_str));
        let max_hours = input
            .get("max_hours_per_week")
            .and_then(Value::as_f64)
            .unwrap_or(10.0);
        let adaptive = input
            .get("adaptive")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let start_date = parse_date(period_start, "period_start")?;
        let end_date = parse_date(period_end, "period_end")?;

        validate_date_range(&start_date, &end_date, None)?;

        let weeks: u32 = u32::try_from((end_date - start_date).num_days() / 7 + 1).unwrap_or(0);

        Ok(PlanInputs {
            period_start: period_start.to_string(),
            period_end: period_end.to_string(),
            start_date,
            end_date,
            focus,
            max_hours,
            adaptive,
            weeks,
        })
    }
}

#[must_use]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TrainingFocus {
    AerobicBase,
    Intensity,
    Specific,
    Taper,
    Recovery,
}

impl TrainingFocus {
    fn parse(value: Option<&str>) -> Self {
        match value.unwrap_or("aerobic_base") {
            "intensity" => Self::Intensity,
            "specific" => Self::Specific,
            "taper" => Self::Taper,
            "recovery" => Self::Recovery,
            _ => Self::AerobicBase,
        }
    }

    fn to_load_label(self) -> &'static str {
        match self {
            Self::AerobicBase | Self::Recovery => "easy",
            Self::Intensity => "tempo",
            Self::Specific => "hard",
            Self::Taper => "easy",
        }
    }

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
#[serde(rename_all = "snake_case")]
enum PlanFocusInput {
    AerobicBase,
    Intensity,
    Specific,
    Taper,
    Recovery,
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
struct PlanTrainingInput {
    /// Period start (YYYY-MM-DD or 'next_monday')
    period_start: String,
    /// Period end (YYYY-MM-DD or '12weeks')
    period_end: String,
    /// Period focus
    #[serde(skip_serializing_if = "Option::is_none")]
    focus: Option<PlanFocusInput>,
    /// Target race (description)
    #[serde(skip_serializing_if = "Option::is_none")]
    target_race: Option<String>,
    /// Maximum hours per week
    #[serde(skip_serializing_if = "Option::is_none")]
    max_hours_per_week: Option<f64>,
    /// Adaptive planning based on current state
    #[serde(default = "default_plan_adaptive")]
    adaptive: bool,
    /// Idempotency token (required)
    #[serde(default)]
    #[schemars(required)]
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
        "Plans training across a date range with periodized phases, +7-10% progression, recovery weeks, \
         calendar conflict checks, Banister TSB forecast, and adaptive fitness/wellness calibration.\n\n\
         Use to generate and schedule a training plan. Do NOT use to analyze past training (`analyze_training`), \
         assess recovery (`assess_recovery`), or read the current assignment (`analyze_training` with `include_plan_context`). \
         Requires `idempotency_token`."
    }

    fn input_schema(&self) -> Value {
        crate::intents::schema::journaled_input_schema::<PlanTrainingInput>()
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
        let context = context::load_planning_context(client.as_ref(), &inputs).await?;

        if let Some(conflicts) =
            schedule::detect_schedule_conflicts(&context, inputs.start_date, inputs.end_date)
        {
            return Ok(report::render_conflict_output(&conflicts));
        }

        let race_anchors =
            schedule::collect_race_anchors(&context, inputs.start_date, inputs.end_date);
        let (phases, structure) =
            report::build_periodization(inputs.weeks, inputs.focus, inputs.max_hours);
        let target_race = input.get("target_race").and_then(|race| race.as_str());
        let mut content = report::render_plan_report(&report::PlanReport {
            inputs: &inputs,
            context: &context,
            race_anchors: &race_anchors,
            phases: &phases,
            structure: &structure,
            target_race,
        });

        let created = events::create_planned_workouts_with_context(
            client.as_ref(),
            inputs.start_date,
            inputs.end_date,
            inputs.focus,
            inputs.weeks,
            ctx,
        )
        .await?;
        content.extend(created.content);

        let suggestions = report::build_plan_suggestions(&inputs, &context, &phases);
        let next_actions = report::build_plan_next_actions(created.count);
        ctx.report_progress(2.0, Some(2.0), Some("Completed training plan block"))
            .await;

        Ok(IntentOutput::new(content)
            .with_suggestions(suggestions)
            .with_next_actions(next_actions)
            .with_metadata(OutputMetadata {
                events_created: Some(created.count),
                ..Default::default()
            }))
    }

    fn requires_idempotency_token(&self) -> bool {
        true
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
    period_start: String,
    period_end: String,
    start_date: chrono::NaiveDate,
    end_date: chrono::NaiveDate,
    focus: TrainingFocus,
    max_hours: f64,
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
