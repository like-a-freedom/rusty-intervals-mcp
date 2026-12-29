use crate::engines::fitness_context::FitnessContext;
use crate::intents::{ContentBlock, IdempotencyCache, IntentError, IntentHandler, IntentOutput};
use async_trait::async_trait;
use chrono::Utc;
use intervals_icu_client::IntervalsClient;
use serde_json::{Value, json};
/// Manage Profile Intent Handler
///
/// Manages athlete profile, zones, and thresholds.
use std::sync::Arc;

mod context;
mod operation_status;
mod sections;
mod wellness;

use sections::{
    ThresholdUpdateView, get_number, render_metrics, render_overview, render_threshold_update,
    render_thresholds, render_zones, sport_settings_entries,
};
#[cfg(test)]
use sections::{
    format_hr_zone_ranges, format_threshold_pace, primary_sport_setting, sport_display_name,
};

pub struct ManageProfileHandler;

struct ThresholdUpdate<'a> {
    new_aet_hr: i64,
    new_lt_hr: i64,
    source: &'a str,
    apply: bool,
}

impl<'a> ThresholdUpdate<'a> {
    fn parse(input: &'a Value) -> Result<Self, IntentError> {
        input
            .get("idempotency_token")
            .and_then(Value::as_str)
            .filter(|token| !token.trim().is_empty())
            .ok_or_else(|| IntentError::validation("Missing required field: idempotency_token"))?;
        let heart_rate = |name| {
            input
                .get(name)
                .and_then(Value::as_i64)
                .filter(|value| *value > 0)
                .ok_or_else(|| {
                    IntentError::validation(format!("{name} must be a positive integer in bpm"))
                })
        };
        let source = match input.get("thresholds_source") {
            None => "manual",
            Some(value) => value
                .as_str()
                .filter(|source| matches!(*source, "manual" | "lab_test"))
                .ok_or_else(|| {
                    IntentError::validation("thresholds_source must be manual or lab_test")
                })?,
        };
        let apply = match input.get("apply_to_activities") {
            None => {
                return Err(IntentError::validation(
                    "Explicitly select apply_to_activities true or false.",
                ));
            }
            Some(value) => value.as_bool().ok_or_else(|| {
                IntentError::validation("apply_to_activities must be true or false")
            })?,
        };
        Ok(Self {
            new_aet_hr: heart_rate("new_aet_hr")?,
            new_lt_hr: heart_rate("new_lt_hr")?,
            source,
            apply,
        })
    }
}

impl ManageProfileHandler {
    pub fn new() -> Self {
        Self
    }

    pub(crate) fn validate_before_write(input: &Value) -> Result<(), IntentError> {
        let input = decode_profile(input.clone())?;
        if input["action"] == "update_wellness" {
            wellness::validate(&input)?;
            if input["preview_id"]
                .as_str()
                .is_none_or(|v| v.trim().is_empty())
            {
                return Err(IntentError::validation(
                    "Preview wellness with dry_run=true first and confirm with preview_id and the same key.",
                ));
            }
            return Ok(());
        }
        ThresholdUpdate::parse(&input).map(|_| ())
    }
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ManageProfileAction {
    Get,
    UpdateThresholds,
    UpdateWellness,
    // Active goals, availability and upcoming calendar constraints on the given date.
    CoachingContext,
    // Inspect a retained journal entry using the original idempotency_token. Never retries it.
    OperationStatus,
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ThresholdSourceInput {
    Manual,
    LabTest,
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ManageProfileInput {
    /// Add 4 weeks by sport, recovery, thresholds and bookings to coaching_context.
    #[serde(skip_serializing_if = "Option::is_none")]
    planning: Option<bool>,
    /// Read, inspect an operation or update athlete data.
    action: ManageProfileAction,
    /// overview, zones, thresholds, metrics
    #[serde(skip_serializing_if = "Option::is_none")]
    sections: Option<Vec<String>>,
    /// Local day for update_wellness or coaching_context.
    #[serde(skip_serializing_if = "Option::is_none")]
    date: Option<String>,
    /// Only reported fields. Scores 1..4, sleepSecs in seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    wellness: Option<wellness::WellnessPatch>,
    /// e.g. Ride. Select one setting.
    #[serde(skip_serializing_if = "Option::is_none")]
    sport_type: Option<String>,
    /// Settings ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    sport_settings_id: Option<i64>,
    /// Preview only.
    #[serde(default)]
    dry_run: bool,
    /// Bound receipt.
    #[serde(skip_serializing_if = "Option::is_none")]
    preview_id: Option<String>,
    /// New AeT HR (bpm) for update_thresholds
    #[schemars(range(min = 1))]
    #[serde(skip_serializing_if = "Option::is_none")]
    new_aet_hr: Option<u32>,
    /// New LT HR (bpm) for update_thresholds
    #[schemars(range(min = 1))]
    #[serde(skip_serializing_if = "Option::is_none")]
    new_lt_hr: Option<u32>,
    /// Threshold source
    #[serde(skip_serializing_if = "Option::is_none")]
    thresholds_source: Option<ThresholdSourceInput>,
    /// Apply to historical activities. If unavailable, the request makes no changes. Set false to request a threshold-only update.
    #[serde(skip_serializing_if = "Option::is_none")]
    apply_to_activities: Option<bool>,
    /// Idempotency token (required for update)
    #[serde(skip_serializing_if = "Option::is_none")]
    idempotency_token: Option<String>,
}

fn decode_profile(input: Value) -> Result<Value, IntentError> {
    // Check the raw names before deserialization can discard a misspelled history policy.
    if input["action"] == "update_thresholds" {
        let mut errors = Vec::new();
        if let Some(fields) = input.as_object() {
            for field in fields.keys() {
                if !matches!(
                    field.as_str(),
                    "action"
                        | "new_aet_hr"
                        | "new_lt_hr"
                        | "sport_type"
                        | "sport_settings_id"
                        | "thresholds_source"
                        | "apply_to_activities"
                        | "dry_run"
                        | "preview_id"
                        | "idempotency_token"
                ) {
                    errors.push(format!("unknown field {field:?}"));
                }
            }
        }
        for field in ["new_aet_hr", "new_lt_hr"] {
            if !input[field]
                .as_u64()
                .is_some_and(|v| v > 0 && u32::try_from(v).is_ok())
            {
                errors.push(format!("{field} must be a positive integer in bpm"));
            }
        }
        if !input["apply_to_activities"].is_boolean() {
            errors.push("explicitly set apply_to_activities to true or false".into());
        }
        if input["idempotency_token"]
            .as_str()
            .is_none_or(|t| t.trim().is_empty())
        {
            errors.push("Idempotency token required: idempotency_token".into());
        }
        if !errors.is_empty() {
            return Err(IntentError::validation(format!(
                "{}. Select sport_type or sport_settings_id. Use dry_run=true first.",
                errors.join(". ")
            )));
        }
    }
    crate::intents::schema::decode_input::<ManageProfileInput>(input)
}

#[async_trait]
impl IntentHandler for ManageProfileHandler {
    fn name(&self) -> &'static str {
        "manage_profile"
    }

    fn title(&self) -> &'static str {
        "Manage Athlete Profile & Thresholds"
    }

    fn annotations(&self) -> crate::intents::ToolAnnotationsSpec {
        crate::intents::ToolAnnotationsSpec::destructive_open_world()
    }

    fn description(&self) -> &'static str {
        "Manages athlete profile. Actions: get (zones, metrics), coaching_context(date, planning=true for blocks), update_wellness, update_thresholds. After a lost write response start with operation_status(idempotency_token), then run read_checks directly. Threshold example: sport_type=Ride, new_aet_hr=155, new_lt_hr=175, apply_to_activities=false, dry_run=true, idempotency_token. Show old and new bpm, source and history option. Stop for athlete approval before apply. Read skill://intervals-manage-profile/references/thresholds.md before changes."
    }

    fn input_schema(&self) -> Value {
        let mut schema = crate::intents::schema::typed_input_schema::<ManageProfileInput>();
        schema["properties"]["wellness"]["minProperties"] = json!(1);
        schema["allOf"] = json!([
            {"if":{"properties":{"action":{"const":"update_thresholds"}}},"then":{"required":["new_aet_hr","new_lt_hr","apply_to_activities","idempotency_token"]}},
            {"if":{"properties":{"action":{"const":"update_wellness"}}},"then":{"required":["date","wellness","idempotency_token"]}},
            {"if":{"properties":{"action":{"const":"operation_status"}}},"then":{"required":["idempotency_token"]}},
            {"if":{"properties":{"action":{"const":"coaching_context"}}},"then":{"required":["date"]}}
        ]);
        schema
    }

    async fn execute(
        &self,
        input: Value,
        client: Arc<dyn IntervalsClient>,
        _cache: Option<&IdempotencyCache>,
    ) -> Result<IntentOutput, IntentError> {
        let input = decode_profile(input)?;
        let action = input
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| IntentError::validation("Missing required field: action"))?;

        match action {
            "update_wellness" => wellness::update(&input, client.as_ref()).await,
            "coaching_context" => context::read(&input, client.as_ref()).await,
            "get" => self.get_profile(&input, client.as_ref()).await,
            "update_thresholds" => self.update_thresholds(&input, client.as_ref()).await,
            _ => Err(IntentError::validation(format!(
                "Invalid action: {}. Must be 'get' or 'update_thresholds'",
                action
            ))),
        }
    }

    fn is_preview(&self, input: &Value) -> bool {
        input["dry_run"] == true
    }
    fn requires_idempotency_token(&self) -> bool {
        false
    }

    fn requires_idempotency_for(&self, input: &Value) -> bool {
        matches!(
            input["action"].as_str(),
            Some("update_thresholds" | "update_wellness")
        )
    }

    fn validate_before_write(&self, input: &Value) -> Result<(), IntentError> {
        Self::validate_before_write(input)
    }
}

impl ManageProfileHandler {
    async fn get_profile(
        &self,
        input: &Value,
        client: &dyn IntervalsClient,
    ) -> Result<IntentOutput, IntentError> {
        let requested_sections = input
            .get("sections")
            .and_then(Value::as_array)
            .map(|sections| {
                sections
                    .iter()
                    .filter_map(|section| section.as_str().map(String::from))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_else(|| vec!["overview".into(), "zones".into(), "thresholds".into()]);
        let includes = |section: &str| {
            requested_sections
                .iter()
                .any(|requested| requested == section)
        };

        let profile = client
            .get_athlete_profile()
            .await
            .map_err(|error| IntentError::api(format!("Failed to fetch profile: {error}")))?;
        let sport_settings = client.get_sport_settings().await.map_err(|error| {
            IntentError::api(format!("Failed to fetch sport settings: {error}"))
        })?;
        let sport_settings_value =
            serde_json::to_value(&sport_settings).unwrap_or_else(|_| json!([]));
        let fitness_context = if includes("metrics") {
            FitnessContext::load(client).await
        } else {
            FitnessContext::empty()
        };
        let wellness_for_today = if includes("overview") || includes("metrics") {
            client
                .get_wellness_for_date(&Utc::now().date_naive().to_string())
                .await
                .ok()
        } else {
            None
        };
        let sport_entries = sport_settings_entries(&sport_settings_value);

        let mut content = vec![ContentBlock::markdown(format!(
            "# Athlete Profile\nName: {}\nID: {}",
            profile.name.as_deref().unwrap_or("Unknown"),
            profile.id
        ))];
        if includes("overview") {
            content.push(render_overview(
                &sport_settings_value,
                wellness_for_today.as_ref(),
            ));
        }
        if includes("zones") {
            content.extend(render_zones(&sport_entries));
        }
        if includes("thresholds") {
            content.extend(render_thresholds(&sport_entries));
        }
        if includes("metrics") {
            content.extend(render_metrics(
                fitness_context.metrics().cloned(),
                wellness_for_today.as_ref(),
            ));
        }

        let suggestions =
            vec!["View sport settings in Intervals.icu for detailed zone configuration.".into()];
        let next_actions = vec![
            "To update thresholds: manage_profile action: update_thresholds".into(),
            "To plan based on current zones: plan_training".into(),
        ];

        Ok(IntentOutput::new(content)
            .with_suggestions(suggestions)
            .with_next_actions(next_actions))
    }

    async fn update_thresholds(
        &self,
        input: &Value,
        client: &dyn IntervalsClient,
    ) -> Result<IntentOutput, IntentError> {
        let ThresholdUpdate {
            new_aet_hr,
            new_lt_hr,
            source,
            apply,
        } = ThresholdUpdate::parse(input)?;
        if apply
            && !client
                .supports_sport_settings_apply()
                .await
                .unwrap_or(false)
        {
            return Ok(threshold_update_not_started(
                "Applying thresholds to past activities is unavailable in this deployment. No thresholds were changed.",
                "unavailable",
                "If the athlete wants to update thresholds only, call manage_profile with apply_to_activities false and a new idempotency_token.".into(),
            ));
        }

        let Ok(sport_settings) = client.get_sport_settings().await else {
            return Ok(threshold_update_not_started(
                "Sport settings could not be read. No thresholds were changed.",
                "not_attempted",
                "When sport settings are reachable, repeat the threshold update with the same intended effect and a new idempotency_token.".into(),
            ));
        };
        let sport_settings_value =
            serde_json::to_value(&sport_settings).unwrap_or_else(|_| json!([]));
        let sport_entries = sport_settings_entries(&sport_settings_value);
        let wanted_id = input["sport_settings_id"].as_i64();
        let wanted_type = input["sport_type"].as_str();
        let matches: Vec<_> = sport_entries
            .iter()
            .copied()
            .filter(|s| {
                wanted_id.is_none_or(|id| s.get("id").and_then(Value::as_i64) == Some(id))
                    && wanted_type.is_none_or(|sport| {
                        s.get("types")
                            .and_then(Value::as_array)
                            .is_some_and(|t| t.iter().any(|v| v == sport))
                    })
            })
            .collect();
        if matches.len() != 1 {
            let mut output = threshold_update_not_started(
                "Select exactly one matching sport setting. No thresholds were changed.",
                "not_attempted",
                "Select sport_type or sport_settings_id, then preview again.".into(),
            );
            output
                .metadata
                .extra
                .entry("threshold_update".to_string())
                .or_default()["candidates"] = Value::Array(
                sport_entries
                    .iter()
                    .map(|s| json!({"id":s.get("id"),"types":s.get("types")}))
                    .collect(),
            );
            return Ok(output);
        }
        let primary = matches[0];
        let sport_type = wanted_type
            .or_else(|| primary.get("types")?.as_array()?.first()?.as_str())
            .ok_or_else(|| IntentError::validation("The selected setting has no sport type"))
            .map_err(crate::intents::idempotency::rejected_before_dispatch)?;
        let old_aet =
            get_number(primary, &["threshold_aet_hr", "aet_hr"]).map(|v| v.round() as i64);
        let old_lt = get_number(primary, &["lthr", "threshold_lt_hr"]).map(|v| v.round() as i64);
        let selected_id = primary.get("id").and_then(Value::as_i64);
        let changes = json!({"sport_type":sport_type,"sport_settings_id":selected_id,"old_lt_hr":old_lt,"old_aet_hr":old_aet,"new_lt_hr":new_lt_hr,"new_aet_hr":new_aet_hr,"thresholds_source":source,"apply_to_activities":apply});
        if input["dry_run"] == true || input.get("preview_id").is_some() || sport_entries.len() > 1
        {
            let mut preview = IntentOutput::markdown(format!(
                "Proposed thresholds for {sport_type}: AeT {new_aet_hr}, LT {new_lt_hr} bpm. Source: {source}. Apply to history: {apply}."
            ));
            preview
                .metadata
                .extra
                .insert("changes".into(), changes.clone());
            if let Some(output) =
                crate::intents::preview::guard(input, &json!([primary, &changes]), preview)?
            {
                return Ok(output);
            }
        }
        let target = selected_id.map(|id| id.to_string());
        let destination = target.as_deref().unwrap_or(sport_type);
        let update_fields = json!({
            "threshold_aet_hr": new_aet_hr,
            "threshold_lt_hr": new_lt_hr,
            "lthr": new_lt_hr,
            "thresholds_source": source,
        });

        client
            .update_sport_settings(destination, true, &update_fields)
            .await
            .map_err(|_| {
                IntentError::internal("Could not confirm the threshold update. Do not retry automatically. Check Intervals.icu before taking another action.")
            })?;
        if apply {
            client
                .apply_sport_settings(destination)
                .await
                .map_err(|_| {
                    IntentError::internal("Thresholds were updated, but applying them to historical activities could not be confirmed. Do not retry automatically. Check Intervals.icu before taking another action.")
                })?;
        }

        let readback = client.get_sport_settings().await.ok().and_then(|settings| {
            settings.sports.into_iter().find(|setting| {
                selected_id.is_some_and(|id| setting.id == Some(id))
                    && setting
                        .types
                        .as_ref()
                        .is_some_and(|types| types.iter().any(|t| t == sport_type))
            })
        });
        let lt_verified = readback.as_ref().and_then(|s| s.lthr) == Some(new_lt_hr as f64);
        let aet_verified =
            readback.as_ref().and_then(|s| s.threshold_aet_hr) == Some(new_aet_hr as f64);
        let verified = lt_verified && aet_verified;
        let content = render_threshold_update(&ThresholdUpdateView {
            source,
            apply,
            sport_type,
            old_aet,
            old_lt,
            new_aet_hr,
            new_lt_hr,
            verified,
        });
        let suggestions =
            vec!["Verify the current sport zones before using the requested thresholds.".into()];
        let next_actions = vec![
            "Check the selected sport setting and any requested history changes separately before planning.".into(),
        ];

        let mut output = IntentOutput::new(content)
            .with_suggestions(suggestions)
            .with_next_actions(next_actions);
        output.metadata.extra.insert(
            "threshold_update".into(),
            json!({
                "thresholds_updated": verified, "accepted":true, "verification":if verified {"verified"}else{"unverified"},
                "lthr_verified":lt_verified,"aet_verified":aet_verified,"changes":changes,
                "history_apply": if apply { "applied" } else { "not_requested" }
            }),
        );
        Ok(output)
    }
}

fn threshold_update_not_started(
    message: &str,
    history_apply: &str,
    next_action: String,
) -> IntentOutput {
    let mut output = IntentOutput::markdown(message).with_next_actions(vec![next_action]);
    output.metadata.extra.insert(
        "threshold_update".into(),
        json!({"thresholds_updated": false, "history_apply": history_apply}),
    );
    output
}

impl Default for ManageProfileHandler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "manage_profile/tests.rs"]
mod tests;
