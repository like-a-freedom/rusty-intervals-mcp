use serde_json::Value;

use super::presentation::*;
use crate::content::ContentBlock;
use crate::content::date::{NA, data_availability_block};
use crate::domains::coach::{CoachContext, CoachGuidance};
use crate::domains::interval_detection::{self, IntervalDetectionResult};
use crate::domains::interval_segment::{SegmentProvenance, SegmentRole, SegmentWindow};
use crate::domains::nutrition::{compute_carb_demand, compute_protein_demand};
use crate::engines::adaptation::classify_curve_profile;
use crate::engines::analysis::{WorkoutInsights, WorkoutMetrics};
use crate::engines::analysis_fetch::FetchedAnalysisData;
use crate::engines::analysis_fetch::SourceFetchState;
use crate::engines::analyze_training::shared::*;
use crate::engines::interval_analysis::{
    IntervalOutputKind, preferred_interval_output_kind, quality_output_finding,
    upstream_segment_windows,
};
use crate::engines::interval_segment_metrics::{compute_structured_consistency, enrich_segments};
use crate::engines::metric_streams::parse_metric_streams;
use crate::engines::trail_execution::compute_terrain_context;

pub(crate) fn render_single(report: SingleReport) -> crate::intents::IntentOutput {
    let SingleReport {
        date,
        activity_id,
        activity_name,
        mode: analysis_mode,
        requested,
        include_hist,
        fetched,
        context: mut workout_context,
        metrics: analysis_metrics,
        grade: workout_grade,
    } = report;
    let date = date.as_str();
    let workout_detail = fetched.workout_detail.as_ref();
    let mut content = Vec::new();
    content.push(single_header_block(
        &activity_name,
        date,
        &activity_id,
        analysis_mode.as_str(),
    ));
    content.push(workout_grade_block(&workout_grade));

    let insights = WorkoutInsights::generate(&analysis_metrics, &workout_grade);
    if let Some(block) = insights_block(&insights) {
        content.push(block);
    }

    let rows = build_basic_workout_metric_rows(workout_detail);
    if !rows.is_empty() {
        content.push(basic_metrics_table_block(rows));
    }

    if let Some(block) = render_etvs_section(workout_context.metrics.etvs.as_ref()) {
        content.push(block);
    }

    if !requested.is_empty() {
        let rows = build_requested_single_metric_rows(
            workout_detail.and_then(Value::as_object),
            &requested,
            workout_context.metrics.etvs.as_ref(),
        );
        content.extend(requested_single_metrics_blocks(rows));
    }

    if analysis_mode.show_detailed_breakdown() {
        let rows = build_detailed_workout_rows(workout_detail);
        if !rows.is_empty() {
            content.extend(detailed_breakdown_blocks(rows));
        }
    }

    let activity_message_rows = build_activity_message_rows(&fetched.activity_messages);
    if !activity_message_rows.is_empty() {
        content.extend(workout_comments_blocks(activity_message_rows));
    }

    append_execution_sections(
        &mut content,
        analysis_mode,
        &analysis_metrics,
        &workout_context,
    );

    append_derived_metric_sections(&mut content, &workout_context);

    append_interval_section(&mut content, analysis_mode, &fetched);

    append_histogram_sections(&mut content, &fetched, include_hist);

    if let Some(best) = fetched.best_efforts.as_ref() {
        append_best_efforts_section(&mut content, best);
    }

    if analysis_mode.show_stream_section() {
        append_stream_insights(&mut content, fetched.streams.as_ref());
    }

    append_quality_findings(
        &mut content,
        analysis_mode,
        &workout_context,
        workout_detail,
        fetched.streams.as_ref(),
    );

    append_z2_stability_section(
        &mut content,
        analysis_mode,
        &mut workout_context,
        workout_detail,
        fetched.streams.as_ref(),
    );

    append_context_sections(&mut content, workout_detail, &workout_context);

    if analysis_mode.show_data_availability()
        && let Some(block) = data_availability_block(
            &workout_context.audit.degraded_mode_reasons,
            workout_context.audit.all_available(),
        )
    {
        content.push(block);
    }

    build_output_with_guidance(content, &workout_context.guidance)
}

/// Interval presentation for a single workout: local stream detection
/// (structured / fartlek / other / insufficient data) with an upstream
/// fallback warning, else the upstream interval reference rows plus
/// segment enrichment. No-op unless the mode shows the interval section.
fn append_interval_section(
    content: &mut Vec<ContentBlock>,
    mode: SingleAnalysisMode,
    fetched: &FetchedAnalysisData,
) {
    if !mode.show_interval_section() {
        return;
    }
    let intervals = fetched
        .intervals
        .as_ref()
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .filter(|items| !items.is_empty());

    let local_detection = if fetched.streams_state == SourceFetchState::Available
        && let Some(streams) = fetched.streams.as_ref()
    {
        build_local_raw_stream(streams).map(|raw| interval_detection::detect_intervals(&raw))
    } else {
        None
    };

    if let Some(detection) = local_detection {
        append_local_detection(content, fetched, &detection);
    } else if let Some(intervals) = intervals {
        append_upstream_reference(content, fetched, intervals);
    } else {
        append_interval_unavailable(content);
    }
}

/// Presentation for a locally detected session: dispatches on the
/// detected session kind and appends the upstream-fallback warning when
/// the upstream interval fetch failed.
fn append_local_detection(
    content: &mut Vec<ContentBlock>,
    fetched: &FetchedAnalysisData,
    detection: &IntervalDetectionResult,
) {
    let upstream_failed = matches!(fetched.intervals_state, SourceFetchState::Failed { .. });
    let rationale = detection.reasons.first().map_or(NA, String::as_str);

    match detection.session_kind {
        interval_detection::SessionKind::StructuredIntervals => {
            append_structured_session(content, fetched, detection);
        }
        interval_detection::SessionKind::Fartlek => {
            append_fartlek_session(content, fetched, detection, rationale);
        }
        interval_detection::SessionKind::Other => {
            append_other_interval_header(content, rationale);
        }
        interval_detection::SessionKind::InsufficientData => {
            append_insufficient_interval_header(content, rationale);
        }
    }

    if upstream_failed {
        append_upstream_fallback_warning(content);
    }
}

/// Structured-intervals session: header statistics plus an enriched
/// work/recovery segment report when metric streams are available.
fn append_structured_session(
    content: &mut Vec<ContentBlock>,
    fetched: &FetchedAnalysisData,
    detection: &IntervalDetectionResult,
) {
    let work_duration_s = detection
        .work_segments
        .iter()
        .map(|segment| segment.range.end - segment.range.start)
        .sum::<f64>();
    let mean_work_intensity = detection
        .work_segments
        .iter()
        .map(|segment| segment.mean_intensity)
        .sum::<f64>()
        / detection.work_segments.len() as f64;
    let confidence = detection.confidence.unwrap_or_default();
    append_structured_interval_header(
        content,
        detection.work_segments.len(),
        detection.recovery_segments.len(),
        work_duration_s,
        mean_work_intensity,
        confidence,
    );

    let metric_streams = fetched.streams.as_ref().and_then(parse_metric_streams);

    if let Some(ref streams) = metric_streams {
        let presentation = sport_presentation(fetched.workout_detail.as_ref());

        let work_windows: Vec<SegmentWindow> = detection
            .work_segments
            .iter()
            .map(|seg| SegmentWindow {
                role: SegmentRole::Work,
                range: seg.range,
            })
            .collect();

        let recovery_windows: Vec<SegmentWindow> = detection
            .recovery_segments
            .iter()
            .map(|seg| SegmentWindow {
                role: SegmentRole::Recovery,
                range: seg.range,
            })
            .collect();

        let efforts = enrich_segments(streams, &work_windows);
        let recoveries = enrich_segments(streams, &recovery_windows);
        let consistency = compute_structured_consistency(&efforts);

        let report = crate::domains::interval_segment::SegmentSeriesReport {
            provenance: SegmentProvenance::LocalStructured,
            efforts,
            recoveries,
            consistency,
        };

        append_segment_report(content, &report, presentation);
    }
}

/// Fartlek session: rationale header plus an enriched surge/recovery
/// segment report when metric streams and a detected series are available.
fn append_fartlek_session(
    content: &mut Vec<ContentBlock>,
    fetched: &FetchedAnalysisData,
    detection: &IntervalDetectionResult,
    rationale: &str,
) {
    append_fartlek_interval_header(content, rationale);

    let metric_streams = fetched.streams.as_ref().and_then(parse_metric_streams);

    if let (Some(streams), Some(series)) =
        (metric_streams.as_ref(), detection.fartlek_series.as_ref())
    {
        let presentation = sport_presentation(fetched.workout_detail.as_ref());

        let surge_windows: Vec<SegmentWindow> = series
            .effort_segments
            .iter()
            .map(|seg| SegmentWindow {
                role: SegmentRole::Surge,
                range: seg.range,
            })
            .collect();

        let recovery_windows: Vec<SegmentWindow> = series
            .recovery_segments
            .iter()
            .map(|seg| SegmentWindow {
                role: SegmentRole::Recovery,
                range: seg.range,
            })
            .collect();

        let efforts = enrich_segments(streams, &surge_windows);
        let recoveries = enrich_segments(streams, &recovery_windows);

        let report = crate::domains::interval_segment::SegmentSeriesReport {
            provenance: SegmentProvenance::LocalFartlek,
            efforts,
            recoveries,
            consistency: None,
        };

        append_segment_report(content, &report, presentation);
    }
}

/// Upstream interval reference rows plus an enriched segment report when
/// the payload came from Intervals.icu and local detection did not run.
fn append_upstream_reference(
    content: &mut Vec<ContentBlock>,
    fetched: &FetchedAnalysisData,
    intervals: &[Value],
) {
    let output_kind = preferred_interval_output_kind(intervals, fetched.streams.as_ref());
    let output_header = match output_kind {
        IntervalOutputKind::Power => "Avg Power",
        IntervalOutputKind::Pace => "Avg Pace",
    };

    let interval_rows =
        build_interval_analysis_rows(intervals, fetched.streams.as_ref(), output_kind);
    append_upstream_reference_section(content, output_header, interval_rows);

    if let Some(ref streams) = fetched.streams {
        let metric_streams = parse_metric_streams(streams);
        if let Some(ref streams) = metric_streams {
            let presentation = sport_presentation(fetched.workout_detail.as_ref());
            let segment_windows = upstream_segment_windows(intervals, &streams.time_s);
            if !segment_windows.is_empty() {
                let (work, recovery): (Vec<_>, Vec<_>) = segment_windows
                    .into_iter()
                    .partition(|sw| sw.role == SegmentRole::Work);
                let efforts = enrich_segments(streams, &work);
                let recoveries = enrich_segments(streams, &recovery);
                let report = crate::domains::interval_segment::SegmentSeriesReport {
                    provenance: SegmentProvenance::UpstreamIntervalsIcu,
                    efforts,
                    recoveries,
                    consistency: None,
                };
                append_segment_report(content, &report, presentation);
            }
        }
    }
}
/// Execution-review section: notes with efficiency factor and aerobic
/// decoupling, followed by stream metrics (HR drift, pace variance).
/// Both parts are gated on execution-context modes.
fn append_execution_sections(
    content: &mut Vec<ContentBlock>,
    mode: SingleAnalysisMode,
    analysis_metrics: &WorkoutMetrics,
    workout_context: &CoachContext,
) {
    if mode.show_execution_context()
        && let Some(workout) = &workout_context.metrics.workout
        && (!workout.execution_notes.is_empty()
            || workout.efficiency_factor.is_some()
            || workout.aerobic_decoupling.is_some())
    {
        let mut lines = workout.execution_notes.clone();
        if let Some(efficiency_factor) = workout.efficiency_factor {
            lines.push(format!(
                "Efficiency Factor: {:.2} (power/HR, higher = fresher)",
                efficiency_factor
            ));
        }
        if let Some(decoupling) = &workout.aerobic_decoupling {
            lines.push(format!(
                "Aerobic Decoupling: {:.1}% ({})",
                decoupling.decoupling_pct, decoupling.state
            ));
        }
        content.push(execution_context_block(&lines));
    }

    if mode.show_execution_context() {
        let mut stream_metrics = Vec::new();
        if let Some(drift) = analysis_metrics.hr_drift_percent {
            stream_metrics.push(format!("HR Drift: {:.1}%", drift));
        }
        if let Some(variance) = analysis_metrics.pace_variance_percent {
            stream_metrics.push(format!("Pace Variance: {:.1}%", variance));
        }
        if let Some(block) = stream_metrics_block(&stream_metrics) {
            content.push(block);
        }
    }
}

/// Derived coach-metric sections: power-duration anchors, W′ depletion,
/// aerobic decoupling (ISDM) and the fitness snapshot.
fn append_derived_metric_sections(content: &mut Vec<ContentBlock>, workout_context: &CoachContext) {
    if let Some(block) = render_espe_section(
        &workout_context.metrics.espe_anchors,
        &workout_context.metrics.espe_derived,
    ) {
        content.push(block);
    }
    if let Some(block) = render_wdrm_section(&workout_context.metrics.wdrm) {
        content.push(block);
    }
    if let Some(workout) = &workout_context.metrics.workout
        && let Some(block) = render_isdm_section(&workout.aerobic_decoupling)
    {
        content.push(block);
    }

    if let Some(block) = render_fitness_snapshot(&workout_context.metrics.fitness) {
        content.push(block);
    }
}

/// Histogram sections for the fetched payloads: HR (always), power
/// (unavailable notice when requested but absent) and pace.
fn append_histogram_sections(
    content: &mut Vec<ContentBlock>,
    fetched: &FetchedAnalysisData,
    include_hist: bool,
) {
    append_histogram_section(
        content,
        "HR Histogram",
        fetched.hr_histogram.as_ref(),
        Some("hr"),
        "bpm",
        "bpm",
    );

    if include_hist && fetched.power_histogram.is_none() {
        content.push(power_histogram_unavailable_block());
    } else {
        append_histogram_section(
            content,
            "Power Histogram",
            fetched.power_histogram.as_ref(),
            Some("watts"),
            "W",
            "W",
        );
    }

    append_histogram_section(
        content,
        "Pace Histogram",
        fetched.pace_histogram.as_ref(),
        None,
        "s/km",
        "m/s",
    );
}

/// Quality-review findings: interval count, average HR and the output
/// (power/pace) finding, gated on quality-findings modes.
fn append_quality_findings(
    content: &mut Vec<ContentBlock>,
    mode: SingleAnalysisMode,
    workout_context: &CoachContext,
    workout_detail: Option<&Value>,
    streams: Option<&Value>,
) {
    if mode.show_quality_findings()
        && let Some(workout) = &workout_context.metrics.workout
    {
        let mut findings = Vec::new();
        if let Some(count) = workout.interval_count {
            findings.push(format!("Detected {} intervals for quality review.", count));
        }
        if let Some(hr) = workout.avg_hr {
            findings.push(format!("Average heart rate held at {:.0} bpm.", hr));
        }
        if let Some(output_finding) = quality_output_finding(workout_detail, streams) {
            findings.push(output_finding);
        }
        if let Some(block) = quality_findings_block(&findings) {
            content.push(block);
        }
    }
}

/// Z2 HR stability: derives zone bounds from the workout detail, computes
/// HR variance inside the Z2 range, records it on the decoupling metrics
/// and renders the stability assessment.
fn append_z2_stability_section(
    content: &mut Vec<ContentBlock>,
    mode: SingleAnalysisMode,
    workout_context: &mut CoachContext,
    workout_detail: Option<&Value>,
    streams: Option<&Value>,
) {
    if (mode.include_streams() || mode.show_detailed_breakdown())
        && let Some(hr_vec) = streams
            .and_then(|s| s.get("heartrate"))
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(|v| v.as_f64()).collect::<Vec<_>>())
        && !hr_vec.is_empty()
    {
        let z2_bounds = workout_detail
            .and_then(Value::as_object)
            .and_then(|obj| {
                let z2_lo = obj.get("hr_zone_2_lower").and_then(Value::as_f64);
                let z2_hi = obj.get("hr_zone_2_upper").and_then(Value::as_f64);
                z2_lo.zip(z2_hi)
            })
            .or_else(|| {
                workout_detail.and_then(Value::as_object).and_then(|obj| {
                    obj.get("average_heartrate")
                        .and_then(Value::as_f64)
                        .map(|avg_hr| (avg_hr * 0.85, avg_hr * 1.05))
                })
            });
        if let Some((lower, upper)) = z2_bounds
            && lower > 0.0
            && upper > 0.0
        {
            let z2_hr_variance =
                crate::engines::coach_metrics::compute_z2_hr_variance(&hr_vec, lower, upper);
            if let Some(ref mut workout) = workout_context.metrics.workout
                && let Some(ref mut decoupling) = workout.aerobic_decoupling
            {
                decoupling.z2_hr_variance = z2_hr_variance;
            }
            if let Some(block) = render_z2_stability_section(lower, upper, z2_hr_variance) {
                content.push(block);
            }
        }
    }
}

/// Supplementary context blocks derived from the workout detail and the
/// power-duration anchors: terrain, nutrition demand and the
/// power/running curve profile.
fn append_context_sections(
    content: &mut Vec<ContentBlock>,
    workout_detail: Option<&Value>,
    workout_context: &CoachContext,
) {
    if let Some(detail_obj) = workout_detail.and_then(Value::as_object) {
        let elevation = detail_obj.get("elevation_gain").and_then(Value::as_f64);
        let distance = detail_obj.get("distance").and_then(Value::as_f64);
        let moving_time = detail_obj.get("moving_time").and_then(Value::as_i64);
        if let (Some(elev), Some(dist), Some(mtime)) = (elevation, distance, moving_time)
            && dist > 0.0
        {
            let terrain = compute_terrain_context(elev, dist, mtime, None);
            if let Some(block) = terrain_context_block(&terrain) {
                content.push(block);
            }
        }
    }

    if let Some(detail_obj) = workout_detail.and_then(Value::as_object) {
        let moving_secs = detail_obj.get("moving_time").and_then(Value::as_i64);
        let if_val = detail_obj
            .get("icu_intensity_factor")
            .and_then(Value::as_f64);
        if let Some(secs) = moving_secs
            && secs > 0
        {
            let hours = secs as f64 / 3600.0;
            let carb = compute_carb_demand(hours, if_val);
            let protein = compute_protein_demand(false);
            content.push(nutrition_context_block(carb, protein));
        }
    }

    if let Some(espe) = &workout_context.metrics.espe_derived {
        let is_running = workout_detail
            .and_then(Value::as_object)
            .and_then(|obj| obj.get("weighted_average_pace"))
            .or_else(|| {
                workout_detail
                    .and_then(Value::as_object)
                    .and_then(|obj| obj.get("average_speed"))
            })
            .and_then(Value::as_f64)
            .is_some();
        let profile =
            classify_curve_profile(None, espe.p1m, espe.p5m, espe.p20m, espe.p60m, is_running);
        content.push(curve_profile_block(&profile));
    }
}

/// Wraps the rendered blocks with guidance: suggestions plus the default
/// next actions, deduplicating guidance-provided actions.
fn build_output_with_guidance(
    content: Vec<ContentBlock>,
    guidance: &CoachGuidance,
) -> crate::intents::IntentOutput {
    let suggestions = guidance.suggestions.clone();

    let mut next_actions = vec![
        "To compare with similar workouts: compare_periods".into(),
        "To analyze training load: assess_recovery".into(),
        "To view period summary: analyze_training with target_type: period".into(),
    ];
    for action in &guidance.next_actions {
        if !next_actions.contains(action) {
            next_actions.push(action.clone());
        }
    }

    crate::intents::IntentOutput::new(content)
        .with_suggestions(suggestions)
        .with_next_actions(next_actions)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domains::coach::{
        AnalysisKind, AnalysisWindow, CoachContext, DecouplingMetrics, EspeDerivedMetrics,
        EspePowerAnchors, FitnessMetrics, WdrMetrics, WorkoutMetricsContext,
    };
    use crate::engines::analysis::{WorkoutGrade, WorkoutMetrics};
    use crate::engines::analysis_fetch::FetchedAnalysisData;
    use crate::intents::ContentBlock;
    use chrono::NaiveDate;

    fn canonical_streams() -> Value {
        serde_json::json!({
            "time": [0.0, 1.0, 2.0],
            "velocity_smooth": [3.0, 3.5, 4.0],
            "heartrate": [140.0, 145.0, 150.0],
            "watts": [200.0, 225.0, 250.0]
        })
    }

    fn report_with(fetched: FetchedAnalysisData) -> SingleReport {
        SingleReport {
            date: "2026-03-01".to_string(),
            activity_id: "12345".to_string(),
            activity_name: "Test Workout".to_string(),
            mode: SingleAnalysisMode::Intervals,
            requested: Vec::new(),
            include_hist: false,
            fetched,
            context: CoachContext::new(
                AnalysisKind::TrainingSingle,
                AnalysisWindow::new(
                    NaiveDate::from_ymd_opt(2026, 3, 1).unwrap(),
                    NaiveDate::from_ymd_opt(2026, 3, 7).unwrap(),
                ),
            ),
            metrics: WorkoutMetrics::default(),
            grade: WorkoutGrade::B,
        }
    }

    fn rendered_markdown(output: crate::intents::IntentOutput) -> String {
        output
            .content
            .iter()
            .map(|block| match block {
                ContentBlock::Markdown { markdown } => markdown.clone(),
                ContentBlock::Text { text } => text.clone(),
                ContentBlock::Table { .. } => String::new(),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn interval_section_runs_local_detection_when_streams_available() {
        let fetched = FetchedAnalysisData {
            streams: Some(canonical_streams()),
            streams_state: SourceFetchState::Available,
            ..Default::default()
        };

        let rendered = rendered_markdown(render_single(report_with(fetched)));

        assert!(
            rendered.contains("Interval Analysis"),
            "local detection header missing: {rendered}"
        );
        assert!(
            !rendered.contains("Interval detection unavailable"),
            "available streams must not report unavailable: {rendered}"
        );
    }

    #[test]
    fn interval_section_reports_unavailable_when_payload_missing() {
        // State says Available but the payload is absent: must not panic and
        // must fall through to the unavailable branch instead of detection.
        let fetched = FetchedAnalysisData {
            streams_state: SourceFetchState::Available,
            ..Default::default()
        };

        let rendered = rendered_markdown(render_single(report_with(fetched)));

        assert!(
            rendered.contains("Interval detection unavailable"),
            "missing payload should report unavailable: {rendered}"
        );
        assert!(
            !rendered.contains("Interval Analysis\n  Stream data insufficient"),
            "detection must not run without a payload: {rendered}"
        );
    }

    #[test]
    fn interval_section_skips_local_detection_when_state_not_available() {
        // Payload is present but the fetch state says it is unusable.
        let fetched = FetchedAnalysisData {
            streams: Some(canonical_streams()),
            streams_state: SourceFetchState::Failed {
                reason: "boom".to_string(),
            },
            ..Default::default()
        };

        let rendered = rendered_markdown(render_single(report_with(fetched)));

        assert!(
            rendered.contains("Interval detection unavailable"),
            "unusable state must skip local detection: {rendered}"
        );
        assert!(
            !rendered.contains("Local detection completed as fallback"),
            "fallback warning requires a failed upstream interval fetch: {rendered}"
        );
    }

    #[test]
    fn execution_context_and_stream_metrics_render_in_detailed_mode() {
        let mut report = report_with(FetchedAnalysisData::default());
        report.mode = SingleAnalysisMode::Detailed;
        report.metrics.hr_drift_percent = Some(4.5);
        report.metrics.pace_variance_percent = Some(2.0);
        report.context.metrics.workout = Some(WorkoutMetricsContext {
            execution_notes: vec!["Structured session with 3 detected work intervals.".into()],
            efficiency_factor: Some(2.1),
            aerobic_decoupling: Some(DecouplingMetrics {
                decoupling_pct: 3.2,
                state: "moderate".into(),
                ..Default::default()
            }),
            ..Default::default()
        });

        let rendered = rendered_markdown(render_single(report));

        assert!(rendered.contains("Execution Context"), "{rendered}");
        assert!(
            rendered.contains("Efficiency Factor: 2.10 (power/HR, higher = fresher)"),
            "{rendered}"
        );
        assert!(
            rendered.contains("Aerobic Decoupling: 3.2% (moderate)"),
            "{rendered}"
        );
        assert!(rendered.contains("Stream Metrics"), "{rendered}");
        assert!(rendered.contains("HR Drift: 4.5%"), "{rendered}");
        assert!(rendered.contains("Pace Variance: 2.0%"), "{rendered}");
    }

    #[test]
    fn quality_findings_render_interval_count_hr_and_output() {
        let mut report = report_with(FetchedAnalysisData {
            workout_detail: Some(serde_json::json!({"average_watts": 220.0})),
            ..Default::default()
        });
        report.mode = SingleAnalysisMode::Detailed;
        report.context.metrics.workout = Some(WorkoutMetricsContext {
            interval_count: Some(6),
            avg_hr: Some(152.0),
            ..Default::default()
        });

        let rendered = rendered_markdown(render_single(report));

        assert!(rendered.contains("Quality Findings"), "{rendered}");
        assert!(
            rendered.contains("Detected 6 intervals for quality review."),
            "{rendered}"
        );
        assert!(
            rendered.contains("Average heart rate held at 152 bpm."),
            "{rendered}"
        );
        assert!(
            rendered.contains("Average power tracked at 220 W."),
            "{rendered}"
        );
    }

    #[test]
    fn histograms_render_hr_and_flag_missing_power_when_requested() {
        let mut report = report_with(FetchedAnalysisData {
            hr_histogram: Some(serde_json::json!({"zones": {"z1": 600, "z2": 300}})),
            ..Default::default()
        });
        report.include_hist = true;

        let rendered = rendered_markdown(render_single(report));

        assert!(rendered.contains("HR Histogram"), "{rendered}");
        assert!(
            rendered.contains("Power histogram unavailable"),
            "requested power histogram must be flagged when absent: {rendered}"
        );
    }

    #[test]
    fn z2_stability_section_renders_from_streams_and_zone_bounds() {
        let hr: Vec<f64> = (0..12).map(|i| 125.0 + i as f64).collect();
        let mut report = report_with(FetchedAnalysisData {
            workout_detail: Some(serde_json::json!({
                "hr_zone_2_lower": 120.0,
                "hr_zone_2_upper": 150.0
            })),
            streams: Some(serde_json::json!({"heartrate": hr})),
            ..Default::default()
        });
        report.mode = SingleAnalysisMode::Detailed;
        report.context.metrics.workout = Some(WorkoutMetricsContext {
            aerobic_decoupling: Some(DecouplingMetrics::default()),
            ..Default::default()
        });

        let rendered = rendered_markdown(render_single(report));

        assert!(rendered.contains("Z2 HR Stability"), "{rendered}");
        assert!(rendered.contains("Z2 Range: 120–150 bpm"), "{rendered}");
        assert!(rendered.contains("HR Variance: 11.9 bpm²"), "{rendered}");
        assert!(rendered.contains("Assessment: stable"), "{rendered}");
    }

    #[test]
    fn context_sections_render_terrain_nutrition_and_curve_profile() {
        let mut report = report_with(FetchedAnalysisData {
            workout_detail: Some(serde_json::json!({
                "elevation_gain": 300.0,
                "distance": 10000.0,
                "moving_time": 3600,
                "icu_intensity_factor": 0.75,
                "weighted_average_pace": 300.0
            })),
            ..Default::default()
        });
        report.context.metrics.espe_derived = Some(EspeDerivedMetrics {
            supported: true,
            p1m: Some(600.0),
            p5m: Some(400.0),
            p20m: Some(300.0),
            p60m: Some(250.0),
            ..Default::default()
        });

        let rendered = rendered_markdown(render_single(report));

        assert!(rendered.contains("Terrain Context"), "{rendered}");
        assert!(rendered.contains("Nutrition Context"), "{rendered}");
        assert!(rendered.contains("Power/Running Profile"), "{rendered}");
    }

    #[test]
    fn derived_metric_sections_render_espe_wdrm_isdm_and_fitness() {
        let mut report = report_with(FetchedAnalysisData::default());
        report.context.metrics.espe_anchors = Some(EspePowerAnchors {
            eftp: Some(250.0),
            w_prime: Some(18_000.0),
            p_max: None,
            source: "test".into(),
            supported: true,
        });
        report.context.metrics.espe_derived = Some(EspeDerivedMetrics::default());
        report.context.metrics.wdrm = Some(WdrMetrics {
            supported: true,
            max_wbal_depletion: Some(5_000.0),
            ..Default::default()
        });
        report.context.metrics.fitness = Some(FitnessMetrics {
            ctl: Some(100.0),
            atl: Some(80.0),
            tsb: Some(20.0),
            ..Default::default()
        });
        report.context.metrics.workout = Some(WorkoutMetricsContext {
            aerobic_decoupling: Some(DecouplingMetrics {
                decoupling_pct: 2.0,
                state: "stable".into(),
                ..Default::default()
            }),
            ..Default::default()
        });

        let rendered = rendered_markdown(render_single(report));

        assert!(rendered.contains("Power-Duration Anchors"), "{rendered}");
        assert!(rendered.contains("eFTP: 250 W"), "{rendered}");
        assert!(rendered.contains("W′ Depletion (WDRM)"), "{rendered}");
        assert!(rendered.contains("Aerobic Decoupling (ISDM)"), "{rendered}");
        assert!(rendered.contains("Fitness Snapshot"), "{rendered}");
        assert!(rendered.contains("TSB: 20 (Fresh)"), "{rendered}");
    }

    #[test]
    fn output_carries_suggestions_and_dedups_next_actions() {
        let mut report = report_with(FetchedAnalysisData::default());
        report.context.guidance.suggestions = vec!["Keep easy days easy.".into()];
        report.context.guidance.next_actions = vec![
            "To analyze training load: assess_recovery".into(),
            "To review sleep trends: assess_recovery".into(),
        ];

        let output = render_single(report);

        assert_eq!(output.suggestions, vec!["Keep easy days easy.".to_string()]);
        assert_eq!(
            output.next_actions,
            vec![
                "To compare with similar workouts: compare_periods".to_string(),
                "To analyze training load: assess_recovery".to_string(),
                "To view period summary: analyze_training with target_type: period".to_string(),
                "To review sleep trends: assess_recovery".to_string(),
            ]
        );
    }
}
