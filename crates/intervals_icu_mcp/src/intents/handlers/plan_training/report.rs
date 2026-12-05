use super::context::PlanningContext;
use super::schedule::{RaceAnchor, ScheduleConflicts};
use super::{PlanInputs, TrainingFocus};
use crate::engines::forecast::{
    TAPER_ACTUAL_REDUCTION_PCT, TAPER_TARGET_REDUCTION_PCT, parameterized_load, project_tsb,
};
use crate::intents::{ContentBlock, IntentOutput, OutputMetadata};

/// One phase in the generated training periodization.
#[must_use]
pub(super) struct Phase {
    pub(super) name: String,
    pub(super) weeks: String,
    pub(super) volume: String,
    pub(super) focus: String,
}

/// Inputs needed to render the plan report.
pub(super) struct PlanReport<'a> {
    pub(super) inputs: &'a PlanInputs,
    pub(super) context: &'a PlanningContext,
    pub(super) race_anchors: &'a [RaceAnchor],
    pub(super) phases: &'a [Phase],
    pub(super) structure: &'a str,
    pub(super) target_race: Option<&'a str>,
}

/// Render the response used when existing calendar state blocks a plan.
pub(super) fn render_conflict_output(conflicts: &ScheduleConflicts) -> IntentOutput {
    let mut content = Vec::new();

    if !conflicts.existing_events.is_empty() {
        content.push(ContentBlock::markdown(
            "# Conflict Detected\nExisting events overlap with the planned period. \
             Remove or reschedule them before creating a new plan."
                .to_string(),
        ));
        let mut conflict_rows = vec![vec!["Date".into(), "Name".into(), "Category".into()]];
        for event in &conflicts.existing_events {
            conflict_rows.push(vec![
                event.start_date_local.clone(),
                event.name.clone(),
                format!("{:?}", event.category),
            ]);
        }
        content.push(ContentBlock::table(
            conflict_rows[0].clone(),
            conflict_rows[1..].to_vec(),
        ));
    }

    if !conflicts.upcoming_workouts.is_empty() {
        content.push(ContentBlock::markdown(format!(
            "# Existing Plan Detected\n{} workouts already scheduled in this period. \
             Remove existing plan before creating a new one.",
            conflicts.upcoming_workouts.len()
        )));
    }

    IntentOutput::new(content)
        .with_suggestions(vec![
            "Events or workouts found in planning period.".into(),
            "Remove conflicts or adjust period_start/period_end.".into(),
        ])
        .with_next_actions(vec![
            "To delete conflicts: modify_training with action: delete".into(),
            "To reschedule: modify_training with action: modify".into(),
        ])
        .with_metadata(OutputMetadata {
            events_created: Some(0),
            ..Default::default()
        })
}

/// Render the plan header, periodization, forecast, and sample week.
pub(super) fn render_plan_report(report: &PlanReport<'_>) -> Vec<ContentBlock> {
    let mut content = vec![render_plan_header(report)];
    content.extend(render_race_anchor_section(report.race_anchors));
    content.extend(render_periodization_section(
        report.phases,
        report.structure,
    ));
    content.extend(render_tsb_forecast_section(report.inputs, report.context));
    content.push(ContentBlock::markdown(build_sample_week(
        report.inputs.focus,
        report.inputs.max_hours,
        report.context.sport_info.lthr,
    )));
    content
}

fn render_plan_header(report: &PlanReport<'_>) -> ContentBlock {
    let athlete_name = report.context.profile.name.as_deref().unwrap_or("Athlete");
    let race_info = report
        .target_race
        .map_or_default(|race| format!(" - {race}"));
    let athlete_context = format_athlete_context(report.context);

    ContentBlock::markdown(format!(
        "# Training Plan: {}{}\n\
         Athlete: {}{}\n\
         Period: {} to {} ({} weeks)\n\
         Focus: {}\n\
         Max Hours/Week: {:.1}",
        report
            .inputs
            .focus
            .as_str()
            .replace('_', " ")
            .to_uppercase(),
        race_info,
        athlete_name,
        athlete_context,
        report.inputs.period_start,
        report.inputs.period_end,
        report.inputs.weeks,
        report.inputs.focus.as_str(),
        report.inputs.max_hours
    ))
}

fn format_athlete_context(context: &PlanningContext) -> String {
    let mut lines = String::new();
    if let Some(name) = &context.sport_info.sport_name {
        lines.push_str(&format!("\nSport: {name}"));
    }
    if let Some(ftp) = context.sport_info.ftp {
        lines.push_str(&format!("\nFTP: {ftp:.0}W"));
    }
    if let Some(lthr) = context.sport_info.lthr {
        lines.push_str(&format!(" | LTHR: {lthr:.0} bpm"));
    }
    if let Some(historical) = context.historical_volume {
        lines.push_str(&format!(
            "\nHistorical Avg ({:.0}wk): {:.1} hrs/wk (moving), {:.1} hrs/wk (elapsed)",
            historical.weeks, historical.moving_avg_hours, historical.elapsed_avg_hours
        ));
    }
    if let Some(tsb) = context
        .fitness_metrics
        .as_ref()
        .and_then(|fitness| fitness.tsb)
    {
        let state = if tsb > 10.0 {
            "Fresh"
        } else if tsb < -10.0 {
            "Fatigued"
        } else {
            "Balanced"
        };
        lines.push_str(&format!("\nCurrent TSB: {tsb:.0} ({state})"));
    }
    if let Some(ctl) = context
        .fitness_metrics
        .as_ref()
        .and_then(|fitness| fitness.ctl)
    {
        lines.push_str(&format!("\nCurrent CTL: {ctl:.0}"));
    }
    if let Some(atl) = context
        .fitness_metrics
        .as_ref()
        .and_then(|fitness| fitness.atl)
    {
        lines.push_str(&format!("\nCurrent ATL: {atl:.0}"));
    }
    if let Some(rate) = context
        .fitness_metrics
        .as_ref()
        .and_then(|fitness| fitness.ramp_rate)
    {
        lines.push_str(&format!("\nRamp Rate: {rate:+.1}/wk"));
    }
    if let Some(readiness) = context.wellness_snapshot.readiness {
        let state = if readiness >= 7.0 {
            "Good"
        } else if readiness >= 5.0 {
            "Fair"
        } else {
            "Low"
        };
        lines.push_str(&format!("\nReadiness: {readiness:.1} ({state})"));
    }
    lines
}

fn render_race_anchor_section(race_anchors: &[super::schedule::RaceAnchor]) -> Vec<ContentBlock> {
    if race_anchors.is_empty() {
        return Vec::new();
    }

    let mut anchor_rows = vec![vec!["Date".into(), "Event".into(), "Category".into()]];
    for anchor in race_anchors {
        anchor_rows.push(vec![
            anchor.date.clone(),
            anchor.name.clone(),
            anchor.category.clone(),
        ]);
    }
    vec![
        ContentBlock::markdown("Race Anchors".to_string()),
        ContentBlock::table(anchor_rows[0].clone(), anchor_rows[1..].to_vec()),
    ]
}

fn render_periodization_section(phases: &[Phase], structure: &str) -> Vec<ContentBlock> {
    let mut phase_rows = vec![vec![
        "Phase".into(),
        "Weeks".into(),
        "Volume".into(),
        "Focus".into(),
    ]];
    for phase in phases {
        phase_rows.push(vec![
            phase.name.clone(),
            phase.weeks.clone(),
            phase.volume.clone(),
            phase.focus.clone(),
        ]);
    }
    vec![
        ContentBlock::table(phase_rows[0].clone(), phase_rows[1..].to_vec()),
        ContentBlock::markdown(format!("Structure\n{structure}")),
    ]
}

fn render_tsb_forecast_section(
    inputs: &PlanInputs,
    context: &PlanningContext,
) -> Vec<ContentBlock> {
    let Some(fitness) = &context.fitness_metrics else {
        return Vec::new();
    };
    let (Some(current_ctl), Some(current_atl)) = (fitness.ctl, fitness.atl) else {
        return Vec::new();
    };

    let daily_tss = parameterized_load(inputs.focus.to_load_label());
    let daily_loads =
        std::iter::repeat_n(daily_tss, (inputs.weeks as usize) * 7).collect::<Vec<_>>();
    let projection = project_tsb(current_ctl, current_atl, &daily_loads);

    let mut forecast_rows = vec![vec![
        "Day".into(),
        "CTL".into(),
        "ATL".into(),
        "TSB".into(),
        "Status".into(),
    ]];
    for entry in &projection {
        if entry.day == 1
            || entry.day % 7 == 0
            || entry.day == projection.last().map(|last| last.day).unwrap_or(0)
        {
            forecast_rows.push(vec![
                entry.day.to_string(),
                format!("{:.1}", entry.ctl),
                format!("{:.1}", entry.atl),
                format!("{:.1}", entry.tsb),
                entry.fatigue_class.replace('_', " ").to_string(),
            ]);
        }
    }

    let mut content = vec![
        ContentBlock::markdown("TSB Forecast".to_string()),
        ContentBlock::table(forecast_rows[0].clone(), forecast_rows[1..].to_vec()),
    ];

    if inputs.focus == TrainingFocus::Taper {
        let first_tsb = projection.first().map(|entry| entry.tsb).unwrap_or(0.0);
        let last_tsb = projection.last().map(|entry| entry.tsb).unwrap_or(0.0);
        let tsb_gain = last_tsb - first_tsb;
        let (efficiency, tsb_response) = crate::engines::forecast::compute_taper_efficiency(
            TAPER_ACTUAL_REDUCTION_PCT,
            TAPER_TARGET_REDUCTION_PCT,
            tsb_gain,
        );
        let efficiency_label = if efficiency >= 1.0 {
            "effective"
        } else if efficiency >= 0.7 {
            "moderate"
        } else {
            "ineffective"
        };
        content.push(ContentBlock::markdown(format!(
            "Taper Efficiency\n\
             ️ Efficiency Ratio: {:.2} ({})\n\
             ️ TSB Response: {:.1} pts per % volume reduced",
            efficiency, efficiency_label, tsb_response
        )));
    }

    content
}

/// Build plan suggestions from readiness, load, and requested volume.
pub(super) fn build_plan_suggestions(
    inputs: &PlanInputs,
    context: &PlanningContext,
    phases: &[Phase],
) -> Vec<String> {
    let mut suggestions = vec![
        format!(
            "Weeks 1-{}: {} - focus on aerobic base, 85-95% Z1-Z2",
            inputs.weeks.min(4),
            phases[0].name
        ),
        "Volume progression: max +7-10% per week".into(),
    ];

    if let Some(tsb) = context
        .fitness_metrics
        .as_ref()
        .and_then(|fitness| fitness.tsb)
    {
        if tsb > 10.0 {
            suggestions.push("TSB positive - good base for training load.".into());
        } else if tsb < -10.0 {
            suggestions.push("TSB negative - consider starting with recovery week.".into());
        }
    }

    if let Some(readiness) = context.wellness_snapshot.readiness {
        if readiness < 5.0 {
            suggestions.push(format!(
                "Low readiness ({readiness:.1}) - consider starting with a recovery week."
            ));
        } else if readiness >= 7.0 {
            suggestions.push(format!(
                "Readiness {readiness:.1} (Good) - safe to progress load."
            ));
        }
    }
    if let Some(hrv) = context.wellness_snapshot.hrv
        && hrv < 40.0
    {
        suggestions.push(format!(
            "HRV very low ({hrv:.0} ms) - monitor recovery before increasing intensity."
        ));
    }
    if let Some(sleep) = context.wellness_snapshot.sleep_avg
        && sleep < 6.5
    {
        suggestions.push(format!(
            "Sleep average {sleep:.1}h below threshold - prioritize rest."
        ));
    }

    if let Some(historical) = context.historical_volume
        && inputs.max_hours > historical.moving_avg_hours * 1.3
    {
        suggestions.push(format!(
            "Requested {:.1} hrs/wk exceeds your 8-week average ({:.1} hrs/wk) by {:.0}% - consider a more gradual increase.",
            inputs.max_hours,
            historical.moving_avg_hours,
            ((inputs.max_hours - historical.moving_avg_hours)
                / historical.moving_avg_hours
                * 100.0)
        ));
    }

    suggestions
}

/// Build the next actions associated with a generated plan.
pub(super) fn build_plan_next_actions(events_count: u32) -> Vec<String> {
    if events_count == 0 {
        vec!["To generate workouts, choose a longer or different period.".into()]
    } else {
        vec![
            "To view details after creation: analyze_training with target_type: period".into(),
            "After period: assess_recovery for state evaluation".into(),
            "To modify plan: modify_training with action: modify".into(),
        ]
    }
}

/// Build periodization phases and their human-readable structure.
pub(super) fn build_periodization(
    weeks: u32,
    focus: TrainingFocus,
    max_hours: f64,
) -> (Vec<Phase>, String) {
    let mut phases = Vec::new();

    let structure = match focus {
        TrainingFocus::AerobicBase => {
            let base_weeks = weeks.min(8);
            phases.push(Phase {
                name: "Base Period".into(),
                weeks: format!("1-{base_weeks}"),
                volume: format!("{:.0}-{:.0} hrs", max_hours * 0.6, max_hours * 0.8),
                focus: "Z1-Z2 85-95%".into(),
            });
            if weeks > 8 {
                phases.push(Phase {
                    name: "Build Period".into(),
                    weeks: format!("{}-{}", base_weeks + 1, weeks),
                    volume: format!("{:.0}-{:.0} hrs", max_hours * 0.8, max_hours),
                    focus: "Z3 introduction".into(),
                });
            }
            format!(
                "  Weeks 1-{}: Base Period (aerobic base, {:.0}-{:.0} hrs/week)\n  Recovery weeks: every 3-4 weeks (-40-60% volume)",
                base_weeks,
                max_hours * 0.6,
                max_hours * 0.8
            )
        }
        TrainingFocus::Intensity => {
            phases.push(Phase {
                name: "Intensity Block".into(),
                weeks: format!("1-{weeks}"),
                volume: format!("{:.0}-{:.0} hrs", max_hours * 0.75, max_hours * 0.95),
                focus: "Threshold + VO2".into(),
            });
            format!(
                "  Weeks 1-{}: Intensity development with 1-2 quality sessions each week\n  Keep easy days truly easy to absorb the work\n  Recovery weeks every 2-3 weeks or after stacked high-intensity sessions",
                weeks
            )
        }
        TrainingFocus::Specific => {
            let taper_start = weeks.saturating_sub(1).max(1);
            phases.push(Phase {
                name: "Specific Preparation".into(),
                weeks: if taper_start > 1 {
                    format!("1-{taper_start}")
                } else {
                    "1".into()
                },
                volume: format!("{:.0}-{:.0} hrs", max_hours * 0.8, max_hours),
                focus: "Race-specific sessions".into(),
            });
            if weeks >= 3 {
                phases.push(Phase {
                    name: "Specific Taper".into(),
                    weeks: format!("{}-{}", taper_start + 1, weeks),
                    volume: format!("{:.0}-{:.0} hrs", max_hours * 0.5, max_hours * 0.7),
                    focus: "Sharpen + absorb".into(),
                });
            }
            format!(
                "  Weeks 1-{}: Race-specific preparation with terrain, fueling, and pace specificity\n  Rehearse key race demands in long sessions\n  Final days emphasize sharpening, logistics, and freshness",
                weeks
            )
        }
        TrainingFocus::Taper => {
            phases.push(Phase {
                name: "Taper Period".into(),
                weeks: format!("1-{weeks}"),
                volume: format!("{:.0}-{:.0} hrs", max_hours * 0.4, max_hours * 0.6),
                focus: "Race-specific, reduced volume".into(),
            });
            format!(
                "  Weeks 1-{}: Taper (volume -50-60%, maintain intensity)\n  Race readiness focus",
                weeks
            )
        }
        TrainingFocus::Recovery => {
            phases.push(Phase {
                name: "Recovery Block".into(),
                weeks: format!("1-{weeks}"),
                volume: format!("{:.0}-{:.0} hrs", max_hours * 0.4, max_hours * 0.6),
                focus: "Freshen up".into(),
            });
            format!(
                "  Weeks 1-{}: Recovery emphasis with low stress and reduced volume\n  Optional strides or drills only if freshness is improving\n  Use the block to restore motivation, sleep quality, and musculoskeletal resilience",
                weeks
            )
        }
    };

    (phases, structure)
}

/// Render a representative training week for the selected focus.
pub(super) fn build_sample_week(focus: TrainingFocus, max_hours: f64, lthr: Option<f64>) -> String {
    let hr_hint = lthr.map_or_default(|lthr| format!(" (HR < {:.0} bpm)", lthr * 0.85));
    match focus {
        TrainingFocus::AerobicBase => {
            format!(
                "Sample Week\n  Monday: REST\n  Tuesday: Easy Run {:.0}:{:02.0} (Z1-Z2){}\n  Wednesday: Recovery + Strength\n  Thursday: Easy Run {:.0}:{:02.0} (Z1-Z2){}\n  Friday: REST or cross-training\n  Saturday: Long Run {:.0}:{:02.0} (Z1-Z2){}\n  Sunday: Active Recovery",
                max_hours / 5.0 * 60.0,
                (max_hours / 5.0 * 60.0 % 60.0),
                hr_hint,
                max_hours / 5.0 * 60.0,
                (max_hours / 5.0 * 60.0 % 60.0),
                hr_hint,
                max_hours / 3.0 * 60.0,
                (max_hours / 3.0 * 60.0 % 60.0),
                hr_hint
            )
        }
        TrainingFocus::Intensity => {
            "Sample Week\n  Monday: REST or short recovery jog\n  Tuesday: Threshold / VO2 session\n  Wednesday: Easy aerobic run\n  Thursday: Secondary quality session or hill reps\n  Friday: REST + mobility\n  Saturday: Long aerobic run with controlled finish\n  Sunday: Recovery shuffle or off".to_string()
        }
        TrainingFocus::Specific => {
            "Sample Week\n  Monday: REST\n  Tuesday: Race-pace intervals on target terrain\n  Wednesday: Easy aerobic maintenance\n  Thursday: Specific workout with fueling rehearsal\n  Friday: Recovery or travel/rest logistics\n  Saturday: Long race-specific session\n  Sunday: Short reset run with drills".to_string()
        }
        TrainingFocus::Taper => {
            "Sample Week\n  Monday: REST\n  Tuesday: Sharpening session with short pickups\n  Wednesday: Easy aerobic run\n  Thursday: Brief race-pace activation\n  Friday: REST and logistics\n  Saturday: Pre-race leg opener\n  Sunday: Race / key event".to_string()
        }
        TrainingFocus::Recovery => {
            "Sample Week\n  Monday: REST\n  Tuesday: Easy 30-45 min aerobic session\n  Wednesday: Mobility + strength maintenance\n  Thursday: Easy aerobic run with optional strides\n  Friday: REST\n  Saturday: Short relaxed endurance session\n  Sunday: Off or gentle cross-training".to_string()
        }
    }
}
