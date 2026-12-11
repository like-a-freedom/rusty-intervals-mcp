use super::super::presentation::*;
use crate::content::date::NA;
use crate::engines::analysis_fetch::{
    FetchedAnalysisData, build_daily_load_series, extract_activity_load,
};
use crate::engines::interval_analysis::is_planned_workout_id;
use crate::intents::ContentBlock;
use intervals_icu_client::ActivitySummary;
use serde_json::Value;

const MAX_PERIOD_SESSIONS: usize = 60;

/// Inputs for mode-specific session list rendering.
pub(super) struct SessionSectionsInput<'a> {
    pub(super) analysis_type: &'a str,
    pub(super) include_sessions: bool,
    pub(super) description_filter: Option<&'a str>,
    pub(super) period: &'a [ActivitySummary],
    pub(super) fetched: &'a FetchedAnalysisData,
    pub(super) window: &'a crate::domains::coach::AnalysisWindow,
}

/// Append the compact period session table, streams daily-load list, or
/// intervals session list.
pub(super) fn append_session_sections(
    content: &mut Vec<ContentBlock>,
    input: &SessionSectionsInput<'_>,
) {
    if input.include_sessions {
        let mut completed: Vec<&ActivitySummary> = input
            .period
            .iter()
            .filter(|activity| !is_planned_workout_id(&activity.id))
            .collect();
        if !completed.is_empty() {
            let total_sessions = completed.len();
            completed.sort_by(|a, b| b.start_date_local.cmp(&a.start_date_local));
            let rows = completed
                .into_iter()
                .take(MAX_PERIOD_SESSIONS)
                .map(|activity| build_period_session_row(activity, input.fetched))
                .collect::<Vec<_>>();
            content.extend(period_sessions_blocks(
                rows,
                total_sessions,
                MAX_PERIOD_SESSIONS,
            ));
        }
    }

    if input.analysis_type == "streams" {
        let activities: Vec<&ActivitySummary> = input.period.iter().collect();
        let daily_series =
            build_daily_load_series(&activities, &input.fetched.activity_details, input.window);
        let rows = daily_series
            .daily
            .iter()
            .rev()
            .take(7)
            .rev()
            .map(|(date, load)| vec![date.to_string(), format!("{load:.1}")])
            .collect::<Vec<_>>();
        content.extend(daily_load_series_blocks(rows));
    } else if input.analysis_type == "intervals" {
        let interval_keyword = input
            .description_filter
            .map(|filter| filter.to_lowercase())
            .unwrap_or_else(|| "interval".to_string());
        let rows = input
            .period
            .iter()
            .filter(|activity| {
                activity
                    .name
                    .as_ref()
                    .is_some_and(|name| name.to_lowercase().contains(&interval_keyword))
            })
            .map(|activity| {
                vec![
                    activity
                        .start_date_local
                        .split('T')
                        .next()
                        .unwrap_or(&activity.start_date_local)
                        .to_string(),
                    activity
                        .name
                        .clone()
                        .unwrap_or_else(|| "Workout".to_string()),
                ]
            })
            .collect::<Vec<_>>();
        if !rows.is_empty() {
            content.extend(interval_sessions_blocks(rows));
        }
    }
}

fn build_period_session_row(
    activity: &ActivitySummary,
    fetched: &FetchedAnalysisData,
) -> Vec<String> {
    let detail = fetched.activity_details.get(&activity.id);
    let date = activity
        .start_date_local
        .split('T')
        .next()
        .unwrap_or(&activity.start_date_local)
        .to_string();
    let name = activity
        .name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(NA)
        .to_string();
    let activity_type = detail
        .and_then(|d| d.get("type"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(NA)
        .to_string();
    let duration = activity
        .moving_time
        .map(i64::from)
        .or_else(|| {
            detail
                .and_then(|d| d.get("moving_time"))
                .and_then(Value::as_i64)
        })
        .map(format_duration_hhmm)
        .unwrap_or_else(|| NA.to_string());
    let distance = activity
        .distance
        .or_else(|| {
            detail
                .and_then(|d| d.get("distance"))
                .and_then(Value::as_f64)
        })
        .filter(|d| *d > 0.0)
        .map(|d| format!("{:.1} km", d / 1000.0))
        .unwrap_or_else(|| NA.to_string());
    let load = activity
        .training_load
        .map(f64::from)
        .or_else(|| extract_activity_load(detail).map(|obs| obs.value))
        .map(|v| format!("{v:.0}"))
        .unwrap_or_else(|| NA.to_string());
    let avg_hr = detail
        .and_then(|d| d.get("average_heartrate"))
        .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
        .map(|hr| format!("{hr:.0} bpm"))
        .unwrap_or_else(|| NA.to_string());

    vec![
        date,
        activity.id.clone(),
        name,
        activity_type,
        duration,
        distance,
        load,
        avg_hr,
    ]
}
