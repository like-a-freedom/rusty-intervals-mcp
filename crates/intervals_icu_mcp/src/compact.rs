//! Compact and filter utilities for token-efficient responses
//!
//! This module provides the shared JSON-shaping helpers still used by the
//! intent-driven runtime and domain transformers:
//! - filtering objects/arrays to specific fields,
//! - compacting objects/arrays to default field sets,
//! - compacting serializable domain values,
//! - resolving default-vs-custom field selections in domain modules.

use serde_json::Value;

/// Compact a JSON object to only include specified fields
///
/// # Arguments
/// * `value` - The JSON value to compact
/// * `default_fields` - Default fields to include if no custom fields specified
/// * `fields` - Optional custom fields to override defaults
pub fn compact_object(value: &Value, default_fields: &[&str], fields: Option<&[String]>) -> Value {
    let fields_to_use: Vec<&str> = fields
        .map(|f| f.iter().map(|s| s.as_str()).collect())
        .unwrap_or_else(|| default_fields.to_vec());
    filter_object(value, &fields_to_use)
}

fn filter_object(value: &Value, fields: &[&str]) -> Value {
    let Some(obj) = value.as_object() else {
        return value.clone();
    };

    let mut result = serde_json::Map::new();
    for field in fields {
        if let Some(val) = obj.get(*field) {
            result.insert(field.to_string(), val.clone());
        }
    }

    Value::Object(result)
}

/// Compact an array of JSON objects
///
/// # Arguments
/// * `value` - The JSON array to compact
/// * `default_fields` - Default fields to include
/// * `fields` - Optional custom fields
/// * `limit` - Optional maximum number of items to return
pub fn compact_array(
    value: &Value,
    default_fields: &[&str],
    fields: Option<&[String]>,
    limit: Option<usize>,
) -> Value {
    let Some(arr) = value.as_array() else {
        return value.clone();
    };

    let iter = arr.iter();
    let iter: Box<dyn Iterator<Item = &Value>> = if let Some(l) = limit {
        Box::new(iter.take(l))
    } else {
        Box::new(iter)
    };

    let compacted: Vec<Value> = iter
        .map(|item| compact_object(item, default_fields, fields))
        .collect();

    Value::Array(compacted)
}

/// Filter an array to only include specified fields per object
///
/// Similar to compact_array but without applying default field sets
pub fn filter_array_fields(value: &Value, fields: &[String]) -> Value {
    let Some(arr) = value.as_array() else {
        return value.clone();
    };

    let fields_ref: Vec<&str> = fields.iter().map(|s| s.as_str()).collect();

    Value::Array(
        arr.iter()
            .map(|item| filter_object(item, &fields_ref))
            .collect(),
    )
}

/// Filter a JSON object to only include specified fields
pub fn filter_fields(value: &Value, fields: &[String]) -> Value {
    let fields_ref: Vec<&str> = fields.iter().map(|s| s.as_str()).collect();
    filter_object(value, &fields_ref)
}

/// Project a JSON object or array of objects to only include the specified
/// flat keys (`"gap"`) or dotted paths (`"gear.name"`, `"sportInfo.eftp"`),
/// preserving nested object/array structure.
pub fn project_value_fields(value: &Value, fields: &[String]) -> Value {
    match value {
        Value::Object(map) => {
            let mut dst = serde_json::Map::new();
            for field_path in fields {
                let segments: Vec<&str> = field_path
                    .split('.')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if !segments.is_empty() {
                    project_object_path(map, &mut dst, &segments);
                }
            }
            Value::Object(dst)
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| project_value_fields(item, fields))
                .collect(),
        ),
        _ => value.clone(),
    }
}

fn project_object_path(
    src: &serde_json::Map<String, Value>,
    dst: &mut serde_json::Map<String, Value>,
    segments: &[&str],
) {
    let Some((&head, tail)) = segments.split_first() else {
        return;
    };
    let Some(child) = src.get(head) else {
        return;
    };

    if tail.is_empty() {
        dst.insert(head.to_string(), child.clone());
        return;
    }

    match child {
        Value::Object(child_map) => {
            if let Some(Value::Object(dst_child)) = dst.get_mut(head) {
                project_object_path(child_map, dst_child, tail);
            } else if !dst.contains_key(head) {
                let mut dst_child = serde_json::Map::new();
                project_object_path(child_map, &mut dst_child, tail);
                if !dst_child.is_empty() {
                    dst.insert(head.to_string(), Value::Object(dst_child));
                }
            }
        }
        Value::Array(items) => {
            let projected_items = match dst.get_mut(head) {
                Some(Value::Array(existing)) if existing.len() == items.len() => {
                    for (idx, item) in items.iter().enumerate() {
                        if let (Some(src_obj), Some(Value::Object(dst_obj))) =
                            (item.as_object(), existing.get_mut(idx))
                        {
                            project_object_path(src_obj, dst_obj, tail);
                        }
                    }
                    return;
                }
                _ => items
                    .iter()
                    .map(|item| {
                        if let Some(src_obj) = item.as_object() {
                            let mut dst_obj = serde_json::Map::new();
                            project_object_path(src_obj, &mut dst_obj, tail);
                            Value::Object(dst_obj)
                        } else {
                            item.clone()
                        }
                    })
                    .collect(),
            };
            dst.insert(head.to_string(), Value::Array(projected_items));
        }
        _ => {}
    }
}

/// Compact a serializable item to a JSON object, applying default or custom fields.
///
/// This is a convenience wrapper that handles the common pattern of:
/// 1. Serializing an item to JSON
/// 2. Filtering to default fields or custom fields
///
/// # Arguments
/// * `item` - Item to serialize and compact
/// * `default_fields` - Default fields to use if no custom fields provided
/// * `fields` - Optional custom fields (overrides defaults)
pub fn compact_item<T: serde::Serialize>(
    item: &T,
    default_fields: &[&str],
    fields: Option<&[String]>,
) -> Value {
    let value = serde_json::to_value(item).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "compact_item serialization failed");
        Value::Null
    });
    compact_object(&value, default_fields, fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(serde::Serialize)]
    struct TestItem {
        id: String,
        name: String,
        extra: String,
    }

    #[test]
    fn test_compact_object_with_defaults() {
        let obj = serde_json::json!({
            "id": "123",
            "name": "Test",
            "extra": "field"
        });
        let result = compact_object(&obj, &["id", "name"], None);
        assert_eq!(result["id"], "123");
        assert_eq!(result["name"], "Test");
        assert!(result.get("extra").is_none());
    }

    #[test]
    fn test_compact_object_with_custom_fields() {
        let obj = serde_json::json!({
            "id": "123",
            "name": "Test",
            "extra": "field"
        });
        let fields = vec!["id".to_string()];
        let result = compact_object(&obj, &["id", "name"], Some(&fields));
        assert_eq!(result["id"], "123");
        assert!(result.get("name").is_none());
    }

    #[test]
    fn test_compact_array_with_limit() {
        let arr = serde_json::json!([
            {"id": "1", "name": "a"},
            {"id": "2", "name": "b"},
            {"id": "3", "name": "c"}
        ]);
        let result = compact_array(&arr, &["id"], None, Some(2));
        let result_arr = result.as_array().unwrap();
        assert_eq!(result_arr.len(), 2);
        assert_eq!(result_arr[0]["id"], "1");
    }

    #[test]
    fn test_filter_array_fields() {
        let arr = json!([
            {"id": "1", "name": "a", "extra": "x"},
            {"id": "2", "name": "b", "extra": "y"}
        ]);
        let fields = vec!["id".to_string(), "name".to_string()];
        let result = filter_array_fields(&arr, &fields);
        let result_arr = result.as_array().unwrap();
        assert_eq!(result_arr.len(), 2);
        assert!(result_arr[0].get("extra").is_none());
    }

    #[test]
    fn test_filter_array_fields_preserves_non_object_items() {
        let arr = json!([
            {"id": "1", "name": "a", "extra": "x"},
            "keep-me"
        ]);
        let fields = vec!["id".to_string()];

        let result = filter_array_fields(&arr, &fields);
        let result_arr = result.as_array().unwrap();

        assert_eq!(result_arr[0], json!({"id": "1"}));
        assert_eq!(result_arr[1], json!("keep-me"));
    }

    #[test]
    fn test_filter_fields_object() {
        let value = json!({"id":"1","name":"x","extra":"ignored"});
        let fields = vec!["id".to_string(), "name".to_string()];

        let result = filter_fields(&value, &fields);

        assert_eq!(result["id"], "1");
        assert_eq!(result["name"], "x");
        assert!(result.get("extra").is_none());
    }

    #[test]
    fn test_filter_fields_non_object_returns_clone() {
        let value = json!([1, 2, 3]);
        let fields = vec!["id".to_string()];

        let result = filter_fields(&value, &fields);

        assert_eq!(result, value);
    }

    #[test]
    fn test_compact_non_object_returns_clone() {
        let val = serde_json::json!("string value");
        let result = compact_object(&val, &["id"], None);
        assert_eq!(result, val);
    }

    #[test]
    fn test_compact_non_array_returns_clone() {
        let val = serde_json::json!({"id": "123"});
        let result = compact_array(&val, &["id"], None, None);
        assert_eq!(result, val);
    }

    #[test]
    fn test_compact_item_with_defaults() {
        let item = TestItem {
            id: "1".to_string(),
            name: "Test".to_string(),
            extra: "ignored".to_string(),
        };

        let result = compact_item(&item, &["id", "name"], None);

        assert_eq!(result["id"], "1");
        assert_eq!(result["name"], "Test");
        assert!(result.get("extra").is_none());
    }

    #[test]
    fn test_compact_item_with_custom_fields() {
        let item = TestItem {
            id: "1".to_string(),
            name: "Test".to_string(),
            extra: "included".to_string(),
        };
        let fields = vec!["id".to_string(), "extra".to_string()];

        let result = compact_item(&item, &["id", "name"], Some(&fields));

        assert_eq!(result["id"], "1");
        assert_eq!(result["extra"], "included");
        assert!(result.get("name").is_none());
    }

    #[test]
    fn test_project_value_fields_flat_and_dotted_paths() {
        let value = json!({
            "id": "act-1",
            "gap": 245.0,
            "extra": "ignored",
            "gear": {
                "id": "g1",
                "name": "Pegasus",
                "distance": 500.0
            },
            "sportInfo": [
                {"type": "Ride", "eftp": 280.0, "secret_note": "x"},
                {"type": "Run", "eftp": 310.0}
            ]
        });
        let fields = vec![
            "id".to_string(),
            "gap".to_string(),
            "gear.name".to_string(),
            "sportInfo.eftp".to_string(),
        ];

        let projected = project_value_fields(&value, &fields);
        assert_eq!(
            projected,
            json!({
                "id": "act-1",
                "gap": 245.0,
                "gear": { "name": "Pegasus" },
                "sportInfo": [
                    { "eftp": 280.0 },
                    { "eftp": 310.0 }
                ]
            })
        );

        let arr = json!([value]);
        let projected_arr = project_value_fields(&arr, &["gear.name".to_string()]);
        assert_eq!(projected_arr, json!([{ "gear": { "name": "Pegasus" } }]));
    }

    #[test]
    fn test_project_value_fields_omits_empty_nested_objects_on_missing_leaf() {
        let value = json!({
            "id": "act-1",
            "gear": { "id": "g1" }
        });
        let projected =
            project_value_fields(&value, &["id".to_string(), "gear.nonexistent".to_string()]);
        assert_eq!(projected, json!({ "id": "act-1" }));
        assert!(projected.get("gear").is_none());
    }
}
