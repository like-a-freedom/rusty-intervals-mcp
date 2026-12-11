use std::collections::HashSet;

use super::super::presentation::*;
use crate::domains::coach::{AnalysisWindow, CoachContext};
use crate::engines::analysis_fetch::{
    FetchedAnalysisData, SourceFetchState, build_previous_window,
};
use crate::engines::coach_metrics::{
    compare_power_curves, derive_espe_metrics, extract_sportinfo_anchors,
};
use crate::engines::cp_regression::{fit_cp, validate_cp};
use crate::engines::shared::parse_activity_date;
use crate::intents::ContentBlock;
use intervals_icu_client::ActivitySummary;
use serde_json::Value;

/// Inputs for current/previous power-curve comparison.
pub(super) struct PowerCurveInput<'a> {
    pub(super) period: &'a [ActivitySummary],
    pub(super) previous_period: &'a [ActivitySummary],
    pub(super) fetched: &'a FetchedAnalysisData,
    pub(super) window: &'a AnalysisWindow,
}

#[derive(Default)]
struct WindowPowerAnchors {
    p1m: Option<f64>,
    p5m: Option<f64>,
    p20m: Option<f64>,
    p60m: Option<f64>,
}

impl WindowPowerAnchors {
    fn update_max(slot: &mut Option<f64>, value: Option<f64>) {
        if let Some(v) = value.filter(|v| *v > 0.0) {
            *slot = Some(slot.map_or(v, |prev| prev.max(v)));
        }
    }

    fn has_any(&self) -> bool {
        self.p1m.is_some() || self.p5m.is_some() || self.p20m.is_some() || self.p60m.is_some()
    }
}

fn extract_window_power_anchors(
    payload: &Value,
    current_ids: &HashSet<&str>,
    previous_ids: &HashSet<&str>,
    window: &AnalysisWindow,
    previous_window: &AnalysisWindow,
) -> Option<(WindowPowerAnchors, WindowPowerAnchors)> {
    let secs = payload.get("secs").and_then(Value::as_array)?;
    let curves = payload.get("curves").and_then(Value::as_array)?;
    let sec_values: Vec<Option<i64>> = secs.iter().map(Value::as_i64).collect();

    let idx_1m = sec_values.iter().position(|s| *s == Some(60));
    let idx_5m = sec_values.iter().position(|s| *s == Some(300));
    let idx_20m = sec_values.iter().position(|s| *s == Some(1200));
    let idx_60m = sec_values.iter().position(|s| *s == Some(3600));

    let mut current = WindowPowerAnchors::default();
    let mut previous = WindowPowerAnchors::default();

    for curve in curves {
        let Some(watts) = curve.get("watts").and_then(Value::as_array) else {
            continue;
        };

        let id = curve.get("id").and_then(Value::as_str);
        let in_current = id.is_some_and(|cid| current_ids.contains(cid));
        let in_previous = id.is_some_and(|cid| previous_ids.contains(cid));

        let target = if in_current {
            Some(&mut current)
        } else if in_previous {
            Some(&mut previous)
        } else if let Some(date) = curve
            .get("start_date_local")
            .and_then(Value::as_str)
            .and_then(parse_activity_date)
        {
            if date >= window.start_date && date <= window.end_date {
                Some(&mut current)
            } else if date >= previous_window.start_date && date <= previous_window.end_date {
                Some(&mut previous)
            } else {
                None
            }
        } else {
            None
        };

        let Some(anchors) = target else {
            continue;
        };

        let watt_at = |idx: Option<usize>| -> Option<f64> {
            idx.and_then(|i| watts.get(i))
                .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
        };

        WindowPowerAnchors::update_max(&mut anchors.p1m, watt_at(idx_1m));
        WindowPowerAnchors::update_max(&mut anchors.p5m, watt_at(idx_5m));
        WindowPowerAnchors::update_max(&mut anchors.p20m, watt_at(idx_20m));
        WindowPowerAnchors::update_max(&mut anchors.p60m, watt_at(idx_60m));
    }

    Some((current, previous))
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

    let Some(payload) = input.fetched.power_curves.as_ref() else {
        match &input.fetched.power_curves_state {
            SourceFetchState::Empty => {
                content.push(power_curve_unavailable_block(
                    "no activity power curves returned for this window",
                ));
            }
            SourceFetchState::Failed { reason } => {
                content.push(power_curve_unavailable_block(reason));
            }
            SourceFetchState::NotRequested | SourceFetchState::Available => {}
        }
        return;
    };

    let current_ids: HashSet<&str> = input.period.iter().map(|a| a.id.as_str()).collect();
    let previous_ids: HashSet<&str> = input
        .previous_period
        .iter()
        .map(|a| a.id.as_str())
        .collect();
    let previous_window = build_previous_window(input.window);

    let Some((current_anchors, previous_anchors)) = extract_window_power_anchors(
        payload,
        &current_ids,
        &previous_ids,
        input.window,
        &previous_window,
    ) else {
        content.push(power_curve_unavailable_block(
            "activity power-curve payload missing secs/curves arrays",
        ));
        return;
    };

    let anchors = extract_sportinfo_anchors(input.fetched.wellness.as_ref());
    let current_espe = derive_espe_metrics(
        &anchors,
        current_anchors.p1m,
        current_anchors.p5m,
        current_anchors.p20m,
        current_anchors.p60m,
    );
    if let Some(ref mut espe) = period_context.metrics.espe_derived {
        if espe.p1m.is_none() {
            espe.p1m = current_espe.p1m;
        }
        if espe.p5m.is_none() {
            espe.p5m = current_espe.p5m;
        }
        if espe.p20m.is_none() {
            espe.p20m = current_espe.p20m;
        }
        if espe.p60m.is_none() {
            espe.p60m = current_espe.p60m;
        }
    }

    if !current_anchors.has_any() || !previous_anchors.has_any() {
        content.push(power_curve_unavailable_block(
            "insufficient power-curve samples across both current and previous periods",
        ));
        return;
    }

    let previous_espe = derive_espe_metrics(
        &anchors,
        previous_anchors.p1m,
        previous_anchors.p5m,
        previous_anchors.p20m,
        previous_anchors.p60m,
    );

    let (deltas, rotation, statuses, adaptation_state) =
        compare_power_curves(&current_espe, &previous_espe);
    if let Some(block) = power_curve_block(&deltas, rotation, &statuses, &adaptation_state) {
        content.push(block);
    } else {
        content.push(power_curve_unavailable_block(
            "no matching 1m/5m/20m/60m anchors across both periods",
        ));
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
