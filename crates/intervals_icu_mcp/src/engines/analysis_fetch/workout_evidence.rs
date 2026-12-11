use std::time::Duration;

use intervals_icu_client::IntervalsClient;
use serde::Serialize;
use serde_json::{Value, json};

const MAX_EXERCISES: usize = 15;
const MAX_SETS: usize = 40;
const MAX_REASONS: usize = 8;
const OPTIONAL_READ_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Serialize)]
pub(crate) struct WorkoutEvidence {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub strength: Option<StrengthEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub submax_test: Option<SubmaxEvidence>,
}

#[derive(Serialize)]
pub(crate) struct StrengthEvidence {
    pub exercises: Vec<Value>,
    pub truncated: bool,
}

#[derive(Serialize)]
pub(crate) struct SubmaxEvidence {
    pub status: SubmaxStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    baseline_tests: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<String>,
}

#[derive(Clone, Copy, Serialize)]
pub(crate) enum SubmaxStatus {
    #[serde(rename = "GREEN")]
    Green,
    #[serde(rename = "WITHIN_NOISE")]
    WithinNoise,
    #[serde(rename = "AMBER")]
    Amber,
    #[serde(rename = "RED")]
    Red,
    #[serde(rename = "INSUFFICIENT_DATA")]
    InsufficientData,
    #[serde(rename = "ignored")]
    Ignored,
    #[serde(rename = "unavailable")]
    Unavailable,
}

impl SubmaxStatus {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Green => "GREEN",
            Self::WithinNoise => "WITHIN_NOISE",
            Self::Amber => "AMBER",
            Self::Red => "RED",
            Self::InsufficientData => "INSUFFICIENT_DATA",
            Self::Ignored => "ignored",
            Self::Unavailable => "unavailable",
        }
    }

    fn from_upstream(status: &Value) -> Self {
        match status.as_str() {
            Some("GREEN") => Self::Green,
            Some("WITHIN_NOISE") => Self::WithinNoise,
            Some("AMBER") => Self::Amber,
            Some("RED") => Self::Red,
            Some("INSUFFICIENT_DATA") => Self::InsufficientData,
            _ => Self::Unavailable,
        }
    }
}

pub(crate) async fn fetch_workout_evidence(
    client: &dyn IntervalsClient,
    activity_id: &str,
    detail: &Value,
) -> Option<WorkoutEvidence> {
    let strength = strength_evidence(&detail["strength"]);
    let submax_test = submax_evidence(client, activity_id, &detail["submax_fatigue_test"]).await;
    (strength.is_some() || submax_test.is_some()).then_some(WorkoutEvidence {
        strength,
        submax_test,
    })
}

fn strength_evidence(raw: &Value) -> Option<StrengthEvidence> {
    let exercises = raw["exercises"].as_array()?;
    let mut remaining = MAX_SETS;
    let mut truncated = exercises.len() > MAX_EXERCISES;
    let exercises: Vec<_> = exercises
        .iter()
        .take(MAX_EXERCISES)
        .filter_map(|row| {
            let id = text(&row["id"], 100);
            let mut exercise =
                json!({"name": text(&row["name"], 160).or_else(|| id.clone())?, "sets": []});
            if let Some(id) = id {
                exercise["id"] = json!(id);
            }
            if let Some(measure) = text(&row["measure"], 32) {
                exercise["measure"] = json!(measure);
            }
            if let Some(per_side) = row["per_side"].as_bool() {
                exercise["per_side"] = json!(per_side);
            }
            if let Some(sets) = row["sets"].as_array() {
                truncated |= sets.len() > remaining;
                let sets: Vec<_> = sets
                    .iter()
                    .take(remaining)
                    .filter(|set| set.is_object())
                    .map(|set| {
                        let mut display = serde_json::Map::new();
                        if let Some(kind) = text(&set["type"], 32) {
                            display.insert("type".into(), json!(kind));
                        }
                        for field in ["kg", "reps", "reps_max", "seconds", "meters", "rpe"] {
                            if let Some(value) = set.get(field).filter(|v| v.is_number()) {
                                display.insert(field.into(), value.clone());
                            }
                        }
                        Value::Object(display)
                    })
                    .filter(|row| row.as_object().is_some_and(|fields| !fields.is_empty()))
                    .collect();
                remaining -= sets.len();
                exercise["sets"] = json!(sets);
            }
            Some(exercise)
        })
        .collect();
    (!exercises.is_empty()).then_some(StrengthEvidence {
        exercises,
        truncated,
    })
}

async fn submax_evidence(
    client: &dyn IntervalsClient,
    activity_id: &str,
    marker: &Value,
) -> Option<SubmaxEvidence> {
    if !matches!(marker["type"].as_str(), Some("POWER" | "PACE")) {
        return None;
    }
    if marker["ignore"] == true {
        return Some(SubmaxEvidence {
            status: SubmaxStatus::Ignored,
            baseline_tests: None,
            reasons: Vec::new(),
        });
    }
    let raw = match tokio::time::timeout(
        OPTIONAL_READ_TIMEOUT,
        client.get_submax_test_analysis(activity_id),
    )
    .await
    {
        Ok(Ok(value)) => value,
        _ => Value::Null,
    };
    let status = SubmaxStatus::from_upstream(&raw["status"]);
    let reasons = raw["reasons"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|reason| text(&reason["text"], 500))
        .take(MAX_REASONS)
        .collect();
    Some(SubmaxEvidence {
        status,
        baseline_tests: raw["baselineTests"].as_u64(),
        reasons,
    })
}

fn text(value: &Value, max_chars: usize) -> Option<String> {
    let trimmed = value.as_str()?.trim();
    (!trimmed.is_empty()).then(|| trimmed.chars().take(max_chars).collect())
}
