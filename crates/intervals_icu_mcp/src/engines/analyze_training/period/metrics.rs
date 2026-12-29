use serde_json::Value;

use super::{PowerComparison, period_load_management, power};
use crate::domains::coach::{AnalysisWindow, CoachContext};
use crate::engines::analysis_fetch::{FetchedAnalysisData, build_daily_load_series};
use crate::engines::coach_metrics::{
    TrendSnapshot, aggregate_period_etvs, compute_consistency_index, compute_heat_metrics_7d,
    compute_ndli_7d, compute_wdr_7d_rollup, derive_trend_metrics, derive_volume_metrics,
    enrich_anchors_from_activity, extract_sportinfo_anchors, parse_api_load_snapshot,
};
use crate::engines::endurance_evidence::{CyclingSessionInput, compute_endurance_evidence};
use crate::engines::fitness_context::FitnessContext;
use crate::engines::metric_streams::parse_metric_streams;
use crate::engines::shared::parse_activity_date;
use intervals_icu_client::ActivitySummary;

/// Inputs used to derive the coach metrics for one period.
pub(super) struct PeriodMetricContext<'a> {
    pub(super) fetched: &'a FetchedAnalysisData,
    pub(super) period: &'a [&'a ActivitySummary],
    pub(super) period_ids: &'a [String],
    pub(super) facts: &'a crate::engines::analysis_fetch::PeriodFacts,
    pub(super) filtered: bool,
    pub(super) window: &'a AnalysisWindow,
    pub(super) wellness_for_end_date: Option<&'a Value>,
    pub(super) fitness_context: &'a FitnessContext,
    pub(super) period_snapshot: TrendSnapshot,
    pub(super) previous_snapshot: TrendSnapshot,
}

impl PeriodMetricContext<'_> {
    /// Populate volume, trend, fitness, load, NDLI, heat, and polarisation metrics.
    pub(super) fn populate_load_metrics(&self, context: &mut CoachContext) {
        context.metrics.volume = Some(derive_volume_metrics(
            context.meta.window_days,
            self.period_snapshot.total_time_secs,
            self.period_snapshot.total_distance_m,
            self.period_snapshot.total_elevation_m,
            self.period.len(),
        ));
        context.metrics.trend = Some(derive_trend_metrics(
            self.period_snapshot,
            self.previous_snapshot,
        ));
        context.metrics.fitness = self.fitness_context.metrics().cloned();

        let load_window = AnalysisWindow::new(
            self.window.end_date - chrono::Duration::days(27),
            self.window.end_date,
        );
        let earliest_activity_date = self
            .fetched
            .activities
            .iter()
            .filter_map(|activity| parse_activity_date(&activity.start_date_local))
            .min();
        let load_history_sufficient =
            earliest_activity_date.is_some_and(|date| date <= load_window.start_date);
        let api_load_snapshot = self
            .wellness_for_end_date
            .and_then(|payload| parse_api_load_snapshot(Some(payload)))
            .or_else(|| {
                self.period
                    .iter()
                    .filter_map(|activity| {
                        parse_activity_date(&activity.start_date_local).map(|date| (date, activity))
                    })
                    .max_by_key(|(date, _)| *date)
                    .and_then(|(_, activity)| self.fetched.activity_details.get(&activity.id))
                    .and_then(|detail| parse_api_load_snapshot(Some(detail)))
            });

        if load_history_sufficient {
            let load_activities = self
                .fetched
                .activities
                .iter()
                .filter(|activity| {
                    parse_activity_date(&activity.start_date_local).is_some_and(|date| {
                        date >= load_window.start_date && date <= load_window.end_date
                    })
                })
                .collect::<Vec<_>>();
            let daily_loads = build_daily_load_series(
                &load_activities,
                &self.fetched.activity_details,
                &load_window,
            );
            let load_values = daily_loads.values().collect::<Vec<_>>();
            context.metrics.load_management =
                period_load_management(&load_values, context.metrics.wellness.as_ref());
        }

        if let Some(api_acwr) = api_load_snapshot {
            context.metrics.load_management.get_or_insert_default().acwr = Some(api_acwr);
        }

        let ndli = compute_ndli_7d(&self.fetched.activity_details, self.period_ids);
        context.metrics.ndli = Some(ndli);
        context.metrics.heat = Some(compute_heat_metrics_7d(
            &self.fetched.activity_details,
            self.period_ids,
        ));

        let distributions = crate::engines::coach_metrics::tid::aggregate_intensity(
            self.period,
            &self.fetched.activity_details,
        );
        context.metrics.polarisation = distributions
            .first()
            .filter(|_| distributions.len() == 1)
            .and_then(|distribution| distribution.shares)
            .and_then(|[easy, threshold, high]| {
                crate::engines::coach_metrics::compute_polarisation(easy, threshold, high)
            });
    }

    /// Populate ESPE, endurance evidence, WDRM, and ETVS metrics.
    pub(super) fn populate_power_metrics(
        &self,
        context: &mut CoachContext,
        previous: &[&ActivitySummary],
    ) -> PowerComparison {
        let mut espe_anchors = extract_sportinfo_anchors(self.fetched.wellness.as_ref());
        if let Some(last_activity_id) = self.period_ids.last()
            && let Some(last_detail) = self.fetched.activity_details.get(last_activity_id)
        {
            enrich_anchors_from_activity(&mut espe_anchors, Some(last_detail));
        }
        let w_prime = espe_anchors.w_prime;
        let (espe_derived, comparison) = power::compare_windows(
            &espe_anchors,
            self.fetched,
            self.period,
            previous,
            (!self.filtered).then_some(self.window),
        );
        context.metrics.espe_anchors = Some(espe_anchors);
        context.metrics.espe_derived = Some(espe_derived);

        let eftp = context
            .metrics
            .espe_anchors
            .as_ref()
            .and_then(|anchors| anchors.eftp);
        let profile_sessions: Vec<CyclingSessionInput> = self
            .fetched
            .endurance_profile_activities
            .iter()
            .filter_map(|activity| {
                let stream = self.fetched.endurance_profile_streams.get(&activity.id)?;
                let streams = parse_metric_streams(stream)?;
                Some(CyclingSessionInput {
                    activity_id: activity.id.clone(),
                    date: parse_activity_date(&activity.start_date_local)?,
                    streams,
                })
            })
            .collect();
        context.metrics.endurance_evidence = Some(compute_endurance_evidence(
            &profile_sessions,
            self.window.end_date,
            eftp,
        ));

        context.metrics.wdrm = Some(compute_wdr_7d_rollup(
            &self.fetched.activity_details,
            self.period_ids,
            w_prime,
        ));
        context.metrics.etvs = aggregate_period_etvs(self.period, &self.fetched.activity_details);
        comparison
    }

    /// Populate consistency, alerts, and guidance from the derived metrics.
    pub(super) fn populate_consistency_and_guidance(&self, context: &mut CoachContext) {
        context.metrics.consistency = Some(compute_consistency_index(
            self.facts.adherence.linked,
            self.facts.adherence.due,
        ));

        context.alerts = crate::engines::coach_guidance::build_alerts(&context.metrics);
        context.guidance =
            crate::engines::coach_guidance::build_guidance(&context.metrics, &context.alerts);
    }
}
