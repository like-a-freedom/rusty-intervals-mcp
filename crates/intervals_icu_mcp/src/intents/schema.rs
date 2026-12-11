//! Typed JSON Schema generation helper for intent handlers using `schemars`.
//!
//! Ensures every handler derives its MCP tool input schema from a single Rust
//! DTO source of truth rather than duplicating hand-written `serde_json::json!`
//! schema blocks.
//!
//! Normalizes `schemars` 1.x output for broad MCP client compatibility:
//! - Inlines local `#/$defs/...` references (so enum properties expose
//!   `"type": "string", "enum": [...]` directly on the property).
//! - Simplifies optional nullable wrappers (`anyOf: [{...}, {"type": "null"}]`
//!   and `type: ["T", "null"]`) into the non-null schema while preserving
//!   `description` and `default`.

use schemars::{JsonSchema, schema_for};
use serde_json::{Map, Value};

/// Generate a normalized JSON Schema object (`Value::Object`) for a `JsonSchema`
/// input DTO.
#[must_use]
pub(crate) fn typed_input_schema<T: JsonSchema>() -> Value {
    let schema = schema_for!(T);
    let mut value = serde_json::to_value(schema).unwrap_or_else(|_| {
        serde_json::json!({
            "type": "object",
            "properties": {}
        })
    });
    let defs = value
        .as_object_mut()
        .and_then(|obj| obj.remove("$defs"))
        .and_then(|v| match v {
            Value::Object(map) => Some(map),
            _ => None,
        })
        .unwrap_or_default();

    normalize_schema(&mut value, &defs);

    if let Some(obj) = value.as_object_mut() {
        obj.entry("type".to_string())
            .or_insert_with(|| Value::String("object".to_string()));
        obj.entry("properties".to_string())
            .or_insert_with(|| Value::Object(Map::new()));
    }
    value
}

fn normalize_schema(value: &mut Value, defs: &Map<String, Value>) {
    let Some(obj) = value.as_object_mut() else {
        return;
    };

    // 1. Inline local $ref if present, preserving outer annotations (description, default).
    if let Some(ref_path) = obj
        .get("$ref")
        .and_then(Value::as_str)
        .and_then(|s| s.strip_prefix("#/$defs/"))
        .map(ToOwned::to_owned)
        && let Some(mut resolved) = defs.get(&ref_path).cloned()
    {
        normalize_schema(&mut resolved, defs);
        obj.remove("$ref");
        if let Value::Object(resolved_map) = resolved {
            for (k, v) in resolved_map {
                obj.entry(k).or_insert(v);
            }
        }
    }

    // 2. Collapse anyOf: [<inner>, {"type": "null"}] emitted for Option<Enum>/Option<T>.
    if let Some(Value::Array(variants)) = obj.get("anyOf") {
        let non_null: Vec<&Value> = variants
            .iter()
            .filter(|variant| {
                variant
                    .as_object()
                    .and_then(|m| m.get("type"))
                    .and_then(Value::as_str)
                    != Some("null")
            })
            .collect();
        if non_null.len() == 1 && non_null.len() < variants.len() {
            let mut inner = non_null[0].clone();
            normalize_schema(&mut inner, defs);
            obj.remove("anyOf");
            if let Value::Object(inner_map) = inner {
                for (k, v) in inner_map {
                    obj.entry(k).or_insert(v);
                }
            }
        }
    }

    // 3. Simplify `type: ["T", "null"]` to `type: "T"`.
    if let Some(Value::Array(types)) = obj.get("type") {
        let non_null: Vec<&str> = types
            .iter()
            .filter_map(Value::as_str)
            .filter(|t| *t != "null")
            .collect();
        if non_null.len() == 1 {
            let single = non_null[0].to_string();
            obj.insert("type".to_string(), Value::String(single));
        }
    }

    // 4. Recurse into properties and items.
    if let Some(Value::Object(props)) = obj.get_mut("properties") {
        for prop in props.values_mut() {
            normalize_schema(prop, defs);
        }
    }
    if let Some(items) = obj.get_mut("items") {
        normalize_schema(items, defs);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use schemars::JsonSchema;
    use serde::Deserialize;

    #[derive(Deserialize, JsonSchema)]
    #[allow(dead_code)]
    struct SampleInput {
        /// Required field.
        required_name: String,
        /// Optional count.
        #[schemars(range(min = 1, max = 10))]
        count: Option<u32>,
    }

    #[test]
    fn typed_input_schema_emits_object_properties_and_required() {
        let schema = typed_input_schema::<SampleInput>();
        assert_eq!(schema["type"], "object");
        assert!(schema["properties"]["required_name"].is_object());
        assert!(schema["properties"]["count"].is_object());
        assert_eq!(schema["required"], serde_json::json!(["required_name"]));
    }
}
