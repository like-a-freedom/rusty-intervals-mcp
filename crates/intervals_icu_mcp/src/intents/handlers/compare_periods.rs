use async_trait::async_trait;
use intervals_icu_client::IntervalsClient;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
use std::sync::Arc;

use crate::content::ExecutionContext;
use crate::engines::analyze_training::compare_periods_with_context;
use crate::intents::schema::typed_input_schema;
use crate::intents::{IdempotencyCache, IntentError, IntentHandler, IntentOutput};

#[derive(Deserialize, serde::Serialize, JsonSchema)]
struct ComparePeriodsInput {
    /// First period start date (YYYY-MM-DD)
    period_a_start: String,
    /// First period end date (YYYY-MM-DD)
    period_a_end: String,
    /// Second period start date (YYYY-MM-DD)
    period_b_start: String,
    /// Second period end date (YYYY-MM-DD)
    period_b_end: String,
    /// Display label for the first period (default: 'Period A')
    period_a_label: Option<String>,
    /// Display label for the second period (default: 'Period B')
    period_b_label: Option<String>,
    /// Filter by workout type: intervals, tempo, long_run, etc.
    workout_type: Option<String>,
    /// Optional exact recorded sport, independent of workout name.
    sport: Option<String>,
    /// Requested metrics: volume, pace, hr, tss, intensity, zones, etvs
    metrics: Option<Vec<String>>,
}

pub struct ComparePeriodsHandler;

impl ComparePeriodsHandler {
    pub fn new() -> Self {
        Self
    }
}

impl Default for ComparePeriodsHandler {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl IntentHandler for ComparePeriodsHandler {
    fn name(&self) -> &'static str {
        "compare_periods"
    }

    fn title(&self) -> &'static str {
        "Compare Training Periods"
    }

    fn annotations(&self) -> crate::intents::ToolAnnotationsSpec {
        crate::intents::ToolAnnotationsSpec::read_only_open_world()
    }

    fn description(&self) -> &'static str {
        "Compare two training periods (volume, time, distance, elevation, count, TSS, pace, HR, intensity, zones, ETVS). \
         Periods are auto-ordered by start date; Δ reports (later - earlier) / earlier and labels follow each period into the table.\n\n\
         Use for explicit two-period or YoY comparisons. Do NOT use for trailing plateau checks (`track_progress`)."
    }

    fn input_schema(&self) -> Value {
        typed_input_schema::<ComparePeriodsInput>()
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
        let input = crate::intents::schema::decode_input::<ComparePeriodsInput>(input)?;
        compare_periods_with_context(&input, client.as_ref(), ctx)
            .await
            .map(super::render::analyze_report)
    }

    fn requires_idempotency_token(&self) -> bool {
        false
    }
}

#[cfg(test)]
#[path = "compare_periods/tests.rs"]
mod tests;
