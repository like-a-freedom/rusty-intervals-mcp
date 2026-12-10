use serde_json::Value;

use super::super::presentation::*;
use crate::content::ContentBlock;
use crate::content::date::NA;
use crate::domains::interval_detection::{self, IntervalDetectionResult};
use crate::domains::interval_segment::{SegmentProvenance, SegmentRole, SegmentWindow};
use crate::engines::analysis_fetch::{FetchedAnalysisData, SourceFetchState};
use crate::engines::analyze_training::shared::{SingleIntervalAnalysis, sport_presentation};
use crate::engines::interval_analysis::{
    IntervalOutputKind, preferred_interval_output_kind, upstream_segment_windows,
};
use crate::engines::interval_segment_metrics::{compute_structured_consistency, enrich_segments};
use crate::engines::metric_streams::parse_metric_streams;

/// Render the single selected source and its limitations.
pub(super) fn append_interval_section(
    content: &mut Vec<ContentBlock>,
    fetched: &FetchedAnalysisData,
    analysis: &SingleIntervalAnalysis,
) {
    match analysis {
        SingleIntervalAnalysis::Local(detection) => {
            append_local_detection(content, fetched, detection)
        }
        SingleIntervalAnalysis::Upstream { intervals, reason } => {
            content.push(ContentBlock::markdown(format!(
                "Interval source: Intervals.icu reference. Local detection unavailable because {reason}. Reference rows do not establish completed repetitions."
            )));
            append_upstream_reference(content, fetched, intervals);
        }
        SingleIntervalAnalysis::Unavailable(reason) => {
            content.push(ContentBlock::markdown(format!(
                "Interval Analysis\n  Interval detection unavailable: {reason}. No usable Intervals.icu reference rows."
            )));
        }
    }
}

/// Presentation for a locally detected session: dispatches on the
/// detected session kind and appends the upstream-fallback warning when
/// the upstream interval fetch failed.
pub(super) fn append_local_detection(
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
            append_observed_surges(content, fetched, detection);
        }
        interval_detection::SessionKind::InsufficientData => {
            append_insufficient_interval_header(content, rationale);
        }
    }

    content.push(ContentBlock::markdown(
        "Interval source: local stream detection.".to_string(),
    ));
    for note in detection.reasons.iter().skip(1) {
        content.push(ContentBlock::markdown(note.clone()));
    }

    if upstream_failed {
        append_upstream_fallback_warning(content);
    }
}

/// Structured-intervals session: header statistics plus an enriched
/// work/recovery segment report when metric streams are available.
pub(super) fn append_structured_session(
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
pub(super) fn append_fartlek_session(
    content: &mut Vec<ContentBlock>,
    fetched: &FetchedAnalysisData,
    detection: &IntervalDetectionResult,
    rationale: &str,
) {
    append_fartlek_interval_header(content, rationale);
    append_observed_surges(content, fetched, detection);
}

fn append_observed_surges(
    content: &mut Vec<ContentBlock>,
    fetched: &FetchedAnalysisData,
    detection: &IntervalDetectionResult,
) {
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
pub(super) fn append_upstream_reference(
    content: &mut Vec<ContentBlock>,
    fetched: &FetchedAnalysisData,
    intervals: &[Value],
) {
    // Legacy reference rows can summarize upstream array indices without an
    // elapsed axis. Only the enriched elapsed-time table requires alignment.
    let output_kind = preferred_interval_output_kind(intervals, fetched.streams.as_ref());
    let output_header = match output_kind {
        IntervalOutputKind::Power => "Avg Power",
        IntervalOutputKind::Pace => "Avg Pace",
    };

    let interval_rows =
        build_interval_analysis_rows(intervals, fetched.streams.as_ref(), output_kind);
    append_upstream_reference_section(content, output_header, interval_rows);

    if let Some(streams) = fetched.streams.as_ref().and_then(parse_metric_streams) {
        let presentation = sport_presentation(fetched.workout_detail.as_ref());
        let segment_windows = upstream_segment_windows(intervals, &streams.time_s);
        if !segment_windows.is_empty() {
            let (work, recovery): (Vec<_>, Vec<_>) = segment_windows
                .into_iter()
                .partition(|sw| sw.role == SegmentRole::Work);
            let efforts = enrich_segments(&streams, &work);
            let recoveries = enrich_segments(&streams, &recovery);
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
