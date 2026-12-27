use serde_json::Value;

use super::RaceAnalysisMode;
use super::analysis::RaceAnalysis;
use crate::content::date::data_availability_block;
use crate::engines::plan_comparison::PlanMatch;
use crate::intents::{ContentBlock, IntentOutput};
use intervals_icu_client::ActivitySummary;

/// Inputs needed to render one race report.
pub(super) struct RaceReport<'a> {
    pub(super) race: &'a ActivitySummary,
    pub(super) mode: RaceAnalysisMode,
    pub(super) analysis: &'a RaceAnalysis,
    pub(super) plan: Option<&'a PlanMatch>,
}

/// Render the response used when no race matches the request.
pub(super) fn render_no_race_output(description_filter: Option<&str>) -> IntentOutput {
    let summary = if let Some(description) = description_filter {
        vec![
            format!("  No race found matching '{description}'"),
            "  Try a different search term or date range".into(),
            "  Check if the activity is tagged as a race".into(),
        ]
    } else {
        vec![
            "  No recent race activities found".into(),
            "  Races are typically tagged or have 'race' in the name".into(),
            "  Try using description_contains with race name".into(),
        ]
    };
    let content = vec![
        ContentBlock::markdown("# Race Analysis\nPost-race performance review"),
        ContentBlock::markdown(summary.join("\n")),
    ];

    let suggestions = vec![
        "Use description_contains with specific race name (e.g., '50K', 'Marathon')".into(),
        "Check if activities are properly tagged in Intervals.icu".into(),
        "Try a wider date range to capture the race".into(),
    ];
    let next_actions = vec![
        "To analyze a specific race: analyze_race with description_contains: 'Race Name'".into(),
        "To view recent activities: analyze_training with target_type: period".into(),
    ];

    IntentOutput::new(content)
        .with_suggestions(suggestions)
        .with_next_actions(next_actions)
}

/// Render the complete post-race report.
pub(super) fn render_race_report(report: &RaceReport<'_>) -> IntentOutput {
    let RaceReport {
        race,
        mode,
        analysis,
        plan,
    } = report;
    let mut content = vec![ContentBlock::markdown(
        "# Race Analysis\nPost-race performance review",
    )];
    content.extend(render_identity_and_results(race, analysis));
    content.extend(render_execution_pattern(analysis));
    content.extend(render_mode_sections(analysis, *mode));
    content.push(render_readiness(analysis));
    content.extend(render_wellness(analysis));
    content.extend(render_strategy(*mode));
    if let Some(plan) = plan {
        content.push(ContentBlock::markdown(format!(
            "Comparison to Plan\n{}",
            super::super::render::plan_comparison::matching_message(plan)
        )));
    }
    content.extend(render_data_availability(analysis));

    let (suggestions, next_actions) = build_race_actions(analysis);
    let mut output = IntentOutput::new(content)
        .with_suggestions(suggestions)
        .with_next_actions(next_actions);
    if let Some(plan) = plan {
        use crate::engines::plan_comparison::PlanMatch;

        match plan {
            PlanMatch::Inferred { .. } | PlanMatch::Ambiguous { .. } => {
                output.next_actions.push(
                    "Ask the athlete to confirm or correct the activity's calendar pairing in Intervals.icu before treating an event as the race plan.".into(),
                );
            }
            PlanMatch::Unavailable { .. } => {
                output.next_actions.push(
                    "When the calendar is available again, repeat the same analyze_race request with compare_to_planned true.".into(),
                );
            }
            _ => {}
        }
        output.metadata.extra.insert(
            "plan_comparison".into(),
            serde_json::json!({
                "activity_id": race.id,
                "matching": plan,
            }),
        );
    }
    output
}

fn render_identity_and_results(
    race: &ActivitySummary,
    analysis: &RaceAnalysis,
) -> Vec<ContentBlock> {
    let name = race.name.as_deref().unwrap_or("Race");
    let mut content = vec![ContentBlock::markdown(format!(
        "{}\nDate: {}\nID: {}",
        name, race.start_date_local, race.id
    ))];

    if let Some(details) = analysis.details.as_object() {
        let mut rows = vec![vec!["Metric".into(), "Value".into()]];
        if let Some(distance) = details.get("distance").and_then(Value::as_f64) {
            rows.push(vec![
                "Distance".into(),
                format!("{:.2} km", distance / 1000.0),
            ]);
        }
        if let Some(moving_time) = details.get("moving_time").and_then(Value::as_i64) {
            rows.push(vec![
                "Time".into(),
                format!(
                    "{}:{:02}:{:02}",
                    moving_time / 3600,
                    (moving_time % 3600) / 60,
                    moving_time % 60
                ),
            ]);
        }
        if let Some(avg_hr) = details.get("average_heartrate").and_then(Value::as_f64) {
            rows.push(vec!["Avg HR".into(), format!("{} bpm", avg_hr as u32)]);
        }
        content.push(ContentBlock::table(rows[0].clone(), rows[1..].to_vec()));
    }

    content
}

fn render_execution_pattern(analysis: &RaceAnalysis) -> Vec<ContentBlock> {
    let Some(race_metrics) = &analysis.context.metrics.race else {
        return Vec::new();
    };

    let mut execution_lines = Vec::new();
    if let Some(segments) = race_metrics.segment_count {
        execution_lines.push(format!(
            "Detected {segments} race segments/interval blocks."
        ));
    }
    if let Some(load_note) = &race_metrics.race_load_note {
        execution_lines.push(load_note.clone());
    }
    if let Some(efficiency_factor) = race_metrics.efficiency_factor {
        execution_lines.push(format!(
            "Efficiency Factor: {efficiency_factor:.2} (power/HR, higher = fresher)"
        ));
    }
    if let Some(decoupling) = &race_metrics.aerobic_decoupling {
        execution_lines.push(format!(
            "Aerobic Decoupling: {:.1}% ({})",
            decoupling.decoupling_pct, decoupling.state
        ));
    }
    if execution_lines.is_empty() {
        Vec::new()
    } else {
        vec![ContentBlock::markdown(format!(
            "Execution Pattern\n  {}",
            execution_lines.join("\n  ")
        ))]
    }
}

fn render_mode_sections(analysis: &RaceAnalysis, mode: RaceAnalysisMode) -> Vec<ContentBlock> {
    let Some(race_metrics) = &analysis.context.metrics.race else {
        return Vec::new();
    };
    let mut content = Vec::new();

    if mode == RaceAnalysisMode::Performance {
        let mut performance_lines = Vec::new();
        if let Some(duration) = race_metrics.race_duration_secs {
            performance_lines.push(format!(
                "Moving time: {}:{:02}:{:02}.",
                duration / 3600,
                (duration % 3600) / 60,
                duration % 60
            ));
        }
        if let Some(distance) = race_metrics.race_distance_m {
            performance_lines.push(format!(
                "Race distance covered: {:.2} km.",
                distance / 1000.0
            ));
        }
        if let Some(decoupling) = &race_metrics.aerobic_decoupling {
            performance_lines.push(format!(
                "Cardiac drift finished at {:.1}% ({}).",
                decoupling.decoupling_pct, decoupling.state
            ));
        }
        if !performance_lines.is_empty() {
            content.push(ContentBlock::markdown(format!(
                "Performance Review\n  {}",
                performance_lines.join("\n  ")
            )));
        }
    }

    if mode == RaceAnalysisMode::Recovery {
        if let Some(recovery_note) = &race_metrics.post_race_recovery_note {
            content.push(ContentBlock::markdown(format!(
                "Recovery Outlook\n  {recovery_note}"
            )));
        }
    } else if let Some(recovery_note) = &race_metrics.post_race_recovery_note {
        content.push(ContentBlock::markdown(format!(
            "Post-Race Load Context\n  {recovery_note}"
        )));
    }

    content
}

fn render_readiness(analysis: &RaceAnalysis) -> ContentBlock {
    let tier = if analysis.readiness.score >= 80 {
        "ready"
    } else if analysis.readiness.score >= 60 {
        "monitor"
    } else if analysis.readiness.score >= 40 {
        "caution"
    } else {
        "not_ready"
    };
    let ctl_drop_line = if let Some(drop) = analysis.ctl_drop {
        format!("  CTL Drop: {drop:.1} pts (taper/shedding penalty)")
    } else {
        String::from("  CTL Drop: none (no detraining detected)")
    };
    ContentBlock::markdown(format!(
        "Race Readiness Scenario\n  Current optional context is used. Future race readiness is not predicted.\n  Score: {}/100\n  Tier: {}\n{}",
        analysis.readiness.score, tier, ctl_drop_line
    ))
}

fn render_wellness(analysis: &RaceAnalysis) -> Vec<ContentBlock> {
    let Some(wellness) = &analysis.context.metrics.wellness else {
        return Vec::new();
    };

    let mut wellness_lines = Vec::new();
    if let Some(hrv) = wellness.avg_hrv {
        wellness_lines.push(format!("HRV: {hrv:.0} ms"));
    }
    if let Some(sleep) = wellness.avg_sleep_hours {
        wellness_lines.push(format!("Sleep: {sleep:.1} hrs"));
    }
    if let Some(rhr) = wellness.avg_resting_hr {
        wellness_lines.push(format!("Resting HR: {rhr:.0} bpm"));
    }
    if let Some(ratio) = wellness.hrv_ratio {
        let status = if ratio >= 1.0 {
            "recovered"
        } else if ratio >= 0.9 {
            "adequate"
        } else {
            "suppressed"
        };
        wellness_lines.push(format!("HRV ratio: {ratio:.2} ({status})"));
    }
    if let Some(trend) = &wellness.hrv_trend_state {
        wellness_lines.push(format!("HRV trend: {trend}"));
    }
    if let Some(index) = wellness.recovery_index {
        let status = if wellness.baseline_relative_recovery_index().is_none() {
            "raw HRV/resting HR ratio; baseline unavailable"
        } else if index >= 1.2 {
            "supportive"
        } else if index >= 0.9 {
            "watch"
        } else {
            "low"
        };
        wellness_lines.push(format!("Recovery index: {index:.2} ({status})"));
    }
    if wellness_lines.is_empty() {
        Vec::new()
    } else {
        vec![ContentBlock::markdown(format!(
            "Wellness Context\n  {}",
            wellness_lines.join("\n  ")
        ))]
    }
}

fn render_strategy(mode: RaceAnalysisMode) -> Vec<ContentBlock> {
    if mode == RaceAnalysisMode::Strategy {
        vec![ContentBlock::markdown(
            "Strategy Review\n  Focus on pacing discipline, fueling timing, and how effort changed across segments.\n  Compare the first and final third of the race for execution drift.\n  Revisit terrain-specific decisions, aid-station timing, and surges that may have raised cost late in the race.".to_string(),
        )]
    } else {
        Vec::new()
    }
}

fn render_data_availability(analysis: &RaceAnalysis) -> Vec<ContentBlock> {
    data_availability_block(
        &analysis.context.audit.degraded_mode_reasons,
        analysis.context.audit.all_available(),
    )
    .into_iter()
    .collect()
}

fn build_race_actions(analysis: &RaceAnalysis) -> (Vec<String>, Vec<String>) {
    let mut suggestions = analysis.context.guidance.suggestions.clone();
    if !suggestions
        .iter()
        .any(|suggestion| suggestion.contains("nutrition"))
    {
        suggestions.push("Review nutrition and hydration strategy for next race.".into());
    }

    let mut next_actions = vec![
        "To assess recovery: assess_recovery with period_days: 14".into(),
        "To plan next buildup: plan_training".into(),
    ];
    for action in &analysis.context.guidance.next_actions {
        if !next_actions.contains(action) {
            next_actions.insert(0, action.clone());
        }
    }

    (suggestions, next_actions)
}
