//! An explicit, separate side effect of marking a planned workout as done.
use super::*;
use chrono::NaiveDate;

pub(super) fn validate(input: &Value) -> Result<i32, IntentError> {
    let args = input
        .as_object()
        .ok_or_else(|| IntentError::validation("Expected arguments"))?;
    if args.keys().any(|key| {
        !matches!(
            key.as_str(),
            "mark_done_event_id"
                | "utc_offset_minutes"
                | "dry_run"
                | "preview_id"
                | "idempotency_token"
        )
    }) {
        return Err(IntentError::validation(
            "Do not combine manual completion with edits to a recorded activity.",
        ));
    }
    if input
        .get("utc_offset_minutes")
        .is_some_and(|v| !v.as_i64().is_some_and(|n| (-720..=840).contains(&n)))
    {
        return Err(IntentError::validation(
            "utc_offset_minutes must be -720 to 840.",
        ));
    }
    serde_json::from_value::<AnnotateActivityInput>(input.clone())
        .ok()
        .and_then(|v| v.mark_done_event_id)
        .filter(|id| *id > 0)
        .ok_or_else(|| {
            IntentError::validation("Use a positive mark_done_event_id and boolean dry_run.")
        })
}

pub(super) async fn complete(
    input: &Value,
    client: &dyn IntervalsClient,
) -> Result<IntentOutput, IntentError> {
    let id = validate(input)?;
    let event = client
        .get_event_details(&id.to_string())
        .await
        .map_err(|_| IntentError::api("Could not verify the calendar workout"))
        .map_err(rejected_before_dispatch)?;
    let offset =
        chrono::Duration::minutes(input["utc_offset_minutes"].as_i64().unwrap_or_default());
    let today = (chrono::Utc::now() + offset).date_naive();
    let day = event["start_date_local"]
        .as_str()
        .and_then(|s| s.get(..10))
        .and_then(|s| s.parse::<NaiveDate>().ok())
        .filter(|date| *date <= today)
        .ok_or_else(|| IntentError::validation("Only a completed workout can be marked done. For a different local day, supply utc_offset_minutes."))
        .map_err(rejected_before_dispatch)?;
    if event["category"] != "WORKOUT" || event["id"] != id || !event["paired_activity_id"].is_null()
    {
        return Err(rejected_before_dispatch(IntentError::validation(
            "Select an unpaired workout by its exact event ID.",
        )));
    }
    let rows = client
        .get_activity_rows(day, day, &["id", "type", "paired_event_id"])
        .await
        .map_err(|_| IntentError::api("Cannot rule out duplicate manual recording"))
        .map_err(rejected_before_dispatch)?;
    if rows.iter().any(|a| {
        a["paired_event_id"] == id
            || a["type"].is_null()
            || event["type"].is_null()
            || a["type"] == event["type"]
    }) {
        let mut blocked = IntentOutput::markdown(
            "A recording may already exist for this workout. Inspect the athlete's activities before proceeding.",
        );
        blocked.metadata.extra.insert("writes".into(), json!(0));
        blocked
            .metadata
            .extra
            .insert("status".into(), json!("possible_duplicate"));
        return Ok(blocked);
    }
    let mut out = IntentOutput::markdown(format!(
        "Create a manual recording for workout {id} on {day}. Confirm the athlete completed it without a device recording."
    ));
    out.metadata
        .extra
        .insert("would_create_manual_activity".into(), json!(true));
    out.metadata.extra.insert("workout".into(),json!({"event_id":id,"name":event["name"],"type":event["type"],"local_start":event["start_date_local"],"duration_s":event["moving_time"]}));
    out.metadata.extra.insert(
        "changes".into(),
        json!({"action":"create_manual_activity","workout":out.metadata.extra["workout"]}),
    );
    if let Some(preview) = crate::intents::preview::guard(input, &event, out)? {
        return Ok(preview);
    }
    let recorded = client
        .mark_event_done(id)
        .await
        .map_err(|_| IntentError::api("Manual recording outcome unknown"))?;
    let activity_id = recorded["id"]
        .as_str()
        .filter(|v| intervals_icu_client::utils::validate_single_activity_id(v).is_ok());
    let verified = if let Some(key) = activity_id {
        client
            .get_activity_details(key)
            .await
            .is_ok_and(|v| v["id"] == key && v["paired_event_id"] == id)
    } else {
        false
    };
    let status = if verified { "verified" } else { "unverified" };
    let mut out = IntentOutput::markdown(format!(
        "Manual activity accepted for workout {id}, link {status}. Do not repeat the write."
    ));
    out.metadata
        .extra
        .insert("verification".into(), json!(status));
    out.metadata
        .extra
        .insert("activity_id".into(), json!(activity_id));
    Ok(out)
}
