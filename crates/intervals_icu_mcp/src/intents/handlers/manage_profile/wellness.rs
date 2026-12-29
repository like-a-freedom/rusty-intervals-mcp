//! Athlete-supplied values only. Updating wellness never sets availability.
use super::*;
use crate::intents::idempotency::rejected_before_dispatch;
use serde_json::Map;

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct WellnessPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 4))]
    /// Reported fatigue.
    fatigue: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 4))]
    /// Reported muscle soreness.
    soreness: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 4))]
    /// Reported mood.
    mood: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 4))]
    /// Reported stress.
    stress: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 4))]
    /// Reported motivation.
    motivation: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1, max = 4))]
    /// Subjective sleep quality.
    sleep_quality: Option<u8>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schemars(range(max = 86400))]
    /// Sleep duration in seconds.
    sleep_secs: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    /// Athlete report, up to 2000 bytes.
    #[schemars(length(min = 1, max = 2000))]
    comments: Option<String>,
}

pub(super) fn validate(input: &Value) -> Result<(&str, &Map<String, Value>), IntentError> {
    let date = input["date"]
        .as_str()
        .ok_or_else(|| IntentError::validation("Use the athlete's local date (YYYY-MM-DD)"))?;
    if date.len() != 10 || chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_err() {
        return Err(IntentError::validation(
            "Use the athlete's local date (YYYY-MM-DD)",
        ));
    }
    let fields = input["wellness"]
        .as_object()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| IntentError::validation("Provide at least one wellness field"))?;
    for (field, v) in fields {
        let valid = match field.as_str() {
            "sleepSecs" => v.as_u64().is_some_and(|s| s <= 86400),
            "comments" => v
                .as_str()
                .is_some_and(|s| !s.trim().is_empty() && s.len() <= 2000),
            _ => v.as_u64().is_some_and(|score| (1..=4).contains(&score)),
        };
        if !valid {
            return Err(IntentError::validation(format!(
                "Invalid {field}. Report scores 1..4, sleepSecs 0..86400 or a short nonempty comment."
            )));
        }
    }
    Ok((date, fields))
}

pub(super) async fn update(
    input: &Value,
    client: &dyn IntervalsClient,
) -> Result<IntentOutput, IntentError> {
    let (date, fields) = validate(input)?;
    let previous = client
        .get_wellness_for_date(date)
        .await
        .map_err(|_| IntentError::api("Cannot check wellness before update"))
        .map_err(rejected_before_dispatch)?;
    if !previous.is_object() || previous.get("id").is_some_and(|d| d != date) {
        return Err(rejected_before_dispatch(IntentError::validation(
            "Cannot verify wellness date",
        )));
    }
    let before: Map<_, _> = fields
        .keys()
        .map(|k| (k.clone(), previous[k].clone()))
        .collect();
    let changes = json!({"date":date,"before":before,"after":fields});
    let mut preview = IntentOutput::markdown(format!(
        "Proposed changes to reported wellness for {date}: {}",
        input["wellness"]
    ));
    preview
        .metadata
        .extra
        .insert("changes".into(), changes.clone());
    if let Some(out) = crate::intents::preview::guard(input, &changes, preview)? {
        return Ok(out);
    }
    client
        .update_wellness(date, &input["wellness"])
        .await
        .map_err(|_| IntentError::api("Wellness write outcome unknown"))?;
    let saved = client.get_wellness_for_date(date).await.ok();
    let verified = saved
        .is_some_and(|row| row["id"] == date && fields.iter().all(|(k, v)| row.get(k) == Some(v)));
    let verification = if verified { "verified" } else { "unverified" };
    let mut out = IntentOutput::markdown(format!("Wellness for {date} accepted, {verification}."));
    out.metadata
        .extra
        .insert("verification".into(), json!(verification));
    out.metadata.extra.insert("changes".into(), changes);
    Ok(out)
}
