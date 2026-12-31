//! Tests for dynamic OpenAPI tool dispatch.
//!
//! These tests verify:
//! - HTTP request building from operation metadata
//! - Path parameter substitution
//! - Query parameter encoding
//! - JSON body handling
//! - Response parsing and compact mode
//! - Error handling

use intervals_icu_mcp::dynamic::{DynamicOperation, ParamLocation, ParamSpec};
use rmcp::model::JsonObject;
use serde_json::json;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

#[tokio::test]
async fn submax_analysis_dispatch_uses_activity_not_athlete_id() {
    let spec = serde_json::from_str(include_str!(
        "fixtures/intervals-icu-workout-openapi-2026-12-10.json"
    ))
    .unwrap();
    let registry = intervals_icu_mcp::dynamic::parse_openapi_spec(
        &spec,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    let upstream = MockServer::start().await;
    let result = json!({"status":"INSUFFICIENT_DATA","baselineTests":0});
    Mock::given(method("GET"))
        .and(path("/api/v1/activity/i123/sft-analysis"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&result))
        .expect(1)
        .mount(&upstream)
        .await;
    let args = JsonObject::from_iter([("id".into(), json!("i123"))]);
    let response = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &upstream.uri(),
        "i111",
        "test-key",
        registry.operation("getSFTAnalysis").unwrap(),
        Some(&args),
    )
    .await
    .unwrap();
    assert_eq!(response.structured_content.unwrap(), result);
}

#[tokio::test]
async fn training_context_dispatch_keeps_the_athlete_and_folder_paths_distinct() {
    let spec = serde_json::from_str(include_str!(
        "fixtures/intervals-icu-workout-openapi-2026-12-10.json"
    ))
    .unwrap();
    let registry = intervals_icu_mcp::dynamic::parse_openapi_spec(
        &spec,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    let mock = MockServer::start().await;
    for (name, route, args, data) in [
        (
            "getAthleteTrainingPlan",
            "/api/v1/athlete/i111/training-plan",
            None,
            json!({"training_plan_id":42}),
        ),
        (
            "listFolderWorkouts",
            "/api/v1/athlete/i111/folders/42/workouts",
            Some(JsonObject::from_iter([("folderId".into(), json!(42))])),
            json!([{"id":7,"name":"Easy","folder_id":42}]),
        ),
    ] {
        let _mount = Mock::given(method("GET"))
            .and(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_json(&data))
            .expect(1)
            .mount_as_scoped(&mock)
            .await;
        let result = intervals_icu_mcp::dynamic::dispatch_operation(
            &reqwest::Client::new(),
            &mock.uri(),
            "i111",
            "test-key",
            registry.operation(name).unwrap(),
            args.as_ref(),
        )
        .await
        .unwrap();
        assert_eq!(result.structured_content.unwrap(), data);
    }
}

#[tokio::test]
async fn historical_events_dispatch_as_json_with_local_date_bounds() {
    let spec = serde_json::from_str(include_str!(
        "fixtures/intervals-icu-workout-openapi-2026-12-10.json"
    ))
    .unwrap();
    let registry = intervals_icu_mcp::dynamic::parse_openapi_spec(
        &spec,
        &Default::default(),
        &Default::default(),
    )
    .unwrap();
    let operation = registry.operation("listEvents").unwrap();
    let mock = MockServer::start().await;
    let day = "2026-12-10";
    let events = json!([{"id":42,"start_date_local":"2026-12-10T09:00:00","name":"Workout","category":"WORKOUT"}]);
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/i111/events"))
        .and(query_param("oldest", day))
        .and(query_param("newest", day))
        .respond_with(ResponseTemplate::new(200).set_body_json(&events))
        .expect(1)
        .mount(&mock)
        .await;
    let args =
        JsonObject::from_iter([("oldest".into(), json!(day)), ("newest".into(), json!(day))]);
    let response = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock.uri(),
        "i111",
        "test-key",
        operation,
        Some(&args),
    )
    .await
    .unwrap();
    assert_eq!(response.structured_content.unwrap(), events);
}

/// Helper to create a test DynamicOperation
fn create_test_operation(
    name: impl Into<String>,
    method: reqwest::Method,
    path_template: &str,
) -> DynamicOperation {
    use rmcp::model::Tool;

    let schema: JsonObject = serde_json::Map::new();
    let name_str = name.into();
    DynamicOperation {
        name: name_str.clone(),
        method,
        path_template: path_template.to_string(),
        description: "Test operation".to_string(),
        tags: vec![],
        params: vec![],
        has_json_body: false,
        tool: Tool::new(name_str, "Test operation", schema),
        output_schema: None,
        response_shape: None,
        response_fields: vec![],
    }
}

/// Helper to add a path parameter to operation
fn with_path_param(mut op: DynamicOperation, name: &str, auto_injected: bool) -> DynamicOperation {
    op.params.push(ParamSpec {
        name: name.to_string(),
        location: ParamLocation::Path,
        auto_injected,
    });
    op
}

/// Helper to add a query parameter to operation
fn with_query_param(mut op: DynamicOperation, name: &str) -> DynamicOperation {
    op.params.push(ParamSpec {
        name: name.to_string(),
        location: ParamLocation::Query,
        auto_injected: false,
    });
    op
}

#[tokio::test]
async fn test_dispatch_get_request() {
    let mock_server = MockServer::start().await;

    // Mock endpoint
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/test_athlete/profile"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "test_athlete",
            "name": "Test User"
        })))
        .mount(&mock_server)
        .await;

    let operation = with_path_param(
        create_test_operation(
            "getProfile",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/profile",
        ),
        "id",
        false,
    );

    let args = Some(
        json!({
            "id": "test_athlete"
        })
        .as_object()
        .unwrap()
        .clone(),
    );

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "test_athlete",
        "test_api_key",
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_ok(), "Dispatch failed: {:?}", result.err());
    let response = result.unwrap();
    assert!(!response.content.is_empty());
}

#[tokio::test]
async fn test_dispatch_path_parameter_substitution() {
    let mock_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v1/activity/act123/streams"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "power": [100, 200, 150]
        })))
        .mount(&mock_server)
        .await;

    let operation = with_path_param(
        create_test_operation(
            "getStreams",
            reqwest::Method::GET,
            "/api/v1/activity/{id}/streams",
        ),
        "id",
        false,
    );

    let args = Some(
        json!({
            "id": "act123"
        })
        .as_object()
        .unwrap()
        .clone(),
    );

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "ignored_athlete_id",
        "test_api_key",
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_ok());
    let response = result.unwrap();
    assert!(!response.content.is_empty());
}

#[tokio::test]
async fn test_dispatch_query_parameters() {
    let mock_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/test_athlete/activities"))
        .and(query_param("limit", "5"))
        .and(query_param("days_back", "7"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "act1", "name": "Activity 1"}
        ])))
        .mount(&mock_server)
        .await;

    let mut operation = with_path_param(
        create_test_operation(
            "listActivities",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/activities",
        ),
        "id",
        true, // auto-injected athlete_id
    );
    operation = with_query_param(operation, "limit");
    operation = with_query_param(operation, "days_back");

    let args = Some(
        json!({
            "limit": 5,
            "days_back": 7
        })
        .as_object()
        .unwrap()
        .clone(),
    );

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "test_athlete",
        "test_api_key",
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_ok());
    let response = result.unwrap();
    let content = serde_json::to_string(&response.content).unwrap();
    assert!(content.contains("Activity 1"));
}

#[tokio::test]
async fn test_dispatch_post_with_json_body() {
    let mock_server = MockServer::start().await;

    Mock::given(method("POST"))
        .and(path("/api/v1/athlete/test_athlete/events"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "event123",
            "name": "Test Event"
        })))
        .mount(&mock_server)
        .await;

    let mut operation = with_path_param(
        create_test_operation(
            "createEvent",
            reqwest::Method::POST,
            "/api/v1/athlete/{id}/events",
        ),
        "id",
        true,
    );
    operation.has_json_body = true;

    let args = Some(
        json!({
            "body": {
                "name": "Test Event",
                "category": "WORKOUT"
            }
        })
        .as_object()
        .unwrap()
        .clone(),
    );

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "test_athlete",
        "test_api_key",
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_ok());
    let response = result.unwrap();
    assert!(!response.content.is_empty());
}

#[tokio::test]
async fn test_dispatch_auto_injected_athlete_id() {
    let mock_server = MockServer::start().await;

    // When auto_injected=true, path should use athlete_id from config
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/config_athlete/profile"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "config_athlete"
        })))
        .mount(&mock_server)
        .await;

    let operation = with_path_param(
        create_test_operation(
            "getProfile",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/profile",
        ),
        "id",
        true, // auto-injected
    );

    // No 'id' in args - should use athlete_id from config
    let args = Some(json!({}).as_object().unwrap().clone());

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "config_athlete",
        "test_api_key",
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_ok());
    let response = result.unwrap();
    assert!(!response.content.is_empty());
}

#[tokio::test]
async fn test_dispatch_missing_api_key() {
    let mock_server = MockServer::start().await;

    let operation = create_test_operation(
        "getProfile",
        reqwest::Method::GET,
        "/api/v1/athlete/{id}/profile",
    );

    let args = Some(
        json!({
            "id": "test_athlete"
        })
        .as_object()
        .unwrap()
        .clone(),
    );

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "test_athlete",
        "", // Empty API key
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_err());
    let error = result.unwrap_err();
    assert_eq!(
        error.message.as_ref(),
        "INTERVALS_ICU_API_KEY is required for dynamic OpenAPI tool calls"
    );
}

#[tokio::test]
async fn test_dispatch_with_empty_arguments() {
    let mock_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/test_athlete/profile"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "test_athlete"
        })))
        .mount(&mock_server)
        .await;

    let operation = with_path_param(
        create_test_operation(
            "getProfile",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/profile",
        ),
        "id",
        true, // auto-injected
    );

    // Empty arguments
    let args = Some(JsonObject::new());

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "test_athlete",
        "test_api_key",
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_ok());
    let response = result.unwrap();
    assert!(!response.content.is_empty());
}

#[tokio::test]
async fn test_dispatch_without_arguments() {
    let mock_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/test_athlete/profile"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "id": "test_athlete"
        })))
        .mount(&mock_server)
        .await;

    let operation = with_path_param(
        create_test_operation(
            "getProfile",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/profile",
        ),
        "id",
        true, // auto-injected
    );

    // No arguments at all
    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "test_athlete",
        "test_api_key",
        &operation,
        None,
    )
    .await;

    assert!(result.is_ok());
}

#[tokio::test]
async fn test_dispatch_curve_forwards_query_aliases_without_local_validation() {
    let mock_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/test_athlete/power-curves"))
        .and(query_param("type", "Ride"))
        .and(query_param("newest", "2026-03-01"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "ok": true
        })))
        .mount(&mock_server)
        .await;

    let mut operation = with_path_param(
        create_test_operation(
            "listAthletePowerCurves",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/power-curves",
        ),
        "id",
        true,
    );
    operation = with_query_param(operation, "type");
    operation = with_query_param(operation, "newest");

    let args = Some(
        json!({
            "type": "Ride",
            "newest": "2026-03-01"
        })
        .as_object()
        .unwrap()
        .clone(),
    );

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "test_athlete",
        "test_api_key",
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_ok());
    let response = result.unwrap();
    let content = serde_json::to_string(&response.content).unwrap();
    assert!(content.contains("ok"));
}

#[tokio::test]
async fn test_dispatch_curve_422_returns_upstream_error_without_local_augmentation() {
    let mock_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/test_athlete/power-curves"))
        .and(query_param("type", "Ride"))
        .respond_with(ResponseTemplate::new(422).set_body_json(json!({
            "message": "Invalid newest"
        })))
        .mount(&mock_server)
        .await;

    let mut operation = with_path_param(
        create_test_operation(
            "listAthletePowerCurves",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/power-curves",
        ),
        "id",
        true,
    );
    operation = with_query_param(operation, "type");

    let args = Some(
        json!({
            "type": "Ride",
            "body_only": false
        })
        .as_object()
        .unwrap()
        .clone(),
    );

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "test_athlete",
        "test_api_key",
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_ok());
    let response = result.unwrap();
    let content = serde_json::to_string(&response.content).unwrap();

    assert!(content.contains("Invalid newest"));
    assert!(!content.contains("likely_wrong_tool_or_params"));
    assert!(!content.contains("do_not_retry_same_arguments"));
}

#[tokio::test]
async fn test_dispatch_compact_array_with_fields() {
    let mock_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/test_athlete/activities"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "1", "name": "Run", "description": "Morning run", "distance": 5000},
            {"id": "2", "name": "Ride", "description": "Evening ride", "distance": 20000}
        ])))
        .mount(&mock_server)
        .await;

    let operation = with_path_param(
        create_test_operation(
            "listActivities",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/activities",
        ),
        "id",
        true,
    );

    let args = Some(
        json!({
            "compact": true,
            "fields": ["id", "name"]
        })
        .as_object()
        .unwrap()
        .clone(),
    );

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "test_athlete",
        "test_api_key",
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_ok());
    let response = result.unwrap();
    let content = serde_json::to_string(&response.content).unwrap();

    assert!(content.contains("1"), "id value 1 should be present");
    assert!(content.contains("Run"), "name Run should be present");
    assert!(!content.contains("Morning run"), "description filtered out");
    assert!(!content.contains("20000"), "distance filtered out");
}

#[tokio::test]
async fn test_dispatch_compact_array_without_fields() {
    let mock_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/test_athlete/activities"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id": "1", "name": "Run", "distance": 5000},
            {"id": "2", "name": "Ride", "distance": 20000}
        ])))
        .mount(&mock_server)
        .await;

    let operation = with_path_param(
        create_test_operation(
            "listActivities",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/activities",
        ),
        "id",
        true,
    );

    let args = Some(
        json!({
            "compact": true
        })
        .as_object()
        .unwrap()
        .clone(),
    );

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "test_athlete",
        "test_api_key",
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_ok());
    let response = result.unwrap();
    let content = serde_json::to_string(&response.content).unwrap();

    // Without fields filter, all values pass through
    assert!(content.contains("1"));
    assert!(content.contains("Run"));
    assert!(content.contains("5000"));
}

#[tokio::test]
async fn test_dispatch_compact_scalar_body() {
    let mock_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/test_athlete/status"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!("healthy")))
        .mount(&mock_server)
        .await;

    let operation = with_path_param(
        create_test_operation(
            "getStatus",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/status",
        ),
        "id",
        true,
    );

    let args = Some(
        json!({
            "compact": true
        })
        .as_object()
        .unwrap()
        .clone(),
    );

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "test_athlete",
        "test_api_key",
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_ok());
    let response = result.unwrap();
    let content = serde_json::to_string(&response.content).unwrap();

    assert!(content.contains("healthy"));
}

#[tokio::test]
async fn test_dispatch_body_only_false_with_200() {
    let mock_server = MockServer::start().await;

    let expected_body = json!({
        "id": "test_athlete",
        "name": "Test User"
    });

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/test_athlete/profile"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&expected_body))
        .mount(&mock_server)
        .await;

    let operation = with_path_param(
        create_test_operation(
            "getProfile",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/profile",
        ),
        "id",
        false,
    );

    let args = Some(
        json!({
            "id": "test_athlete",
            "body_only": false
        })
        .as_object()
        .unwrap()
        .clone(),
    );

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "test_athlete",
        "test_api_key",
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_ok());
    let response = result.unwrap();
    let content = serde_json::to_string(&response.content).unwrap();

    assert!(content.contains("Test User"), "user name should appear");
    // Status code 200 appears as a number in the response
    assert!(content.contains("200"), "status code 200 should appear");
}

#[tokio::test]
async fn test_dispatch_plain_text_response() {
    let mock_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/test_athlete/report"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("raw text response")
                .insert_header("content-type", "text/plain"),
        )
        .mount(&mock_server)
        .await;

    let operation = with_path_param(
        create_test_operation(
            "getReport",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/report",
        ),
        "id",
        true,
    );

    let args = Some(json!({}).as_object().unwrap().clone());

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "test_athlete",
        "test_api_key",
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_ok());
    let response = result.unwrap();
    let content = serde_json::to_string(&response.content).unwrap();

    assert!(content.contains("raw text response"));
    assert_eq!(
        response.structured_content,
        Some(json!("raw text response"))
    );
}

#[tokio::test]
async fn test_dispatch_ext_path_param_default() {
    let mock_server = MockServer::start().await;

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/test_athlete/zones"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "zone": "endurance"
        })))
        .mount(&mock_server)
        .await;

    let mut operation = with_path_param(
        create_test_operation(
            "getZones",
            reqwest::Method::GET,
            "/api/v1/athlete/{id}/zones{ext}",
        ),
        "id",
        true,
    );
    operation = with_path_param(operation, "ext", false);

    let args = Some(json!({}).as_object().unwrap().clone());

    let result = intervals_icu_mcp::dynamic::dispatch_operation(
        &reqwest::Client::new(),
        &mock_server.uri(),
        "test_athlete",
        "test_api_key",
        &operation,
        args.as_ref(),
    )
    .await;

    assert!(result.is_ok());
    let response = result.unwrap();
    assert!(!response.content.is_empty());
}

#[test]
fn discovery_searches_safe_fields_and_localized_calendar_terms() {
    use intervals_icu_mcp::dynamic::{
        SpecSource, parse_openapi_spec, raw_query::execute_discover_raw_data,
    };
    use rmcp::model::CallToolResponse;
    let spec = json!({"openapi":"3.0.0","paths":{
        "/api/v1/activity/{id}":{"get":{"operationId":"getActivity","responses":{"200":{"content":{"application/json":{"schema":{"oneOf":[
            {"type":"object","properties":{"id":{"type":"string"},"icu_rpe":{"type":"integer"},"icu_api_key":{"type":"string"}}},
            {"type":"object","properties":{"id":{"type":"string"}}}
        ]}}}}}}},
        "/api/v1/athlete/{id}/events":{"get":{"operationId":"listEvents"},"post":{"operationId":"createEvent"}}
    }});
    let registry = parse_openapi_spec(&spec, &Default::default(), &Default::default()).unwrap();
    let discover = |args: serde_json::Value| {
        let CallToolResponse::Complete(result) = execute_discover_raw_data(
            &registry,
            SpecSource::Live,
            Some(args.as_object().unwrap().clone()),
        )
        .unwrap() else {
            panic!()
        };
        result.structured_content.unwrap()
    };
    for (query, expected) in [
        ("RPE", "getActivity"),
        ("ПЛАН", "listEvents"),
        ("availability", "listEvents"),
    ] {
        let result = discover(json!({"query":query}));
        assert_eq!(result["meta"]["matched_count"], 1, "{query}");
        assert_eq!(result["operations"][0]["operation_id"], expected);
    }
    let inspected = discover(json!({"operation_id":"getActivity"}));
    assert_eq!(inspected["operation"]["response_fields"], json!(["id"]));
    assert_eq!(
        inspected["operation"]["conditional_fields"],
        json!(["icu_rpe"])
    );
    let miss = discover(json!({"query":"icu_api_key"}));
    assert_eq!(miss["meta"]["matched_count"], 0);
    assert!(miss["meta"]["suggested_queries"].is_array());
}

#[test]
fn discovery_can_locate_feedback_beyond_the_inspection_limit() {
    use intervals_icu_mcp::dynamic::{
        SpecSource, parse_openapi_spec, raw_query::execute_discover_raw_data,
    };
    use rmcp::model::CallToolResponse;
    let mut fields = json!({"icu_rpe":{"type":"number"},"icu_api_key":{"type":"string"}});
    for i in 0..250 {
        fields[format!("a{i}")] = json!({"type":"number"});
    }
    let spec = json!({"paths":{"/api/v1/activity/{id}":{"get":{"operationId":"getActivity","responses":{"200":{"content":{"application/json":{"schema":{"oneOf":[{"type":"object","properties":fields},{"type":"object","properties":{"id":{"type":"string"}}}]}}}}}}}}});
    let registry = parse_openapi_spec(&spec, &Default::default(), &Default::default()).unwrap();
    let inspect = |query: &str| {
        let args = json!({"query":query,"operation_id":"getActivity"});
        let CallToolResponse::Complete(result) = execute_discover_raw_data(
            &registry,
            SpecSource::Live,
            Some(args.as_object().unwrap().clone()),
        )
        .unwrap() else {
            panic!()
        };
        result.structured_content.unwrap()["operation"].clone()
    };
    let default = inspect("");
    assert_eq!(default["fields_truncated"], true);
    assert_eq!(default["conditional_fields"].as_array().unwrap().len(), 200);
    let rpe = inspect("RPE");
    assert_eq!(rpe["conditional_fields"], json!(["icu_rpe"]));
    assert_eq!(rpe["fields_truncated"], false);
    assert!(!inspect("api_key").to_string().contains("icu_api_key"));
}
