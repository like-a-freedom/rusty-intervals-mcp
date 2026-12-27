use crate::domains::baseline::BaselinePosition;
use crate::domains::coach::FitnessMetrics;
use crate::domains::progress::ProgressReport;
use crate::intents::ContentBlock;

/// Render the primary progress summary block.
pub(super) fn render_summary(report: &ProgressReport) -> ContentBlock {
    let plateau_text = if report.plateau.plateau_detected {
        format!(
            "Plateau detected in CTL training load from {} ({} days, slope {:+.2}/week).",
            report
                .plateau
                .plateau_start_date
                .as_deref()
                .unwrap_or("unknown date"),
            report.plateau.plateau_duration_days.unwrap_or(0),
            report.plateau.trailing_slope_per_week.unwrap_or(0.0),
        )
    } else if report.plateau.supported {
        format!(
            "No trailing plateau detected. Current CTL trend is {:?}.",
            report.plateau.trend
        )
    } else {
        "Plateau detection unavailable because CTL history is insufficient.".into()
    };

    ContentBlock::markdown(format!(
        "## Progress Tracking Report\n\n### Plateau Detection (CTL training load)\n{}\n\nPerformance change requires comparable efforts. The CTL trend describes training load.\n\n### Load Context\n- ACWR: {}\n- Monotony: {} (higher = samey)\n- Strain: {} (total load × monotony)\n\n### HRV Context\n- HRV ratio: {} (ratio to personal reference, not a recovery verdict)\n- HRV trend: {}\n- HRV suppressed: {}\n\n### lnRMSSD 7-day Rollup\n- Supported: {}\n- Recent mean: {} (ln-scale)\n- Recent CV: {} (variability)\n- Trend slope: {} (per day)\n- Sample count: {}\n\n### TID Drift\n- Supported: {}\n- Weekly samples: {}\n- Entropy recent 4w: {} (lower = concentrated)\n- Entropy prior 4w: {} (reference)\n- Drift state: {}\n- Dominant zone: {}",
        plateau_text,
        report
            .acwr_ratio
            .map(|value| {
                format!(
                    "{value:.2} ({})",
                    report
                        .acwr_state
                        .clone()
                        .unwrap_or_else(|| "unknown".into())
                )
            })
            .unwrap_or_else(|| "unavailable".into()),
        report
            .monotony
            .map(|value| format!("{value:.2}"))
            .unwrap_or_else(|| "unavailable".into()),
        report
            .strain
            .map(|value| format!("{value:.0}"))
            .unwrap_or_else(|| "unavailable".into()),
        report
            .hrv_ratio
            .map(|value| format!("{value:.2}"))
            .unwrap_or_else(|| "unavailable".into()),
        report
            .hrv_trend_state
            .clone()
            .unwrap_or_else(|| "unavailable".into()),
        report.hrv_suppressed,
        report.lnrmssd.supported,
        report
            .lnrmssd
            .recent_mean_7d
            .map(|value| format!("{value:.2}"))
            .unwrap_or_else(|| "unavailable".into()),
        report
            .lnrmssd
            .recent_cv_7d
            .map(|value| format!("{value:.4}"))
            .unwrap_or_else(|| "unavailable".into()),
        report
            .lnrmssd
            .trend_slope
            .map(|value| format!("{value:.4}"))
            .unwrap_or_else(|| "unavailable".into()),
        report.lnrmssd.sample_count,
        report.tid_drift.supported,
        report.tid_drift.weekly_samples,
        report
            .tid_drift
            .entropy_recent_4w
            .map(|value| format!("{value:.3}"))
            .unwrap_or_else(|| "unavailable".into()),
        report
            .tid_drift
            .entropy_prior_4w
            .map(|value| format!("{value:.3}"))
            .unwrap_or_else(|| "unavailable".into()),
        if report.tid_drift.supported {
            format!("{:?}", report.tid_drift.drift_state)
        } else {
            "unavailable".into()
        },
        report
            .tid_drift
            .dominant_zone
            .map(|value| value.to_string())
            .unwrap_or_else(|| "unavailable".into()),
    ))
}

/// Render personal HRV and resting-HR baseline evidence when present.
pub(super) fn render_personal_baselines(report: &ProgressReport) -> Option<ContentBlock> {
    let mut baseline_parts = Vec::new();
    if let Some(hrv_baseline) = &report.hrv_personal_baseline {
        let position = match hrv_baseline.position {
            BaselinePosition::Below => "Below",
            BaselinePosition::Within => "Within",
            BaselinePosition::Above => "Above",
        };
        baseline_parts.push(format!(
            "  Metric: {} ({})\n  Recent 7-day: {:.2}\n  60-day baseline: {:.2}\n  CV: {:.4}\n  SWC: {:.4}\n  Band: [{:.2}, {:.2}]\n  Position: {}\n  Samples: recent {}, baseline {} (span {} days)\n  Model: {}",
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
        ));
    }
    if let Some(rhr_baseline) = &report.resting_hr_personal_baseline {
        let position = match rhr_baseline.position {
            BaselinePosition::Below => "Below",
            BaselinePosition::Within => "Within",
            BaselinePosition::Above => "Above",
        };
        baseline_parts.push(format!(
            "  Metric: {} ({})\n  Recent 7-day: {:.1}\n  60-day baseline: {:.1}\n  CV: {:.4}\n  SWC: {:.4}\n  Band: [{:.1}, {:.1}]\n  Position: {}\n  Samples: recent {}, baseline {} (span {} days)\n  Model: {}",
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
        ));
    }

    (!baseline_parts.is_empty()).then(|| {
        ContentBlock::markdown(format!(
            "### Personal Baselines\n{}\n\nPosition describes a sustained statistical deviation from your own history; it is not a readiness verdict.",
            baseline_parts.join("\n\n"),
        ))
    })
}

/// Render the optional fitness snapshot.
pub(super) fn render_fitness_snapshot(fitness: Option<&FitnessMetrics>) -> Option<ContentBlock> {
    let fitness = fitness?;
    let mut lines = vec!["### Fitness Snapshot".to_string()];
    if let Some(ctl) = fitness.ctl {
        lines.push(format!("- CTL: {ctl:.0}"));
    }
    if let Some(atl) = fitness.atl {
        lines.push(format!("- ATL: {atl:.0}"));
    }
    if let Some(tsb) = fitness.tsb {
        let state = if tsb > 10.0 {
            "Fresh"
        } else if tsb < -10.0 {
            "Fatigued"
        } else {
            "Balanced"
        };
        lines.push(format!("- TSB: {tsb:.0} ({state})"));
    }
    if let Some(ramp_rate) = fitness.ramp_rate {
        lines.push(format!("- Ramp Rate: {ramp_rate:+.1}/wk"));
    }
    Some(ContentBlock::markdown(lines.join("\n")))
}

/// Render hypotheses and recommendations in hypothesis mode.
pub(super) fn render_hypotheses(report: &ProgressReport) -> Option<ContentBlock> {
    if report.hypotheses.is_empty() {
        return None;
    }

    let body = report
        .hypotheses
        .iter()
        .map(|hypothesis| {
            format!(
                "- {:?} (heuristic evidence score {:.0}%): {}\n  - Evidence: {}\n  - Track: {}",
                hypothesis.domain,
                hypothesis.confidence * 100.0,
                hypothesis.suggested_intervention,
                hypothesis.evidence.join("; "),
                hypothesis.tracking_metric,
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    Some(ContentBlock::markdown(format!(
        "### Hypotheses\n{}\n\n### Recommendations\n{}",
        body,
        if report.recommendations.is_empty() {
            "- none".into()
        } else {
            report
                .recommendations
                .iter()
                .map(|item| format!("- {item}"))
                .collect::<Vec<_>>()
                .join("\n")
        }
    )))
}

/// Render progress warnings when present.
pub(super) fn render_warnings(report: &ProgressReport) -> Option<ContentBlock> {
    (!report.warnings.is_empty()).then(|| {
        ContentBlock::markdown(format!(
            "### Warnings\n{}",
            report
                .warnings
                .iter()
                .map(|warning| format!("- {warning}"))
                .collect::<Vec<_>>()
                .join("\n")
        ))
    })
}
