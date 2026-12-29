use intervals_icu_client::IntervalsClient;
use serde_json::{Value, json};
use std::collections::HashMap;

pub(super) async fn verify_deletions(
    client: &dyn IntervalsClient,
    ids: &[&str],
) -> crate::intents::OutputMetadata {
    let mut events = Vec::new();
    let mut mismatches = Vec::new();
    for id in ids {
        match client.get_event_details(id).await {
            Err(intervals_icu_client::IntervalsError::NotFound(_)) => {
                events.push(json!({"id":id,"verified":true,"deleted":true}))
            }
            Ok(_) => {
                events.push(json!({"id":id,"verified":false,"deleted":false}));
                mismatches.push(json!({"id":id,"reason":"event_still_present"}));
            }
            Err(_) => {
                events.push(json!({"id":id,"verified":false}));
                mismatches.push(json!({"id":id,"reason":"readback_unavailable"}));
            }
        }
    }
    // Every ID has one readback. Only a confirmed absence counts as a removal.
    crate::intents::OutputMetadata {
        events_deleted: Some((ids.len() - mismatches.len()) as u32),
        extra: HashMap::from([
            (
                "status".into(),
                json!(if mismatches.is_empty() {
                    "verified"
                } else {
                    "unverified"
                }),
            ),
            ("writes".into(), json!(ids.len())),
            ("events".into(), json!(events)),
            ("mismatches".into(), json!(mismatches)),
        ]),
        ..Default::default()
    }
}

pub(crate) async fn attach_verification(
    client: &dyn IntervalsClient,
    expected: &[Value],
    output: &mut crate::intents::IntentOutput,
) {
    output
        .metadata
        .extra
        .extend(verify_writes(client, expected).await);
    if output.metadata.extra.get("status").and_then(Value::as_str) != Some("verified") {
        output.content.insert(0, crate::content::ContentBlock::markdown("The write was accepted, but saved fields could not be fully verified. Inspect mismatches before further changes."));
        output.suggestions = vec!["Reconcile the affected calendar event IDs before retrying or making dependent changes.".into()];
    }
}

/// Verify only the fields promised by the accepted calendar writes.
pub(crate) async fn verify_writes(
    client: &dyn IntervalsClient,
    expected: &[Value],
) -> HashMap<String, Value> {
    let mut events = Vec::new();
    let mut mismatches = Vec::new();
    for wanted in expected {
        let Some(id) = wanted
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty())
        else {
            mismatches.push(json!({"reason":"missing_created_event_id"}));
            continue;
        };
        match client.get_event_details(id).await {
            Ok(actual) => {
                let mut fields = Vec::new();
                let actual_id = actual.get("id").and_then(|value| {
                    value
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| value.as_i64().map(|number| number.to_string()))
                });
                if actual_id.as_deref() != Some(id) {
                    fields.push("id".into());
                }
                if let Some(wanted) = wanted.as_object() {
                    for (field, value) in wanted {
                        if field == "id" {
                            continue;
                        }
                        let matches = if field == "start_date_local" {
                            value
                                .as_str()
                                .and_then(crate::domains::events::normalize_event_start)
                                == actual
                                    .get(field)
                                    .and_then(Value::as_str)
                                    .and_then(crate::domains::events::normalize_event_start)
                        } else if field == "distance" {
                            value.as_f64() == actual.get(field).and_then(Value::as_f64)
                        } else {
                            value == actual.get(field).unwrap_or(&Value::Null)
                        };
                        if !matches {
                            fields.push(field.clone());
                        }
                    }
                }
                let steps = &actual["workout_doc"]["steps"];
                let comparison = compare_steps(wanted, steps);
                if comparison == "mismatch" {
                    fields.push("workout_doc.steps".into());
                }
                if !fields.is_empty() {
                    mismatches.push(json!({"id":id,"fields":fields,"reason":"readback_mismatch"}));
                }
                let mut projected = serde_json::Map::new();
                for field in [
                    "id",
                    "start_date_local",
                    "name",
                    "category",
                    "type",
                    "indoor",
                    "distance",
                    "moving_time",
                    "description",
                ] {
                    if wanted.get(field).is_some()
                        && let Some(value) = actual.get(field)
                    {
                        projected.insert(field.into(), value.clone());
                    }
                }
                let mut parsed_steps = actual
                    .get("workout_doc")
                    .and_then(|doc| doc.get("steps"))
                    .map(|steps| json!({"availability":"available","steps":bounded_steps(steps,0)}))
                    .unwrap_or_else(|| json!({"availability":"unavailable"}));
                parsed_steps["comparison"] = json!(comparison);
                events.push(json!({"id":id,"verified":fields.is_empty(),"actual":projected,"parsed_workout_steps":parsed_steps}));
            }
            Err(_) => {
                mismatches.push(json!({"id":id,"reason":"readback_unavailable"}));
                events.push(json!({"id":id,"verified":false}));
            }
        }
    }
    HashMap::from([
        (
            "status".into(),
            json!(if mismatches.is_empty() {
                "verified"
            } else {
                "unverified"
            }),
        ),
        ("writes".into(), json!(expected.len())),
        ("events".into(), json!(events)),
        ("mismatches".into(), json!(mismatches)),
        ("verification_scope".into(), json!("calendar_fields")),
    ])
}

fn bounded_steps(value: &Value, depth: usize) -> Value {
    if depth > 8 {
        return Value::Null;
    }
    match value {
        Value::Array(values) => Value::Array(
            values
                .iter()
                .take(64)
                .map(|value| bounded_steps(value, depth + 1))
                .collect(),
        ),
        Value::Object(fields) => Value::Object(
            fields
                .iter()
                .filter(|(key, _)| {
                    matches!(
                        key.as_str(),
                        "steps"
                            | "reps"
                            | "duration"
                            | "distance"
                            | "power"
                            | "hr"
                            | "pace"
                            | "units"
                            | "value"
                            | "start"
                            | "end"
                            | "ramp"
                            | "cadence"
                    )
                })
                .map(|(key, value)| (key.clone(), bounded_steps(value, depth + 1)))
                .collect(),
        ),
        Value::String(value) => Value::String(value.chars().take(64).collect()),
        value => value.clone(),
    }
}

fn compare_steps(wanted: &Value, steps: &Value) -> &'static str {
    if wanted["category"] == "WORKOUT"
        && steps.as_array().is_some_and(Vec::is_empty)
        && wanted["description"]
            .as_str()
            .is_some_and(crate::domains::workout_validator::has_workout_step)
    {
        return "mismatch";
    }
    let Some(expected) = wanted["description"]
        .as_str()
        .and_then(crate::domains::workout_validator::ftp_steps)
    else {
        return "unknown";
    };
    let mut actual = Vec::new();
    if expand_steps(steps, &mut actual, 0).is_none() {
        return "unknown";
    }
    if expected.len() != actual.len()
        || expected
            .iter()
            .zip(actual)
            .any(|(&(secs, pct), (s, p))| f64::from(secs) != s || (pct - p).abs() > 1e-6)
    {
        "mismatch"
    } else {
        "matched"
    }
}

fn expand_steps(steps: &Value, out: &mut Vec<(f64, f64)>, depth: u8) -> Option<()> {
    let list = steps.as_array()?;
    if depth > 4 || list.len() > 256 || list.is_empty() {
        return None;
    }
    for step in list {
        let n = match step.get("reps") {
            None => 1,
            Some(v) => v.as_u64()?,
        };
        if !(1..=256).contains(&n) {
            return None;
        }
        for _ in 0..n {
            if out.len() >= 256 {
                return None;
            }
            if let Some(children) = step.get("steps").filter(|v| !v.is_null()) {
                expand_steps(children, out, depth + 1)?;
            } else {
                let power = &step["power"];
                if !power["units"].as_str()?.eq_ignore_ascii_case("%ftp")
                    || power["ramp"] == true
                    || !power["start"].is_null()
                    || !power["end"].is_null()
                {
                    return None;
                }
                out.push((step["duration"].as_f64()?, power["value"].as_f64()?));
            }
        }
    }
    Some(())
}
