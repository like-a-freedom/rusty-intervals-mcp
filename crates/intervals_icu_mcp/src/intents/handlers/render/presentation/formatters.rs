//! Scalar formatting helpers shared by row builders and section renderers.
//!
//! Every function here is pure: input in, `String` out, `NA` for absent values.

use super::*;

pub fn format_duration_hhmm(seconds: i64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;

    // For durations >= 1 hour, show H:MM:SS format for clarity
    // For durations < 1 hour, show M:SS format
    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

pub fn format_duration_compact(seconds: i64) -> String {
    let hours = seconds / 3600;
    let minutes = (seconds % 3600) / 60;
    let secs = seconds % 60;

    if hours > 0 {
        format!("{hours}:{minutes:02}:{secs:02}")
    } else {
        format!("{minutes}:{secs:02}")
    }
}

pub fn format_histogram_number(value: f64) -> String {
    if (value - value.round()).abs() < 1e-6 {
        format!("{:.0}", value)
    } else {
        format!("{value:.2}")
    }
}

pub fn format_best_effort_duration(secs: i64) -> String {
    if secs < 60 {
        format!("{}s", secs)
    } else if secs < 3600 {
        format!("{}:{:02}", secs / 60, secs % 60)
    } else {
        format!("{}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
    }
}

pub fn format_best_effort_average(
    best_efforts: &Value,
    effort: &serde_json::Map<String, Value>,
) -> Option<String> {
    // Priority 1: Power (if available)
    if let Some(power) = effort.get("watts").and_then(Value::as_f64) {
        return Some(format!("{power:.0} W"));
    }

    // Priority 2: Pace/Speed from average field with stream type detection
    let average = effort
        .get("average")
        .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
        .or_else(|| {
            effort
                .get("value")
                .and_then(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
        });

    if let Some(avg) = average {
        let stream = best_efforts.get("stream").and_then(Value::as_str);
        match stream {
            Some("watts" | "power") => return Some(format!("{avg:.1} W")),
            Some("speed" | "velocity" | "pace") if avg > 0.0 => {
                // Speed in m/s, convert to pace per km
                let secs_per_km = (1000.0 / avg).round() as i64;
                return Some(format!("{}:{:02} /km", secs_per_km / 60, secs_per_km % 60));
            }
            _ => {}
        }
    }

    // Priority 3: Check for speed/pace directly in effort object
    if let Some(speed) = effort
        .get("speed")
        .or_else(|| effort.get("velocity"))
        .and_then(Value::as_f64)
        && speed > 0.0
    {
        let secs_per_km = (1000.0 / speed).round() as i64;
        return Some(format!("{}:{:02} /km", secs_per_km / 60, secs_per_km % 60));
    }

    // Priority 4: Heart rate (fallback)
    if let Some(hr) = effort.get("heartrate").and_then(Value::as_f64) {
        return Some(format!("{hr:.0} bpm"));
    }

    // Priority 5: Generic average value
    average.map(|avg| format!("{avg:.2}"))
}

pub(super) fn format_optional(value: Option<f64>, unit: &str, decimals: usize) -> String {
    value
        .map(|v| format!("{v:.decimals$} {unit}"))
        .unwrap_or_else(|| NA.to_string())
}

pub(super) fn format_speed_kmh(speed_mps: Option<f64>) -> String {
    speed_mps
        .map(|s| format!("{:.1} km/h", s * 3.6))
        .unwrap_or_else(|| NA.to_string())
}

pub(super) fn format_distance(distance_m: Option<f64>) -> String {
    distance_m
        .map(|d| {
            if d >= 1000.0 {
                format!("{:.2} km", d / 1000.0)
            } else {
                format!("{:.0} m", d)
            }
        })
        .unwrap_or_else(|| NA.to_string())
}

pub(super) fn format_pace_or_na(speed_mps: Option<f64>) -> String {
    speed_mps
        .and_then(format_pace_from_speed)
        .unwrap_or_else(|| NA.to_string())
}
