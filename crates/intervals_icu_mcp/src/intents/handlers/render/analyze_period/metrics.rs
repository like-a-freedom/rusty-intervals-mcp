use super::super::presentation::*;
use crate::domains::activity_analysis::{back_to_back_load, vert_per_week};
use crate::domains::coach::CoachContext;
use crate::engines::analysis_fetch::{FetchedAnalysisData, build_daily_load_series};
use crate::engines::coach_metrics::classify_tid_model;
use crate::intents::ContentBlock;
use intervals_icu_client::ActivitySummary;
use serde_json::Value;

/// Shared inputs for period metric sections.
pub(super) struct MetricSections<'a> {
    pub(super) period: &'a [ActivitySummary],
    pub(super) period_ids: &'a [String],
    pub(super) fetched: &'a FetchedAnalysisData,
    pub(super) window: &'a crate::domains::coach::AnalysisWindow,
}

/// Append the coach-derived period metric sections.
pub(super) fn append_core_metric_sections(
    content: &mut Vec<ContentBlock>,
    period_context: &CoachContext,
    sections: &MetricSections<'_>,
) {
    content.push(load_management_block(
        period_context.metrics.load_management.as_ref(),
    ));

    if let Some(block) = render_ndli_section(&period_context.metrics.ndli) {
        content.push(block);
    }
    if let Some(block) = render_heat_section(&period_context.metrics.heat) {
        content.push(block);
    }
    if let Some(block) = render_espe_section(
        &period_context.metrics.espe_anchors,
        &period_context.metrics.espe_derived,
    ) {
        content.push(block);
    }
    if let Some(block) = render_fitness_snapshot(&period_context.metrics.fitness) {
        content.push(block);
    }

    let activities = sections.period.iter().collect::<Vec<_>>();
    for distribution in crate::engines::coach_metrics::tid::aggregate_intensity(
        &activities,
        &sections.fetched.activity_details,
    ) {
        content.push(ContentBlock::markdown(format!("Intensity evidence for {}: {}/{} sessions, {:.0} observed zone seconds of {:.0} recorded seconds. Method: time in zones. Zone-number mapping is approximate; individual thresholds are not verified.",
            distribution.sport, distribution.activities_with_zones, distribution.activities_total,
            distribution.observed_seconds, distribution.recorded_seconds)));
        if let Some([easy, threshold, high]) = distribution.shares {
            let (model, pi) = classify_tid_model(easy, threshold, high);
            let polarisation =
                crate::engines::coach_metrics::compute_polarisation(easy, threshold, high)
                    .unwrap_or_default();
            content.push(tid_distribution_block(
                &polarisation,
                easy,
                threshold,
                high,
                model,
                pi,
            ));
        } else {
            content.push(ContentBlock::markdown(
                "Training intensity distribution unavailable: no observed zone time.",
            ));
        }
    }

    if let Some(last_id) = sections.period_ids.last()
        && let Some(last_detail) = sections.fetched.activity_details.get(last_id)
        && let Some(zones) = last_detail.get("icu_zone_times").and_then(Value::as_object)
    {
        let zone_rows = build_zone_distribution_rows(zones);
        if !zone_rows.is_empty() {
            content.extend(zone_distribution_blocks(zone_rows));
        }
    }

    if let Some(block) = render_wdrm_section(&period_context.metrics.wdrm) {
        content.push(block);
    }
    if let Some(consistency) = &period_context.metrics.consistency {
        content.push(consistency_block(consistency));
    }
}

/// Append load coverage, back-to-back load, and terrain-specificity evidence.
pub(super) fn append_ultra_specific_sections(
    content: &mut Vec<ContentBlock>,
    sections: &MetricSections<'_>,
) {
    if sections.period.is_empty() {
        return;
    }

    let period_ids: Vec<String> = sections
        .period
        .iter()
        .map(|activity| activity.id.clone())
        .collect();
    let activities: Vec<&ActivitySummary> = sections.period.iter().collect();
    let daily_loads = build_daily_load_series(
        &activities,
        &sections.fetched.activity_details,
        sections.window,
    );

    content.push(build_load_data_quality_section(&daily_loads));

    let loads: Vec<f64> = daily_loads.values().collect();
    if !loads.is_empty() {
        let back_to_back = back_to_back_load(&loads);
        if back_to_back > 0.0 {
            content.push(load_patterns_block(back_to_back));
        }
    }

    let detail_references: Vec<&serde_json::Map<String, Value>> = period_ids
        .iter()
        .filter_map(|id| sections.fetched.activity_details.get(id))
        .filter_map(|detail| detail.as_object())
        .collect();
    if !detail_references.is_empty() {
        let vertical = vert_per_week(&detail_references);
        if vertical > 0.0 {
            content.push(terrain_specificity_block(vertical));
        }
    }
}
