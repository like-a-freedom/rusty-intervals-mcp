//! `discover_raw_data` tool definition and handler.

use std::collections::BTreeSet;

use rmcp::ErrorData;
use rmcp::handler::server::tool::{IntoCallToolResult, parse_json_object};
use rmcp::handler::server::wrapper::Json;
use rmcp::model::{CallToolResponse, CallToolResult, JsonObject, Tool, ToolAnnotations};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dynamic::raw_query::policy::{
    build_policy_error_payload, is_eligible_read_operation, is_format_suffix_param,
    sanitize_inspect_parameters,
};
use crate::dynamic::types::{DynamicOperation, DynamicRegistry, SpecSource};

const DEFAULT_SEARCH_LIMIT: usize = 20;
const MAX_SEARCH_LIMIT: usize = 100;
const MAX_INSPECT_RESPONSE_FIELDS: usize = 200;

/// Typed input schema for `discover_raw_data`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DiscoverRawDataInput {
    /// Search operation_id, path, tags, summary and allowed response fields. Try RPE, availability or план.
    #[serde(default)]
    pub query: Option<String>,
    /// Filter by OpenAPI tag (e.g. 'Activities', 'Wellness', 'Routes', 'Weather').
    #[serde(default)]
    pub tag: Option<String>,
    /// Inspect parameters and fields. Add query to filter the fields by name.
    #[serde(default)]
    pub operation_id: Option<String>,
    /// Max operations returned in search mode (1..=100, default 20).
    #[schemars(range(min = 1, max = 100))]
    #[serde(default)]
    pub limit: Option<usize>,
}

/// Summary of an eligible GET operation returned in search mode.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct DiscoverOperationSummary {
    pub operation_id: String,
    pub path: String,
    pub tags: Vec<String>,
    pub summary: String,
    pub required_params: Vec<String>,
    pub optional_params: Vec<String>,
}

/// Full inspect detail for one eligible GET operation.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct DiscoverOperationDetail {
    pub operation_id: String,
    pub path: String,
    pub tags: Vec<String>,
    pub summary: String,
    pub parameters: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_shape: Option<String>,
    pub response_fields: Vec<String>,
    /// Present in only some response variants, for example when an activity is visible.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub conditional_fields: Vec<String>,
    /// More matching fields exist. Retry with a narrower query.
    pub fields_truncated: bool,
}

/// Metadata accompanying a `discover_raw_data` response.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct DiscoverMeta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub returned_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub matched_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_eligible_get_ops: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub available_tags: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_queries: Option<Vec<String>>,
    pub spec_source: SpecSource,
}

/// Typed output schema for `discover_raw_data` (covers both search and inspect modes).
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct DiscoverRawDataOutput {
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operations: Option<Vec<DiscoverOperationSummary>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub operation: Option<DiscoverOperationDetail>,
    pub meta: DiscoverMeta,
}

/// Construct the MCP [`Tool`] definition for `discover_raw_data`.
#[must_use]
pub fn discover_raw_data_tool() -> Tool {
    Tool::new(
        "discover_raw_data",
        "Search read-only (GET) Intervals.icu operations or inspect one operation's parameters and response fields.\n\n\
         Use ONLY when the curated coaching tools lack the needed read data (e.g. power/pace/HR curves, weather, routes, library, custom items, raw activity/interval search, chats, or unrendered fields). Never use for writes or standard coaching analytics.\n\n\
         Modes: pass `query` and/or `tag` to search; pass `operation_id` to inspect before calling `query_raw_data`.",
        std::sync::Arc::new(serde_json::Map::new()),
    )
    .with_title("Discover Raw Intervals.icu Data")
    .with_input_schema::<DiscoverRawDataInput>()
    .with_output_schema::<DiscoverRawDataOutput>()
    .annotate(
        ToolAnnotations::new()
            .read_only(true)
            .destructive(false)
            .idempotent(true)
            .open_world(true),
    )
}

/// Execute `discover_raw_data` against an already-loaded `DynamicRegistry`.
pub fn execute_discover_raw_data(
    registry: &DynamicRegistry,
    spec_source: SpecSource,
    args: Option<JsonObject>,
) -> Result<CallToolResponse, ErrorData> {
    let input: DiscoverRawDataInput = parse_json_object(args.unwrap_or_default())?;

    if let Some(limit) = input.limit
        && !(1..=MAX_SEARCH_LIMIT).contains(&limit)
    {
        return Err(ErrorData::invalid_params(
            format!("limit must be between 1 and {MAX_SEARCH_LIMIT}, got {limit}"),
            None,
        ));
    }

    if let Some(op_id) = input
        .operation_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return inspect_operation(registry, spec_source, op_id, input.query.as_deref());
    }

    let mut eligible_ops: Vec<&DynamicOperation> = registry
        .operations()
        .filter(|op| is_eligible_read_operation(op).is_ok())
        .collect();
    eligible_ops.sort_by(|a, b| a.name.cmp(&b.name));

    let total_eligible_get_ops = eligible_ops.len();
    let available_tags: Vec<String> = eligible_ops
        .iter()
        .flat_map(|op| op.tags.iter().cloned())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();

    let tag_filter = input
        .tag
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let query_tokens: Vec<String> = input.query.as_deref().map_or_default(|q| {
        q.split_whitespace()
            .map(str::to_lowercase)
            .filter(|t| !t.is_empty())
            .collect()
    });

    let matched: Vec<&DynamicOperation> = eligible_ops
        .into_iter()
        .filter(|op| {
            matches_filters(
                op,
                tag_filter.as_deref(),
                &query_tokens,
                registry.conditional_fields(&op.name),
            )
        })
        .collect();

    let matched_count = matched.len();
    let limit = input.limit.unwrap_or(DEFAULT_SEARCH_LIMIT);
    let operations: Vec<DiscoverOperationSummary> = matched
        .into_iter()
        .take(limit)
        .map(summarize_operation)
        .collect();

    let output = DiscoverRawDataOutput {
        mode: "search".to_string(),
        meta: DiscoverMeta {
            suggested_queries: (matched_count == 0).then(|| {
                available_tags
                    .iter()
                    .take(6)
                    .cloned()
                    .chain(["activity".to_string(), "events".to_string()])
                    .collect()
            }),
            returned_count: Some(operations.len()),
            matched_count: Some(matched_count),
            total_eligible_get_ops: Some(total_eligible_get_ops),
            available_tags: Some(available_tags),
            spec_source,
        },
        operations: Some(operations),
        operation: None,
    };

    Json(output).into_call_tool_result()
}

fn inspect_operation(
    registry: &DynamicRegistry,
    spec_source: SpecSource,
    op_id: &str,
    query: Option<&str>,
) -> Result<CallToolResponse, ErrorData> {
    let Some(op) = registry.operation(op_id) else {
        let payload = build_policy_error_payload(
            "unknown_operation",
            op_id,
            format!("Operation '{op_id}' was not found in the loaded OpenAPI specification."),
            "Call discover_raw_data with a keyword `query` or `tag` to find valid operation_id values.",
        );
        return Ok(CallToolResult::structured_error(payload).into());
    };

    if let Err(denial) = is_eligible_read_operation(op) {
        return Ok(CallToolResult::structured_error(denial.to_error_payload()).into());
    }

    let needle = query.unwrap_or_default().trim().to_lowercase();
    let matches = |field: &&String| needle.is_empty() || field.to_lowercase().contains(&needle);
    let mut common = op.response_fields.iter().filter(matches);
    let response_fields: Vec<_> = common
        .by_ref()
        .take(MAX_INSPECT_RESPONSE_FIELDS)
        .cloned()
        .collect();
    let mut conditional = registry.conditional_fields(op_id).iter().filter(matches);
    let conditional_fields = conditional
        .by_ref()
        .take(MAX_INSPECT_RESPONSE_FIELDS - response_fields.len())
        .cloned()
        .collect();
    let fields_truncated = common.next().is_some() || conditional.next().is_some();

    let detail = DiscoverOperationDetail {
        operation_id: op.name.clone(),
        path: op.path_template.clone(),
        tags: op.tags.clone(),
        summary: op.description.clone(),
        parameters: sanitize_inspect_parameters(op),
        response_shape: op.response_shape.clone(),
        conditional_fields,
        fields_truncated,
        response_fields,
    };

    let output = DiscoverRawDataOutput {
        mode: "inspect".to_string(),
        operations: None,
        operation: Some(detail),
        meta: DiscoverMeta {
            suggested_queries: None,
            returned_count: None,
            matched_count: None,
            total_eligible_get_ops: None,
            available_tags: None,
            spec_source,
        },
    };

    Json(output).into_call_tool_result()
}

fn matches_filters(
    op: &DynamicOperation,
    tag_filter: Option<&str>,
    query_tokens: &[String],
    conditional: &[String],
) -> bool {
    if let Some(tag) = tag_filter
        && !op.tags.iter().any(|t| t.to_ascii_lowercase() == tag)
    {
        return false;
    }

    if query_tokens.is_empty() {
        return true;
    }

    let searchable = format!(
        "{} {} {} {}",
        op.name.to_ascii_lowercase(),
        op.path_template.to_ascii_lowercase(),
        op.description.to_ascii_lowercase(),
        op.tags.join(" ").to_ascii_lowercase()
    );
    let normalized_searchable = searchable.replace(['-', '_', '/'], " ");
    query_tokens.iter().all(|token| {
        let alias = match token.as_str() {
            "availability" | "доступность" | "план" => {
                matches!(op.name.as_str(), "listEvents" | "getAthleteTrainingPlan")
            }
            "нагрузка" => op.name == "getAthleteTotals",
            "самочувствие" => searchable.contains("wellness"),
            "ощущения" | "усилие" => op.name == "getActivity",
            _ => false,
        };
        alias
            || searchable.contains(token)
            || normalized_searchable.contains(token)
            || op
                .response_fields
                .iter()
                .chain(conditional)
                .any(|field| field.to_ascii_lowercase().contains(token))
    })
}

fn summarize_operation(op: &DynamicOperation) -> DiscoverOperationSummary {
    let schema = op.tool.input_schema.as_ref();
    let required_set: BTreeSet<String> = schema
        .get("required")
        .and_then(Value::as_array)
        .map_or_default(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .filter(|name| !is_format_suffix_param(name))
                .map(ToOwned::to_owned)
                .collect()
        });

    let mut required_params = Vec::new();
    let mut optional_params = Vec::new();
    let mut seen = BTreeSet::new();

    for param in &op.params {
        if param.auto_injected
            || is_format_suffix_param(&param.name)
            || !seen.insert(param.name.clone())
        {
            continue;
        }
        if required_set.contains(&param.name) {
            required_params.push(param.name.clone());
        } else {
            optional_params.push(param.name.clone());
        }
    }

    DiscoverOperationSummary {
        operation_id: op.name.clone(),
        path: op.path_template.clone(),
        tags: op.tags.clone(),
        summary: op.description.clone(),
        required_params,
        optional_params,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dynamic::parse_openapi_spec;
    use std::collections::HashSet;

    fn sample_registry() -> DynamicRegistry {
        let spec = serde_json::json!({
            "openapi": "3.0.0",
            "info": {"title": "Test", "version": "1.0.0"},
            "components": {
                "schemas": {
                    "WeatherSummary": {
                        "type": "object",
                        "properties": {
                            "description": {"type": "string"},
                            "average_wind_speed": {"type": "number"},
                            "icu_api_key": {"type": "string"}
                        }
                    }
                }
            },
            "paths": {
                "/api/v1/athlete/{id}/power-curves{ext}": {
                    "get": {
                        "operationId": "listAthletePowerCurves",
                        "tags": ["Activities"],
                        "summary": "List best power curves for the athlete",
                        "parameters": [
                            {"name": "id", "in": "path", "required": true, "schema": {"type": "string"}},
                            {"name": "ext", "in": "path", "required": false, "schema": {"type": "string"}},
                            {"name": "type", "in": "query", "required": true, "schema": {"type": "string"}},
                            {"name": "newest", "in": "query", "required": false, "schema": {"type": "string"}}
                        ]
                    }
                },
                "/api/v1/activity/{id}/weather-summary": {
                    "get": {
                        "operationId": "getActivityWeatherSummary",
                        "tags": ["Weather"],
                        "summary": "Get activity weather summary",
                        "parameters": [
                            {"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}
                        ],
                        "responses": {
                            "200": {
                                "description": "OK",
                                "content": {
                                    "*/*": {
                                        "schema": {"$ref": "#/components/schemas/WeatherSummary"}
                                    }
                                }
                            }
                        }
                    }
                },
                "/api/v1/athlete/{id}/events": {
                    "post": {
                        "operationId": "createEvent",
                        "tags": ["Events"],
                        "summary": "Create event"
                    }
                },
                "/api/v1/activity/{id}/fit-file": {
                    "get": {
                        "operationId": "downloadActivityFitFile",
                        "tags": ["Activities"],
                        "summary": "Download FIT file"
                    }
                }
            }
        });
        parse_openapi_spec(&spec, &HashSet::new(), &HashSet::new()).unwrap()
    }

    fn into_result(resp: CallToolResponse) -> CallToolResult {
        match resp {
            CallToolResponse::Complete(res) => res,
            other => panic!("expected Complete CallToolResponse, got {other:?}"),
        }
    }

    #[test]
    fn discover_search_filters_out_writes_and_downloads_and_matches_keywords() {
        let registry = sample_registry();
        let args = serde_json::from_value::<JsonObject>(serde_json::json!({
            "query": "power curve"
        }))
        .unwrap();

        let resp = into_result(
            execute_discover_raw_data(&registry, SpecSource::Live, Some(args)).unwrap(),
        );
        assert_ne!(resp.is_error, Some(true));
        let sc = resp.structured_content.unwrap();
        assert_eq!(sc["mode"], "search");
        assert_eq!(sc["meta"]["total_eligible_get_ops"], 2);
        assert_eq!(sc["meta"]["spec_source"], "live");
        let ops = sc["operations"].as_array().unwrap();
        assert_eq!(ops.len(), 1);
        assert_eq!(ops[0]["operation_id"], "listAthletePowerCurves");
        assert_eq!(ops[0]["required_params"], serde_json::json!(["type"]));
        assert_eq!(ops[0]["optional_params"], serde_json::json!(["newest"]));
    }

    #[test]
    fn discover_inspect_strips_internal_params_and_exposes_response_fields() {
        let registry = sample_registry();
        let args = serde_json::from_value::<JsonObject>(serde_json::json!({
            "operation_id": "getActivityWeatherSummary"
        }))
        .unwrap();

        let resp = into_result(
            execute_discover_raw_data(&registry, SpecSource::BundledFallback, Some(args)).unwrap(),
        );
        let sc = resp.structured_content.unwrap();
        assert_eq!(sc["mode"], "inspect");
        assert_eq!(sc["meta"]["spec_source"], "bundled_fallback");
        let op = &sc["operation"];
        assert_eq!(op["response_shape"], "object");
        let fields = op["response_fields"].as_array().unwrap();
        assert!(fields.contains(&serde_json::json!("average_wind_speed")));
        assert!(!fields.contains(&serde_json::json!("icu_api_key")));
        let props = op["parameters"]["properties"].as_object().unwrap();
        assert!(props.contains_key("id"));
        assert!(!props.contains_key("compact"));
        assert!(!props.contains_key("fields"));
        assert!(!props.contains_key("body_only"));
    }

    #[test]
    fn discover_inspect_rejects_write_and_binary_operations() {
        let registry = sample_registry();

        let write_args = serde_json::from_value::<JsonObject>(serde_json::json!({
            "operation_id": "createEvent"
        }))
        .unwrap();
        let write_resp = into_result(
            execute_discover_raw_data(&registry, SpecSource::Live, Some(write_args)).unwrap(),
        );
        assert_eq!(write_resp.is_error, Some(true));
        assert_eq!(
            write_resp.structured_content.unwrap()["error"],
            "write_operation_denied"
        );

        let dl_args = serde_json::from_value::<JsonObject>(serde_json::json!({
            "operation_id": "downloadActivityFitFile"
        }))
        .unwrap();
        let dl_resp = into_result(
            execute_discover_raw_data(&registry, SpecSource::Live, Some(dl_args)).unwrap(),
        );
        assert_eq!(dl_resp.is_error, Some(true));
        assert_eq!(
            dl_resp.structured_content.unwrap()["error"],
            "binary_download_denied"
        );
    }

    #[test]
    fn discover_tool_has_valid_annotations_and_schemas() {
        let tool = discover_raw_data_tool();
        assert_eq!(tool.name.as_ref(), "discover_raw_data");
        let ann = tool.annotations.unwrap();
        assert_eq!(ann.read_only_hint, Some(true));
        assert_eq!(ann.destructive_hint, Some(false));
        assert_eq!(ann.idempotent_hint, Some(true));
        assert_eq!(ann.open_world_hint, Some(true));
        assert!(tool.output_schema.is_some());
    }
}
