use super::presentation::*;
use crate::content::date::data_availability_block;
use crate::domains::coach::CoachContext;
use crate::engines::analysis_fetch::{FetchedAnalysisData, extract_activity_load};
use crate::engines::analyze_training::shared::*;
use crate::engines::interval_analysis::is_planned_workout_id;
use crate::intents::{ContentBlock, IntentOutput};
use intervals_icu_client::{ActivitySummary, Event, EventCategory};

mod metrics;
mod power;
mod sessions;
mod trends;

/// Render one training-period analysis.
pub(crate) fn render_period(report: PeriodReport) -> IntentOutput {
    let PeriodReport {
        start,
        end,
        analysis_type,
        include_sessions,
        filter,
        requested,
        fetched,
        period: period_activities,
        previous_period: previous_activities,
        events,
        context: mut period_context,
        snapshot: period_snapshot,
        window,
        period_ids,
        weekly_hrs,
    } = report;
    let start = start.as_str();
    let end = end.as_str();
    let analysis_type = analysis_type.as_str();
    let description_filter = filter.as_deref();
    let period: Vec<_> = period_activities.iter().collect();
    let calendar_events: Vec<_> = events.iter().collect();
    let mut content = Vec::new();
    content.push(period_header_block(start, end));

    let rows = build_period_summary_rows(period.len(), &period_snapshot, weekly_hrs);
    content.push(period_summary_table_block(rows));

    if let Some(block) = render_etvs_section(period_context.metrics.etvs.as_ref()) {
        content.push(block);
    }

    // Endurance evidence is intentionally a `detailed`/`intervals`/
    // `streams`-only artefact. `summary` mode skips both the
    // fetch AND the renderer call to guarantee zero extra HTTP
    // pressure and zero output surface.
    if analysis_type != "summary"
        && let Some(block) =
            render_endurance_evidence(period_context.metrics.endurance_evidence.as_ref())
    {
        content.push(block);
    }

    let planned_workouts = period_activities
        .iter()
        .filter(|activity| is_planned_workout_id(&activity.id))
        .collect::<Vec<_>>();
    append_planned_workouts_section(&mut content, &planned_workouts, &fetched);
    append_calendar_events_section(&mut content, &calendar_events);

    if !requested.is_empty() {
        let rows = build_requested_period_metric_rows(
            &requested,
            &period,
            &period_snapshot,
            &fetched.activity_details,
            period_context.metrics.etvs.as_ref(),
        );
        content.extend(requested_period_metrics_blocks(rows));
    }

    if analysis_type != "summary" {
        trends::append_trend_sections(&mut content, &period_context, &period_activities, &fetched);

        let metric_sections = metrics::MetricSections {
            period: &period_activities,
            period_ids: &period_ids,
            fetched: &fetched,
            window: &window,
        };
        metrics::append_core_metric_sections(&mut content, &period_context, &metric_sections);

        let power_input = power::PowerCurveInput {
            period: &period_activities,
            previous_period: &previous_activities,
            fetched: &fetched,
            window: &window,
        };
        power::append_power_curve_section(&mut content, &mut period_context, &power_input);
        power::append_cp_diagnostics_section(&mut content, &period_context);
        metrics::append_ultra_specific_sections(&mut content, &metric_sections);

        if let Some(block) = data_availability_block(
            &period_context.audit.degraded_mode_reasons,
            period_context.audit.all_available(),
        ) {
            content.push(block);
        }
    }

    sessions::append_session_sections(
        &mut content,
        &sessions::SessionSectionsInput {
            analysis_type,
            include_sessions,
            description_filter,
            period: &period_activities,
            fetched: &fetched,
            window: &window,
        },
    );

    build_period_output(content, &period_context, weekly_hrs, period.len())
}

fn append_planned_workouts_section(
    content: &mut Vec<ContentBlock>,
    planned_workouts: &[&ActivitySummary],
    fetched: &FetchedAnalysisData,
) {
    if planned_workouts.is_empty() {
        return;
    }

    let rows = planned_workouts
        .iter()
        .map(|activity| {
            let detail = fetched.activity_details.get(&activity.id);
            let moving_duration = detail
                .and_then(|value| value.get("moving_time"))
                .and_then(|value| value.as_i64())
                .map(format_duration_hhmm);
            let elapsed_duration = detail
                .and_then(|value| value.get("elapsed_time"))
                .and_then(|value| value.as_i64())
                .map(format_duration_hhmm);
            let duration = planned_workout_duration_cell(moving_duration, elapsed_duration);
            let load = planned_workout_load_cell(
                detail
                    .and_then(|activity| extract_activity_load(Some(activity)))
                    .map(|observation| observation.value),
            );
            let date = planned_workout_date_cell(activity);

            vec![
                date,
                activity
                    .name
                    .clone()
                    .unwrap_or_else(|| "Planned workout".to_string()),
                duration,
                load,
            ]
        })
        .collect::<Vec<_>>();

    content.extend(planned_workouts_blocks(rows));
}

fn append_calendar_events_section(content: &mut Vec<ContentBlock>, calendar_events: &[&Event]) {
    let non_workout_calendar_events = calendar_events
        .iter()
        .filter(|event| !matches!(event.category, EventCategory::Workout))
        .copied()
        .collect::<Vec<_>>();

    if !non_workout_calendar_events.is_empty() {
        let rows = build_calendar_event_rows(&non_workout_calendar_events);
        content.extend(calendar_events_blocks(rows));
    }
}

fn build_period_output(
    content: Vec<ContentBlock>,
    period_context: &CoachContext,
    weekly_hrs: f64,
    total_count: usize,
) -> IntentOutput {
    let mut suggestions = period_context.guidance.suggestions.clone();
    if suggestions.is_empty() {
        suggestions = if weekly_hrs < 5.0 {
            vec!["Training volume is below average. Consider gradual increase.".into()]
        } else if weekly_hrs > 15.0 {
            vec!["High training volume. Ensure adequate recovery.".into()]
        } else {
            vec!["Training volume is in optimal range.".into()]
        };
    }

    let mut next_actions = vec![
        "To compare with another period: compare_periods".into(),
        "To assess recovery: assess_recovery".into(),
    ];
    for action in &period_context.guidance.next_actions {
        if !next_actions.contains(action) {
            next_actions.push(action.clone());
        }
    }

    IntentOutput::new(content)
        .with_suggestions(suggestions)
        .with_next_actions(next_actions)
        .with_metadata(crate::content::OutputMetadata {
            total_count: Some(total_count as u32),
            ..Default::default()
        })
}
