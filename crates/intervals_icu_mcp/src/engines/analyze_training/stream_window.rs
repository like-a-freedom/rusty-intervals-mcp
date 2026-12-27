use serde_json::Value;

use crate::domains::interval_detection::NormalizationConfig;
use crate::engines::metric_streams::parse_aligned_streams;

pub(crate) const ROW_LIMIT: usize = 200;
const MAX_GAP_EXAMPLES: usize = 10;

/// Half-open elapsed-time bounds for a single activity's recorded streams.
pub(crate) struct StreamWindow {
    pub(crate) start_s: f64,
    pub(crate) end_s: f64,
}

pub(crate) enum StreamWindowResult {
    FetchFailed,
    InvalidElapsedTime,
    Observed(WindowObservations),
}

pub(crate) struct WindowObservations {
    pub(crate) signals: Vec<Signal>,
    pub(crate) unavailable: Vec<(Signal, UnavailableSignal)>,
    pub(crate) rows: Vec<Vec<Option<f64>>>,
    pub(crate) source_rows: usize,
    pub(crate) recording_range: [f64; 2],
    pub(crate) gap_count: usize,
    pub(crate) gap_examples: Vec<[f64; 2]>,
}

#[derive(Clone, Copy)]
pub(crate) enum Signal {
    Speed,
    HeartRate,
    Power,
}

pub(crate) enum UnavailableSignal {
    Missing,
    Unaligned,
    NoValidSamples,
    NotInSampledRows,
}

impl StreamWindow {
    pub(crate) fn inspect(&self, payload: Option<&Value>) -> StreamWindowResult {
        let Some(payload) = payload else {
            return StreamWindowResult::FetchFailed;
        };
        let Some(streams) = parse_aligned_streams(payload, 1) else {
            return StreamWindowResult::InvalidElapsedTime;
        };

        let time = &streams.time_s;
        let start = time.partition_point(|time| *time < self.start_s);
        let end = time.partition_point(|time| *time < self.end_s);
        let source_rows = end - start;
        let returned_rows = source_rows.min(ROW_LIMIT);
        let indices: Vec<_> = (0..returned_rows)
            .map(|row| {
                // Pick the same indices for all channels, including both endpoints.
                start
                    + if returned_rows < source_rows {
                        row * (source_rows - 1) / (returned_rows - 1)
                    } else {
                        row
                    }
            })
            .collect();

        let mut signals = Vec::new();
        let mut unavailable = Vec::new();
        let mut values_by_column = Vec::new();
        for (signal, aliases, values) in [
            (
                Signal::Speed,
                ["velocity_smooth", "speed"],
                streams.speed_mps.as_deref(),
            ),
            (
                Signal::HeartRate,
                ["heartrate", "hr"],
                streams.heartrate_bpm.as_deref(),
            ),
            (
                Signal::Power,
                ["watts", "power"],
                streams.power_w.as_deref(),
            ),
        ] {
            let reason = match values {
                // Empty windows keep the recorded channel schema, but return no rows.
                Some(values)
                    if (source_rows == 0 && values.iter().any(|value| value.is_finite()))
                        || indices.iter().any(|&i| values[i].is_finite()) =>
                {
                    signals.push(signal);
                    // Keep the selected observations aligned, including nulls.
                    values_by_column.push(values);
                    continue;
                }
                Some(values) if values[start..end].iter().any(|value| value.is_finite()) => {
                    UnavailableSignal::NotInSampledRows
                }
                Some(_) => UnavailableSignal::NoValidSamples,
                None if aliases.iter().any(|key| payload.get(key).is_some()) => {
                    UnavailableSignal::Unaligned
                }
                None => UnavailableSignal::Missing,
            };
            unavailable.push((signal, reason));
        }

        let rows = indices
            .iter()
            .map(|&i| {
                std::iter::once(Some(time[i]))
                    .chain(values_by_column.iter().map(|values| {
                        let value = values[i];
                        value.is_finite().then_some(value)
                    }))
                    .collect()
            })
            .collect();

        // Include gaps crossing either boundary. Sampling must not create new gaps.
        let (gap_count, gap_examples) = recording_gaps(
            &time[start.saturating_sub(1)..(end + 1).min(time.len())],
            self.start_s,
            self.end_s,
        );

        StreamWindowResult::Observed(WindowObservations {
            signals,
            unavailable,
            rows,
            source_rows,
            recording_range: [time[0], time[time.len() - 1]],
            gap_count,
            gap_examples,
        })
    }
}

fn recording_gaps(time: &[f64], start_s: f64, end_s: f64) -> (usize, Vec<[f64; 2]>) {
    let tolerance = NormalizationConfig::default().gap_tolerance_s;
    let mut count = 0;
    let mut examples = Vec::new();
    for &[before, after] in time.array_windows::<2>() {
        if before < end_s && after > start_s && after - before > tolerance {
            count += 1;
            if examples.len() < MAX_GAP_EXAMPLES {
                examples.push([before, after]);
            }
        }
    }
    (count, examples)
}

/// Reuse the full source axis, including gaps outside the detected repetitions.
pub(crate) fn recording_summary(streams: &Value) -> Option<Value> {
    let time = crate::engines::metric_streams::parse_elapsed_time(streams, 2)?;
    let (count, examples) = recording_gaps(&time, 0.0, f64::INFINITY);
    Some(serde_json::json!({"timestamps":time.len(),"gap_count":count,"gap_examples_s":examples}))
}
