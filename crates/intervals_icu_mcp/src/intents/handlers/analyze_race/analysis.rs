use serde_json::{Value, json};

use crate::domains::coach::{AnalysisKind, AnalysisWindow, CoachContext, RaceMetrics};
use crate::engines::analysis_audit::build_data_audit;
use crate::engines::analysis_fetch::FetchedAnalysisData;
use crate::engines::coach_guidance::{build_alerts, build_guidance};
use crate::engines::coach_metrics::{extract_ctl_series, parse_wellness_metrics};
use crate::engines::fitness_context::FitnessContext;
use crate::engines::race_readiness::{
    RaceReadinessScore, compute_ctl_drop, compute_race_readiness,
};
use crate::engines::shared::parse_activity_date;
use intervals_icu_client::ActivitySummary;

/// Transport-independent race analysis used by the renderer.
#[must_use]
pub(super) struct RaceAnalysis {
    pub(super) context: CoachContext,
    pub(super) readiness: RaceReadinessScore,
    pub(super) ctl_drop: Option<f64>,
    pub(super) details: Value,
}

/// Build race metrics, readiness, alerts, and guidance from fetched data.
pub(super) fn analyze_race(
    race: &ActivitySummary,
    fetched: &FetchedAnalysisData,
    fitness_context: &FitnessContext,
) -> RaceAnalysis {
    let race_date = parse_activity_date(&race.start_date_local)
        .unwrap_or_else(|| chrono::Local::now().date_naive());
    let mut context = CoachContext::new(
        AnalysisKind::RaceAnalysis,
        AnalysisWindow::new(race_date, race_date),
    );
    context.audit = build_data_audit(fetched);
    context.metrics.fitness = fitness_context.metrics().cloned();
    context.metrics.wellness = parse_wellness_metrics(fetched.wellness.as_ref());

    let details = fetched.workout_detail.clone().unwrap_or_else(|| json!({}));
    let segment_count = fetched
        .intervals
        .as_ref()
        .and_then(Value::as_array)
        .map(|items| items.len());
    let race_duration_secs = details.get("moving_time").and_then(Value::as_i64);
    let race_distance_m = details.get("distance").and_then(Value::as_f64);
    let avg_hr = details.get("average_heartrate").and_then(Value::as_f64);
    let (efficiency_factor, aerobic_decoupling) =
        crate::engines::coach_metrics::derive_execution_metrics(
            fetched.workout_detail.as_ref(),
            fetched.streams.as_ref(),
        );
    let post_race_recovery_note = context
        .metrics
        .fitness
        .as_ref()
        .and_then(|fitness| fitness.tsb)
        .map(|tsb| {
            if tsb < -10.0 {
                format!(
                    "Post-race load remains elevated (TSB {tsb:.1}); recovery block recommended."
                )
            } else {
                format!(
                    "Post-race load looks manageable (TSB {tsb:.1}); resume structure gradually."
                )
            }
        });
    let durability_drifting = aerobic_decoupling
        .as_ref()
        .is_some_and(|decoupling| decoupling.state == "drifting");
    let system_mismatch = context.metrics.fitness.as_ref().is_some_and(|fitness| {
        let ctl_positive = fitness.ctl.is_some_and(|ctl| ctl > 0.0);
        let atl_zero = fitness.atl.is_none_or(|atl| atl <= 0.0);
        ctl_positive && atl_zero
    });
    let ctl_values =
        extract_ctl_series(fetched.wellness.as_ref()).map_or_default(|(_, values)| values);
    let ctl_drop = compute_ctl_drop(
        ctl_values.as_slice(),
        context
            .metrics
            .fitness
            .as_ref()
            .and_then(|fitness| fitness.ctl),
    );
    let readiness = compute_race_readiness(
        context
            .metrics
            .fitness
            .as_ref()
            .and_then(|fitness| fitness.tsb),
        durability_drifting,
        false,
        system_mismatch,
        ctl_drop,
    );
    context.metrics.race_readiness = Some(readiness.to_metrics());
    context.metrics.race = Some(RaceMetrics {
        race_duration_secs,
        race_distance_m,
        avg_hr,
        segment_count,
        race_load_note: avg_hr.map(|hr| format!("Average race heart rate: {hr:.0} bpm.")),
        post_race_recovery_note,
        efficiency_factor,
        aerobic_decoupling,
    });
    context.alerts = build_alerts(&context.metrics);
    context.guidance = build_guidance(&context.metrics, &context.alerts);

    RaceAnalysis {
        context,
        readiness,
        ctl_drop,
        details,
    }
}
