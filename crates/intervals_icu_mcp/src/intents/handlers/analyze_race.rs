use crate::intents::{IdempotencyCache, IntentError, IntentHandler, IntentOutput};
use async_trait::async_trait;
use chrono::{NaiveDate, Utc};
use intervals_icu_client::IntervalsClient;
use serde_json::{Value, json};
/// Analyze Race Intent Handler
///
/// Post-race analysis: results, strategy, comparison to plan.
use std::sync::Arc;

use crate::engines::analysis_fetch::{RaceFetchRequest, fetch_race_data};
use crate::engines::fitness_context::FitnessContext;
#[cfg(test)]
use crate::engines::shared::parse_activity_date;

mod analysis;
mod report;
mod selection;

pub struct AnalyzeRaceHandler;
impl AnalyzeRaceHandler {
    pub fn new() -> Self {
        Self
    }

    #[cfg(test)]
    fn parse_requested_date(value: &str) -> Result<NaiveDate, IntentError> {
        selection::parse_requested_date(value)
    }

    #[cfg(test)]
    fn looks_like_race(name: Option<&str>) -> bool {
        selection::looks_like_race(name)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RaceAnalysisMode {
    Performance,
    Strategy,
    Recovery,
}

impl RaceAnalysisMode {
    fn parse(value: Option<&str>) -> Self {
        match value.unwrap_or("performance") {
            "strategy" => Self::Strategy,
            "recovery" => Self::Recovery,
            _ => Self::Performance,
        }
    }
}

#[async_trait]
impl IntentHandler for AnalyzeRaceHandler {
    fn name(&self) -> &'static str {
        "analyze_race"
    }

    fn description(&self) -> &'static str {
        "Post-race analysis: results, execution pattern, comparison to plan, \
         and race readiness scoring. Returns race metrics (distance, time, avg HR), \
         efficiency factor, aerobic decoupling, interval/segment detection, \
         post-race load context, and a 5-factor Race Readiness score (score/100 \
         with tier: ready/monitor/caution/not_ready). Three modes: performance \
         (race execution), strategy (pacing, fueling, terrain), recovery (post-race \
         recovery outlook).

         Use this tool when: you need a post-race debrief, evaluate race execution \
         vs plan, check recovery needs, or assess readiness for a next race. \
         Do NOT use when: you need ongoing training analysis (use analyze_training) \
         or general recovery assessment (use assess_recovery)."
    }

    fn input_schema(&self) -> Value {
        json!({
            "type": "object",
            "properties": {
                "date": {"type": "string", "description": "Race date (YYYY-MM-DD) or 'last_race'. Preferred canonical field."},
                "target_date": {"type": "string", "description": "Alias for date. Accepts YYYY-MM-DD or 'today'."},
                "description_contains": {"type": "string", "description": "Search by description (e.g., '50K', 'marathon')"},
                "analysis_type": {"type": "string", "enum": ["performance", "strategy", "recovery"], "default": "performance", "description": "Analysis type"},
                "compare_to_planned": {"type": "boolean", "default": true, "description": "Compare to planned workout"}
            }
        })
    }

    async fn execute(
        &self,
        input: Value,
        client: Arc<dyn IntervalsClient>,
        _cache: Option<&IdempotencyCache>,
    ) -> Result<IntentOutput, IntentError> {
        let date = input
            .get("date")
            .and_then(Value::as_str)
            .or_else(|| input.get("target_date").and_then(Value::as_str));
        let description_filter = input.get("description_contains").and_then(Value::as_str);
        let mode = RaceAnalysisMode::parse(input.get("analysis_type").and_then(Value::as_str));
        let compare = input
            .get("compare_to_planned")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let (limit, days_back) = race_lookback_params(date, Utc::now().date_naive())?;
        let activities = client
            .get_recent_activities(limit, days_back)
            .await
            .map_err(|error| IntentError::api(format!("Failed to fetch activities: {error}")))?;
        let race = selection::select_race(&activities, date, description_filter)?;
        let Some(race) = race else {
            return Ok(report::render_no_race_output(description_filter));
        };

        let mut fetched = fetch_race_data(
            client.as_ref(),
            &RaceFetchRequest {
                activity_id: race.id.clone(),
                include_intervals: true,
                include_streams: true,
            },
        )
        .await
        .map_err(|error| IntentError::api(error.to_string()))?;
        fetched.activities = vec![race.clone()];
        let fitness_context = FitnessContext::load(client.as_ref()).await;
        fetched.wellness = client.get_wellness(Some(7)).await.ok();

        let analysis = analysis::analyze_race(race, &fetched, &fitness_context);
        let planned_events = if compare {
            let planned_events = client
                .get_upcoming_workouts(Some(365), Some(300), None)
                .await
                .unwrap_or_default();
            planned_events.as_array().map_or_default(|events| {
                events
                    .iter()
                    .filter_map(|event| serde_json::from_value(event.clone()).ok())
                    .collect()
            })
        } else {
            Vec::new()
        };

        Ok(report::render_race_report(&report::RaceReport {
            race,
            mode,
            analysis: &analysis,
            planned_events: &planned_events,
            compare,
        }))
    }

    fn requires_idempotency_token(&self) -> bool {
        false
    }
}

impl Default for AnalyzeRaceHandler {
    fn default() -> Self {
        Self::new()
    }
}

fn race_lookback_params(
    date: Option<&str>,
    today: NaiveDate,
) -> Result<(Option<u32>, Option<i32>), IntentError> {
    match date {
        Some(raw) if raw != "last_race" => {
            let target_date = selection::parse_requested_date(raw)?;
            let days = (today - target_date).num_days().max(0);
            let days_back = i32::try_from(days)
                .ok()
                .and_then(|d| d.checked_add(7))
                .ok_or_else(|| {
                    IntentError::validation(format!("Race date '{raw}' is too far in the past"))
                })?;
            Ok((None, Some(days_back)))
        }
        _ => Ok((Some(500), Some(365))),
    }
}

#[cfg(test)]
#[path = "analyze_race/tests.rs"]
mod tests;
