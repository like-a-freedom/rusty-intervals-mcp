use crate::intents::{IdempotencyCache, IntentError, IntentHandler, IntentOutput};
use async_trait::async_trait;
use chrono::{NaiveDate, Utc};
use intervals_icu_client::IntervalsClient;
use serde_json::Value;
#[cfg(test)]
use serde_json::json;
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
    #[cfg(test)]
    fn parse(value: Option<&str>) -> Self {
        match value.unwrap_or("performance") {
            "strategy" => Self::Strategy,
            "recovery" => Self::Recovery,
            _ => Self::Performance,
        }
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum RaceAnalysisTypeInput {
    Performance,
    Strategy,
    Recovery,
}

impl From<RaceAnalysisTypeInput> for RaceAnalysisMode {
    fn from(value: RaceAnalysisTypeInput) -> Self {
        match value {
            RaceAnalysisTypeInput::Performance => Self::Performance,
            RaceAnalysisTypeInput::Strategy => Self::Strategy,
            RaceAnalysisTypeInput::Recovery => Self::Recovery,
        }
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct AnalyzeRaceInput {
    /// Exact recorded activity ID. Omit date, target_date and description_contains.
    activity_id: Option<String>,
    /// Race date (YYYY-MM-DD) or 'last_race'. Preferred canonical field.
    date: Option<String>,
    /// Alias for date. Accepts YYYY-MM-DD or 'today'.
    target_date: Option<String>,
    /// Search by description (e.g., '50K', 'marathon')
    description_contains: Option<String>,
    /// Analysis type
    #[serde(default = "default_race_analysis_type")]
    analysis_type: RaceAnalysisTypeInput,
    /// Compare to planned workout
    #[serde(default = "default_compare_to_planned")]
    compare_to_planned: bool,
}

fn default_race_analysis_type() -> RaceAnalysisTypeInput {
    RaceAnalysisTypeInput::Performance
}

fn default_compare_to_planned() -> bool {
    true
}

#[async_trait]
impl IntentHandler for AnalyzeRaceHandler {
    fn name(&self) -> &'static str {
        "analyze_race"
    }

    fn title(&self) -> &'static str {
        "Analyze Race"
    }

    fn annotations(&self) -> crate::intents::ToolAnnotationsSpec {
        crate::intents::ToolAnnotationsSpec::read_only_open_world()
    }

    fn description(&self) -> &'static str {
        "Post-race analysis: results, execution, plan comparison, efficiency factor, aerobic decoupling, \
         segment detection, post-race load, and 5-factor Race Readiness score (0-100). \
         Modes: `performance`, `strategy` (pacing/fueling/terrain), `recovery`. \
         Searches explicit dates at full lookback and `last_race` up to 365 days.\n\n\
         Use for post-race debrief. The readiness score is a scenario, not a prediction for the next race. Do NOT use for general workouts \
         (`analyze_training`) or daily recovery (`assess_recovery`)."
    }

    fn input_schema(&self) -> Value {
        crate::intents::schema::typed_input_schema::<AnalyzeRaceInput>()
    }

    async fn execute(
        &self,
        input: Value,
        client: Arc<dyn IntervalsClient>,
        cache: Option<&IdempotencyCache>,
    ) -> Result<IntentOutput, IntentError> {
        self.execute_with_context(
            input,
            client,
            cache,
            &crate::content::ExecutionContext::noop(),
        )
        .await
    }

    async fn execute_with_context(
        &self,
        input: Value,
        client: Arc<dyn IntervalsClient>,
        _cache: Option<&IdempotencyCache>,
        ctx: &crate::content::ExecutionContext,
    ) -> Result<IntentOutput, IntentError> {
        if ctx.is_cancelled() {
            return Err(IntentError::cancelled(
                "analyze_race cancelled before start",
            ));
        }
        let parsed: AnalyzeRaceInput = serde_json::from_value(input)
            .map_err(|e| IntentError::validation(format!("Invalid analyze_race input: {e}")))?;
        let date_owned = parsed.date.or(parsed.target_date);
        let date = date_owned.as_deref();
        let description_filter = parsed.description_contains.as_deref();
        let mode = RaceAnalysisMode::from(parsed.analysis_type);
        let compare = parsed.compare_to_planned;

        ctx.report_progress(0.0, Some(3.0), Some("Searching for race activity"))
            .await;
        let activities = if let Some(id) = parsed.activity_id.as_deref() {
            if id.trim().is_empty() || date.is_some() || description_filter.is_some() {
                return Err(IntentError::validation(
                    "Use activity_id alone to select an exact race recording; omit date and description_contains.",
                ));
            }
            match client.get_athlete_activity(id).await {
                Ok(Some(activity)) if activity.id == id => vec![activity],
                Ok(_) => {
                    return Err(IntentError::validation(
                        "The requested race recording was not found for this athlete.",
                    ));
                }
                Err(intervals_icu_client::IntervalsError::Config(
                    intervals_icu_client::ConfigError::Unsupported { .. },
                )) => client
                    .get_recent_activities(None, None)
                    .await
                    .map_err(|error| IntentError::api(error.to_string()))?
                    .into_iter()
                    .filter(|activity| activity.id == id)
                    .collect(),
                Err(error) => return Err(IntentError::api(error.to_string())),
            }
        } else {
            let (limit, days_back) = race_lookback_params(date, Utc::now().date_naive())?;
            client
                .get_recent_activities(limit, days_back)
                .await
                .map_err(|error| IntentError::api(format!("Failed to fetch activities: {error}")))?
        };
        if ctx.is_cancelled() {
            return Err(IntentError::cancelled(
                "analyze_race cancelled after activity search",
            ));
        }
        let race = if parsed.activity_id.is_some() {
            activities.first()
        } else {
            selection::select_race(&activities, date, description_filter)?
        };
        let Some(race) = race else {
            return Ok(report::render_no_race_output(description_filter));
        };

        ctx.report_progress(1.0, Some(3.0), Some("Fetching race streams and intervals"))
            .await;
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
        if ctx.is_cancelled() {
            return Err(IntentError::cancelled(
                "analyze_race cancelled after fetching race data",
            ));
        }
        fetched.activities = vec![race.clone()];
        let fitness_context = FitnessContext::load(client.as_ref()).await;
        fetched.wellness = client.get_wellness(Some(7)).await.ok();

        ctx.report_progress(2.0, Some(3.0), Some("Analyzing race execution and plan"))
            .await;
        let analysis = analysis::analyze_race(race, &fetched, &fitness_context);
        let plan = if compare {
            Some(
                crate::engines::analysis_fetch::fetch_plan_match(
                    client.as_ref(),
                    fetched.workout_detail.as_ref(),
                    crate::engines::shared::parse_activity_date(&race.start_date_local),
                    true,
                    None,
                )
                .await,
            )
        } else {
            None
        };
        ctx.report_progress(3.0, Some(3.0), Some("Completed race analysis"))
            .await;

        let mut output = report::render_race_report(&report::RaceReport {
            race,
            mode,
            analysis: &analysis,
            plan: plan.as_ref(),
        });
        let intervals =
            crate::engines::analyze_training::shared::SingleIntervalAnalysis::select(&fetched);
        output.metadata.extra.insert("facts".into(), serde_json::json!({
            "activity_id":race.id,"local_start":race.start_date_local,"source":"recorded_activity_detail",
            "segments":crate::engines::analyze_training::shared::interval_facts(Some(&intervals), &fetched),
            "segment_limit":100,"execution_confirmation":"athlete_feedback_required",
            "fitness_and_wellness_as_of":chrono::Utc::now(),
            "future_readiness":{"status":"not_predicted","limitations":["Future race date, course, recovery and preparation require a separate assessment."]}
        }));
        Ok(output)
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
