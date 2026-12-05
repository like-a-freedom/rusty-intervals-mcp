use crate::domains::coach::FitnessMetrics;
use crate::domains::progress::ProgressReport;
use crate::intents::ContentBlock;

mod sections;

use sections::{
    render_fitness_snapshot, render_hypotheses, render_personal_baselines, render_summary,
    render_warnings,
};

pub(crate) fn render_progress_report(
    report: &ProgressReport,
    hypothesis_mode: bool,
    fitness: Option<&FitnessMetrics>,
) -> Vec<ContentBlock> {
    let mut blocks = vec![render_summary(report)];
    if let Some(block) = render_personal_baselines(report) {
        blocks.push(block);
    }
    if let Some(block) = render_fitness_snapshot(fitness) {
        blocks.push(block);
    }
    if hypothesis_mode && let Some(block) = render_hypotheses(report) {
        blocks.push(block);
    }
    if let Some(block) = render_warnings(report) {
        blocks.push(block);
    }
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domains::baseline::{BaselinePosition, PersonalBaselineDeviation};
    use crate::domains::progress::{ChangepointResult, ProgressReport};

    #[test]
    fn render_progress_report_mentions_plateau_and_warnings() {
        let report = ProgressReport {
            plateau: ChangepointResult {
                supported: true,
                plateau_detected: true,
                plateau_start_date: Some("2026-01-29".into()),
                plateau_duration_days: Some(28),
                ..Default::default()
            },
            warnings: vec!["TID drift unavailable.".into()],
            ..Default::default()
        };

        let blocks = render_progress_report(&report, true, None);
        let markdown = format!("{:?}", blocks);
        assert!(markdown.contains("Plateau Detection"));
        assert!(markdown.contains("TID drift unavailable"));
        assert!(markdown.contains("lnRMSSD 7-day Rollup"));
        assert!(markdown.contains("Sample count"));
    }

    #[test]
    fn render_progress_report_shows_personal_baselines() {
        let report = ProgressReport {
            plateau: ChangepointResult::unsupported(),
            hrv_personal_baseline: Some(PersonalBaselineDeviation {
                metric: "lnRMSSD".into(),
                unit: "ln(ms)".into(),
                recent_mean_7d: 4.0,
                baseline_mean_60d: 4.1,
                baseline_cv_60d: 0.05,
                swc: 0.025,
                lower_bound: 4.075,
                upper_bound: 4.125,
                recent_sample_count: 7,
                baseline_sample_count: 40,
                baseline_span_days: 55,
                position: BaselinePosition::Within,
                model: "log-normal SWC".into(),
            }),
            resting_hr_personal_baseline: Some(PersonalBaselineDeviation {
                metric: "Resting HR".into(),
                unit: "bpm".into(),
                recent_mean_7d: 54.0,
                baseline_mean_60d: 55.0,
                baseline_cv_60d: 0.03,
                swc: 0.825,
                lower_bound: 54.175,
                upper_bound: 55.825,
                recent_sample_count: 7,
                baseline_sample_count: 40,
                baseline_span_days: 55,
                position: BaselinePosition::Within,
                model: "raw SWC".into(),
            }),
            ..Default::default()
        };

        let blocks = render_progress_report(&report, false, None);
        let markdown = format!("{:?}", blocks);
        assert!(markdown.contains("Personal Baselines"));
        assert!(markdown.contains("lnRMSSD"));
        assert!(markdown.contains("Resting HR"));
        assert!(markdown.contains("4.0"));
        assert!(markdown.contains("54.0"));
        assert!(markdown.contains("SWC"));
        assert!(markdown.contains("not a readiness verdict"));
    }
}
