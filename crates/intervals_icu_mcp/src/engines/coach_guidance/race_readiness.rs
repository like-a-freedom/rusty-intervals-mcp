//! Race-readiness alert builder.

use crate::domains::coach::{CoachAlert, CoachAlertSeverity, CoachGuidance, CoachMetrics};

/// Append the race-readiness alert if the readiness score is below the alert threshold.
///
/// Score < [`super::RACE_READINESS_CRITICAL`] is `Priority`, otherwise `Caution`.
pub(super) fn push_race_readiness_alerts(metrics: &CoachMetrics, alerts: &mut Vec<CoachAlert>) {
    if let Some(race) = &metrics.race_readiness
        && race.supported
        && let Some(score) = race.readiness_score
        && score < super::RACE_READINESS_ALERT
    {
        alerts.push(CoachAlert {
            severity: if score < super::RACE_READINESS_CRITICAL {
                CoachAlertSeverity::Priority
            } else {
                CoachAlertSeverity::Caution
            },
            code: "low_race_readiness".to_string(),
            title: "Suboptimal race readiness".to_string(),
            evidence: vec![format!(
                "Readiness score {:.0}/100 (threshold: {:.0})",
                score,
                super::RACE_READINESS_ALERT
            )],
            section: "readiness".to_string(),
        });
    }
}

/// Append race-readiness guidance (runs after distribution rules).
pub(super) fn push_race_readiness_guidance(alerts: &[CoachAlert], guidance: &mut CoachGuidance) {
    // Race readiness guidance
    if super::has_alert_code(alerts, "low_race_readiness") {
        guidance.findings.push(
            "Race readiness score is suboptimal — review TSB, durability, and neural load."
                .to_string(),
        );
        guidance.suggestions.push(
            "Focus on taper quality: ensure TSB is positive, durability is stable, and neural load is balanced."
                .to_string(),
        );
    }
}
