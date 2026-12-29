use crate::intents::{ContentBlock, IdempotencyCache, IntentError, IntentHandler, IntentOutput};
use async_trait::async_trait;
use chrono::Utc;
use intervals_icu_client::IntervalsClient;
use serde_json::{Value, json};
/// Manage Gear Intent Handler
///
/// Manages athlete gear (view, add, retire).
use std::sync::Arc;

pub struct ManageGearHandler;
impl ManageGearHandler {
    pub fn new() -> Self {
        Self
    }
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ManageGearAction {
    List,
    Add,
    Retire,
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum GearTypeInput {
    Shoes,
    Bike,
    Watch,
    Other,
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ManageGearInput {
    /// Action to perform
    action: ManageGearAction,
    /// Gear type
    #[serde(skip_serializing_if = "Option::is_none")]
    gear_type: Option<GearTypeInput>,
    /// Gear name (for retire)
    #[serde(skip_serializing_if = "Option::is_none")]
    gear_name: Option<String>,
    /// New gear name (for add)
    #[serde(skip_serializing_if = "Option::is_none")]
    new_gear_name: Option<String>,
    /// shoes (default), bike, watch, trainer, wetsuit or generic equipment.
    #[serde(skip_serializing_if = "Option::is_none")]
    new_gear_type: Option<String>,
    /// Idempotency token (required for add/retire)
    #[serde(skip_serializing_if = "Option::is_none")]
    idempotency_token: Option<String>,
}

#[async_trait]
impl IntentHandler for ManageGearHandler {
    fn name(&self) -> &'static str {
        "manage_gear"
    }

    fn title(&self) -> &'static str {
        "Manage Athlete Gear"
    }

    fn annotations(&self) -> crate::intents::ToolAnnotationsSpec {
        crate::intents::ToolAnnotationsSpec::destructive_open_world()
    }

    fn description(&self) -> &'static str {
        "Manages athlete gear. Use list to view inventory. Before add or retire confirm the exact item and use idempotency_token. No dry_run. Guide: skill://intervals-manage-gear/SKILL.md"
    }

    fn input_schema(&self) -> Value {
        let mut schema = crate::intents::schema::typed_input_schema::<ManageGearInput>();
        schema["allOf"] = json!([
            {"if":{"properties":{"action":{"const":"add"}}},"then":{"required":["new_gear_name","idempotency_token"]}},
            {"if":{"properties":{"action":{"const":"retire"}}},"then":{"required":["gear_name","idempotency_token"]}}
        ]);
        schema
    }

    async fn execute(
        &self,
        input: Value,
        client: Arc<dyn IntervalsClient>,
        _cache: Option<&IdempotencyCache>,
    ) -> Result<IntentOutput, IntentError> {
        let input = crate::intents::schema::decode_input::<ManageGearInput>(input)?;
        let action = input
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| IntentError::validation("Missing required field: action"))?;

        match action {
            "list" => self.list_gear(&input, client.as_ref()).await,
            "add" => {
                let _token = input
                    .get("idempotency_token")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        IntentError::validation("Missing required field: idempotency_token")
                    })?;
                self.add_gear(&input, client.as_ref()).await
            }
            "retire" => {
                let _token = input
                    .get("idempotency_token")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        IntentError::validation("Missing required field: idempotency_token")
                    })?;
                self.retire_gear(&input, client.as_ref()).await
            }
            _ => Err(IntentError::validation(format!(
                "Invalid action: {}. Must be 'list', 'add', or 'retire'",
                action
            ))),
        }
    }

    fn requires_idempotency_token(&self) -> bool {
        false
    }

    fn requires_idempotency_for(&self, input: &Value) -> bool {
        matches!(
            input.get("action").and_then(Value::as_str),
            Some("add" | "retire")
        )
    }

    fn validate_before_write(&self, input: &Value) -> Result<(), IntentError> {
        if input.get("dry_run").is_some_and(|value| value != false) {
            return Err(IntentError::validation(
                "dry_run is not supported by manage_gear",
            ));
        }
        let input = crate::intents::schema::decode_input::<ManageGearInput>(input.clone())?;
        match input.get("action").and_then(Value::as_str) {
            Some("add") => {
                if input
                    .get("new_gear_name")
                    .and_then(Value::as_str)
                    .is_none_or(|name| name.trim().is_empty())
                {
                    return Err(IntentError::validation(
                        "Missing required field: new_gear_name",
                    ));
                }
                Ok(())
            }
            Some("retire") => {
                if input
                    .get("gear_name")
                    .and_then(Value::as_str)
                    .is_none_or(|name| name.trim().is_empty())
                {
                    return Err(IntentError::validation("Missing required field: gear_name"));
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

impl ManageGearHandler {
    async fn list_gear(
        &self,
        input: &Value,
        _client: &dyn IntervalsClient,
    ) -> Result<IntentOutput, IntentError> {
        let gear_type = input
            .get("gear_type")
            .and_then(Value::as_str)
            .unwrap_or("shoes");

        let gear_list = _client
            .get_gear_list()
            .await
            .map_err(|e| IntentError::api(format!("Failed to fetch gear: {}", e)))?;

        let gear_array = gear_list
            .as_array()
            .ok_or_else(|| IntentError::api("Invalid gear list format".to_string()))?
            .clone();

        let type_filter = match gear_type {
            "shoes" => "Shoes",
            "bike" => "Bike",
            "watch" => "Watch",
            _ => "Other",
        };

        let filtered: Vec<&Value> = gear_array
            .iter()
            .filter(|g| {
                g.get("type").and_then(|t| t.as_str()).is_some_and(|t| {
                    let normalized = match t {
                        "Shoes" | "CyclingShoes" => "Shoes",
                        "Bike" | "Trainer" => "Bike",
                        "Computer" => "Watch",
                        _ => "Other",
                    };
                    normalized == type_filter
                })
            })
            .collect();

        let mut content = Vec::new();
        let type_name = match gear_type {
            "shoes" => "Shoes",
            "bike" => "Bikes",
            "watch" => "Watches",
            _ => "Other",
        };

        if filtered.is_empty() {
            content.push(ContentBlock::markdown(format!(
                "# Gear: {}\nNo {} found",
                type_name,
                type_name.to_lowercase()
            )));
        } else {
            content.push(ContentBlock::markdown(format!(
                "# Gear: {}\nShowing {} {}",
                type_name,
                filtered.len(),
                type_name.to_lowercase()
            )));

            let mut rows = vec![vec![
                "Name".to_string(),
                "Distance".to_string(),
                "Remaining".to_string(),
                "Status".to_string(),
            ]];

            for gear in &filtered {
                let name = gear
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Unknown");
                let total_km =
                    gear.get("distance").and_then(|v| v.as_f64()).unwrap_or(0.0) / 1000.0;

                let (remaining_km, status_str): (f64, String) =
                    if let Some(reminders) = gear.get("reminders").and_then(|r| r.as_array()) {
                        if let Some(reminder) = reminders.first() {
                            let percent = reminder
                                .get("percent_used")
                                .and_then(|v| v.as_f64())
                                .unwrap_or(0.0);

                            if percent >= 100.0 {
                                (0.0, "🔴 Replace now".to_string())
                            } else if percent >= 80.0 {
                                let remaining = (total_km * (100.0 - percent) / 100.0).max(0.0);
                                (remaining, format!("🔶 {:.0}% worn", percent))
                            } else {
                                let remaining = (total_km * (100.0 - percent) / 100.0).max(0.0);
                                (remaining, format!("{:.0}% used", percent))
                            }
                        } else {
                            (0.0, "ℹ️ No reminder set".to_string())
                        }
                    } else if let Some(retired) = gear.get("retired").and_then(|v| v.as_str()) {
                        if !retired.is_empty() {
                            (0.0, "⏹️ Retired".to_string())
                        } else {
                            (0.0, "ℹ️ No reminder set".to_string())
                        }
                    } else {
                        (0.0, "ℹ️ No reminder set".to_string())
                    };

                rows.push(vec![
                    name.to_string(),
                    format!("{:.1} km", total_km),
                    format!("{:.1} km", remaining_km),
                    status_str,
                ]);
            }

            content.push(ContentBlock::table(rows[0].clone(), rows[1..].to_vec()));
        }

        let suggestions = if filtered.is_empty() {
            vec![format!(
                "No {} found. Add some gear to start tracking.",
                type_name.to_lowercase()
            )]
        } else {
            vec![]
        };

        let next_actions = vec![
            "Add new gear: manage_gear action: add".into(),
            "View all gear: manage_gear action: list (without gear_type)".into(),
        ];

        Ok(IntentOutput::new(content)
            .with_suggestions(suggestions)
            .with_next_actions(next_actions))
    }

    fn api_gear_type(gear_type: &str) -> &'static str {
        match gear_type.to_lowercase().as_str() {
            "shoes" => "Shoes",
            "bike" => "Bike",
            "watch" => "Computer",
            "trainer" => "Trainer",
            "wetsuit" => "Wetsuit",
            _ => "Equipment",
        }
    }

    async fn add_gear(
        &self,
        input: &Value,
        client: &dyn IntervalsClient,
    ) -> Result<IntentOutput, IntentError> {
        let new_gear_name = input
            .get("new_gear_name")
            .and_then(Value::as_str)
            .ok_or_else(|| IntentError::validation("Missing required field: new_gear_name"))?;
        let new_gear_type = input
            .get("new_gear_type")
            .and_then(Value::as_str)
            .unwrap_or("shoes");

        let created = client
            .create_gear(&json!({
                "name": new_gear_name,
                "type": Self::api_gear_type(new_gear_type),
            }))
            .await
            .map_err(|e| IntentError::api(format!("Failed to add gear: {}", e)))?;

        let id = created.get("id").filter(|v| {
            v.as_str()
                .is_some_and(|s| !s.trim().is_empty() && s != "pending")
                || v.is_number()
        });
        let verified = if let Some(id) = id {
            Self::readback(
                client,
                id,
                &json!({"name":new_gear_name,"type":Self::api_gear_type(new_gear_type)}),
            )
            .await
        } else {
            false
        };
        let display = id.map_or_else(
            || "unknown".to_owned(),
            |v| v.as_str().map_or_else(|| v.to_string(), str::to_owned),
        );
        let content = format!(
            "# Add Gear\nName: {new_gear_name}\nType: {new_gear_type}\nID: {display}\nCreated item request accepted."
        );
        Ok(Self::receipt(content, json!(id), verified))
    }

    async fn readback(client: &dyn IntervalsClient, id: &Value, fields: &Value) -> bool {
        let Ok(Value::Array(rows)) = client.get_gear_list().await else {
            return false;
        };
        let mut candidates = rows.iter().filter(|row| row.get("id") == Some(id));
        let Some(row) = candidates.next() else {
            return false;
        };
        candidates.next().is_none()
            && fields
                .as_object()
                .is_some_and(|patch| patch.iter().all(|(k, v)| row.get(k) == Some(v)))
    }

    fn receipt(message: String, id: Value, verified: bool) -> IntentOutput {
        let verdict = if verified { "verified" } else { "unverified" };
        let mut out = IntentOutput::markdown(format!("{message} Readback: {verdict}."));
        if !verified {
            out.suggestions.push("The inventory did not confirm the requested state. Do not send a duplicate change.".into());
            out.next_actions
                .push("Check manage_gear action: list before any further changes.".into());
        }
        out.metadata.extra.insert("gear_id".into(), id);
        out.metadata
            .extra
            .insert("verification".into(), json!(verdict));
        out
    }

    async fn retire_gear(
        &self,
        input: &Value,
        client: &dyn IntervalsClient,
    ) -> Result<IntentOutput, IntentError> {
        use crate::intents::idempotency::rejected_before_dispatch;
        let gear_name = input
            .get("gear_name")
            .and_then(Value::as_str)
            .ok_or_else(|| IntentError::validation("Missing required field: gear_name"))?;

        let gear_list = client
            .get_gear_list()
            .await
            .map_err(|e| IntentError::api(format!("Failed to fetch gear: {}", e)))
            .map_err(rejected_before_dispatch)?;

        let gear_array = gear_list
            .as_array()
            .ok_or_else(|| IntentError::api("Invalid gear list format".to_string()))
            .map_err(rejected_before_dispatch)?;

        let mut matching = gear_array.iter().filter(|g| {
            g.get("name")
                .and_then(|n| n.as_str())
                .is_some_and(|n| n.to_lowercase() == gear_name.to_lowercase())
        });

        let target_gear = matching.next();
        if matching.next().is_some() {
            return Err(rejected_before_dispatch(IntentError::validation(
                "Multiple gear items match this name. List the gear and use a unique name before retiring any item.",
            )));
        }
        if let Some(gear) = target_gear {
            let gear_id = gear
                .get("id")
                .and_then(|id| id.as_str())
                .ok_or_else(|| IntentError::api("Gear has no ID".to_string()))
                .map_err(rejected_before_dispatch)?;

            let mut updated = gear.clone();
            updated["retired"] = Value::String(Utc::now().date_naive().to_string());

            client
                .update_gear(gear_id, &updated)
                .await
                .map_err(|e| IntentError::api(format!("Failed to retire gear: {}", e)))?;

            let verified = Self::readback(
                client,
                &json!(gear_id),
                &json!({"retired":updated["retired"]}),
            )
            .await;
            let content = format!(
                "# Retire Gear\nName: {gear_name}\nID: {gear_id}\nRetired date update accepted."
            );
            Ok(Self::receipt(content, json!(gear_id), verified))
        } else {
            let available: Vec<&str> = gear_array
                .iter()
                .filter_map(|g| g.get("name").and_then(|n| n.as_str()))
                .collect();
            Err(rejected_before_dispatch(IntentError::validation(format!(
                "Gear '{}' not found. Available gear: {}",
                gear_name,
                available.join(", ")
            ))))
        }
    }
}

impl Default for ManageGearHandler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "manage_gear/tests.rs"]
mod tests;
