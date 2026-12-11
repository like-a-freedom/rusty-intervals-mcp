use async_trait::async_trait;
use intervals_icu_client::IntervalsClient;
use serde_json::{Value, json};
use std::sync::Arc;

use crate::engines::analyze_training::compare_periods;
use crate::intents::{IdempotencyCache, IntentError, IntentHandler, IntentOutput};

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
        json!({
            "type": "object",
            "properties": {
                "period_a_start": {
                    "type": "string",
                    "description": "First period start date (YYYY-MM-DD)"
                },
                "period_a_end": {
                    "type": "string",
                    "description": "First period end date (YYYY-MM-DD)"
                },
                "period_b_start": {
                    "type": "string",
                    "description": "Second period start date (YYYY-MM-DD)"
                },
                "period_b_end": {
                    "type": "string",
                    "description": "Second period end date (YYYY-MM-DD)"
                },
                "period_a_label": {
                    "type": "string",
                    "description": "Display label for the first period (default: 'Period A')"
                },
                "period_b_label": {
                    "type": "string",
                    "description": "Display label for the second period (default: 'Period B')"
                },
                "workout_type": {
                    "type": "string",
                    "description": "Filter by workout type: intervals, tempo, long_run, etc."
                },
                "metrics": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Requested metrics: volume, pace, hr, tss, intensity, zones, etvs"
                }
            },
            "required": ["period_a_start", "period_a_end", "period_b_start", "period_b_end"]
        })
    }

    async fn execute(
        &self,
        input: Value,
        client: Arc<dyn IntervalsClient>,
        _cache: Option<&IdempotencyCache>,
    ) -> Result<IntentOutput, IntentError> {
        compare_periods(&input, client.as_ref())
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
