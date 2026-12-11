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

mod sections;

use sections::{
    ThresholdUpdateView, get_number, primary_sport_setting, render_metrics, render_overview,
    render_threshold_update, render_thresholds, render_zones, sport_settings_entries,
};
#[cfg(test)]
use sections::{format_hr_zone_ranges, format_threshold_pace, sport_display_name};

pub struct ManageProfileHandler;

struct ThresholdUpdate<'a> {
    new_aet_hr: i64,
    new_lt_hr: i64,
    source: &'a str,
    apply: bool,
}

impl<'a> ThresholdUpdate<'a> {
    fn parse(input: &'a Value) -> Result<Self, IntentError> {
        if input.get("dry_run").is_some_and(|value| value != false) {
            return Err(IntentError::validation(
                "dry_run is not supported by manage_profile",
            ));
        }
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
            None => true,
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
        let input = crate::intents::schema::decode_input::<ManageProfileInput>(input.clone())?;
        ThresholdUpdate::parse(&input).map(|_| ())
    }
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ManageProfileAction {
    Get,
    UpdateThresholds,
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ThresholdSourceInput {
    Manual,
    LabTest,
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
struct ManageProfileInput {
    /// Action: view or update
    action: ManageProfileAction,
    /// Sections: overview, zones, thresholds, metrics (fitness/load snapshot)
    #[serde(skip_serializing_if = "Option::is_none")]
    sections: Option<Vec<String>>,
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
    #[serde(default = "default_apply_to_activities")]
    apply_to_activities: bool,
    /// Idempotency token (required for update)
    #[serde(skip_serializing_if = "Option::is_none")]
    idempotency_token: Option<String>,
}

fn default_apply_to_activities() -> bool {
    true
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
        "Manages athlete profile, zones, thresholds, and fitness metrics (view or update AeT/LT thresholds). \
         Requires `idempotency_token` for `update_thresholds`."
    }

    fn input_schema(&self) -> Value {
        let mut schema = crate::intents::schema::typed_input_schema::<ManageProfileInput>();
        if let Some(obj) = schema.as_object_mut() {
            obj.insert(
                "if".to_string(),
                json!({"properties": {"action": {"const": "update_thresholds"}}}),
            );
            obj.insert(
                "then".to_string(),
                json!({"required": ["new_aet_hr", "new_lt_hr", "idempotency_token"]}),
            );
        }
        schema
    }

    async fn execute(
        &self,
        input: Value,
        client: Arc<dyn IntervalsClient>,
        _cache: Option<&IdempotencyCache>,
    ) -> Result<IntentOutput, IntentError> {
        let input = crate::intents::schema::decode_input::<ManageProfileInput>(input)?;
        let action = input
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| IntentError::validation("Missing required field: action"))?;

        match action {
            "get" => self.get_profile(&input, client.as_ref()).await,
            "update_thresholds" => {
                self.update_thresholds(ThresholdUpdate::parse(&input)?, client.as_ref())
                    .await
            }
            _ => Err(IntentError::validation(format!(
                "Invalid action: {}. Must be 'get' or 'update_thresholds'",
                action
            ))),
        }
    }

    fn requires_idempotency_token(&self) -> bool {
        false
    }

    fn requires_idempotency_for(&self, input: &Value) -> bool {
        input.get("action").and_then(Value::as_str) == Some("update_thresholds")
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
        update: ThresholdUpdate<'_>,
        client: &dyn IntervalsClient,
    ) -> Result<IntentOutput, IntentError> {
        let ThresholdUpdate {
            new_aet_hr,
            new_lt_hr,
            source,
            apply,
        } = update;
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
        let Some(primary) = primary_sport_setting(&sport_entries) else {
            return Ok(threshold_update_not_started(
                "No sport settings are available to update. No thresholds were changed.",
                "not_attempted",
                "Check the athlete's sport settings in Intervals.icu before requesting another update.".into(),
            ));
        };
        let sport_type = primary
            .get("types")
            .and_then(Value::as_array)
            .and_then(|types| types.iter().find_map(Value::as_str))
            .or_else(|| primary.get("type").and_then(Value::as_str))
            .unwrap_or("Run");

        let old_aet = get_number(primary, &["threshold_aet_hr", "aet_hr"])
            .map(|value| value.round() as i64)
            .unwrap_or(150);
        let old_lt = get_number(primary, &["threshold_lt_hr", "lthr"])
            .map(|value| value.round() as i64)
            .unwrap_or(170);
        let update_fields = json!({
            "threshold_aet_hr": new_aet_hr,
            "threshold_lt_hr": new_lt_hr,
            "lthr": new_lt_hr,
            "thresholds_source": source,
        });

        client
            .update_sport_settings(sport_type, true, &update_fields)
            .await
            .map_err(|_| {
                IntentError::internal("Could not confirm the threshold update. Do not retry automatically. Check Intervals.icu before taking another action.")
            })?;
        if apply {
            client
                .apply_sport_settings(sport_type)
                .await
                .map_err(|_| {
                    IntentError::internal("Thresholds were updated, but applying them to historical activities could not be confirmed. Do not retry automatically. Check Intervals.icu before taking another action.")
                })?;
        }

        let gap_change = ((new_lt_hr - new_aet_hr) as f64 * 100.0 / new_aet_hr as f64)
            - ((old_lt - old_aet) as f64 * 100.0 / old_aet as f64);
        let content = render_threshold_update(&ThresholdUpdateView {
            source,
            apply,
            sport_type,
            old_aet,
            old_lt,
            new_aet_hr,
            new_lt_hr,
            gap_change,
        });
        let suggestions = vec![
            format!(
                "AeT-LT Gap changed to {:.1}% ({:+.1}%)",
                (new_lt_hr - new_aet_hr) as f64 * 100.0 / new_aet_hr as f64,
                gap_change
            ),
            "Recommended to verify zones after threshold update.".into(),
        ];
        let next_actions = vec![
            "To verify recalculation: assess_recovery in 5-10 minutes".into(),
            "To plan based on new zones: plan_training".into(),
        ];

        let mut output = IntentOutput::new(content)
            .with_suggestions(suggestions)
            .with_next_actions(next_actions);
        output.metadata.extra.insert(
            "threshold_update".into(),
            json!({
                "thresholds_updated": true,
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
