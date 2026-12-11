//! Segment reporting: provenance-labelled metric tables built from a
//! `SegmentSeriesReport`.

use super::*;

/// A renderable table for enriched segment metrics.
pub(crate) struct SegmentTable {
    pub title: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

fn work_table_title(provenance: SegmentProvenance) -> &'static str {
    match provenance {
        SegmentProvenance::LocalStructured => "Work intervals — Local structured detector",
        SegmentProvenance::LocalFartlek => "Observed surges — Local detector",
        SegmentProvenance::UpstreamIntervalsIcu => "Intervals — Intervals.icu upstream boundaries",
    }
}

/// Build segment metric tables from a report.
pub fn build_segment_tables(
    report: &SegmentSeriesReport,
    presentation: SportPresentation,
) -> Vec<SegmentTable> {
    let mut tables = Vec::new();

    // Efforts (work / surge) table
    let has_speed = report
        .efforts
        .iter()
        .any(|e| e.metrics.avg_speed_mps.is_some());
    let has_hr = report
        .efforts
        .iter()
        .any(|e| e.metrics.avg_hr_bpm.is_some());
    let has_power = report
        .efforts
        .iter()
        .any(|e| e.metrics.avg_power_w.is_some());

    let mut headers = vec![
        "#".to_string(),
        "Duration".to_string(),
        "Start".to_string(),
        "Distance".to_string(),
    ];

    if has_speed {
        match presentation {
            SportPresentation::Pace => {
                headers.push("Avg Pace".to_string());
                headers.push("Fastest P95".to_string());
                headers.push("Slowest P05".to_string());
            }
            SportPresentation::Speed => {
                headers.push("Avg Speed".to_string());
                headers.push("High P95".to_string());
                headers.push("Low P05".to_string());
            }
            SportPresentation::Unknown => {}
        }
    }
    if has_hr {
        headers.push("Avg HR".to_string());
        headers.push("Peak HR P95".to_string());
    }
    if has_power {
        headers.push("Avg Power".to_string());
        headers.push("Best 5s".to_string());
    }

    let rows: Vec<Vec<String>> = report
        .efforts
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let mut row = vec![
                (i + 1).to_string(),
                format_duration_compact(e.metrics.duration_s as i64),
                format_duration_compact(e.window.range.start as i64),
                format_distance(e.metrics.distance_m),
            ];
            if has_speed {
                match presentation {
                    SportPresentation::Pace => {
                        row.push(format_pace_or_na(e.metrics.avg_speed_mps));
                        row.push(format_pace_or_na(e.metrics.high_speed_p95_mps));
                        row.push(format_pace_or_na(e.metrics.low_speed_p05_mps));
                    }
                    SportPresentation::Speed => {
                        row.push(format_speed_kmh(e.metrics.avg_speed_mps));
                        row.push(format_speed_kmh(e.metrics.high_speed_p95_mps));
                        row.push(format_speed_kmh(e.metrics.low_speed_p05_mps));
                    }
                    SportPresentation::Unknown => {}
                }
            }
            if has_hr {
                row.push(format_optional(e.metrics.avg_hr_bpm, "bpm", 0));
                row.push(format_optional(e.metrics.peak_hr_p95_bpm, "bpm", 0));
            }
            if has_power {
                row.push(format_optional(e.metrics.avg_power_w, "W", 0));
                row.push(format_optional(e.metrics.best_5s_power_w, "W", 0));
            }
            row
        })
        .collect();

    if !rows.is_empty() {
        tables.push(SegmentTable {
            title: work_table_title(report.provenance).to_string(),
            headers,
            rows,
        });
    }

    // Recoveries table (compact)
    if !report.recoveries.is_empty() {
        let rec_headers = vec![
            "#".to_string(),
            "Start".to_string(),
            "Duration".to_string(),
            "Distance".to_string(),
        ];
        let mut rec_headers = rec_headers;
        let has_rec_speed = report
            .recoveries
            .iter()
            .any(|e| e.metrics.avg_speed_mps.is_some());
        let has_rec_power = report
            .recoveries
            .iter()
            .any(|e| e.metrics.avg_power_w.is_some());

        if has_rec_speed {
            match presentation {
                SportPresentation::Pace => rec_headers.push("Avg Pace".to_string()),
                SportPresentation::Speed => rec_headers.push("Avg Speed".to_string()),
                SportPresentation::Unknown => {}
            }
        }
        if has_rec_power {
            rec_headers.push("Avg Power".to_string());
        }

        let rec_rows: Vec<Vec<String>> = report
            .recoveries
            .iter()
            .enumerate()
            .map(|(i, e)| {
                let mut row = vec![
                    (i + 1).to_string(),
                    format_duration_compact(e.window.range.start as i64),
                    format_duration_compact(e.metrics.duration_s as i64),
                    format_distance(e.metrics.distance_m),
                ];
                if has_rec_speed {
                    match presentation {
                        SportPresentation::Pace => {
                            row.push(format_pace_or_na(e.metrics.avg_speed_mps));
                        }
                        SportPresentation::Speed => {
                            row.push(format_speed_kmh(e.metrics.avg_speed_mps));
                        }
                        SportPresentation::Unknown => {}
                    }
                }
                if has_rec_power {
                    row.push(format_optional(e.metrics.avg_power_w, "W", 0));
                }
                row
            })
            .collect();

        tables.push(SegmentTable {
            title: "Recoveries".to_string(),
            headers: rec_headers,
            rows: rec_rows,
        });
    }

    tables
}
