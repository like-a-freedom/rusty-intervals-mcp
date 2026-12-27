use super::planned_activity::PlannedActivity;
use crate::content::date::data_availability_block;
use crate::domains::baseline::BaselinePosition;
use crate::engines::ade::compute_ade;
use crate::engines::recovery_assessment_engine::RecoveryReport;
use crate::intents::ContentBlock;

/// Inputs needed to render the recovery report.
pub(super) struct RecoveryRenderInput<'a> {
    pub(super) report: &'a RecoveryReport,
    pub(super) planned_activity: PlannedActivity,
    pub(super) include_red_flags: bool,
    pub(super) red_flags: &'a [String],
}

/// Render the recovery assessment body.
pub(super) fn render_recovery_report(input: &RecoveryRenderInput<'_>) -> Vec<ContentBlock> {
    let context = &input.report.coach_context;
    let wellness = context.metrics.wellness.clone().unwrap_or_default();
    let fitness = context.metrics.fitness.clone().unwrap_or_default();

    let mut content = render_recovery_summary(input, &wellness, &fitness);
    content.extend(render_daily_wellness(&wellness));
    content.extend(render_personal_baselines(&wellness));
    content.push(render_ade_assessment(context));
    content.extend(render_red_flags(input.include_red_flags, input.red_flags));
    content.push(render_activity_readiness(
        input.planned_activity,
        &wellness,
        &fitness,
        input.red_flags,
    ));
    content.extend(render_data_availability(context));
    content
}

fn render_recovery_summary(
    input: &RecoveryRenderInput<'_>,
    wellness: &crate::domains::coach::WellnessMetrics,
    fitness: &crate::domains::coach::FitnessMetrics,
) -> Vec<ContentBlock> {
    let mut content = vec![ContentBlock::markdown(format!(
        "# Recovery Assessment ({} - {})\nReadiness for: {}",
        input.report.period.start_date.format("%d %b"),
        input.report.period.end_date.format("%d %b"),
        input.planned_activity.as_str()
    ))];

    let rows = super::recovery_rows::build_recovery_metric_rows(wellness, fitness);
    content.push(ContentBlock::table(
        vec!["Metric".into(), "Value".into(), "Status".into()],
        rows,
    ));

    if wellness.recovery_index.is_some() && wellness.baseline_relative_recovery_index().is_none() {
        content.push(ContentBlock::markdown(
            "Recovery Index uses the raw HRV/resting HR ratio because both baselines are not available. It cannot be compared with baseline-relative readiness thresholds; readiness for intensity, long, and race activities is conservative until both baselines are available. This is a data limitation, not a diagnosis."
                .to_string(),
        ));
    }

    if wellness.recovery_index.is_none()
        && (wellness.avg_resting_hr.is_some() || wellness.avg_hrv.is_some())
    {
        content.push(ContentBlock::markdown(
            "Recovery Index\nRecovery Index unavailable because either HRV or resting HR is missing."
                .to_string(),
        ));
    }

    content
}

fn render_daily_wellness(wellness: &crate::domains::coach::WellnessMetrics) -> Vec<ContentBlock> {
    let mut content = Vec::new();
    if let Some((headers, rows)) = super::recovery_rows::build_daily_wellness_table(wellness) {
        content.push(ContentBlock::markdown(
            "Daily Wellness (Last 7 Days)".to_string(),
        ));
        content.push(ContentBlock::table(headers, rows));
    }
    if let Some(notes) = super::recovery_rows::build_wellness_notes(wellness) {
        content.push(ContentBlock::markdown(notes));
    }
    content
}

fn render_personal_baselines(
    wellness: &crate::domains::coach::WellnessMetrics,
) -> Vec<ContentBlock> {
    let mut content = Vec::new();

    if let Some(hrv_baseline) = &wellness.hrv_personal_baseline {
        let position = match hrv_baseline.position {
            BaselinePosition::Below => "Below",
            BaselinePosition::Within => "Within",
            BaselinePosition::Above => "Above",
        };
        content.push(ContentBlock::markdown(format!(
            "Personal Baseline\n  Metric: {} ({})\n  Recent 7-day: {:.2}\n  60-day baseline: {:.2}\n  CV: {:.4}\n  SWC: {:.4}\n  Band: [{:.2}, {:.2}]\n  Position: {}\n  Samples: recent {}, baseline {} (span {} days)\n  Model: {}\n\nPosition describes a sustained statistical deviation from your own history; it is not a readiness verdict.",
            hrv_baseline.metric,
            hrv_baseline.unit,
            hrv_baseline.recent_mean_7d,
            hrv_baseline.baseline_mean_60d,
            hrv_baseline.baseline_cv_60d,
            hrv_baseline.swc,
            hrv_baseline.lower_bound,
            hrv_baseline.upper_bound,
            position,
            hrv_baseline.recent_sample_count,
            hrv_baseline.baseline_sample_count,
            hrv_baseline.baseline_span_days,
            hrv_baseline.model,
        )));
    }

    if let Some(rhr_baseline) = &wellness.resting_hr_personal_baseline {
        let position = match rhr_baseline.position {
            BaselinePosition::Below => "Below",
            BaselinePosition::Within => "Within",
            BaselinePosition::Above => "Above",
        };
        content.push(ContentBlock::markdown(format!(
            "Resting HR Personal Baseline\n  Metric: {} ({})\n  Recent 7-day: {:.1}\n  60-day baseline: {:.1}\n  CV: {:.4}\n  SWC: {:.4}\n  Band: [{:.1}, {:.1}]\n  Position: {}\n  Samples: recent {}, baseline {} (span {} days)\n  Model: {}\n\nPosition describes a sustained statistical deviation from your own history; it is not a readiness verdict.",
            rhr_baseline.metric,
            rhr_baseline.unit,
            rhr_baseline.recent_mean_7d,
            rhr_baseline.baseline_mean_60d,
            rhr_baseline.baseline_cv_60d,
            rhr_baseline.swc,
            rhr_baseline.lower_bound,
            rhr_baseline.upper_bound,
            position,
            rhr_baseline.recent_sample_count,
            rhr_baseline.baseline_sample_count,
            rhr_baseline.baseline_span_days,
            rhr_baseline.model,
        )));
    }

    content
}

fn render_ade_assessment(context: &crate::domains::coach::CoachContext) -> ContentBlock {
    let supported = context
        .metrics
        .fitness
        .as_ref()
        .and_then(|f| f.tsb)
        .is_some()
        && context
            .metrics
            .wellness
            .as_ref()
            .and_then(|w| w.baseline_relative_recovery_index())
            .is_some();
    if !supported {
        return ContentBlock::markdown(
            "System State Assessment unavailable: insufficient recovery evidence.",
        );
    }
    let ade_result = compute_ade(
        &crate::engines::ade::AdeInputs {
            tsb: context
                .metrics
                .fitness
                .as_ref()
                .and_then(|fitness| fitness.tsb),
            hrv_ratio: context
                .metrics
                .wellness
                .as_ref()
                .and_then(|wellness| wellness.hrv_ratio),
            ramp_rate: context
                .metrics
                .fitness
                .as_ref()
                .and_then(|fitness| fitness.ramp_rate),
            ..Default::default()
        },
        context
            .metrics
            .fitness
            .as_ref()
            .and_then(|fitness| fitness.tsb),
    );
    let state_label = match ade_result.operational_state {
        crate::engines::ade::OperationalState::LoadAccepting => "Load Accepting",
        crate::engines::ade::OperationalState::RecoveryPriority => "Recovery Priority",
    };
    let risk_label = match ade_result.risk_level {
        crate::engines::ade::RiskLevel::Low => "Low",
        crate::engines::ade::RiskLevel::Moderate => "Moderate",
        crate::engines::ade::RiskLevel::High => "High",
        crate::engines::ade::RiskLevel::Critical => "Critical",
    };
    let mut flags = Vec::new();
    if ade_result.maladaptation_risk {
        flags.push("Maladaptation Risk");
    }
    if ade_result.functional_overreach {
        flags.push("Functional Overreach");
    }
    if ade_result.load_pressure {
        flags.push("Load Pressure");
    }
    if ade_result.loaded_taper {
        flags.push("Loaded Taper");
    }
    let flags_line = if flags.is_empty() {
        "  Flags: None".to_string()
    } else {
        format!("  Flags: {}", flags.join(", "))
    };
    ContentBlock::markdown(format!(
        "System State Assessment\n  State: {}\n  Risk: {}\n{}",
        state_label, risk_label, flags_line
    ))
}

fn render_red_flags(include_red_flags: bool, red_flags: &[String]) -> Vec<ContentBlock> {
    if !include_red_flags {
        return Vec::new();
    }

    let flags_markdown = if red_flags.is_empty() {
        "Red Flags: None detected in available evidence. Missing measurements do not establish readiness.".to_string()
    } else {
        let mut markdown = String::from("Red Flags Detected:\n");
        for flag in red_flags {
            markdown.push_str(&format!("  {flag}\n"));
        }
        markdown.push_str("\nRecommendation: Consider recovery before intensity");
        markdown
    };
    vec![ContentBlock::markdown(flags_markdown)]
}

fn render_activity_readiness(
    planned_activity: PlannedActivity,
    wellness: &crate::domains::coach::WellnessMetrics,
    fitness: &crate::domains::coach::FitnessMetrics,
    red_flags: &[String],
) -> ContentBlock {
    let (readiness_status, readiness_note) =
        planned_activity.readiness_copy(wellness, fitness, red_flags);
    ContentBlock::markdown(format!(
        "Activity-Specific Readiness\n  {} for {} work.\n  {}",
        readiness_status,
        planned_activity.as_str(),
        readiness_note
    ))
}

fn render_data_availability(context: &crate::domains::coach::CoachContext) -> Vec<ContentBlock> {
    data_availability_block(
        &context.audit.degraded_mode_reasons,
        context.audit.all_available(),
    )
    .into_iter()
    .collect()
}
