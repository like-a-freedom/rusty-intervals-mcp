//! `query_raw_data` tool definition and read-only execution pipeline.

use std::collections::BTreeSet;

use rmcp::ErrorData;
use rmcp::handler::server::tool::{IntoCallToolResult, parse_json_object};
use rmcp::handler::server::wrapper::Json;
use rmcp::model::{CallToolResponse, CallToolResult, JsonObject, Tool, ToolAnnotations};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::auth::DecryptedCredentials;
use crate::compact::project_value_fields;
use crate::dynamic::DynamicRuntime;
use crate::dynamic::raw_query::policy::{
    MAX_RAW_RESPONSE_BYTES, build_policy_error_payload, is_eligible_read_operation,
    is_format_suffix_param, redact_sensitive_fields, validate_query_params,
};
use crate::dynamic::types::{DynamicOperation, DynamicRegistry, ParamLocation, SpecSource};

const DEFAULT_ARRAY_LIMIT: usize = 50;
const MAX_ARRAY_LIMIT: usize = 200;
const MAX_SAMPLE_KEYS: usize = 25;

/// Typed input schema for `query_raw_data`.
#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct QueryRawDataInput {
    /// Exact GET operation_id from read_checks or discover_raw_data.
    #[schemars(length(min = 1))]
    pub operation_id: String,
    /// Path and query parameters. Omit athlete_id (auto-injected from auth).
    #[serde(default)]
    pub params: Map<String, Value>,
    /// Project top-level keys or dot-paths (e.g. 'gear.name') on objects or array items.
    #[serde(default)]
    pub fields: Option<Vec<String>>,
    /// Max array items returned (1..=200, default 50).
    #[schemars(range(min = 1, max = 200))]
    #[serde(default)]
    pub limit: Option<usize>,
    /// Zero-based start index for array responses (default 0).
    #[serde(default)]
    pub offset: Option<usize>,
}

/// Metadata returned on successful `query_raw_data` responses.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct QueryRawDataMeta {
    pub spec_source: SpecSource,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_items: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub returned_items: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub offset: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_more: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_offset: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub applied_fields: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub redacted_fields: Vec<String>,
    pub response_bytes: usize,
}

/// Typed output schema for `query_raw_data`.
#[derive(Debug, Clone, Serialize, JsonSchema)]
pub struct QueryRawDataOutput {
    pub operation_id: String,
    pub data: Value,
    pub meta: QueryRawDataMeta,
}

/// Outcome classification for metrics and audit logging.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawQueryOutcome {
    Success,
    PolicyDenied,
    TooLarge,
    ValidationError,
    UpstreamError,
}

impl RawQueryOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::PolicyDenied => "policy_denied",
            Self::TooLarge => "too_large",
            Self::ValidationError => "validation_error",
            Self::UpstreamError => "upstream_error",
        }
    }
}

/// Execution telemetry captured for Prometheus metrics and audit logs.
#[derive(Debug, Clone)]
pub struct RawQueryTelemetry {
    pub operation_id: String,
    pub spec_source: SpecSource,
    pub response_bytes: usize,
    pub redacted_count: usize,
    pub outcome: RawQueryOutcome,
}

/// Construct the MCP [`Tool`] definition for `query_raw_data`.
#[must_use]
pub fn query_raw_data_tool() -> Tool {
    Tool::new(
        "query_raw_data",
        "Read redacted GET JSON only. Use operation_status read_checks directly or discover_raw_data first. Limit fields and page lists below 48 KB. Guide: skill://intervals-raw-data/SKILL.md",
        std::sync::Arc::new(serde_json::Map::new()),
    )
    .with_title("Query Raw Intervals.icu Data")
    .with_input_schema::<QueryRawDataInput>()
    .with_output_schema::<QueryRawDataOutput>()
    .annotate(
        ToolAnnotations::new()
            .read_only(true)
            .destructive(false)
            .idempotent(true)
            .open_world(true),
    )
}

/// Execute `query_raw_data` through the provided `DynamicRuntime`.
pub async fn execute_query_raw_data(
    runtime: &DynamicRuntime,
    credentials: Option<&DecryptedCredentials>,
    registry: &DynamicRegistry,
    spec_source: SpecSource,
    args: Option<JsonObject>,
) -> Result<(CallToolResponse, RawQueryTelemetry), ErrorData> {
    let input: QueryRawDataInput = parse_json_object(args.unwrap_or_default())?;
    let op_id = input.operation_id.trim().to_string();

    if op_id.is_empty() {
        return Err(ErrorData::invalid_params(
            "operation_id must not be empty",
            None,
        ));
    }

    let limit = input.limit.unwrap_or(DEFAULT_ARRAY_LIMIT);
    if !(1..=MAX_ARRAY_LIMIT).contains(&limit) {
        return Err(ErrorData::invalid_params(
            format!("limit must be between 1 and {MAX_ARRAY_LIMIT}, got {limit}"),
            None,
        ));
    }
    let offset = input.offset.unwrap_or(0);

    if let Some(ref fields) = input.fields {
        if fields.is_empty() {
            return Err(ErrorData::invalid_params(
                "fields must not be empty when provided; omit `fields` or pass at least one field name",
                None,
            ));
        }
        if fields.iter().any(|f| f.trim().is_empty()) {
            return Err(ErrorData::invalid_params(
                "fields entries must not be empty strings",
                None,
            ));
        }
    }

    let Some(op) = registry.operation(&op_id) else {
        let payload = build_policy_error_payload(
            "unknown_operation",
            &op_id,
            format!("Operation '{op_id}' was not found in the OpenAPI specification."),
            "Call discover_raw_data with a keyword `query` or `tag` to find valid operation_id values.",
        );
        return Ok((
            CallToolResult::structured_error(payload).into(),
            RawQueryTelemetry {
                operation_id: op_id,
                spec_source,
                response_bytes: 0,
                redacted_count: 0,
                outcome: RawQueryOutcome::ValidationError,
            },
        ));
    };

    if let Err(denial) = is_eligible_read_operation(op) {
        return Ok((
            CallToolResult::structured_error(denial.to_error_payload()).into(),
            RawQueryTelemetry {
                operation_id: op_id,
                spec_source,
                response_bytes: 0,
                redacted_count: 0,
                outcome: RawQueryOutcome::PolicyDenied,
            },
        ));
    }

    if let Err(msg) = validate_query_params(op, &input.params) {
        let payload = build_policy_error_payload(
            "invalid_params",
            &op_id,
            msg,
            "Call discover_raw_data(operation_id=...) to inspect valid parameters.",
        );
        return Ok((
            CallToolResult::structured_error(payload).into(),
            RawQueryTelemetry {
                operation_id: op_id,
                spec_source,
                response_bytes: 0,
                redacted_count: 0,
                outcome: RawQueryOutcome::ValidationError,
            },
        ));
    }

    if let Some(missing) = find_missing_required_param(op, &input.params) {
        let payload = build_policy_error_payload(
            "missing_required_parameter",
            &op_id,
            format!("Missing required parameter '{missing}' for operation '{op_id}'."),
            format!(
                "Call discover_raw_data(operation_id=\"{op_id}\") to inspect required parameters."
            ),
        );
        return Ok((
            CallToolResult::structured_error(payload).into(),
            RawQueryTelemetry {
                operation_id: op_id,
                spec_source,
                response_bytes: 0,
                redacted_count: 0,
                outcome: RawQueryOutcome::ValidationError,
            },
        ));
    }

    let mut dispatch_args = input.params.clone();
    dispatch_args.insert("compact".to_string(), Value::Bool(false));
    dispatch_args.insert("body_only".to_string(), Value::Bool(true));

    use crate::dynamic::dispatch::BodyKind;
    let (raw_result, kind) = runtime
        .dispatch_decoded(credentials, op, Some(&dispatch_args))
        .await?;

    if raw_result.is_error == Some(true) {
        let mut err_val = extract_result_value(&raw_result);
        // The dynamic adapter returns a status/content_type/body object.
        err_val["error"] = Value::from("upstream_error");
        let redacted = redact_sensitive_fields(&mut err_val);
        let mut bytes = serde_json::to_vec(&err_val).map(|v| v.len()).unwrap_or(0);
        if bytes > MAX_RAW_RESPONSE_BYTES {
            let status = err_val.get("status").cloned().unwrap_or(Value::Null);
            let content_type = err_val.get("content_type").cloned().unwrap_or(Value::Null);
            let body_preview: Option<String> = if kind == BodyKind::Json {
                Some(
                    err_val
                        .get("body")
                        .and_then(Value::as_str)
                        .map(|s| s.chars().take(1024).collect())
                        .unwrap_or_else(|| {
                            serde_json::to_string(&err_val)
                                .unwrap_or_default()
                                .chars()
                                .take(1024)
                                .collect()
                        }),
                )
            } else {
                None
            };
            err_val = serde_json::json!({
                "error": "upstream_error_truncated",
                "operation_id": op_id,
                "status": status,
                "content_type": content_type,
                "response_bytes": bytes,
                "max_bytes": MAX_RAW_RESPONSE_BYTES,
                "body_preview": body_preview,
            });
            bytes = serde_json::to_vec(&err_val).map(|v| v.len()).unwrap_or(0);
        } else if kind != BodyKind::Json {
            // Key-based redaction cannot sanitize plain text or proxy error pages.
            err_val["body"] = Value::Null;
            bytes = serde_json::to_vec(&err_val).map(|v| v.len()).unwrap_or(0);
        }
        return Ok((
            CallToolResult::structured_error(err_val).into(),
            RawQueryTelemetry {
                operation_id: op_id,
                spec_source,
                response_bytes: bytes,
                redacted_count: redacted.len(),
                outcome: RawQueryOutcome::UpstreamError,
            },
        ));
    }

    if kind != BodyKind::Json {
        let payload = build_policy_error_payload(
            if kind == BodyKind::Binary {
                "binary_response_denied"
            } else {
                "non_json_response_denied"
            },
            &op_id,
            format!("Operation '{op_id}' returned a non-JSON response."),
            "Use discover_raw_data to choose a JSON read operation or pass JSON parameters.",
        );
        return Ok((
            CallToolResult::structured_error(payload).into(),
            RawQueryTelemetry {
                operation_id: op_id,
                spec_source,
                response_bytes: 0,
                redacted_count: 0,
                outcome: RawQueryOutcome::PolicyDenied,
            },
        ));
    }
    let mut data = extract_result_value(&raw_result);
    let redacted_fields = redact_sensitive_fields(&mut data);
    let redacted_count = redacted_fields.len();

    let (
        total_items,
        returned_items,
        meta_offset,
        meta_limit,
        has_more,
        next_offset,
        shape_summary,
    ) = if let Value::Array(items) = data {
        let total = items.len();
        let start = offset.min(total);
        let end = (start.saturating_add(limit)).min(total);
        let sliced = items[start..end].to_vec();
        let returned = sliced.len();
        let more = end < total;
        data = Value::Array(sliced);
        let shape = serde_json::json!({
            "kind": "array",
            "total_items": total,
            "returned_items": returned,
        });
        (
            Some(total),
            Some(returned),
            Some(offset),
            Some(limit),
            Some(more),
            more.then_some(end),
            shape,
        )
    } else {
        let kind = if data.is_object() { "object" } else { "scalar" };
        (
            None,
            None,
            None,
            None,
            None,
            None,
            serde_json::json!({ "kind": kind }),
        )
    };

    if let Some(ref fields) = input.fields {
        data = project_value_fields(&data, fields);
    }

    let sample_keys = collect_sample_keys(&data);
    let mut output = QueryRawDataOutput {
        operation_id: op_id.clone(),
        data,
        meta: QueryRawDataMeta {
            spec_source,
            total_items,
            returned_items,
            offset: meta_offset,
            limit: meta_limit,
            has_more,
            next_offset,
            applied_fields: input.fields.clone(),
            redacted_fields,
            response_bytes: 0,
        },
    };

    let response_bytes = serde_json::to_vec(&output)
        .map(|v| v.len())
        .unwrap_or(usize::MAX);
    output.meta.response_bytes = response_bytes;
    let final_bytes = serde_json::to_vec(&output)
        .map(|v| v.len())
        .unwrap_or(response_bytes);
    output.meta.response_bytes = final_bytes;

    if final_bytes > MAX_RAW_RESPONSE_BYTES {
        let err_payload = serde_json::json!({
            "error": "response_too_large",
            "operation_id": op_id,
            "response_bytes": final_bytes,
            "max_bytes": MAX_RAW_RESPONSE_BYTES,
            "shape": shape_summary,
            "sample_keys": sample_keys,
            "guidance": "Pass `fields` to select only required properties (e.g. [\"id\", \"start_date_local\", \"name\"]), reduce `limit`, or narrow the date range parameters."
        });
        return Ok((
            CallToolResult::structured_error(err_payload).into(),
            RawQueryTelemetry {
                operation_id: op_id,
                spec_source,
                response_bytes: final_bytes,
                redacted_count,
                outcome: RawQueryOutcome::TooLarge,
            },
        ));
    }

    let response = Json(output).into_call_tool_result()?;
    Ok((
        response,
        RawQueryTelemetry {
            operation_id: op_id,
            spec_source,
            response_bytes: final_bytes,
            redacted_count,
            outcome: RawQueryOutcome::Success,
        },
    ))
}

fn find_missing_required_param(
    op: &DynamicOperation,
    params: &Map<String, Value>,
) -> Option<String> {
    let required_names: BTreeSet<&str> = op
        .tool
        .input_schema
        .get("required")
        .and_then(Value::as_array)
        .map_or_default(|arr| arr.iter().filter_map(Value::as_str).collect());

    for spec in &op.params {
        if spec.auto_injected || is_format_suffix_param(&spec.name) {
            continue;
        }
        let is_required =
            spec.location == ParamLocation::Path || required_names.contains(spec.name.as_str());
        if !is_required {
            continue;
        }
        let present = params.contains_key(&spec.name)
            || (spec.name == "id"
                && (params.contains_key("activity_id") || params.contains_key("activityId")));
        if !present {
            return Some(spec.name.clone());
        }
    }

    None
}

fn extract_result_value(result: &CallToolResult) -> Value {
    if let Some(sc) = result.structured_content.as_ref() {
        return sc.clone();
    }
    if let Some(text) = result.content.first().and_then(|c| c.as_text())
        && let Ok(parsed) = serde_json::from_str::<Value>(&text.text)
    {
        return parsed;
    }
    Value::Null
}

fn collect_sample_keys(data: &Value) -> Vec<String> {
    let obj = match data {
        Value::Object(map) => Some(map),
        Value::Array(items) => items.iter().find_map(Value::as_object),
        _ => None,
    };
    obj.map_or_default(|map| map.keys().take(MAX_SAMPLE_KEYS).cloned().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dynamic::{DynamicRuntimeConfig, parse_openapi_spec};
    use intervals_icu_client::http_client::{IntervalsTransport, ReqwestIntervalsClient};
    use secrecy::SecretString;
    use std::collections::HashSet;
    use wiremock::matchers::{method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn test_spec() -> Value {
        serde_json::json!({
            "openapi": "3.0.0",
            "info": {"title": "Test", "version": "1.0.0"},
            "paths": {
                "/api/v1/athlete/{id}/activities{ext}": {
                    "get": {
                        "operationId": "listActivities",
                        "tags": ["Activities"],
                        "parameters": [
                            {"name": "id", "in": "path", "required": true, "schema": {"type": "string"}},
                            {"name": "ext", "in": "path", "required": false, "schema": {"type": "string"}},
                            {"name": "oldest", "in": "query", "required": true, "schema": {"type": "string"}}
                        ]
                    }
                },
                "/api/v1/athlete/{id}": {
                    "get": {
                        "operationId": "getAthlete",
                        "tags": ["Athletes"],
                        "parameters": [
                            {"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}
                        ]
                    }
                },
                "/api/v1/athlete/{id}/events": {
                    "post": {
                        "operationId": "createEvent",
                        "tags": ["Events"]
                    }
                },
                "/api/v1/activity/{id}/fit-file": {
                    "get": {
                        "operationId": "downloadActivityFitFile",
                        "tags": ["Activities"],
                        "parameters": [
                            {"name": "id", "in": "path", "required": true, "schema": {"type": "string"}}
                        ]
                    }
                }
            }
        })
    }

    fn test_runtime_and_registry(base_url: &str) -> (DynamicRuntime, DynamicRegistry) {
        let transport = IntervalsTransport::new().unwrap();
        let typed = ReqwestIntervalsClient::with_transport(
            base_url,
            "i999",
            SecretString::new("api-secret".into()),
            &transport,
        );
        let runtime = DynamicRuntime::new(
            DynamicRuntimeConfig::builder()
                .base_url(base_url)
                .athlete_id("i999")
                .api_key("api-secret")
                .build(),
        )
        .with_typed_client(typed);
        let registry = parse_openapi_spec(&test_spec(), &HashSet::new(), &HashSet::new()).unwrap();
        (runtime, registry)
    }

    fn into_result(resp: CallToolResponse) -> CallToolResult {
        match resp {
            CallToolResponse::Complete(res) => res,
            other => panic!("expected Complete CallToolResponse, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn query_raw_data_executes_paginates_projects_and_redacts() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/athlete/i999/activities"))
            .and(query_param("oldest", "2026-01-01"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {"id": "a1", "name": "Run 1", "gear": {"name": "Shoe A", "id": "g1"}, "icu_api_key": "leak"},
                {"id": "a2", "name": "Run 2", "gear": {"name": "Shoe B", "id": "g2"}, "shareToken": "leak2"},
                {"id": "a3", "name": "Run 3", "gear": {"name": "Shoe C", "id": "g3"}}
            ])))
            .mount(&server)
            .await;

        let (runtime, registry) = test_runtime_and_registry(&server.uri());
        let args = serde_json::from_value::<JsonObject>(serde_json::json!({
            "operation_id": "listActivities",
            "params": {"oldest": "2026-01-01"},
            "fields": ["id", "gear.name"],
            "offset": 1,
            "limit": 1
        }))
        .unwrap();

        let (resp, telemetry) =
            execute_query_raw_data(&runtime, None, &registry, SpecSource::Live, Some(args))
                .await
                .unwrap();
        let resp = into_result(resp);
        assert_ne!(resp.is_error, Some(true));
        assert_eq!(telemetry.outcome, RawQueryOutcome::Success);
        assert_eq!(telemetry.redacted_count, 2);

        let sc = resp.structured_content.unwrap();
        assert_eq!(sc["operation_id"], "listActivities");
        assert_eq!(
            sc["data"],
            serde_json::json!([{"id": "a2", "gear": {"name": "Shoe B"}}])
        );
        assert_eq!(sc["meta"]["spec_source"], "live");
        assert_eq!(sc["meta"]["total_items"], 3);
        assert_eq!(sc["meta"]["returned_items"], 1);
        assert_eq!(sc["meta"]["offset"], 1);
        assert_eq!(sc["meta"]["limit"], 1);
        assert_eq!(sc["meta"]["has_more"], true);
        assert_eq!(sc["meta"]["next_offset"], 2);
        assert_eq!(
            sc["meta"]["redacted_fields"],
            serde_json::json!(["icu_api_key", "shareToken"])
        );
    }

    #[tokio::test]
    async fn query_raw_data_rejects_write_download_non_json_ext_and_athlete_override() {
        let server = MockServer::start().await;
        let (runtime, registry) = test_runtime_and_registry(&server.uri());

        for (op_id, params, expected_err) in [
            (
                "createEvent",
                serde_json::json!({}),
                "write_operation_denied",
            ),
            (
                "downloadActivityFitFile",
                serde_json::json!({"id": "a1"}),
                "binary_download_denied",
            ),
            (
                "listActivities",
                serde_json::json!({"oldest": "2026-01-01", "ext": ".csv"}),
                "invalid_params",
            ),
            (
                "listActivities",
                serde_json::json!({"oldest": "2026-01-01", "id": "other-athlete"}),
                "invalid_params",
            ),
            (
                "listActivities",
                serde_json::json!({}),
                "missing_required_parameter",
            ),
        ] {
            let args = serde_json::from_value::<JsonObject>(serde_json::json!({
                "operation_id": op_id,
                "params": params
            }))
            .unwrap();
            let (resp, _) =
                execute_query_raw_data(&runtime, None, &registry, SpecSource::Live, Some(args))
                    .await
                    .unwrap();
            let resp = into_result(resp);
            assert_eq!(resp.is_error, Some(true), "expected error for {op_id}");
            assert_eq!(resp.structured_content.unwrap()["error"], expected_err);
        }
    }

    #[tokio::test]
    async fn query_raw_data_enforces_48kb_response_cap_with_guidance() {
        let server = MockServer::start().await;
        let big_note = "x".repeat(60_000);
        Mock::given(method("GET"))
            .and(path("/api/v1/athlete/i999"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "id": "i999",
                "name": "Athlete",
                "bio": big_note
            })))
            .mount(&server)
            .await;

        let (runtime, registry) = test_runtime_and_registry(&server.uri());
        let args = serde_json::from_value::<JsonObject>(serde_json::json!({
            "operation_id": "getAthlete"
        }))
        .unwrap();
        let (resp, telemetry) =
            execute_query_raw_data(&runtime, None, &registry, SpecSource::Live, Some(args))
                .await
                .unwrap();
        let resp = into_result(resp);
        assert_eq!(resp.is_error, Some(true));
        assert_eq!(telemetry.outcome, RawQueryOutcome::TooLarge);
        let sc = resp.structured_content.unwrap();
        assert_eq!(sc["error"], "response_too_large");
        assert_eq!(sc["max_bytes"], MAX_RAW_RESPONSE_BYTES);
        assert!(
            sc["sample_keys"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("id"))
        );
        assert!(sc["guidance"].as_str().unwrap().contains("fields"));
    }

    #[tokio::test]
    async fn raw_http_failure_keeps_status_and_matches_error_schema() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/athlete/i999"))
            .respond_with(
                ResponseTemplate::new(403)
                    .set_body_json(serde_json::json!({"api_key":"private-value"})),
            )
            .mount(&server)
            .await;
        let (runtime, registry) = test_runtime_and_registry(&server.uri());
        let args =
            serde_json::from_value(serde_json::json!({"operation_id":"getAthlete"})).unwrap();
        let (resp, _) =
            execute_query_raw_data(&runtime, None, &registry, SpecSource::Live, Some(args))
                .await
                .unwrap();
        let result = into_result(resp);
        assert_eq!(result.is_error, Some(true));
        let payload = result.structured_content.unwrap();
        assert_eq!(payload["status"], 403);
        assert!(!payload.to_string().contains("private-value"));
        assert_eq!(payload["error"], "upstream_error");
    }

    #[test]
    fn query_tool_has_valid_annotations_and_schemas() {
        let tool = query_raw_data_tool();
        assert_eq!(tool.name.as_ref(), "query_raw_data");
        let ann = tool.annotations.unwrap();
        assert_eq!(ann.read_only_hint, Some(true));
        assert_eq!(ann.destructive_hint, Some(false));
        assert_eq!(ann.idempotent_hint, Some(true));
        assert_eq!(ann.open_world_hint, Some(true));
        assert!(tool.output_schema.is_some());
    }

    #[tokio::test]
    async fn query_raw_data_rejects_empty_fields_and_caps_oversized_upstream_errors_and_binary_body()
     {
        let server = MockServer::start().await;
        let big_html = format!("<html>{}</html>", "E".repeat(60_000));
        Mock::given(method("GET"))
            .and(path("/api/v1/athlete/i999"))
            .respond_with(
                ResponseTemplate::new(502)
                    .insert_header("content-type", "text/html")
                    .set_body_string(big_html),
            )
            .mount(&server)
            .await;

        let (runtime, registry) = test_runtime_and_registry(&server.uri());

        // 1. Empty fields array must be rejected with invalid_params.
        let empty_fields_args = serde_json::from_value::<JsonObject>(serde_json::json!({
            "operation_id": "getAthlete",
            "fields": []
        }))
        .unwrap();
        let err = execute_query_raw_data(
            &runtime,
            None,
            &registry,
            SpecSource::Live,
            Some(empty_fields_args),
        )
        .await
        .unwrap_err();
        assert_eq!(err.code, rmcp::model::ErrorCode::INVALID_PARAMS);

        // 2. Oversized 502 HTML error payload must be truncated under 48 KB.
        let err_args = serde_json::from_value::<JsonObject>(serde_json::json!({
            "operation_id": "getAthlete"
        }))
        .unwrap();
        let (resp, telemetry) =
            execute_query_raw_data(&runtime, None, &registry, SpecSource::Live, Some(err_args))
                .await
                .unwrap();
        let resp = into_result(resp);
        assert_eq!(resp.is_error, Some(true));
        assert_eq!(telemetry.outcome, RawQueryOutcome::UpstreamError);
        assert!(telemetry.response_bytes <= MAX_RAW_RESPONSE_BYTES);
        let sc = resp.structured_content.unwrap();
        assert_eq!(sc["error"], "upstream_error_truncated");
        assert_eq!(sc["status"], 502);
        assert!(sc["body_preview"].is_null());

        // 3. Binary sentinel body from an unlisted GET endpoint must be rejected.
        let bin_server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/athlete/i999"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/octet-stream")
                    .set_body_bytes(vec![0xff, 0xfe, 0x00, 0x01]),
            )
            .mount(&bin_server)
            .await;
        let (bin_runtime, _) = test_runtime_and_registry(&bin_server.uri());
        let bin_args = serde_json::from_value::<JsonObject>(serde_json::json!({
            "operation_id": "getAthlete"
        }))
        .unwrap();
        let (bin_resp, bin_telemetry) = execute_query_raw_data(
            &bin_runtime,
            None,
            &registry,
            SpecSource::Live,
            Some(bin_args),
        )
        .await
        .unwrap();
        let bin_resp = into_result(bin_resp);
        assert_eq!(bin_resp.is_error, Some(true));
        assert_eq!(bin_telemetry.outcome, RawQueryOutcome::PolicyDenied);
        assert_eq!(
            bin_resp.structured_content.unwrap()["error"],
            "binary_response_denied"
        );
    }
}
