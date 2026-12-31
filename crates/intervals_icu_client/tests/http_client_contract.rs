mod common;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::{Duration, Utc};
use intervals_icu_client::IntervalsClient;
use intervals_icu_client::http_client::ReqwestIntervalsClient;
use secrecy::SecretString;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, ResponseTemplate};

const LIVE_OPENAPI_SPEC_URL: &str = "https://intervals.icu/api/v1/docs";

async fn fetch_live_openapi_spec() -> serde_json::Value {
    reqwest::Client::new()
        .get(LIVE_OPENAPI_SPEC_URL)
        .send()
        .await
        .expect("fetch live OpenAPI spec")
        .error_for_status()
        .expect("live OpenAPI status")
        .json()
        .await
        .expect("parse live OpenAPI spec")
}

fn spec_operation<'a>(
    spec: &'a serde_json::Value,
    path_name: &str,
    method_name: &str,
) -> &'a serde_json::Value {
    spec.get("paths")
        .and_then(|paths| paths.get(path_name))
        .and_then(|path_item| path_item.get(method_name))
        .unwrap_or_else(|| panic!("missing {method_name} {path_name} in live spec"))
}

fn assert_query_param(
    spec: &serde_json::Value,
    path_name: &str,
    method_name: &str,
    param_name: &str,
) {
    let params = spec_operation(spec, path_name, method_name)
        .get("parameters")
        .and_then(serde_json::Value::as_array)
        .unwrap_or_else(|| panic!("missing parameters for {method_name} {path_name}"));
    assert!(
        params.iter().any(|param| {
            param.get("in").and_then(serde_json::Value::as_str) == Some("query")
                && param.get("name").and_then(serde_json::Value::as_str) == Some(param_name)
        }),
        "missing query param {param_name} for {method_name} {path_name}"
    );
}

#[tokio::test]
async fn activity_streams_use_documented_types_query_only_when_selected() {
    let server = common::setup_mock().await;
    let body = serde_json::json!([{"type": "time", "data": [0, 1]}]);
    Mock::given(method("GET"))
        .and(path("/api/v1/activity/i123/streams"))
        .and(query_param("types", "time,heartrate"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&body))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/activity/i123/streams"))
        .and(|request: &wiremock::Request| request.url.query().is_none())
        .respond_with(ResponseTemplate::new(200).set_body_json(&body))
        .expect(1)
        .mount(&server)
        .await;
    let client =
        ReqwestIntervalsClient::new(&server.uri(), "i111", SecretString::new("synthetic".into()))
            .unwrap();
    assert_eq!(
        client
            .get_activity_streams("i123", Some(vec!["time".into(), "heartrate".into()]))
            .await
            .unwrap(),
        body
    );
    assert_eq!(
        client.get_activity_streams("i123", None).await.unwrap(),
        body
    );
}

#[tokio::test]
async fn get_activities_around_uses_activities_around_path() {
    let mock_server = common::setup_mock().await;
    let athlete = "ath";
    let expected = serde_json::json!([
        {"id": "a-prev", "name": "Warmup Ride"}
    ]);

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/ath/activities-around"))
        .and(query_param("activity_id", "a1"))
        .and(query_param("limit", "5"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&expected))
        .mount(&mock_server)
        .await;

    let client =
        ReqwestIntervalsClient::new(&mock_server.uri(), athlete, SecretString::new("key".into()))
            .expect("new");
    let res = client
        .get_activities_around("a1", Some(5), None)
        .await
        .expect("activities around response");
    assert_eq!(res, expected);
}

#[tokio::test]
async fn apply_sport_settings_uses_put() {
    let mock_server = common::setup_mock().await;
    let sport = "Run";
    let athlete = "ath";

    Mock::given(method("GET"))
        .and(path(format!("/api/v1/athlete/{athlete}/sport-settings")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"id": 1_783_043, "types": ["Run", "VirtualRun", "TrailRun"]}
        ])))
        .mount(&mock_server)
        .await;

    Mock::given(method("PUT"))
        .and(path("/api/v1/athlete/ath/sport-settings/1783043/apply"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({"status":"ok"})))
        .mount(&mock_server)
        .await;

    let client =
        ReqwestIntervalsClient::new(&mock_server.uri(), athlete, SecretString::new("key".into()))
            .expect("new");
    let res = client.apply_sport_settings(sport).await;
    assert!(res.is_ok());
    let v = res.unwrap();
    assert_eq!(v.get("status").and_then(|s| s.as_str()), Some("ok"));
}

#[tokio::test]
async fn get_wellness_translates_days_back_to_oldest_and_newest() {
    let mock_server = common::setup_mock().await;
    let athlete = "ath";
    let before = Utc::now().date_naive();

    Mock::given(method("GET"))
        .and(path(format!("/api/v1/athlete/{athlete}/wellness")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
        .mount(&mock_server)
        .await;

    let client =
        ReqwestIntervalsClient::new(&mock_server.uri(), athlete, SecretString::new("key".into()))
            .expect("new");
    let res = client
        .get_wellness(Some(5))
        .await
        .expect("wellness response");
    let after = Utc::now().date_naive();

    assert_eq!(res, serde_json::json!([]));

    let requests = mock_server
        .received_requests()
        .await
        .expect("received requests should be available");
    assert_eq!(requests.len(), 1);

    let query: std::collections::HashMap<String, String> = requests[0]
        .url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();

    let newest = query.get("newest").expect("newest query param");
    let oldest = query.get("oldest").expect("oldest query param");

    let before_newest = before.to_string();
    let after_newest = after.to_string();
    let before_oldest = (before - Duration::days(5)).to_string();
    let after_oldest = (after - Duration::days(5)).to_string();

    assert!(
        (newest == &before_newest && oldest == &before_oldest)
            || (newest == &after_newest && oldest == &after_oldest),
        "unexpected wellness date window: oldest={oldest}, newest={newest}"
    );
}

#[tokio::test]
async fn get_events_translates_days_back_to_oldest_and_newest() {
    let mock_server = common::setup_mock().await;
    let athlete = "ath";
    let before = Utc::now().date_naive();
    let event_day = before.to_string();

    Mock::given(method("GET"))
        .and(path(format!("/api/v1/athlete/{athlete}/events")))
        .and(query_param("limit", "3"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {
                "id": "evt-1",
                "start_date_local": event_day,
                "name": "Workout",
                "category": "WORKOUT"
            }
        ])))
        .mount(&mock_server)
        .await;

    let client =
        ReqwestIntervalsClient::new(&mock_server.uri(), athlete, SecretString::new("key".into()))
            .expect("new");
    let res = client
        .get_events(Some(7), Some(3))
        .await
        .expect("events response");
    let after = Utc::now().date_naive();

    assert_eq!(res.len(), 1);
    assert_eq!(res[0].id.as_deref(), Some("evt-1"));

    let requests = mock_server
        .received_requests()
        .await
        .expect("received requests should be available");
    assert_eq!(requests.len(), 1);

    let query: std::collections::HashMap<String, String> = requests[0]
        .url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();

    let newest = query.get("newest").expect("newest query param");
    let oldest = query.get("oldest").expect("oldest query param");

    let before_newest = before.to_string();
    let after_newest = after.to_string();
    let before_oldest = (before - Duration::days(7)).to_string();
    let after_oldest = (after - Duration::days(7)).to_string();

    assert!(
        (newest == &before_newest && oldest == &before_oldest)
            || (newest == &after_newest && oldest == &after_oldest),
        "unexpected event date window: oldest={oldest}, newest={newest}"
    );
}

#[tokio::test]
async fn download_fit_file_uses_fit_file_endpoint() {
    let mock_server = common::setup_mock().await;
    let bytes = vec![1u8, 2, 3];

    Mock::given(method("GET"))
        .and(path("/api/v1/activity/a1/fit-file"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.clone()))
        .mount(&mock_server)
        .await;

    let client =
        ReqwestIntervalsClient::new(&mock_server.uri(), "ath", SecretString::new("key".into()))
            .expect("new");

    let res = client
        .download_fit_file("a1", None)
        .await
        .expect("fit file download");
    assert_eq!(res, Some(STANDARD.encode(bytes)));
}

#[tokio::test]
async fn download_gpx_file_uses_gpx_file_endpoint() {
    let mock_server = common::setup_mock().await;
    let bytes = vec![4u8, 5, 6];

    Mock::given(method("GET"))
        .and(path("/api/v1/activity/a1/gpx-file"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(bytes.clone()))
        .mount(&mock_server)
        .await;

    let client =
        ReqwestIntervalsClient::new(&mock_server.uri(), "ath", SecretString::new("key".into()))
            .expect("new");

    let res = client
        .download_gpx_file("a1", None)
        .await
        .expect("gpx file download");
    assert_eq!(res, Some(STANDARD.encode(bytes)));
}

#[tokio::test]
async fn create_gear_reminder_uses_singular_reminder_endpoint() {
    let mock_server = common::setup_mock().await;
    let expected = serde_json::json!({"id":"g1"});

    Mock::given(method("POST"))
        .and(path("/api/v1/athlete/ath/gear/g1/reminder"))
        .respond_with(ResponseTemplate::new(200).set_body_json(&expected))
        .mount(&mock_server)
        .await;

    let client =
        ReqwestIntervalsClient::new(&mock_server.uri(), "ath", SecretString::new("key".into()))
            .expect("new");

    let res = client
        .create_gear_reminder("g1", &serde_json::json!({"note":"check chain"}))
        .await
        .expect("gear reminder create response");
    assert_eq!(res, expected);
}

#[tokio::test]
async fn update_wellness_bulk_uses_bulk_endpoint() {
    let mock_server = common::setup_mock().await;

    Mock::given(method("PUT"))
        .and(path("/api/v1/athlete/ath/wellness-bulk"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&mock_server)
        .await;

    let client =
        ReqwestIntervalsClient::new(&mock_server.uri(), "ath", SecretString::new("key".into()))
            .expect("new");
    let res = client
        .update_wellness_bulk(&[serde_json::json!({"id": "2026-03-01", "sleepSecs": 28800})])
        .await;
    assert!(res.is_ok());
}

#[tokio::test]
async fn weather_config_uses_spec_endpoints() {
    let mock_server = common::setup_mock().await;

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/ath/weather-config"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"provider": "yr.no"})),
        )
        .mount(&mock_server)
        .await;

    Mock::given(method("PUT"))
        .and(path("/api/v1/athlete/ath/weather-config"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"provider": "open-meteo"})),
        )
        .mount(&mock_server)
        .await;

    let client =
        ReqwestIntervalsClient::new(&mock_server.uri(), "ath", SecretString::new("key".into()))
            .expect("new");

    let current = client.get_weather_config().await.expect("weather config");
    assert_eq!(
        current.get("provider").and_then(|v| v.as_str()),
        Some("yr.no")
    );

    let updated = client
        .update_weather_config(&serde_json::json!({"provider": "open-meteo"}))
        .await
        .expect("update weather config");
    assert_eq!(
        updated.get("provider").and_then(|v| v.as_str()),
        Some("open-meteo")
    );
}

#[tokio::test]
async fn routes_use_current_spec_paths() {
    let mock_server = common::setup_mock().await;

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/ath/routes"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"route": {"id": 11}, "count": 4}
        ])))
        .mount(&mock_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/ath/routes/11"))
        .and(query_param("includePath", "true"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"id": 11, "name": "Lunch Loop"})),
        )
        .mount(&mock_server)
        .await;

    Mock::given(method("PUT"))
        .and(path("/api/v1/athlete/ath/routes/11"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!({"id": 11, "name": "Updated Loop"})),
        )
        .mount(&mock_server)
        .await;

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/ath/routes/11/similarity/12"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"similarity": 0.97})),
        )
        .mount(&mock_server)
        .await;

    let client =
        ReqwestIntervalsClient::new(&mock_server.uri(), "ath", SecretString::new("key".into()))
            .expect("new");

    let routes = client.list_routes().await.expect("list routes");
    assert_eq!(routes.as_array().map(Vec::len), Some(1));

    let route = client.get_route(11, true).await.expect("get route");
    assert_eq!(
        route.get("id").and_then(serde_json::Value::as_i64),
        Some(11)
    );

    let updated = client
        .update_route(11, &serde_json::json!({"name": "Updated Loop"}))
        .await
        .expect("update route");
    assert_eq!(
        updated.get("name").and_then(|v| v.as_str()),
        Some("Updated Loop")
    );

    let similarity = client
        .get_route_similarity(11, 12)
        .await
        .expect("route similarity");
    assert_eq!(
        similarity
            .get("similarity")
            .and_then(serde_json::Value::as_f64),
        Some(0.97)
    );
}

#[tokio::test]
#[ignore = "hits the live Intervals.icu OpenAPI endpoint"]
async fn live_openapi_spec_contract_smoke() {
    let spec = fetch_live_openapi_spec().await;

    spec_operation(&spec, "/api/v1/activity/{id}/fit-file", "get");
    spec_operation(&spec, "/api/v1/activity/{id}/gpx-file", "get");
    spec_operation(
        &spec,
        "/api/v1/athlete/{id}/gear/{gearId}/reminder/{reminderId}",
        "put",
    );
    spec_operation(&spec, "/api/v1/athlete/{id}/weather-config", "get");
    spec_operation(&spec, "/api/v1/athlete/{id}/weather-config", "put");
    spec_operation(&spec, "/api/v1/athlete/{id}/routes", "get");
    spec_operation(&spec, "/api/v1/athlete/{id}/routes/{route_id}", "get");
    spec_operation(&spec, "/api/v1/athlete/{id}/routes/{route_id}", "put");
    spec_operation(
        &spec,
        "/api/v1/athlete/{id}/routes/{route_id}/similarity/{other_id}",
        "get",
    );
    spec_operation(&spec, "/api/v1/athlete/{id}/wellness-bulk", "put");
    // Historical application is an optional capability checked before the MCP write.
    assert_query_param(&spec, "/api/v1/activity/{id}/streams{ext}", "get", "types");
    spec_operation(&spec, "/api/v1/athlete/{athleteId}/activities/{ids}", "get");
    spec_operation(&spec, "/api/v1/athlete/{id}/events/{eventId}", "get");
    assert_eq!(
        spec_operation(&spec, "/api/v1/athlete/{id}/training-plan", "get")["operationId"],
        "getAthleteTrainingPlan"
    );
    assert_eq!(
        spec_operation(
            &spec,
            "/api/v1/athlete/{id}/folders/{folderId}/workouts",
            "get"
        )["operationId"],
        "listFolderWorkouts"
    );
    let totals_path = "/api/v1/athlete/{id}/totals";
    let totals = spec_operation(&spec, totals_path, "get");
    assert_eq!(totals["operationId"], "getAthleteTotals");
    for parameter in [
        "oldest",
        "newest",
        "groupBy",
        "activityFields",
        "wellnessFields",
        "type",
    ] {
        assert_query_param(&spec, totals_path, "get", parameter);
    }
    assert_query_param(&spec, "/api/v1/athlete/{id}/activities", "get", "fields");
    assert_eq!(
        spec_operation(&spec, "/api/v1/activity/{id}/sft-analysis", "get")["operationId"],
        "getSFTAnalysis"
    );
    assert_eq!(
        spec_operation(&spec, "/api/v1/activity/{id}/intervals", "get")["operationId"],
        "getIntervals"
    );
    let schemas = &spec["components"]["schemas"];
    for model in ["Event", "EventEx", "Workout", "WorkoutEx"] {
        assert_eq!(
            schemas[model]["properties"]["indoor"]["type"], "boolean",
            "{model}.indoor must distinguish indoor from outdoor workouts"
        );
        assert_eq!(
            schemas[model]["properties"]["distance"]["type"], "number",
            "{model}.distance must accept fractional meters"
        );
    }
    assert_eq!(
        schemas["Activity"]["properties"]["strength"]["$ref"],
        "#/components/schemas/Strength"
    );
    assert_eq!(
        schemas["Activity"]["properties"]["submax_fatigue_test"]["$ref"],
        "#/components/schemas/SubmaxFatigueTest"
    );
    for measurement in ["kg", "meters", "rpe"] {
        assert_eq!(schemas["Set"]["properties"][measurement]["type"], "number");
    }

    assert_query_param(
        &spec,
        "/api/v1/athlete/{id}/activities-around",
        "get",
        "activity_id",
    );
    assert_query_param(
        &spec,
        "/api/v1/athlete/{id}/activities-around",
        "get",
        "route_id",
    );
    assert_query_param(
        &spec,
        "/api/v1/athlete/{id}/events{format}",
        "get",
        "oldest",
    );
    assert_query_param(
        &spec,
        "/api/v1/athlete/{id}/events{format}",
        "get",
        "newest",
    );
    assert_query_param(&spec, "/api/v1/athlete/{id}/wellness{ext}", "get", "oldest");
    assert_query_param(&spec, "/api/v1/athlete/{id}/wellness{ext}", "get", "newest");
    assert_query_param(
        &spec,
        "/api/v1/athlete/{id}/routes/{route_id}",
        "get",
        "includePath",
    );
    assert_eq!(
        spec_operation(&spec, "/api/v1/activity/{id}/messages", "post")["operationId"],
        "sendActivityMessage"
    );
}

#[tokio::test]
async fn send_activity_message_posts_trimmed_content_and_validates_inputs() {
    let server = wiremock::MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v1/activity/i98765/messages"))
        .and(wiremock::matchers::body_json(serde_json::json!({
            "content": "[Blood Lactate]\n- 09:03: 7.5 mmol/L"
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "id": 42,
            "message": { "id": 1001, "content": "[Blood Lactate]\n- 09:03: 7.5 mmol/L" }
        })))
        .expect(1)
        .mount(&server)
        .await;

    let client = ReqwestIntervalsClient::new(
        &server.uri(),
        "i12345",
        SecretString::new("test-key".into()),
    )
    .expect("create client");

    let response = client
        .send_activity_message("i98765", "  [Blood Lactate]\n- 09:03: 7.5 mmol/L  ")
        .await
        .expect("send_activity_message should succeed");
    assert_eq!(response["id"], 42);

    let empty_err = client
        .send_activity_message("i98765", "   ")
        .await
        .expect_err("blank message content must fail validation");
    std::assert_matches!(
        empty_err,
        intervals_icu_client::IntervalsError::Validation(_)
    );

    let bad_id_err = client
        .send_activity_message("../evil", "valid")
        .await
        .expect_err("invalid activity id must fail validation");
    std::assert_matches!(
        bad_id_err,
        intervals_icu_client::IntervalsError::Validation(_)
    );
}

#[tokio::test]
async fn get_retries_on_429_with_shared_cooldown_while_post_does_not_retry() {
    use intervals_icu_client::UpstreamRateLimitConfig;
    use intervals_icu_client::http_client::IntervalsTransport;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    let server = wiremock::MockServer::start().await;
    let get_hits = Arc::new(AtomicUsize::new(0));
    let get_hits_clone = get_hits.clone();

    Mock::given(method("GET"))
        .and(path("/api/v1/activity/i42"))
        .respond_with(move |_req: &wiremock::Request| {
            let n = get_hits_clone.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                ResponseTemplate::new(429)
                    .insert_header("Retry-After", "0.05")
                    .set_body_string("slow down")
            } else {
                ResponseTemplate::new(200).set_body_json(serde_json::json!({"id": "i42"}))
            }
        })
        .mount(&server)
        .await;

    let post_hits = Arc::new(AtomicUsize::new(0));
    let post_hits_clone = post_hits.clone();
    Mock::given(method("POST"))
        .and(path("/api/v1/activity/i42/messages"))
        .respond_with(move |_req: &wiremock::Request| {
            post_hits_clone.fetch_add(1, Ordering::SeqCst);
            ResponseTemplate::new(429).set_body_string("write rate limited")
        })
        .mount(&server)
        .await;

    let transport = IntervalsTransport::with_rate_limit(UpstreamRateLimitConfig {
        enabled: true,
        max_concurrent: 2,
        min_interval: Duration::from_millis(10),
        max_retries_on_429: 2,
        base_retry_delay: Duration::from_millis(20),
        max_retry_wait: Duration::from_millis(100),
    })
    .expect("create paced transport");

    let client = ReqwestIntervalsClient::with_transport(
        &server.uri(),
        "i12345",
        SecretString::new("test-key".into()),
        &transport,
    );

    // Parallel GETs: one triggers 429 + Retry-After, retries and all succeed.
    let (r1, r2, r3) = tokio::join!(
        client.get_activity_details("i42"),
        client.get_activity_details("i42"),
        client.get_activity_details("i42"),
    );
    assert_eq!(
        r1.expect("r1").get("id").and_then(|v| v.as_str()),
        Some("i42")
    );
    assert_eq!(
        r2.expect("r2").get("id").and_then(|v| v.as_str()),
        Some("i42")
    );
    assert_eq!(
        r3.expect("r3").get("id").and_then(|v| v.as_str()),
        Some("i42")
    );
    assert_eq!(get_hits.load(Ordering::SeqCst), 4);

    // Mutating POST on 429 must fail immediately without auto-retrying.
    let post_err = client
        .send_activity_message("i42", "hello")
        .await
        .expect_err("POST 429 must not auto-retry");
    assert!(
        post_err.is_rate_limited(),
        "expected 429 error, got {post_err}"
    );
    assert_eq!(post_hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn calendar_creation_preserves_the_approved_duration_in_seconds() {
    let server = common::setup_mock().await;
    let payload = serde_json::json!({"category":"WORKOUT", "name":"Easy ride", "type":"Ride",
        "start_date_local":"2027-02-02T18:00:00", "moving_time":2700});
    Mock::given(method("POST"))
        .and(path("/api/v1/athlete/i111/events"))
        .and(wiremock::matchers::body_partial_json(
            serde_json::json!({"moving_time":2700}),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(&payload))
        .expect(1)
        .mount(&server)
        .await;
    let client =
        ReqwestIntervalsClient::new(&server.uri(), "i111", SecretString::new("synthetic".into()))
            .unwrap();
    let created = client
        .create_event(serde_json::from_value(payload).unwrap())
        .await
        .unwrap();
    assert_eq!(serde_json::to_value(created).unwrap()["moving_time"], 2700);
}

#[tokio::test]
async fn calendar_range_reads_both_athlete_local_boundaries_without_a_relative_limit() {
    let server = common::setup_mock().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/i111/events"))
        .and(query_param("oldest", "2027-02-01"))
        .and(query_param("newest", "2027-02-28"))
        .and(|r: &wiremock::Request| !r.url.query_pairs().any(|(key, _)| key == "limit"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"id":41,"category":"RACE_A","name":"Race","start_date_local":"2027-02-28T07:00:00"}
        ])))
        .expect(1)
        .mount(&server)
        .await;
    let client =
        ReqwestIntervalsClient::new(&server.uri(), "i111", SecretString::new("synthetic".into()))
            .unwrap();
    let events = client
        .get_events_range("2027-02-01".parse().unwrap(), "2027-02-28".parse().unwrap())
        .await
        .unwrap();
    assert_eq!(events[0].id.as_deref(), Some("41"));
}

#[tokio::test]
async fn activity_projection_preserves_the_calendar_link_in_one_request() {
    let server = common::setup_mock().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/i111/activities"))
        .and(query_param("oldest", "2026-10-01"))
        .and(query_param("newest", "2026-10-07"))
        .and(query_param("fields", "id,paired_event_id"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(serde_json::json!([{"id":"i17","paired_event_id":41}])),
        )
        .expect(1)
        .mount(&server)
        .await;
    let client =
        ReqwestIntervalsClient::new(&server.uri(), "i111", SecretString::new("synthetic".into()))
            .unwrap();
    let rows = client
        .get_activity_rows(
            "2026-10-01".parse().unwrap(),
            "2026-10-07".parse().unwrap(),
            &["id", "paired_event_id"],
        )
        .await
        .unwrap();
    assert_eq!(rows[0]["paired_event_id"], 41);
}

#[tokio::test]
async fn workout_library_exposes_nested_workouts_with_their_indoor_setting() {
    let server = common::setup_mock().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/ath/folders"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                "id":7,"name":"Cycling","type":"FOLDER","children":[{
                    "id":222,"name":"Indoor endurance","type":"Ride","indoor":true,
                    "moving_time":2700,"description":"- 45m Z2"
                }]
            }])),
        )
        .expect(1)
        .mount(&server)
        .await;
    let library = common::setup_client(&server)
        .get_workout_library()
        .await
        .unwrap();
    let workout = library
        .iter()
        .find(|item| item.id == 222)
        .expect("nested workout is selectable");
    let value = serde_json::to_value(workout).unwrap();
    assert_eq!(value["indoor"], true);
    assert_eq!(value["folder_id"], 7);
    assert_eq!(value["type"], "Ride");
    assert_eq!(value["duration_seconds"], 2700.0);
}

#[tokio::test]
async fn scoped_workout_sport_distinguishes_sports_from_legacy_kind_markers() {
    let server = common::setup_mock().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/ath/folders/7/workouts"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
            {"id":222,"name":"Outdoor ride","type":"Ride","indoor":false,"folder_id":7},
            {"id":223,"name":"Legacy run","type":"WORKOUT","sport_type":"Run","folder_id":7},
            {"id":224,"name":"No sport supplied","type":"workout","folder_id":7}
        ])))
        .mount(&server)
        .await;
    let workouts = common::setup_client(&server)
        .get_scoped_folder_workouts(7)
        .await
        .unwrap();
    assert_eq!(workouts[0].sport_type(), Some("Ride"));
    assert_eq!(workouts[0].indoor, Some(false));
    assert_eq!(workouts[1].sport_type(), Some("Run"));
    assert_eq!(workouts[1].indoor, None);
    assert_eq!(workouts[2].sport_type(), None);
}

#[tokio::test]
async fn workout_library_preserves_flat_rows_and_refuses_malformed_children() {
    for (response, valid) in [
        (
            serde_json::json!([
                {"id":7,"name":"Cycling","type":"FOLDER"},
                {"id":222,"name":"Legacy ride","type":"WORKOUT","sport_type":"Ride","indoor":false,"folder_id":7},
                {"id":223,"name":"Unspecified setting","type":"Run"}
            ]),
            true,
        ),
        (
            serde_json::json!([{"id":7,"name":"Cycling","type":"FOLDER","children":[
                {"id":222,"type":"Ride","indoor":true}
            ]}]),
            false,
        ),
    ] {
        let server = common::setup_mock().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/athlete/ath/folders"))
            .respond_with(ResponseTemplate::new(200).set_body_json(response))
            .mount(&server)
            .await;
        let result = common::setup_client(&server).get_workout_library().await;
        if valid {
            let rows = result.unwrap();
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[0].sport_type(), None);
            assert_eq!(rows[1].sport_type(), Some("Ride"));
            assert_eq!(rows[1].indoor, Some(false));
            assert_eq!(rows[2].sport_type(), Some("Run"));
            assert!(
                serde_json::to_value(&rows[2])
                    .unwrap()
                    .get("indoor")
                    .is_none()
            );
        } else {
            assert!(result.is_err(), "incomplete template must not be copied");
        }
    }
}

#[tokio::test]
async fn legacy_folder_fallback_retains_nested_workout_indoor_and_sport() {
    let server = common::setup_mock().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/ath/folders/7/workouts"))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/ath/folders"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                "id":7,"name":"Cycling","type":"FOLDER","children":[
                    {"id":222,"name":"Indoor ride","type":"Ride","indoor":true}
                ]
            }])),
        )
        .mount(&server)
        .await;
    let listing = common::setup_client(&server)
        .get_folder_workout_listing(7)
        .await
        .unwrap();
    assert_eq!(
        listing.source,
        intervals_icu_client::domains::workout::FolderWorkoutSource::LegacyLibrary
    );
    assert_eq!(listing.workouts.len(), 1);
    assert_eq!(listing.workouts[0].sport_type(), Some("Ride"));
    assert_eq!(listing.workouts[0].indoor, Some(true));
}

#[tokio::test]
async fn workout_selection_distinguishes_containers_with_the_same_numeric_id() {
    let server = common::setup_mock().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/ath/folders"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!([{
                "id":7,"name":"Cycling","children":[
                    {"id":7,"name":"Ride template","type":"Ride","indoor":true},
                    {"id":10,"name":"Subfolder","children":[
                        {"id":11,"name":"Empty child","children":[]},
                        {"id":12,"name":"Run","type":"Run"}
                    ]}
                ]
            },{"id":8,"name":"Empty folder","children":[]},{"id":9,"name":"Plan","type":"PLAN"}])),
        )
        .mount(&server)
        .await;
    let rows = common::setup_client(&server)
        .get_workout_library()
        .await
        .unwrap();
    let workout = rows
        .iter()
        .find(|row| row.id == 7 && !row.is_container())
        .unwrap();
    assert_eq!(workout.name, "Ride template");
    assert_eq!(workout.sport_type(), Some("Ride"));
    assert_eq!(workout.indoor, Some(true));
    assert_eq!(rows.iter().filter(|row| row.is_container()).count(), 5);
    assert!(
        rows.iter()
            .any(|row| row.id == 12 && row.folder_id == Some(10))
    );
}

#[tokio::test]
async fn upstream_slot_is_held_until_response_body_is_consumed() {
    use intervals_icu_client::{UpstreamRateLimitConfig, http_client::IntervalsTransport};
    use std::time::Duration;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let transport = IntervalsTransport::with_rate_limit(UpstreamRateLimitConfig {
        enabled: true,
        max_concurrent: 1,
        min_interval: Duration::ZERO,
        ..Default::default()
    })
    .unwrap();
    let client = ReqwestIntervalsClient::with_transport(
        &base,
        "i1",
        SecretString::new("test".into()),
        &transport,
    );
    let load = async {
        let (first, second) = tokio::join!(
            client.get_activity_details("i1"),
            client.get_activity_details("i2")
        );
        first.unwrap();
        second.unwrap();
    };
    let serve = async {
        async fn read_headers(stream: &mut tokio::net::TcpStream) {
            let mut buf = Vec::new();
            while !buf.ends_with(b"\r\n\r\n") {
                buf.push(stream.read_u8().await.unwrap());
            }
        }
        let (mut first, _) = listener.accept().await.unwrap();
        read_headers(&mut first).await;
        let headers = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n";
        first.write_all(headers).await.unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(150), listener.accept())
                .await
                .is_err(),
            "another request started before the first body arrived"
        );
        first.write_all(b"{}").await.unwrap();
        let (mut second, _) = listener.accept().await.unwrap();
        read_headers(&mut second).await;
        second.write_all(headers).await.unwrap();
        second.write_all(b"{}").await.unwrap();
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(serve, load);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn cancelled_download_never_truncates_an_existing_file() {
    let server = common::setup_mock().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/activity/a1/file"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1, 2, 3]))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("activity.fit");
    std::fs::write(&file, b"existing").unwrap();
    let (progress, _) = tokio::sync::mpsc::channel(1);
    let (_cancel, cancel_rx) = tokio::sync::watch::channel(true);
    let result = common::setup_client(&server)
        .download_activity_file_with_progress("a1", Some(file.clone()), progress, cancel_rx)
        .await;
    assert!(matches!(
        result,
        Err(intervals_icu_client::IntervalsError::Cancelled { .. })
    ));
    assert_eq!(std::fs::read(file).unwrap(), b"existing");
}

#[tokio::test]
async fn closing_cancel_channel_does_not_starve_the_file_stream() {
    let server = common::setup_mock().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/activity/a1/file"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![1, 2, 3]))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("activity.fit");
    let (progress, _) = tokio::sync::mpsc::channel(1);
    let (cancel, cancel_rx) = tokio::sync::watch::channel(false);
    drop(cancel);
    tokio::time::timeout(
        std::time::Duration::from_secs(3),
        common::setup_client(&server).download_activity_file_with_progress(
            "a1",
            Some(file.clone()),
            progress,
            cancel_rx,
        ),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(std::fs::read(file).unwrap(), [1, 2, 3]);
}

#[tokio::test]
async fn incomplete_download_preserves_the_destination() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let client = ReqwestIntervalsClient::new(
        &format!("http://{}", listener.local_addr().unwrap()),
        "i1",
        SecretString::new("test".into()),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("activity.fit");
    std::fs::write(&path, b"existing").unwrap();
    let serve = async {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = Vec::new();
        while !buf.ends_with(b"\r\n\r\n") {
            buf.push(socket.read_u8().await.unwrap());
        }
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\npartial")
            .await
            .unwrap();
        socket.shutdown().await.unwrap();
    };
    let (_, result) = tokio::join!(
        serve,
        client.download_activity_file("a1", Some(path.clone()))
    );
    assert!(result.is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"existing");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
}
