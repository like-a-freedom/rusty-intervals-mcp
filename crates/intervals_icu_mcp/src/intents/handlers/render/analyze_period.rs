use super::presentation::*;
use crate::content::date::data_availability_block;
use crate::domains::coach::CoachContext;
use crate::engines::analyze_training::shared::*;
use crate::intents::{ContentBlock, IntentOutput};
use intervals_icu_client::{Event, EventCategory};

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
    if !matches!(analysis_type, "summary" | "coach_review")
        && let Some(block) =
            render_endurance_evidence(period_context.metrics.endurance_evidence.as_ref())
    {
        content.push(block);
    }

    let planned_workouts = events
        .iter()
        .filter(|event| matches!(event.category, EventCategory::Workout))
        .collect::<Vec<_>>();
    append_planned_workouts_section(&mut content, &planned_workouts);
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

    if !matches!(analysis_type, "summary" | "coach_review") {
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

    let mut facts = crate::engines::analysis_fetch::period_facts(
        &period,
        &calendar_events,
        &fetched.activity_details,
        &window,
        chrono::Local::now().date_naive(),
    );
    if fetched
        .fetch_warnings
        .iter()
        .any(|warning| warning == crate::engines::analysis_fetch::CALENDAR_UNAVAILABLE_WARNING)
    {
        facts.unknowns.push("calendar_coverage".into());
    }
    if analysis_type == "coach_review" {
        facts.unknowns.extend([
            "training_goal".into(),
            "available_training_time".into(),
            "athlete_feedback".into(),
        ]);
    }
    let mut output = build_period_output(content, &period_context, weekly_hrs, period.len());
    output.metadata.extra.insert(
        "facts".into(),
        serde_json::to_value(facts).unwrap_or_default(),
    );
    output.metadata.extra.insert(
        "intensity".into(),
        serde_json::json!(crate::engines::coach_metrics::tid::aggregate_intensity(
            &period,
            &fetched.activity_details
        )),
    );
    output
        .metadata
        .extra
        .insert("writes".into(), serde_json::json!(0));
    if analysis_type == "coach_review"
        && window.start_date <= chrono::Local::now().date_naive()
        && window.end_date >= chrono::Local::now().date_naive()
    {
        output.metadata.extra.insert(
            "next_read".into(),
            serde_json::json!({"name":"assess_recovery","arguments":{}}),
        );
    }
    output
}

fn append_planned_workouts_section(content: &mut Vec<ContentBlock>, planned: &[&Event]) {
    if planned.is_empty() {
        return;
    }
    let rows = planned
        .iter()
        .map(|event| {
            vec![
                event.start_date_local.clone(),
                event.name.clone(),
                planned_workout_duration_cell(event.moving_time.map(format_duration_hhmm), None),
                planned_workout_load_cell(None),
            ]
        })
        .collect();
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
    _weekly_hrs: f64,
    total_count: usize,
) -> IntentOutput {
    let mut suggestions = period_context.guidance.suggestions.clone();
    if suggestions.is_empty() {
        suggestions = vec!["Compare recorded work with the athlete's goals, current phase and feedback before changing load.".into()];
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
