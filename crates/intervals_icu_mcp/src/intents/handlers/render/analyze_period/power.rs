use super::super::presentation::*;
use crate::domains::coach::CoachContext;
use crate::engines::analysis_fetch::FetchedAnalysisData;
use crate::engines::coach_metrics::{
    compare_power_curves, derive_espe_metrics, extract_sportinfo_anchors,
};
use crate::engines::cp_regression::{fit_cp, validate_cp};
use crate::intents::ContentBlock;
use intervals_icu_client::ActivitySummary;
use serde_json::Value;

/// Inputs for current/previous power-curve comparison.
pub(super) struct PowerCurveInput<'a> {
    pub(super) period: &'a [ActivitySummary],
    pub(super) previous_period: &'a [ActivitySummary],
    pub(super) fetched: &'a FetchedAnalysisData,
}

/// Append the current/previous power-curve comparison.
pub(super) fn append_power_curve_section(
    content: &mut Vec<ContentBlock>,
    period_context: &mut CoachContext,
    input: &PowerCurveInput<'_>,
) {
    if period_context.metrics.espe_derived.is_none() {
        return;
    }

    let period_ids: Vec<String> = input
        .period
        .iter()
        .map(|activity| activity.id.clone())
        .collect();
    let Some(last_id) = period_ids.last() else {
        return;
    };
    let Some(last_detail) = input.fetched.activity_details.get(last_id) else {
        return;
    };

    let anchors = extract_sportinfo_anchors(input.fetched.wellness.as_ref());
    let current_mmp_p1m = last_detail.get("icu_pm_1m").and_then(Value::as_f64);
    let current_mmp_p5m = last_detail.get("icu_pm_5m").and_then(Value::as_f64);
    let current_mmp_p20m = last_detail.get("icu_pm_20m").and_then(Value::as_f64);
    let current_mmp_p60m = last_detail.get("icu_pm_60m").and_then(Value::as_f64);
    let current_espe = derive_espe_metrics(
        &anchors,
        current_mmp_p1m,
        current_mmp_p5m,
        current_mmp_p20m,
        current_mmp_p60m,
    );

    let previous_ids: Vec<String> = input
        .previous_period
        .iter()
        .map(|activity| activity.id.clone())
        .collect();
    let previous_espe = if let Some(previous_last_id) = previous_ids.last()
        && let Some(previous_detail) = input.fetched.activity_details.get(previous_last_id)
    {
        derive_espe_metrics(
            &anchors,
            previous_detail.get("icu_pm_1m").and_then(Value::as_f64),
            previous_detail.get("icu_pm_5m").and_then(Value::as_f64),
            previous_detail.get("icu_pm_20m").and_then(Value::as_f64),
            previous_detail.get("icu_pm_60m").and_then(Value::as_f64),
        )
    } else {
        // Fall back to comparing against current (no previous data = no meaningful deltas).
        current_espe.clone()
    };

    let (deltas, rotation, statuses, adaptation_state) =
        compare_power_curves(&current_espe, &previous_espe);
    if let Some(block) = power_curve_block(&deltas, rotation, &statuses, &adaptation_state) {
        content.push(block);
    }
    if let Some(ref mut espe) = period_context.metrics.espe_derived {
        espe.adaptation_state = adaptation_state;
    }
}

/// Append CP regression diagnostics and API-anchor comparison.
pub(super) fn append_cp_diagnostics_section(
    content: &mut Vec<ContentBlock>,
    period_context: &CoachContext,
) {
    let Some(espe) = &period_context.metrics.espe_derived else {
        return;
    };

    let mut cp_data: Vec<(f64, f64)> = Vec::new();
    if let Some(p1m) = espe.p1m {
        cp_data.push((60.0, p1m));
    }
    if let Some(p5m) = espe.p5m {
        cp_data.push((300.0, p5m));
    }
    if let Some(p20m) = espe.p20m {
        cp_data.push((1200.0, p20m));
    }
    if let Some(p60m) = espe.p60m {
        cp_data.push((3600.0, p60m));
    }
    if cp_data.len() < 3 {
        return;
    }

    let Some(cp_result) = fit_cp(&cp_data) else {
        return;
    };
    let api_difference = period_context
        .metrics
        .espe_anchors
        .as_ref()
        .and_then(|anchors| Some((anchors.eftp?, anchors.w_prime?)))
        .map(|(api_ftp, api_w_prime)| validate_cp(&cp_result, api_ftp, api_w_prime));
    content.push(cp_diagnostics_block(&cp_result, api_difference));
}
