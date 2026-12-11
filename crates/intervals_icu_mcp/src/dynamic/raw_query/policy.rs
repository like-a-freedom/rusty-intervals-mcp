//! Eligibility policy, parameter validation, schema sanitization, and secret redaction
//! for the read-only dynamic query seam.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use crate::dynamic::types::{DynamicOperation, ParamLocation, is_sensitive_field_key};

/// Hard maximum serialized JSON response size (48 KB) returned by `query_raw_data`.
pub const MAX_RAW_RESPONSE_BYTES: usize = 49_152;

/// OpenAPI `operationId` denylist for binary/file-download `GET` operations.
pub const BINARY_DOWNLOAD_DENYLIST: &[&str] = &[
    "downloadActivityFile",
    "downloadActivityFitFile",
    "downloadActivityGpxFile",
    "downloadActivitiesAsCSV",
    "downloadWorkout_1",
    "downloadWorkouts",
];

/// Reason an OpenAPI operation is ineligible for the read-only query seam.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawQueryDenial {
    NotGetMethod {
        operation_id: String,
        method: String,
    },
    BinaryDownloadDenied {
        operation_id: String,
        reason: String,
    },
}

impl RawQueryDenial {
    pub fn error_code(&self) -> &'static str {
        match self {
            Self::NotGetMethod { .. } => "write_operation_denied",
            Self::BinaryDownloadDenied { .. } => "binary_download_denied",
        }
    }

    pub fn to_error_payload(&self) -> Value {
        match self {
            Self::NotGetMethod {
                operation_id,
                method,
            } => serde_json::json!({
                "error": self.error_code(),
                "operation_id": operation_id,
                "method": method,
                "message": format!(
                    "Operation '{operation_id}' uses HTTP {method}; the read-only query seam only permits GET operations."
                ),
                "guidance": "Use curated coaching intents for all mutations (plan_training, modify_training, manage_profile, manage_gear)."
            }),
            Self::BinaryDownloadDenied {
                operation_id,
                reason,
            } => serde_json::json!({
                "error": self.error_code(),
                "operation_id": operation_id,
                "message": format!(
                    "Operation '{operation_id}' is excluded from the read-only JSON query seam: {reason}."
                ),
                "guidance": "Use discover_raw_data to find JSON read operations instead of binary/file downloads."
            }),
        }
    }
}

/// Gate an OpenAPI operation for read-only JSON eligibility.
pub fn is_eligible_read_operation(op: &DynamicOperation) -> Result<(), RawQueryDenial> {
    if op.method != reqwest::Method::GET {
        return Err(RawQueryDenial::NotGetMethod {
            operation_id: op.name.clone(),
            method: op.method.to_string(),
        });
    }

    if BINARY_DOWNLOAD_DENYLIST.contains(&op.name.as_str()) {
        return Err(RawQueryDenial::BinaryDownloadDenied {
            operation_id: op.name.clone(),
            reason: "operation is on the binary/file-download denylist".to_string(),
        });
    }

    let path_lower = op.path_template.trim().to_ascii_lowercase();
    const FORBIDDEN_SUFFIXES: &[&str] = &[".csv", ".zip", "/file", "/fit-file", "/gpx-file"];
    if let Some(suffix) = FORBIDDEN_SUFFIXES
        .iter()
        .find(|suffix| path_lower.ends_with(*suffix))
    {
        return Err(RawQueryDenial::BinaryDownloadDenied {
            operation_id: op.name.clone(),
            reason: format!("path suffix '{suffix}' returns non-JSON file data"),
        });
    }

    Ok(())
}

/// Returns `true` if `name` is an OpenAPI path/query format suffix parameter locked to JSON.
pub fn is_format_suffix_param(name: &str) -> bool {
    name == "ext" || name == "format"
}

/// Validate caller-supplied `params` against the operation's parameter specs.
pub fn validate_query_params(
    op: &DynamicOperation,
    params: &Map<String, Value>,
) -> Result<(), String> {
    for param in &op.params {
        if param.auto_injected && params.contains_key(&param.name) {
            return Err(format!(
                "Parameter '{}' is auto-injected from authentication and must not be supplied by the caller.",
                param.name
            ));
        }
    }

    for suffix_key in ["ext", "format"] {
        if let Some(val) = params.get(suffix_key) {
            let is_query_format = suffix_key == "format"
                && op
                    .params
                    .iter()
                    .any(|p| p.name == "format" && p.location == ParamLocation::Query);
            let allowed = val.as_str().is_some_and(|s| {
                s.is_empty()
                    || s.eq_ignore_ascii_case(".json")
                    || (is_query_format && s.eq_ignore_ascii_case("json"))
            });
            if !allowed {
                return Err(format!(
                    "Parameter '{suffix_key}' only permits JSON responses (omit it or pass '.json'); received {val}."
                ));
            }
        }
    }

    Ok(())
}

/// Produce a caller-facing parameter JSON Schema for `discover_raw_data(operation_id=...)`
/// with internal response controls (`compact`, `fields`, `body_only`) and format suffixes
/// (`ext`, `format`) stripped.
pub fn sanitize_inspect_parameters(op: &DynamicOperation) -> Value {
    let raw_schema = op.tool.input_schema.as_ref();
    let mut sanitized_props = Map::new();

    if let Some(props) = raw_schema.get("properties").and_then(Value::as_object) {
        for (key, schema) in props {
            if is_format_suffix_param(key)
                || matches!(key.as_str(), "compact" | "fields" | "body_only")
            {
                continue;
            }
            sanitized_props.insert(key.clone(), schema.clone());
        }
    }

    let mut out = Map::new();
    out.insert("type".to_string(), Value::String("object".to_string()));
    out.insert("properties".to_string(), Value::Object(sanitized_props));

    if let Some(required) = raw_schema.get("required").and_then(Value::as_array) {
        let filtered_required: Vec<Value> = required
            .iter()
            .filter(|item| {
                item.as_str()
                    .is_some_and(|name| !is_format_suffix_param(name))
            })
            .cloned()
            .collect();
        if !filtered_required.is_empty() {
            out.insert("required".to_string(), Value::Array(filtered_required));
        }
    }

    Value::Object(out)
}

/// Recursively remove sensitive credential/token keys from a JSON payload,
/// returning the deduplicated list of redacted key names.
pub fn redact_sensitive_fields(value: &mut Value) -> Vec<String> {
    let mut redacted = BTreeSet::new();
    redact_recursive(value, &mut redacted);
    redacted.into_iter().collect()
}

fn redact_recursive(value: &mut Value, redacted: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            let keys_to_remove: Vec<String> = map
                .keys()
                .filter(|k| is_sensitive_field_key(k))
                .cloned()
                .collect();
            for key in keys_to_remove {
                map.remove(&key);
                redacted.insert(key);
            }
            for child in map.values_mut() {
                redact_recursive(child, redacted);
            }
        }
        Value::Array(items) => {
            for item in items {
                redact_recursive(item, redacted);
            }
        }
        _ => {}
    }
}

/// Build a structured validation/policy error payload for `CallToolResult::structured_error`.
pub fn build_policy_error_payload(
    error_code: &str,
    operation_id: &str,
    message: impl Into<String>,
    guidance: impl Into<String>,
) -> Value {
    serde_json::json!({
        "error": error_code,
        "operation_id": operation_id,
        "message": message.into(),
        "guidance": guidance.into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dynamic::types::{ParamLocation, ParamSpec};
    use rmcp::model::Tool;
    use serde_json::json;

    fn make_op(name: &str, method: reqwest::Method, path_template: &str) -> DynamicOperation {
        DynamicOperation {
            name: name.to_string(),
            method,
            path_template: path_template.to_string(),
            description: "test".to_string(),
            tags: vec![],
            params: vec![],
            has_json_body: false,
            tool: Tool::new(
                name.to_string(),
                "test".to_string(),
                std::sync::Arc::new(Map::new()),
            ),
            output_schema: None,
            response_shape: None,
            response_fields: vec![],
        }
    }

    #[test]
    fn eligible_read_operation_allows_json_get_and_rejects_writes_and_downloads() {
        assert!(
            is_eligible_read_operation(&make_op(
                "listActivities",
                reqwest::Method::GET,
                "/api/v1/athlete/{id}/activities{ext}"
            ))
            .is_ok()
        );

        for method in [
            reqwest::Method::POST,
            reqwest::Method::PUT,
            reqwest::Method::PATCH,
            reqwest::Method::DELETE,
        ] {
            let denial = is_eligible_read_operation(&make_op("mutate", method, "/api/v1/events"))
                .unwrap_err();
            assert_eq!(denial.error_code(), "write_operation_denied");
        }

        for denied in BINARY_DOWNLOAD_DENYLIST {
            let denial =
                is_eligible_read_operation(&make_op(denied, reqwest::Method::GET, "/api/v1/x"))
                    .unwrap_err();
            assert_eq!(denial.error_code(), "binary_download_denied");
        }

        for path in [
            "/api/v1/activities.csv",
            "/api/v1/export.zip",
            "/api/v1/activity/{id}/file",
            "/api/v1/activity/{id}/fit-file",
            "/api/v1/activity/{id}/gpx-file",
        ] {
            let denial = is_eligible_read_operation(&make_op("getX", reqwest::Method::GET, path))
                .unwrap_err();
            assert_eq!(denial.error_code(), "binary_download_denied");
        }
    }

    #[test]
    fn validate_query_params_rejects_auto_injected_and_non_json_suffixes() {
        let mut op = make_op(
            "listEvents",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/events",
        );
        op.params.push(ParamSpec {
            name: "id".to_string(),
            location: ParamLocation::Path,
            auto_injected: true,
        });

        let mut override_params = Map::new();
        override_params.insert("id".to_string(), json!("other-athlete"));
        assert!(validate_query_params(&op, &override_params).is_err());

        for bad_ext in [".csv", ".fit", ".gpx", ".zwo", ".mrc", ".erg"] {
            let mut bad = Map::new();
            bad.insert("ext".to_string(), json!(bad_ext));
            assert!(validate_query_params(&op, &bad).is_err());

            let mut bad_format = Map::new();
            bad_format.insert("format".to_string(), json!(bad_ext));
            assert!(validate_query_params(&op, &bad_format).is_err());
        }

        let mut ok_empty = Map::new();
        ok_empty.insert("ext".to_string(), json!(""));
        assert!(validate_query_params(&op, &ok_empty).is_ok());

        let mut ok_json = Map::new();
        ok_json.insert("ext".to_string(), json!(".json"));
        assert!(validate_query_params(&op, &ok_json).is_ok());

        // Query-located `format` permits "json" (without leading dot), whereas path-located `format` requires ".json" or "".
        let mut query_format_op = make_op(
            "listItems",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/items",
        );
        query_format_op.params.push(ParamSpec {
            name: "format".to_string(),
            location: ParamLocation::Query,
            auto_injected: false,
        });
        let mut q_json = Map::new();
        q_json.insert("format".to_string(), json!("json"));
        assert!(validate_query_params(&query_format_op, &q_json).is_ok());
        let mut p_json = Map::new();
        p_json.insert("format".to_string(), json!("json"));
        assert!(validate_query_params(&op, &p_json).is_err());
    }

    #[test]
    fn redact_sensitive_fields_removes_flat_nested_and_array_secrets() {
        let mut payload = json!({
            "id": "i123",
            "icu_api_key": "secret-key",
            "has_password": true,
            "nested": {
                "shareToken": "tok-1",
                "password": "pw",
                "apiKey": "camel-secret",
                "clientSecret": "cs-1",
                "name": "safe"
            },
            "friends": [
                {"name": "Alice", "icu_friend_invite_token": "inv-1"},
                {"name": "Bob", "access_token": "acc-1", "refreshToken": "ref-1"}
            ]
        });

        let redacted = redact_sensitive_fields(&mut payload);
        assert_eq!(
            redacted,
            vec![
                "access_token",
                "apiKey",
                "clientSecret",
                "has_password",
                "icu_api_key",
                "icu_friend_invite_token",
                "password",
                "refreshToken",
                "shareToken",
            ]
        );
        assert_eq!(payload["id"], "i123");
        assert!(payload.get("icu_api_key").is_none());
        assert!(payload.get("has_password").is_none());
        assert_eq!(payload["nested"], json!({"name": "safe"}));
        assert_eq!(
            payload["friends"],
            json!([{"name": "Alice"}, {"name": "Bob"}])
        );
    }
}
