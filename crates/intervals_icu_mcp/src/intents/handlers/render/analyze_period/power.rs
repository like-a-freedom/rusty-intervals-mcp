use super::super::presentation::*;
use crate::domains::coach::CoachContext;
use crate::engines::analyze_training::shared::PowerComparison;
use crate::engines::cp_regression::{fit_cp, validate_cp};
use crate::intents::ContentBlock;

/// Append the comparison calculated before coaching guidance.
pub(super) fn append_power_curve_section(
    content: &mut Vec<ContentBlock>,
    context: &CoachContext,
    comparison: &PowerComparison,
) {
    let block = match comparison {
        PowerComparison::NotRequested => return,
        PowerComparison::Unavailable(reason) => power_curve_unavailable_block(reason),
        PowerComparison::Compared {
            deltas,
            rotation,
            statuses,
        } => {
            let state = context
                .metrics
                .espe_derived
                .as_ref()
                .and_then(|espe| espe.adaptation_state.as_deref());
            power_curve_block(deltas, *rotation, statuses, state).unwrap_or_else(|| {
                power_curve_unavailable_block(
                    "no matching 1m/5m/20m/60m anchors across both periods",
                )
            })
        }
    };
    content.push(block);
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
