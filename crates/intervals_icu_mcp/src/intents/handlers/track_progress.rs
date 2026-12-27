mod evidence;
use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use chrono::{Datelike, Duration};
use intervals_icu_client::{ActivitySummary, IntervalsClient};
use serde_json::Value;

use crate::content::ExecutionContext;
use crate::domains::coach::AnalysisWindow;
use crate::engines::progress_tracking::{
    MAX_WELLNESS_DAYS_FALLBACK, MIN_DAYS_FOR_PLATEAU, build_progress_report_with_ctl_fallback,
    count_ctl_points, derive_ctl_series_from_activity_loads,
};
use crate::intents::{IdempotencyCache, IntentError, IntentHandler, IntentOutput, OutputMetadata};

use super::render::progress::render_progress_report;

const DEFAULT_PERIOD_WEEKS: i64 = 12;
const MIN_PERIOD_WEEKS: i64 = 4;
const MAX_PERIOD_WEEKS: i64 = 24;
const ACTIVITY_FETCH_BUFFER_DAYS: i32 = 14;
const CTL_WARMUP_DAYS: i32 = 42;
const TID_SAMPLE_PER_WEEK: usize = 5;
const TID_SAMPLE_MAX: usize = 60;

pub struct TrackProgressHandler;

impl Default for TrackProgressHandler {
    fn default() -> Self {
        Self::new()
    }
}

impl TrackProgressHandler {
    pub fn new() -> Self {
        Self
    }

    fn select_tid_sample(activities: &[ActivitySummary], max_items: usize) -> Vec<ActivitySummary> {
        let mut weeks =
            std::collections::BTreeMap::<chrono::NaiveDate, Vec<ActivitySummary>>::new();
        for activity in activities {
            let Some(date) =
                crate::engines::shared::parse_activity_date(&activity.start_date_local)
            else {
                continue;
            };
            let week = date - Duration::days(i64::from(date.weekday().num_days_from_monday()));
            weeks.entry(week).or_default().push(activity.clone());
        }
        let mut weeks = weeks
            .into_iter()
            .rev()
            .take(8)
            .map(|(_, mut activities)| {
                activities.sort_by(|a, b| b.start_date_local.cmp(&a.start_date_local));
                activities.into_iter()
            })
            .collect::<Vec<_>>();
        let mut sampled = Vec::new();
        while sampled.len() < max_items {
            let before = sampled.len();
            for week in &mut weeks {
                if sampled.len() == max_items {
                    break;
                }
                if let Some(activity) = week.next() {
                    sampled.push(activity);
                }
            }
            if sampled.len() == before {
                break;
            }
        }
        sampled
    }
    fn tid_coverage(
        activities: &[ActivitySummary],
        details: &HashMap<String, Value>,
        window: &AnalysisWindow,
    ) -> Vec<Value> {
        let end_week = window.end_date
            - Duration::days(i64::from(window.end_date.weekday().num_days_from_monday()));
        (0..8).rev().filter_map(|age| {
            let week = end_week - Duration::weeks(age);
            if week + Duration::days(6) < window.start_date { return None; }
            let sessions = activities.iter().filter(|activity| crate::engines::shared::parse_activity_date(&activity.start_date_local)
                .is_some_and(|date| date >= week.max(window.start_date) && date <= (week+Duration::days(6)).min(window.end_date))).collect::<Vec<_>>();
            let observed = sessions.iter().filter(|activity| details.get(&activity.id).and_then(|d|d.get("icu_zone_times"))
                .and_then(crate::engines::shared::aggregate_five_zone_seconds).is_some()).count();
            Some(serde_json::json!({"week_start":week,"total_sessions":sessions.len(),"observed_sessions":observed,
                "coverage":if sessions.is_empty(){None}else{Some(observed as f64/sessions.len() as f64)}}))
        }).collect()
    }
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct TrackProgressInput {
    /// Trailing window length in weeks (4..=24, default 12).
    #[schemars(range(min = 4, max = 24))]
    #[serde(default = "default_period_weeks")]
    period_weeks: i64,
    /// Optional exact upstream sport, for example Run or Ride.
    sport: Option<String>,
    /// Include ranked root-cause hypotheses (default true).
    #[serde(default = "default_hypothesis_mode")]
    hypothesis_mode: bool,
}

fn default_period_weeks() -> i64 {
    DEFAULT_PERIOD_WEEKS
}

fn default_hypothesis_mode() -> bool {
    true
}

#[async_trait]
impl IntentHandler for TrackProgressHandler {
    fn name(&self) -> &'static str {
        "track_progress"
    }

    fn title(&self) -> &'static str {
        "Track Training Progress"
    }

    fn annotations(&self) -> crate::intents::ToolAnnotationsSpec {
        crate::intents::ToolAnnotationsSpec::read_only_open_world()
    }

    fn description(&self) -> &'static str {
        "Review CTL training-load plateaus over one trailing 4-24 week window and rank coaching hypotheses from CTL, \
         ACWR/monotony/strain, HRV, TID drift, and a Fitness Snapshot.\n\n\
         Use to review training-load growth and identified comparable-effort observations. Stable CTL alone does not establish a performance plateau. Do NOT use for YoY \
         or two non-contiguous periods (`compare_periods`), single workouts (`analyze_training`), \
         recovery (`assess_recovery`), or planning (`plan_training`)."
    }

    fn input_schema(&self) -> Value {
        let mut schema = crate::intents::schema::typed_input_schema::<TrackProgressInput>();
        if let Some(obj) = schema.as_object_mut() {
            obj.entry("required".to_string())
                .or_insert_with(|| Value::Array(Vec::new()));
        }
        schema
    }

    fn requires_idempotency_token(&self) -> bool {
        false
    }

    async fn execute(
        &self,
        input: Value,
        client: Arc<dyn IntervalsClient>,
        idempotency_cache: Option<&IdempotencyCache>,
    ) -> Result<IntentOutput, IntentError> {
        self.execute_with_context(input, client, idempotency_cache, &ExecutionContext::noop())
            .await
    }

    async fn execute_with_context(
        &self,
        input: Value,
        client: Arc<dyn IntervalsClient>,
        _idempotency_cache: Option<&IdempotencyCache>,
        ctx: &ExecutionContext,
    ) -> Result<IntentOutput, IntentError> {
        if ctx.is_cancelled() {
            return Err(IntentError::cancelled(
                "track_progress cancelled before start",
            ));
        }
        let parsed: TrackProgressInput = serde_json::from_value(input)
            .map_err(|e| IntentError::validation(format!("Invalid track_progress input: {e}")))?;
        let period_weeks = parsed.period_weeks;
        if !(MIN_PERIOD_WEEKS..=MAX_PERIOD_WEEKS).contains(&period_weeks) {
            return Err(IntentError::validation(format!(
                "period_weeks must be in [{MIN_PERIOD_WEEKS}, {MAX_PERIOD_WEEKS}], got {period_weeks}"
            )));
        }
        let hypothesis_mode = parsed.hypothesis_mode;

        let period_days = (period_weeks * 7) as i32;
        let end_date = Utc::now().date_naive();
        let start_date = end_date - Duration::days((period_days as i64) - 1);
        let window = AnalysisWindow::new(start_date, end_date);

        ctx.report_progress(
            0.0,
            Some(3.0),
            Some("Fetching wellness and activity history"),
        )
        .await;

        // Fetch wellness with the requested window, then auto-expand to the API maximum
        // if the initial window is too short for plateau detection. The user-supplied
        // `period_weeks` is treated as a hint, not a hard cap — if it leaves us under
        // 28 days of CTL history we silently retry with the largest range the server can serve.
        let mut wellness = client
            .get_wellness(Some(period_days))
            .await
            .map_err(|error| IntentError::api(format!("Failed to fetch wellness: {error}")))?;

        let initial_ctl_points = count_ctl_points(&wellness);
        let max_days = MAX_WELLNESS_DAYS_FALLBACK;
        if initial_ctl_points < MIN_DAYS_FOR_PLATEAU
            && period_days < max_days
            && period_weeks < MAX_PERIOD_WEEKS
        {
            if ctx.is_cancelled() {
                return Err(IntentError::cancelled(
                    "track_progress cancelled before expanded wellness fetch",
                ));
            }
            tracing::debug!(
                requested_days = period_days,
                available_ctl_points = initial_ctl_points,
                min_required = MIN_DAYS_FOR_PLATEAU,
                max_days,
                "initial wellness window too short for plateau detection; retrying with max range"
            );
            wellness = client.get_wellness(Some(max_days)).await.map_err(|error| {
                IntentError::api(format!("Failed to fetch expanded wellness: {error}"))
            })?;
        }

        if ctx.is_cancelled() {
            return Err(IntentError::cancelled(
                "track_progress cancelled before activity fetch",
            ));
        }
        let activity_history_days = (period_days + ACTIVITY_FETCH_BUFFER_DAYS)
            .max(MAX_WELLNESS_DAYS_FALLBACK + CTL_WARMUP_DAYS);
        let history_start = end_date - Duration::days(i64::from(activity_history_days - 1));
        let rows = client
            .get_activity_rows(
                history_start,
                end_date,
                &[
                    "id",
                    "name",
                    "type",
                    "start_date_local",
                    "moving_time",
                    "elapsed_time",
                    "distance",
                    "icu_training_load",
                    "icu_zone_times",
                    "average_heartrate",
                    "average_watts",
                    "average_speed",
                    "icu_rpe",
                ],
            )
            .await;
        let mut activity_details = HashMap::new();
        let projected = rows.is_ok();
        let mut activities = match rows {
            Ok(rows) => rows
                .into_iter()
                .filter(|row| {
                    parsed
                        .sport
                        .as_deref()
                        .is_none_or(|sport| row["type"].as_str() == Some(sport))
                })
                .filter_map(|row| {
                    let activity = serde_json::from_value::<ActivitySummary>(row.clone()).ok()?;
                    activity_details.insert(activity.id.clone(), row);
                    Some(activity)
                })
                .collect::<Vec<_>>(),
            Err(error) if error.is_rate_limited() => {
                return Err(IntentError::api(format!(
                    "Activity projection rate limited: {error}"
                )));
            }
            Err(_) if parsed.sport.is_some() => {
                return Err(IntentError::validation(
                    "Sport-filtered progress requires activity rows with an explicit sport. Use an unfiltered load review when that source is unavailable.",
                ));
            }
            Err(_) => client
                .get_recent_activities(None, Some(activity_history_days))
                .await
                .map_err(|error| {
                    IntentError::api(format!("Failed to fetch activities: {error}"))
                })?,
        };
        activities.retain(|activity| {
            crate::engines::shared::parse_activity_date(&activity.start_date_local)
                .is_some_and(|date| date >= history_start && date <= end_date)
        });

        ctx.report_progress(1.0, Some(3.0), Some("Sampling activity zone distributions"))
            .await;
        let tid_activities = activities
            .iter()
            .filter(|activity| {
                crate::engines::shared::parse_activity_date(&activity.start_date_local)
                    .is_some_and(|date| date >= window.start_date && date <= window.end_date)
            })
            .cloned()
            .collect::<Vec<_>>();
        let tid_sample = Self::select_tid_sample(
            &tid_activities,
            (period_weeks as usize * TID_SAMPLE_PER_WEEK).min(TID_SAMPLE_MAX),
        );
        let mut attempted_details = 0;
        let mut failed_details = 0;
        for activity in tid_sample {
            if activity_details
                .get(&activity.id)
                .and_then(|d| d.get("icu_zone_times"))
                .and_then(crate::engines::shared::aggregate_five_zone_seconds)
                .is_some()
            {
                continue;
            }
            attempted_details += 1;
            if ctx.is_cancelled() {
                return Err(IntentError::cancelled(
                    "track_progress cancelled during activity detail fetch",
                ));
            }
            match client.get_activity_details(&activity.id).await {
                Ok(detail) => {
                    activity_details.insert(activity.id.clone(), detail);
                }
                Err(error) => {
                    failed_details += 1;
                    if error.is_rate_limited() {
                        break;
                    }
                }
            }
        }

        ctx.report_progress(2.0, Some(3.0), Some("Building progress report"))
            .await;
        let ctl_window = AnalysisWindow::new(
            end_date - Duration::days(i64::from(activity_history_days - 1)),
            end_date,
        );
        let activity_ctl_fallback =
            derive_ctl_series_from_activity_loads(&activities, &activity_details, &ctl_window);
        let report = build_progress_report_with_ctl_fallback(
            &wellness,
            &activities,
            &activity_details,
            &window,
            activity_ctl_fallback,
        );

        let fitness_context =
            crate::engines::fitness_context::FitnessContext::load(client.as_ref()).await;

        let content = render_progress_report(&report, hypothesis_mode, fitness_context.metrics());
        ctx.report_progress(3.0, Some(3.0), Some("Completed progress tracking"))
            .await;

        let mut output = IntentOutput::new(content)
            .with_suggestions(if report.recommendations.is_empty() {
                vec!["Confirm the current training goal before choosing an intervention.".into()]
            } else {
                report.recommendations.clone()
            })
            .with_next_actions(vec![
                "analyze_training for workout-level detail".into(),
                "assess_recovery for readiness context".into(),
                "plan_training after confirming the evidence, goals and current training phase"
                    .into(),
            ])
            .with_metadata(OutputMetadata::default());
        let tid_weeks = Self::tid_coverage(&activities, &activity_details, &window);
        output.metadata.extra.insert("facts".into(), serde_json::json!({
            "as_of":end_date,"window":window,"sport":parsed.sport,"load_growth":report.plateau,
            "tid":report.tid_drift,"tid_weeks":tid_weeks,"hrv":report.lnrmssd,
            "sampling":{"source":if projected {"projected_activity_rows"} else {"weekly_stratified_details"},
                "attempted_details":attempted_details,"failed_details":failed_details,"detail_limit":TID_SAMPLE_MAX},
            "performance_evidence":evidence::comparable_sessions(&activities, &activity_details, &window),
            "hypotheses":report.hypotheses,"unknowns":["training_phase","threshold_history","athlete_feedback"]
        }));
        Ok(output)
    }
}

#[cfg(test)]
#[path = "track_progress/tests.rs"]
mod tests;
