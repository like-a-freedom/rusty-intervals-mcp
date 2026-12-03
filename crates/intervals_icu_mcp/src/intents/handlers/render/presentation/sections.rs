//! Markdown section renderers: metrics and evidence turned into
//! `ContentBlock` sections appended to a report.

use super::*;

pub fn build_load_management_text(
    metrics: Option<&crate::domains::coach::LoadManagementMetrics>,
) -> String {
    let mut lines = vec![String::from("Load Context")];

    let Some(metrics) = metrics else {
        lines.push(
            "  Load-management context unavailable because the lookback history is too short."
                .to_string(),
        );
        return lines.join("\n");
    };

    if let Some(acwr) = &metrics.acwr {
        lines.push(format!(
            "  ACWR: {:.2} ({}) — acute {:.1}, chronic {:.1}",
            acwr.ratio, acwr.state, acwr.acute_load, acwr.chronic_load
        ));
    }

    if let Some(monotony) = metrics.monotony {
        let note = if monotony > 1.5 { " high" } else { "" };
        lines.push(format!(
            "  Monotony: {:.2} (higher = samey;{note} >1.5 = concerning)",
            monotony
        ));
    }

    if let Some(strain) = metrics.strain {
        lines.push(format!("  Strain: {:.0} (total load × monotony)", strain));
    }

    if let Some(stress_tolerance) = metrics.stress_tolerance {
        lines.push(format!(
            "  Stress Tolerance: {:.2} (higher = more resilient)",
            stress_tolerance
        ));
    }

    if let Some(fatigue_index) = metrics.fatigue_index {
        lines.push(format!(
            "  Fatigue Index: {:.2} (higher = more fatigue accumulated)",
            fatigue_index
        ));
    }

    if let Some(durability_index) = metrics.durability_index {
        lines.push(format!(
            "  Durability Index: {:.3} (lower = decay risk)",
            durability_index
        ));
    }

    if lines.len() == 1 {
        lines.push(
            "  Load-management context unavailable because no deterministic load signal was found."
                .to_string(),
        );
    }

    lines.join("\n")
}

pub fn load_management_block(
    metrics: Option<&crate::domains::coach::LoadManagementMetrics>,
) -> ContentBlock {
    ContentBlock::markdown(build_load_management_text(metrics))
}

pub fn append_histogram_section(
    content: &mut Vec<ContentBlock>,
    title: &str,
    payload: Option<&Value>,
    average_key: Option<&str>,
    start_suffix: &str,
    range_unit: &str,
) {
    let Some(payload) = payload else {
        return;
    };

    if let Some(zones) = payload
        .as_object()
        .and_then(|obj| obj.get("zones"))
        .and_then(Value::as_object)
    {
        let zone_rows = build_zone_distribution_rows(zones);
        if !zone_rows.is_empty() {
            content.push(ContentBlock::markdown(title.to_string()));
            content.push(ContentBlock::table(
                vec!["Zone".into(), "Time".into(), "%".into()],
                zone_rows,
            ));
        }
        return;
    }

    if let Some(buckets) = payload.as_array() {
        let range_rows = build_range_histogram_rows(buckets, range_unit);
        if !range_rows.is_empty() {
            content.push(ContentBlock::markdown(title.to_string()));
            content.push(ContentBlock::table(
                vec!["Range".into(), "Time".into()],
                range_rows,
            ));
            return;
        }

        let rows = build_bucket_histogram_rows(buckets, average_key, start_suffix);
        if !rows.is_empty() {
            content.push(ContentBlock::markdown(title.to_string()));
            content.push(ContentBlock::table(
                vec![
                    "Bucket Start".into(),
                    "Time".into(),
                    "Moving".into(),
                    "Avg".into(),
                ],
                rows,
            ));
        }
    }
}

pub fn best_efforts_array(best_efforts: &Value) -> Option<&Vec<Value>> {
    best_efforts
        .as_array()
        .or_else(|| best_efforts.get("best_efforts").and_then(Value::as_array))
        .or_else(|| best_efforts.get("efforts").and_then(Value::as_array))
}

pub fn append_best_efforts_section(content: &mut Vec<ContentBlock>, best_efforts: &Value) {
    let Some(arr) = best_efforts_array(best_efforts) else {
        return;
    };
    if arr.is_empty() {
        return;
    }

    content.push(ContentBlock::markdown("Best Efforts".to_string()));

    let has_legacy_hr = arr
        .iter()
        .filter_map(Value::as_object)
        .any(|obj| obj.get("heartrate").is_some());

    if has_legacy_hr {
        let mut best_rows = vec![vec!["Duration".into(), "Power".into(), "HR".into()]];
        for effort in arr.iter().take(5) {
            if let Some(obj) = effort.as_object() {
                let secs = obj
                    .get("seconds")
                    .or_else(|| obj.get("duration"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0);
                let power = obj.get("watts").and_then(|x| x.as_f64()).unwrap_or(0.0);
                let hr = obj.get("heartrate").and_then(|x| x.as_f64()).unwrap_or(0.0);

                best_rows.push(vec![
                    format_best_effort_duration(secs),
                    format!("{power:.0} W"),
                    format!("{hr:.0} bpm"),
                ]);
            }
        }
        content.push(ContentBlock::table(
            best_rows[0].clone(),
            best_rows[1..].to_vec(),
        ));
        return;
    }

    let mut best_rows = vec![vec!["Duration".into(), "Average".into()]];
    for effort in arr.iter().take(8) {
        if let Some(obj) = effort.as_object() {
            let secs = obj
                .get("seconds")
                .or_else(|| obj.get("duration"))
                .and_then(Value::as_i64)
                .unwrap_or(0);

            if let Some(avg) = format_best_effort_average(best_efforts, obj) {
                best_rows.push(vec![format_best_effort_duration(secs), avg]);
            }
        }
    }

    if best_rows.len() > 1 {
        content.push(ContentBlock::table(
            best_rows[0].clone(),
            best_rows[1..].to_vec(),
        ));
    }
}

pub fn append_stream_insights(content: &mut Vec<ContentBlock>, streams: Option<&Value>) {
    let Some(streams) = streams.and_then(Value::as_object) else {
        content.push(ContentBlock::markdown(
            "Stream Insights\n  Stream data requested but unavailable.".to_string(),
        ));
        return;
    };

    pub(crate) fn stream_priority(name: &str) -> usize {
        match name {
            "heartrate" | "hr" | "heart_rate" => 0,
            "watts" | "power" => 1,
            "velocity_smooth" | "pace" => 2,
            "cadence" => 3,
            "distance" => 4,
            "altitude" => 5,
            "temp" => 6,
            "time" => 98,
            _ => 50,
        }
    }

    let mut rows = streams
        .iter()
        .filter_map(|(name, values)| {
            let values = values.as_array()?;
            let numeric = values
                .iter()
                .filter_map(|value| value.as_f64().or_else(|| value.as_i64().map(|n| n as f64)))
                .collect::<Vec<_>>();
            if numeric.is_empty() {
                return None;
            }
            let min = numeric.iter().copied().fold(f64::INFINITY, f64::min);
            let max = numeric.iter().copied().fold(f64::NEG_INFINITY, f64::max);
            Some(vec![
                name.clone(),
                numeric.len().to_string(),
                format!("{min:.1}"),
                format!("{max:.1}"),
            ])
        })
        .collect::<Vec<_>>();

    rows.sort_by(|left, right| {
        let left_name = left.first().map_or_default(String::as_str);
        let right_name = right.first().map_or_default(String::as_str);

        stream_priority(left_name)
            .cmp(&stream_priority(right_name))
            .then_with(|| left_name.cmp(right_name))
    });

    if rows.is_empty() {
        content.push(ContentBlock::markdown(
            "Stream Insights\n  Stream data requested but unavailable.".to_string(),
        ));
        return;
    }

    content.push(ContentBlock::markdown("Stream Insights".to_string()));
    content.push(ContentBlock::table(
        vec!["Stream".into(), "Points".into(), "Min".into(), "Max".into()],
        rows,
    ));
}

pub fn render_espe_section(
    anchors: &Option<EspePowerAnchors>,
    derived: &Option<EspeDerivedMetrics>,
) -> Option<ContentBlock> {
    let anchors = anchors.as_ref()?;
    if !anchors.supported {
        return None;
    }
    let mut lines = vec!["Power-Duration Anchors".to_string()];
    if let Some(eftp) = anchors.eftp {
        lines.push(format!(
            "  eFTP: {:.0} W (functional threshold power)",
            eftp
        ));
    }
    if let Some(w_prime) = anchors.w_prime {
        lines.push(format!("  W′: {:.0} J (anaerobic work capacity)", w_prime));
    }
    if let Some(p_max) = anchors.p_max {
        lines.push(format!(
            "  pMax: {:.0} W (maximum neuromuscular power)",
            p_max
        ));
    }
    if let Some(derived) = derived {
        if let Some(glycolytic_bias) = derived.glycolytic_bias {
            lines.push(format!(
                "  Glycolytic Bias (pMax/eFTP): {:.2}",
                glycolytic_bias
            ));
        }
        if let Some(val) = derived.aerobic_durability {
            lines.push(format!("  Aerobic Durability (P60/P5): {:.2}", val));
        }
        if let Some(val) = derived.durability_gradient {
            lines.push(format!("  Durability Gradient (P60/P20): {:.2}", val));
        }
        if let Some(val) = derived.balance_score {
            lines.push(format!(
                "  Balance Score: {:.2} (deviation from ideal P1/P20 ratio)",
                val
            ));
        }
        if let Some(val) = derived.vo2_reserve_ratio {
            lines.push(format!("  VO2 Reserve Ratio (P5/eFTP): {:.2}", val));
        }
        if let Some(ref state) = derived.adaptation_state {
            lines.push(format!("  Adaptation State: {}", state));
        }
    }
    Some(ContentBlock::markdown(lines.join("\n")))
}

pub fn render_wdrm_section(wdrm: &Option<WdrMetrics>) -> Option<ContentBlock> {
    let wdrm = wdrm.as_ref()?;
    if !wdrm.supported {
        return None;
    }
    let mut lines = vec!["W′ Depletion (WDRM)".to_string()];
    if let Some(max_depletion) = wdrm.max_wbal_depletion {
        lines.push(format!(
            "  Max W′ Depletion: {:.0} J (peak W′ used)",
            max_depletion
        ));
    }
    if let Some(depletion_pct) = wdrm.depletion_pct {
        lines.push(format!(
            "  Depletion: {:.0}% (of W′ capacity)",
            depletion_pct * 100.0
        ));
    }
    if let Some(joules) = wdrm.joules_above_ftp {
        lines.push(format!(
            "  Joules Above FTP: {:.0} (work above threshold)",
            joules
        ));
    }
    if wdrm.sessions_with_data_7d > 0
        && let Some(mean_depletion) = wdrm.mean_depletion_pct_7d
    {
        lines.push(format!(
            "  Mean 7d Depletion: {:.0}% (avg daily W′ spend)",
            mean_depletion * 100.0
        ));
    }
    if wdrm.sessions_with_data_7d > 0 {
        lines.push(format!(
            "  High Depletion Sessions (7d): {} (sessions >80% depletion)",
            wdrm.high_depletion_sessions_7d
        ));
    }
    Some(ContentBlock::markdown(lines.join("\n")))
}

pub fn render_isdm_section(decoupling: &Option<DecouplingMetrics>) -> Option<ContentBlock> {
    let decoupling = decoupling.as_ref()?;
    let mut lines = vec!["Aerobic Decoupling (ISDM)".to_string()];
    lines.push(format!(
        "  Signed Decoupling: {:.1}% (negative = improving, positive = drifting)",
        decoupling.signed_decoupling_pct
    ));
    lines.push(format!(
        "  Absolute Decoupling: {:.1}%",
        decoupling.decoupling_pct
    ));
    lines.push(format!(
        "  Durability State: {}",
        decoupling.durability_state
    ));
    if let Some(ef1) = decoupling.efficiency_factor_first_half {
        lines.push(format!("  EF First Half: {:.3} (efficiency, early)", ef1));
    }
    if let Some(ef2) = decoupling.efficiency_factor_second_half {
        lines.push(format!("  EF Second Half: {:.3} (efficiency, late)", ef2));
    }
    if let Some(variance) = decoupling.z2_hr_variance {
        let stability = if variance < 25.0 {
            "stable"
        } else if variance < 50.0 {
            "moderate"
        } else {
            "unstable"
        };
        lines.push(format!(
            "  Z2 HR Variance: {:.1} bpm² ({})",
            variance, stability
        ));
    }
    Some(ContentBlock::markdown(lines.join("\n")))
}

pub fn render_ndli_section(ndli: &Option<NdliMetrics>) -> Option<ContentBlock> {
    let ndli = ndli.as_ref()?;
    if !ndli.supported {
        return None;
    }
    let mut lines = vec!["Neural Density Load Index (NDLI)".to_string()];
    lines.push(format!(
        "  State: {} (workload concentration risk)",
        ndli.ndli_state
    ));
    lines.push(format!(
        "  High-Intensity Days (7d): {}",
        ndli.high_intensity_days_7d
    ));
    if let Some(if_val) = ndli.mean_intensity_factor_7d {
        lines.push(format!(
            "  Mean IF: {:.3} (intensity factor, 1.0 = FTP)",
            if_val
        ));
    }
    if let Some(ef) = ndli.mean_efficiency_factor_7d {
        lines.push(format!(
            "  Mean EF: {:.3} (efficiency factor, higher = fresher)",
            ef
        ));
    }
    if let Some(vi) = ndli.mean_variability_index_7d {
        lines.push(format!(
            "  Mean VI: {:.2} (variability index, >1.1 = variable)",
            vi
        ));
    }
    Some(ContentBlock::markdown(lines.join("\n")))
}

pub fn render_heat_section(heat: &Option<HeatMetrics>) -> Option<ContentBlock> {
    let heat = heat.as_ref()?;
    if !heat.supported {
        return None;
    }
    let mut lines = vec!["Heat Stress Context".to_string()];
    lines.push(format!("  State: {}", heat.heat_state));
    if let Some(index) = heat.heat_index_7d {
        lines.push(format!("  Heat Index (7d): {:.2}", index));
    }
    if let Some(max_temp) = heat.heat_max_7d {
        lines.push(format!("  Max Temperature: {:.1} °C", max_temp));
    }
    Some(ContentBlock::markdown(lines.join("\n")))
}

pub fn render_fitness_snapshot(fitness: &Option<FitnessMetrics>) -> Option<ContentBlock> {
    let metrics = fitness.as_ref()?;
    let mut lines = vec!["Fitness Snapshot".to_string()];
    if let Some(ctl) = metrics.ctl {
        lines.push(format!("  CTL: {:.0}", ctl));
    }
    if let Some(atl) = metrics.atl {
        lines.push(format!("  ATL: {:.0}", atl));
    }
    if let Some(tsb) = metrics.tsb {
        let state = if tsb > 10.0 {
            "Fresh"
        } else if tsb < -10.0 {
            "Fatigued"
        } else {
            "Balanced"
        };
        lines.push(format!("  TSB: {:.0} ({})", tsb, state));
    }
    if let Some(rr) = metrics.ramp_rate {
        lines.push(format!("  Ramp Rate: {:+.1}/wk", rr));
    }
    Some(ContentBlock::markdown(lines.join("\n")))
}

pub fn render_z2_stability_section(
    z2_lower: f64,
    z2_upper: f64,
    variance: Option<f64>,
) -> Option<ContentBlock> {
    let variance = variance?;
    let stability = if variance < 25.0 {
        "stable"
    } else if variance < 50.0 {
        "moderate"
    } else {
        "unstable"
    };
    Some(ContentBlock::markdown(format!(
        "Z2 HR Stability\n  Z2 Range: {:.0}–{:.0} bpm\n  HR Variance: {:.1} bpm²\n  Assessment: {}",
        z2_lower, z2_upper, variance, stability
    )))
}

pub fn render_etvs_section(etvs: Option<&EtvsMetrics>) -> Option<ContentBlock> {
    let metrics = etvs?;
    let coverage = metrics
        .coverage_ratio
        .map(|ratio| format!("{:.1}%", ratio * 100.0))
        .unwrap_or_else(|| "unknown".into());

    Some(ContentBlock::markdown(format!(
        "Effective Training Volume Score (ETVS)\n  Score: {:.1} weighted min\n  Coverage: {} ({}/{} activities)\n  Model: {}",
        metrics.score_weighted_minutes,
        coverage,
        metrics.activities_with_zone_data,
        metrics.activities_total,
        metrics.model,
    )))
}

/// Render the evidence-gated cycling endurance report. Returns `Some`
/// when the coach context has an evidence section to surface; `None`
/// only when the section itself is absent.
///
/// Output is descriptive, never diagnostic: it never calls a sign good,
/// bad, ready, fatigued, durable, or fit. Reasoning context paragraphs
/// follow each numeric block so the reader can interpret the magnitude
/// without the renderer acting as a coach.
pub fn render_endurance_evidence(
    evidence: Option<&EnduranceEvidenceMetrics>,
) -> Option<ContentBlock> {
    let evidence = evidence?;
    let mut lines: Vec<String> = Vec::new();
    lines.push("Endurance Performance Evidence — Cycling Power Protocol".to_string());
    lines.push(
        "  Protocol: 10-minute windows, ≥90% HR/power coverage, power CV ≤5%, 55–80% eFTP; comparisons require power match within 5%.".to_string(),
    );

    let sub_section = render_submaximal_section(&evidence.submaximal);
    lines.extend(sub_section.lines().map(|s| s.to_string()));

    let prolonged_section = render_prolonged_section(&evidence.prolonged_response);
    lines.extend(prolonged_section.lines().map(|s| s.to_string()));

    Some(ContentBlock::markdown(lines.join("\n")))
}

fn render_status_message(status: EnduranceEvidenceStatus) -> String {
    match status {
        EnduranceEvidenceStatus::Available => "Available".to_string(),
        EnduranceEvidenceStatus::UnsupportedSport => {
            "Cycling power data is required; no speed-based estimate was made.".to_string()
        }
        EnduranceEvidenceStatus::MissingEftp => {
            "eFTP is unavailable, so submaximal intensity could not be standardised.".to_string()
        }
        EnduranceEvidenceStatus::InsufficientCandidateSessions => {
            "Fewer than two accepted sessions were available in either comparison cohort."
                .to_string()
        }
        EnduranceEvidenceStatus::NoComparableControlWindows => {
            "No matched 10-minute HR–power windows were found across the two cohorts.".to_string()
        }
        EnduranceEvidenceStatus::IncompleteSignalCoverage => {
            "HR or power coverage was below the protocol requirement.".to_string()
        }
        EnduranceEvidenceStatus::NoEligibleProlongedRide => {
            "No eligible prolonged ride was available for an early-to-late comparison.".to_string()
        }
        EnduranceEvidenceStatus::NoMatchedEarlyLateWindows => {
            "No early and late control windows matched in power within 5%.".to_string()
        }
    }
}

const SUBMAXIMAL_CONTEXT: &str = "  Lower HR at matched power may indicate improved aerobic efficiency. Higher HR may indicate acute strain, thermal stress, or reduced plasma volume. Trend is individual — not a standalone diagnosis.";

const PROLONGED_CONTEXT: &str = "  Rising HR at steady power (cardiovascular drift) is normal during prolonged work. Larger drift than personal baseline may reflect fuelling, heat, or residual strain. Individual observation — not a durability score.";

fn render_submaximal_section(sub: &SubmaximalHrPowerMetrics) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(String::new());
    lines.push("Submaximal HR–Power Response".to_string());
    if sub.status == EnduranceEvidenceStatus::Available {
        lines.push(format!(
            "  Sessions: {} of {} accepted",
            sub.activities_accepted, sub.activities_considered
        ));
        if let Some(anchor) = sub.anchor_power_w {
            lines.push(format!(
                "  Anchor power: {:.0} W (matched across cohorts)",
                anchor
            ));
        }
        if let (Some(recent), Some(reference)) =
            (sub.recent_median_hr_bpm, sub.reference_median_hr_bpm)
        {
            lines.push(format!(
                "  Recent − reference HR: {:+.1} bpm (reference {:.1} → recent {:.1})",
                sub.hr_delta_bpm.unwrap_or(0.0),
                reference,
                recent,
            ));
        }
        if let Some(delta) = sub.efficiency_delta_pct {
            lines.push(format!("  Efficiency change: {:+.1}%", delta));
        }
        if let Some(recent_eff) = sub.recent_efficiency_w_per_bpm {
            lines.push(format!("  Recent efficiency: {:.2} W/bpm", recent_eff));
        }
        if let Some(reference_eff) = sub.reference_efficiency_w_per_bpm {
            lines.push(format!(
                "  Reference efficiency: {:.2} W/bpm",
                reference_eff
            ));
        }
        if !sub.source_activity_ids.is_empty() {
            lines.push(format!(
                "  Source activities: {}",
                sub.source_activity_ids.join(", ")
            ));
        }
        lines.push(SUBMAXIMAL_CONTEXT.to_string());
    } else {
        lines.push(format!("  Status: {}", render_status_message(sub.status)));
    }
    lines.join("\n")
}

fn render_prolonged_section(prolonged: &ProlongedRideResponseMetrics) -> String {
    let mut lines: Vec<String> = Vec::new();
    lines.push(String::new());
    lines.push("Matched HR–Power Shift After Prolonged Work".to_string());
    if prolonged.status == EnduranceEvidenceStatus::Available {
        if let Some(id) = prolonged.source_activity_id.as_deref() {
            lines.push(format!("  Source activity: {id}"));
        }
        if let (Some(early), Some(late)) = (
            prolonged.early_window_end_min,
            prolonged.late_window_end_min,
        ) {
            lines.push(format!(
                "  Early window end: {:.1} min · Late window end: {:.1} min",
                early, late
            ));
        }
        if let Some(power) = prolonged.matched_power_w {
            lines.push(format!("  Matched power: {:.0} W", power));
        }
        if let (Some(early_hr), Some(late_hr)) = (prolonged.early_hr_bpm, prolonged.late_hr_bpm) {
            lines.push(format!(
                "  Early HR: {:.1} bpm · Late HR: {:.1} bpm",
                early_hr, late_hr
            ));
        }
        if let Some(delta) = prolonged.hr_delta_bpm {
            lines.push(format!("  HR delta (late − early): {:+.1} bpm", delta));
        }
        if let Some(delta) = prolonged.efficiency_delta_pct {
            lines.push(format!("  Efficiency change: {:+.1}%", delta));
        }
        if prolonged.late_window_end_min.unwrap_or(0.0) >= 120.0 {
            lines.push(PROLONGED_CONTEXT.to_string());
        }
    } else {
        lines.push(format!(
            "  Status: {}",
            render_status_message(prolonged.status)
        ));
    }
    lines.join("\n")
}
