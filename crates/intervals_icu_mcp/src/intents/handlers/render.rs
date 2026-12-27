mod analyze_compare;
mod analyze_period;
mod analyze_single;
pub(super) mod plan_comparison;
pub(super) mod plan_context;
pub(crate) mod presentation;
pub mod progress;
pub(super) mod stream_window;

pub(crate) fn analyze_report(
    report: crate::engines::analyze_training::AnalyzeReport,
) -> crate::intents::IntentOutput {
    use self::presentation as render;
    use crate::engines::analyze_training::AnalyzeReport;
    use crate::intents::IntentOutput;
    match report {
        AnalyzeReport::Single(report) => analyze_single::render_single(report),
        AnalyzeReport::Period(report) => analyze_period::render_period(report),
        AnalyzeReport::Comparison(report) => analyze_compare::render_comparison(report),
        AnalyzeReport::SingleEmpty { date, filter } => IntentOutput::new(render::single_no_activities_blocks(&date, filter.as_deref()))
            .with_suggestions(vec![
                "Check if activities are synced from your fitness device".into(),
                "Verify the date - did you train on this day?".into(),
                "Try expanding the date range to include nearby days".into(),
            ])
            .with_next_actions(vec![
                "To view recent activities: analyze_training with target_type: period and wider date range".into(),
                "To check athlete profile: manage_profile with action: get".into(),
            ]),
        AnalyzeReport::SingleMultiple { date, filter, activities } => {
            let matching: Vec<_> = activities.iter().map(|candidate| &candidate.summary).collect();
            let content = render::single_multiple_activities_blocks(&date, filter.as_deref(), &matching);
            let mut output = IntentOutput::new(content).with_next_actions(vec![
                "Ask which activity the athlete meant, then call analyze_training with target_type 'single' and its activity_id. Omit date and description_contains.".into(),
            ]);
            output.metadata.extra.insert("activity_candidates".into(), serde_json::json!(
                activities.iter().map(|candidate| serde_json::json!({
                    "activity_id": candidate.summary.id,
                    "name": candidate.summary.name,
                    "local_start": candidate.summary.start_date_local,
                    "sport_type": candidate.sport_type,
                })).collect::<Vec<_>>()
            ));
            output
        }
        AnalyzeReport::PeriodEmpty { start, end, events, facts } => {
            let events: Vec<_> = events.iter().collect();
            let mut output = IntentOutput::new(render::period_no_activities_blocks(&start, &end, &events))
                .with_suggestions(vec![
                    "Verify the date range - did you train during this period?".into(),
                    "Try a wider date range to capture recent or upcoming workouts".into(),
                    "Use compare_periods to contrast with a nearby range that has activity".into(),
                ])
                .with_next_actions(vec![
                    "To analyze a different period: analyze_training with wider period_start/period_end".into(),
                    "To compare with another period: compare_periods".into(),
                ]);
            output.metadata.total_count = Some(0);
            output.metadata.extra.insert("facts".into(),facts);
            output.metadata.extra.insert("writes".into(),serde_json::json!(0));
            output
        }
    }
}
