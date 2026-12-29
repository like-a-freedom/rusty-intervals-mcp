use std::collections::HashSet;

use super::PowerComparison;
use crate::domains::coach::{AnalysisWindow, EspeDerivedMetrics, EspePowerAnchors};
use crate::engines::analysis_fetch::{
    FetchedAnalysisData, SourceFetchState, build_previous_window,
};
use crate::engines::coach_metrics::{compare_power_curves, derive_espe_metrics};
use crate::engines::shared::parse_activity_date;
use intervals_icu_client::ActivitySummary;
use serde_json::Value;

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

    fn is_complete(&self) -> bool {
        self.p1m.is_some() && self.p5m.is_some() && self.p20m.is_some() && self.p60m.is_some()
    }
}

fn extract_window_power_anchors(
    payload: &Value,
    current_ids: &HashSet<&str>,
    previous_ids: &HashSet<&str>,
    date_fallback: Option<(&AnalysisWindow, AnalysisWindow)>,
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
        } else if let Some((window, previous_window)) = &date_fallback
            && let Some(date) = curve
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

/// Derive current metrics even if the earlier period lacks matching samples.
pub(super) fn compare_windows(
    anchors: &EspePowerAnchors,
    fetched: &FetchedAnalysisData,
    period: &[&ActivitySummary],
    previous_period: &[&ActivitySummary],
    date_fallback: Option<&AnalysisWindow>,
) -> (EspeDerivedMetrics, PowerComparison) {
    let without_curves = |comparison| {
        (
            derive_espe_metrics(anchors, None, None, None, None),
            comparison,
        )
    };
    let Some(payload) = &fetched.power_curves else {
        return without_curves(match &fetched.power_curves_state {
            SourceFetchState::Empty => PowerComparison::Unavailable(
                "no activity power curves returned for this window".into(),
            ),
            SourceFetchState::Failed { reason } => PowerComparison::Unavailable(reason.clone()),
            SourceFetchState::NotRequested | SourceFetchState::Available => {
                PowerComparison::NotRequested
            }
        });
    };
    let current_ids = period.iter().map(|a| a.id.as_str()).collect();
    let previous_ids = previous_period.iter().map(|a| a.id.as_str()).collect();
    let Some((current, previous)) = extract_window_power_anchors(
        payload,
        &current_ids,
        &previous_ids,
        // A date alone cannot establish that the activity matched a filter.
        date_fallback.map(|window| (window, build_previous_window(window))),
    ) else {
        return without_curves(PowerComparison::Unavailable(
            "activity power-curve payload missing secs/curves arrays".into(),
        ));
    };

    let derive =
        |a: &WindowPowerAnchors| derive_espe_metrics(anchors, a.p1m, a.p5m, a.p20m, a.p60m);
    let mut metrics = derive(&current);
    if !current.has_any() || !previous.has_any() {
        return (
            metrics,
            PowerComparison::Unavailable(
                "insufficient power-curve samples across both current and previous periods".into(),
            ),
        );
    }
    let (deltas, rotation, statuses, state) = compare_power_curves(&metrics, &derive(&previous));
    metrics.adaptation_state = state;
    (
        metrics,
        PowerComparison::Compared {
            deltas,
            rotation: current.is_complete().then_some(rotation),
            statuses,
        },
    )
}
