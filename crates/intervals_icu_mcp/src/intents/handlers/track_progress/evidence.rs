use std::collections::HashMap;

use intervals_icu_client::ActivitySummary;
use serde_json::{Value, json};

use crate::domains::coach::AnalysisWindow;
use crate::engines::shared::parse_activity_date;

/// Bounded, explicitly qualified observations from named whole-session efforts.
pub(super) fn comparable_sessions(
    activities: &[ActivitySummary],
    details: &HashMap<String, Value>,
    window: &AnalysisWindow,
) -> Value {
    let middle = window.start_date + chrono::Duration::days(window.window_days() / 2);
    let mut earlier = Vec::new();
    let mut later = Vec::new();
    for activity in activities {
        let Some(date) = parse_activity_date(&activity.start_date_local) else {
            continue;
        };
        if date < window.start_date
            || date > window.end_date
            || activity
                .name
                .as_deref()
                .is_none_or(|name| name.trim().is_empty())
        {
            continue;
        }
        let Some(detail) = details.get(&activity.id) else {
            continue;
        };
        if detail["icu_ignore_time"] == true || detail["type"].as_str().is_none() {
            continue;
        }
        if date < middle {
            earlier.push((activity, detail));
        } else {
            later.push((activity, detail));
        }
    }
    earlier.sort_by(|(a, _), (b, _)| {
        a.start_date_local
            .cmp(&b.start_date_local)
            .then(a.id.cmp(&b.id))
    });
    later.sort_by(|(a, _), (b, _)| {
        b.start_date_local
            .cmp(&a.start_date_local)
            .then(a.id.cmp(&b.id))
    });
    let mut pairs = Vec::new();
    'later: for (recent, recent_data) in later.iter().take(100) {
        for (reference, reference_data) in earlier.iter().take(100) {
            if reference_data["type"] != recent_data["type"]
                || !reference
                    .name
                    .as_deref()
                    .unwrap_or_default()
                    .eq_ignore_ascii_case(recent.name.as_deref().unwrap_or_default())
            {
                continue;
            }
            let duration = |activity: &ActivitySummary, detail: &Value| {
                positive(detail, "moving_time")
                    .or(activity.moving_time.map(f64::from).filter(|n| *n > 0.0))
            };
            let Some((old_duration, new_duration)) =
                duration(reference, reference_data).zip(duration(recent, recent_data))
            else {
                continue;
            };
            let Some((old_hr, new_hr)) = positive(reference_data, "average_heartrate")
                .zip(positive(recent_data, "average_heartrate"))
            else {
                continue;
            };
            if (new_duration - old_duration).abs() / old_duration > 0.1
                || (new_hr - old_hr).abs() > 3.0
            {
                continue;
            }
            let rpe = reference_data["icu_rpe"]
                .as_f64()
                .zip(recent_data["icu_rpe"].as_f64());
            if rpe.is_some_and(|(old, new)| (new - old).abs() > 1.0) {
                continue;
            }
            let metric = [("average_watts", "W"), ("average_speed", "m/s")]
                .into_iter()
                .find_map(|(key, unit)| {
                    positive(reference_data, key)
                        .zip(positive(recent_data, key))
                        .map(|(old, new)| (key, unit, old, new))
                });
            let Some((metric, unit, old, new)) = metric else {
                continue;
            };
            pairs.push(json!({"earlier_id":reference.id,"later_id":recent.id,"sport":recent_data["type"],
                "earlier_local_start":reference.start_date_local,"later_local_start":recent.start_date_local,
                "metric":metric,"unit":unit,"earlier_value":old,"later_value":new,"change_pct":(new-old)/old*100.0,
                "earlier_hr_bpm":old_hr,"later_hr_bpm":new_hr,"rpe":rpe,
                "earlier_duration_s":old_duration,"later_duration_s":new_duration,
                "source":"recorded_whole_session_averages","purpose_match":"recorded_name"}));
            if pairs.len() == 3 {
                break 'later;
            }
            continue 'later;
        }
    }
    json!({"status":if pairs.is_empty(){"insufficient_data"}else{"observations"},"pairs":pairs,
        "method":"same_sport_and_recorded_name_duration_within_10pct_hr_within_3bpm_rpe_within_1_when_both_recorded",
        "candidate_limit_per_cohort":100,
        "limitations":["Whole-session averages include warm-up and recovery.","Terrain and weather are unverified.",
            "Threshold changes and the intended training phase are unverified.","Missing RPE remains unknown.",
            "These observations alone do not establish a performance plateau or its cause."]})
}

fn positive(value: &Value, key: &str) -> Option<f64> {
    value[key].as_f64().filter(|n| n.is_finite() && *n > 0.0)
}
