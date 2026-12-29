use serde_json::Value;

use super::PlanInputs;
use crate::domains::coach::FitnessMetrics;
use crate::engines::coach_metrics::parse::{
    is_plausible_hrv, latest_entry_by_date, sleep_hours_from_entry,
};
use crate::engines::fitness_context::FitnessContext;
use crate::engines::shared::parse_activity_date;
use crate::intents::IntentError;
use intervals_icu_client::{AthleteProfile, Event, IntervalsClient};

/// Upstream and athlete state used to build one training plan.
#[must_use]
pub(super) struct PlanningContext {
    pub(super) profile: AthleteProfile,
    pub(super) sport_info: ExtractedSportSettings,
    pub(super) fitness_metrics: Option<FitnessMetrics>,
    pub(super) wellness_snapshot: WellnessSnapshot,
    pub(super) past_events: Vec<Event>,
    pub(super) boundary_sessions: Vec<Event>,
    pub(super) historical_volume: Option<HistoricalVolume>,
}

/// Average moving and elapsed time derived from the available history.
#[must_use]
#[derive(Clone, Copy)]
pub(super) struct HistoricalVolume {
    pub(super) moving_avg_hours: f64,
    pub(super) elapsed_avg_hours: f64,
    pub(super) weeks: f64,
}

/// Load all optional and required planning inputs in one place.
pub(super) async fn load_planning_context(
    client: &dyn IntervalsClient,
    inputs: &PlanInputs,
) -> Result<PlanningContext, IntentError> {
    let profile = client
        .get_athlete_profile()
        .await
        .map_err(|error| IntentError::api(format!("Failed to fetch profile: {error}")))?;

    let sport_settings = client.get_sport_settings().await.ok();
    let sport_info = sport_settings
        .as_ref()
        .map_or_default(ExtractedSportSettings::from_sport_settings);

    let fitness_context = if inputs.adaptive {
        FitnessContext::load(client).await
    } else {
        FitnessContext::empty()
    };
    let fitness_metrics = fitness_context.metrics().cloned();

    let wellness = if inputs.adaptive {
        client.get_wellness(Some(14)).await.ok()
    } else {
        None
    };
    let wellness_snapshot = wellness
        .as_ref()
        .map_or_default(WellnessSnapshot::from_value);

    let (oldest, newest) = super::schedule::calendar_range(inputs)?;
    let events = client
        .get_events_range(oldest, newest)
        .await
        .map_err(|error| {
            IntentError::api(format!(
                "Calendar range could not be verified; no workouts were created: {error}"
            ))
        })?;

    if events.len() >= 500
        && (inputs.max_sessions_per_week.is_some() || inputs.min_recovery_hours.is_some())
    {
        return Err(IntentError::validation(
            "Calendar coverage may be incomplete. Preview a shorter block to verify the limits.",
        ));
    }
    if events
        .iter()
        .any(|e| parse_activity_date(&e.start_date_local).is_none())
    {
        return Err(IntentError::validation(
            "The calendar contains an event without a usable local date. Check it before scheduling.",
        ));
    }
    let (past_events, mut boundary_sessions): (Vec<_>, Vec<_>) =
        events.into_iter().partition(|event| {
            parse_activity_date(&event.start_date_local)
                .is_some_and(|date| (inputs.start_date..=inputs.end_date).contains(&date))
        });
    boundary_sessions.retain(|event| {
        super::schedule::is_session(event)
            && parse_activity_date(&event.start_date_local)
                .is_some_and(|date| (oldest..=newest).contains(&date))
    });
    let historical_volume = if inputs.adaptive {
        load_historical_volume(client).await
    } else {
        None
    };

    Ok(PlanningContext {
        profile,
        sport_info,
        fitness_metrics,
        wellness_snapshot,
        past_events,
        boundary_sessions,
        historical_volume,
    })
}

async fn load_historical_volume(client: &dyn IntervalsClient) -> Option<HistoricalVolume> {
    const LIMIT: u32 = 60;
    let activities = client
        .get_recent_activities(Some(LIMIT), Some(56))
        .await
        .ok()?;
    let dated: Vec<(chrono::NaiveDate, f64, f64)> = activities
        .iter()
        .filter_map(|activity| {
            let date = parse_activity_date(&activity.start_date_local)?;
            let moving_secs = activity.moving_time? as f64;
            let elapsed_secs = activity.elapsed_time? as f64;
            Some((date, moving_secs, elapsed_secs))
        })
        .collect();
    // A clipped list or incomplete rows cannot support a volume comparison.
    if dated.len() != activities.len() || dated.len() >= LIMIT as usize {
        return None;
    }

    let oldest = dated.iter().map(|(date, _, _)| *date).min()?;
    let newest = dated.iter().map(|(date, _, _)| *date).max()?;
    let weeks = (newest - oldest).num_days() as f64 / 7.0;
    if weeks < 1.0 {
        return None;
    }
    let total_moving_seconds: f64 = dated.iter().map(|(_, seconds, _)| seconds).sum();
    let total_elapsed_seconds: f64 = dated.iter().map(|(_, _, seconds)| seconds).sum();

    Some(HistoricalVolume {
        moving_avg_hours: total_moving_seconds / 3600.0 / weeks,
        elapsed_avg_hours: total_elapsed_seconds / 3600.0 / weeks,
        weeks,
    })
}

/// Sport settings relevant to plan generation.
#[must_use]
#[derive(Default)]
pub(super) struct ExtractedSportSettings {
    pub(super) sport_name: Option<String>,
    pub(super) ftp: Option<f64>,
    pub(super) lthr: Option<f64>,
}

impl ExtractedSportSettings {
    pub(super) fn from_sport_settings(
        settings: &intervals_icu_client::domains::workout::SportSettings,
    ) -> Self {
        let first = settings.sports.first();
        Self {
            sport_name: first.and_then(|sport| sport.name.clone()),
            ftp: first.and_then(|sport| sport.ftp),
            lthr: first.and_then(|sport| sport.lthr),
        }
    }
}

/// Latest wellness values relevant to plan generation.
#[must_use]
#[derive(Default)]
pub(super) struct WellnessSnapshot {
    pub(super) readiness: Option<f64>,
    pub(super) hrv: Option<f64>,
    pub(super) sleep_avg: Option<f64>,
}

impl WellnessSnapshot {
    pub(super) fn from_value(value: &Value) -> Self {
        let entries = value.as_array().cloned().unwrap_or_default();
        // Resolve the latest entry by date: the API may return newest-first,
        // so positional `last()` can point at the oldest day. Undated-only
        // payloads keep the historical last-entry behavior.
        let latest = latest_entry_by_date(&entries).or_else(|| entries.last());
        let Some(latest) = latest else {
            return Self::default();
        };

        Self {
            // Readiness is zero-floored on every scale the API uses.
            readiness: latest
                .get("readiness")
                .and_then(as_number)
                .filter(|value| *value >= 0.0),
            // A dropout/glitch HRV on the latest day must not poison the plan
            // context — same plausibility bar as the wellness parser.
            hrv: latest
                .get("hrv")
                .and_then(as_number)
                .filter(|value| is_plausible_hrv(*value)),
            sleep_avg: latest.as_object().and_then(sleep_hours_from_entry),
        }
    }
}

/// Read a plain metric that may arrive as float or integer (mirrors the
/// shared numeric extractors, which accept both).
fn as_number(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_i64().map(|integer| integer as f64))
}
