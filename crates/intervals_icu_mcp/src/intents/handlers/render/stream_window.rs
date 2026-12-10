use chrono::NaiveDate;
use intervals_icu_client::ActivitySummary;
use serde_json::{Value, json};

use crate::engines::analyze_training::stream_window::{
    ROW_LIMIT, Signal, StreamWindow, StreamWindowResult, UnavailableSignal, WindowObservations,
};
use crate::intents::{IntentOutput, OutputMetadata};

pub(in crate::intents::handlers) fn render(
    activity: &ActivitySummary,
    date: NaiveDate,
    bounds: StreamWindow,
    result: StreamWindowResult,
) -> IntentOutput {
    let mut data = json!({
        "activity_id": activity.id,
        "activity_name": activity.name.as_deref().unwrap_or("Workout"),
        "date": date.to_string(),
        "bounds": {"start_s": bounds.start_s, "end_s": bounds.end_s},
    });

    let (summary, next_actions) = match result {
        StreamWindowResult::Observed(observations) => {
            render_observations(&mut data, bounds, observations)
        }
        StreamWindowResult::FetchFailed => unavailable(
            &mut data,
            "Activity streams could not be loaded.",
            "Retry the same analyze_training call to request the stream window again.",
        ),
        StreamWindowResult::InvalidElapsedTime => unavailable(
            &mut data,
            "Recorded elapsed timestamps are missing or invalid. No observations can be aligned.",
            "Use analyze_training with analysis_type 'summary' for workout totals without aligned samples.",
        ),
    };
    let mut metadata = OutputMetadata::default();
    metadata.extra.insert("stream_window".into(), data);
    IntentOutput::markdown(summary)
        .with_metadata(metadata)
        .with_next_actions(next_actions)
}

fn render_observations(
    data: &mut Value,
    bounds: StreamWindow,
    observations: WindowObservations,
) -> (String, Vec<String>) {
    let WindowObservations {
        signals,
        unavailable,
        rows,
        source_rows,
        recording_range,
        gap_count,
        gap_examples,
    } = observations;
    let returned_rows = rows.len();
    let sampled = returned_rows < source_rows;
    let mut columns = vec!["elapsed_s"];
    let mut units = json!({"elapsed_s": "s"});
    for signal in &signals {
        let (name, unit) = describe(*signal);
        columns.push(name);
        units[name] = json!(unit);
    }

    let mut unavailable_signals = json!({});
    let mut omitted_channels = Vec::new();
    for (signal, reason) in unavailable {
        let (name, _) = describe(signal);
        unavailable_signals[name] = json!(match reason {
            UnavailableSignal::Missing => "missing",
            UnavailableSignal::Unaligned => "unaligned",
            UnavailableSignal::NoValidSamples => "no_valid_samples",
            UnavailableSignal::NotInSampledRows => {
                omitted_channels.push(name);
                "not_in_sampled_rows"
            }
        });
    }

    data["status"] = json!(if source_rows == 0 {
        "empty"
    } else if signals.is_empty() {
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
        let [first, last] = recording_range;
        vec![format!(
            "No timestamps in this window. To inspect a different span, retry analyze_training with bounds that include recorded times between {first} and {last} s."
        )]
    } else {
        Vec::new()
    };

    let mut summary = format!(
        "Elapsed stream window [{}, {}) s. Returned {returned_rows} of {source_rows} recorded timestamps.",
        bounds.start_s, bounds.end_s
    );
    if sampled {
        summary.push_str(
            " Rows were sampled across the window, including the first and last observations.",
        );
    }
    if !omitted_channels.is_empty() {
        summary.push_str(&format!(
            " Valid observations for {} were omitted by sampling.",
            omitted_channels.join(", ")
        ));
    } else if source_rows > 0 && signals.is_empty() {
        summary.push_str(" No usable signal measurements in this window.");
    }
    if source_rows > 0 && !signals.is_empty() {
        summary.push_str(" A null sample has no usable measurement. Speed is recorded speed, not a treadmill setting.");
    }
    (summary, next_actions)
}

fn describe(signal: Signal) -> (&'static str, &'static str) {
    match signal {
        Signal::Speed => ("speed", "m/s"),
        Signal::HeartRate => ("heartrate", "bpm"),
        Signal::Power => ("power", "W"),
    }
}

fn unavailable(data: &mut Value, summary: &str, action: &str) -> (String, Vec<String>) {
    data["status"] = json!("unavailable");
    data["reason"] = json!(summary);
    (summary.into(), vec![action.into()])
}
