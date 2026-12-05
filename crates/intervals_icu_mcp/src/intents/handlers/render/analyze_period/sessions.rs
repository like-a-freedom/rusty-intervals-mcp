use super::super::presentation::*;
use crate::engines::analysis_fetch::{FetchedAnalysisData, build_daily_load_series};
use crate::intents::ContentBlock;
use intervals_icu_client::ActivitySummary;

/// Inputs for mode-specific session list rendering.
pub(super) struct SessionSectionsInput<'a> {
    pub(super) analysis_type: &'a str,
    pub(super) description_filter: Option<&'a str>,
    pub(super) period: &'a [ActivitySummary],
    pub(super) fetched: &'a FetchedAnalysisData,
    pub(super) window: &'a crate::domains::coach::AnalysisWindow,
}

/// Append the streams daily-load list or intervals session list.
pub(super) fn append_session_sections(
    content: &mut Vec<ContentBlock>,
    input: &SessionSectionsInput<'_>,
) {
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
