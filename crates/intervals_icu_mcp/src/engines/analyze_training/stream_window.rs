use chrono::NaiveDate;
use intervals_icu_client::{ActivitySummary, IntervalsClient};
use serde_json::{Value, json};

use crate::content::IntentError;
use crate::domains::interval_detection::NormalizationConfig;
use crate::engines::analysis_fetch::normalize_streams_payload;
use crate::engines::metric_streams::parse_aligned_streams;

const ROW_LIMIT: usize = 200;
const MAX_GAP_EXAMPLES: usize = 10;

/// Half-open elapsed-time bounds for a single activity's recorded streams.
pub(crate) struct StreamWindow {
    start_s: f64,
    end_s: f64,
}

/// Window observations and their result-specific interpretation.
pub(crate) struct StreamWindowReport {
    pub(crate) data: Value,
    pub(crate) summary: String,
    pub(crate) next_actions: Vec<String>,
}

impl StreamWindow {
    pub(crate) fn from_input(
        input: &Value,
        target_type: &str,
    ) -> Result<Option<Self>, IntentError> {
        let start = input.get("stream_start_s");
        let end = input.get("stream_end_s");
        if start.is_none() && end.is_none() {
            return Ok(None);
        }
        if target_type != "single"
            || input.get("analysis_type").and_then(Value::as_str) != Some("streams")
        {
            return Err(IntentError::validation(
                "Use stream_start_s and stream_end_s only with target_type 'single' and analysis_type 'streams', or omit both window bounds.",
            ));
        }
        let bound = |value: Option<&Value>, name: &str| {
            value
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite() && *value >= 0.0)
                .ok_or_else(|| {
                    IntentError::validation(format!(
                        "Set {name} to nonnegative elapsed seconds from activity start. Supply both stream_start_s and stream_end_s."
                    ))
                })
        };
        let start_s = bound(start, "stream_start_s")?;
        let end_s = bound(end, "stream_end_s")?;
        if end_s <= start_s {
            return Err(IntentError::validation(
                "Set stream_end_s (exclusive) greater than stream_start_s (inclusive).",
            ));
        }
        Ok(Some(Self { start_s, end_s }))
    }

    pub(crate) async fn read(
        &self,
        client: &dyn IntervalsClient,
        activity: &ActivitySummary,
        date: NaiveDate,
    ) -> StreamWindowReport {
        let data = json!({
            "activity_id": activity.id,
            "activity_name": activity.name.as_deref().unwrap_or("Workout"),
            "date": date.to_string(),
            "bounds": {"start_s": self.start_s, "end_s": self.end_s},
        });
        let payload = match client.get_activity_streams(&activity.id, None).await {
            Ok(payload) => normalize_streams_payload(payload),
            Err(error) => {
                tracing::debug!(activity_id = %activity.id, %error, "Activity streams unavailable for window");
                return unavailable(
                    data,
                    "Activity streams could not be loaded.",
                    "Retry the same analyze_training call to request the stream window again.",
                );
            }
        };
        let Some(streams) =
            parse_aligned_streams(&payload, 1).filter(|streams| streams.time_s[0] >= 0.0)
        else {
            return unavailable(
                data,
                "Recorded elapsed timestamps are missing or invalid. No observations can be aligned.",
                "Use analyze_training with analysis_type 'summary' for workout totals without aligned samples.",
            );
        };

        let start = streams.time_s.partition_point(|time| *time < self.start_s);
        let end = streams.time_s.partition_point(|time| *time < self.end_s);
        let source_rows = end - start;
        let returned_rows = source_rows.min(ROW_LIMIT);
        let sampled = returned_rows < source_rows;
        let mut columns = vec!["elapsed_s"];
        let mut units = json!({"elapsed_s": "s"});
        let mut signals = vec![streams.time_s.as_slice()];
        let mut unavailable_signals = json!({});
        for (name, unit, aliases, values) in [
            (
                "speed",
                "m/s",
                ["velocity_smooth", "speed"],
                &streams.speed_mps,
            ),
            (
                "heartrate",
                "bpm",
                ["heartrate", "hr"],
                &streams.heartrate_bpm,
            ),
            ("power", "W", ["watts", "power"], &streams.power_w),
        ] {
            match values {
                Some(values) if values.iter().any(|value| value.is_finite()) => {
                    columns.push(name);
                    units[name] = json!(unit);
                    signals.push(values);
                }
                Some(_) => unavailable_signals[name] = json!("no_valid_samples"),
                None if aliases.iter().any(|key| payload.get(key).is_some()) => {
                    unavailable_signals[name] = json!("unaligned");
                }
                None => unavailable_signals[name] = json!("missing"),
            }
        }
        let rows: Vec<Vec<Option<f64>>> = (0..returned_rows)
            .map(|row| {
                // Select one index for all signals, including the first and last
                // observations, rather than truncating to the first 200.
                let i = start
                    + if sampled {
                        row * (source_rows - 1) / (returned_rows - 1)
                    } else {
                        row
                    };
                signals
                    .iter()
                    .map(|values| {
                        let value = values[i];
                        value.is_finite().then_some(value)
                    })
                    .collect()
            })
            .collect();

        let gap_tolerance = NormalizationConfig::default().gap_tolerance_s;
        // Check the source axis before sampling so skipped rows cannot create a
        // false recording gap. Include gaps that cross either window boundary.
        let mut gap_count = 0;
        let mut gap_examples = Vec::new();
        for &[before, after] in streams.time_s
            [start.saturating_sub(1)..(end + 1).min(streams.time_s.len())]
            .array_windows::<2>()
        {
            if before < self.end_s && after > self.start_s && after - before > gap_tolerance {
                gap_count += 1;
                if gap_examples.len() < MAX_GAP_EXAMPLES {
                    gap_examples.push([before, after]);
                }
            }
        }

        let mut data = data;
        data["status"] = json!(if source_rows == 0 {
            "empty"
        } else if signals.len() == 1 {
            "partial"
        } else {
            "success"
        });
        data["columns"] = json!(columns);
        data["units"] = units;
        data["rows"] = json!(rows);
        data["source_rows"] = json!(source_rows);
        data["returned_rows"] = json!(returned_rows);
        data["sampled"] = json!(sampled);
        data["unavailable_signals"] = unavailable_signals;
        data["gap_count"] = json!(gap_count);
        if gap_count > 0 {
            data["gap_examples"] = json!(gap_examples);
        }
        let next_actions = if sampled {
            vec![format!(
                "For full resolution, retry analyze_training with a narrower stream_start_s and stream_end_s range containing at most {ROW_LIMIT} recorded timestamps."
            )]
        } else if source_rows == 0 {
            let first = streams.time_s[0];
            let last = streams.time_s[streams.time_s.len() - 1];
            vec![format!(
                "No timestamps in this window. To inspect a different span, retry analyze_training with bounds that include recorded times between {first} and {last} s."
            )]
        } else {
            Vec::new()
        };
        let sampling_note = if sampled {
            " Rows were sampled across the window, including the first and last observations."
        } else {
            ""
        };
        StreamWindowReport {
            data,
            summary: format!(
                "Elapsed stream window [{}, {}) s. Returned {returned_rows} of {source_rows} recorded timestamps.{sampling_note} A null sample has no usable measurement. Speed is recorded speed, not a treadmill setting.",
                self.start_s, self.end_s
            ),
            next_actions,
        }
    }
}

fn unavailable(mut data: Value, summary: &str, action: &str) -> StreamWindowReport {
    data["status"] = json!("unavailable");
    data["reason"] = json!(summary);
    StreamWindowReport {
        data,
        summary: summary.into(),
        next_actions: vec![action.into()],
    }
}
