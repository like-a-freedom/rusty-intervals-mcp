//! E2E integration tests for MCP intent handlers.
//!
//! These tests verify the full pipeline:
//! Intent handler → MockClient → CoachContext → IntentOutput
//!
//! Tests use a mock IntervalsClient with realistic data
//! and verify that intent handlers produce correct, non-empty output.

use serde_json::json;
use std::sync::Arc;

use intervals_icu_client::AthleteProfile;
use intervals_icu_client::IntervalsClient;
use intervals_icu_mcp::intents::{IdempotencyMiddleware, IntentHandler, IntentRouter};

/// Mock client returning realistic data for E2E testing.
struct E2eMockClient;

#[async_trait::async_trait]
impl IntervalsClient for E2eMockClient {
    async fn get_athlete_profile(
        &self,
    ) -> Result<AthleteProfile, intervals_icu_client::IntervalsError> {
        Ok(AthleteProfile {
            id: "e2e-athlete".into(),
            name: Some("E2E Test Athlete".into()),
        })
    }

    async fn get_recent_activities(
        &self,
        _limit: Option<u32>,
        _days_back: Option<i32>,
    ) -> Result<Vec<intervals_icu_client::ActivitySummary>, intervals_icu_client::IntervalsError>
    {
        Ok(vec![
            intervals_icu_client::ActivitySummary {
                id: "act-1".to_string(),
                name: Some("Morning Run".to_string()),
                start_date_local: "2026-03-15".to_string(),
                ..Default::default()
            },
            intervals_icu_client::ActivitySummary {
                id: "act-2".to_string(),
                name: Some("Interval Session".to_string()),
                start_date_local: "2026-03-17".to_string(),
                ..Default::default()
            },
        ])
    }

    async fn get_fitness_summary(
        &self,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({"ctl": 45.0, "atl": 52.0, "rampRate": 2.1}))
    }

    async fn get_wellness(
        &self,
        _days_back: Option<i32>,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!([
            {"id": "2026-03-15", "sleepSecs": 28800, "restingHR": 48, "hrv": 72.0},
            {"id": "2026-03-16", "sleepSecs": 27000, "restingHR": 50, "hrv": 68.0}
        ]))
    }

    async fn get_events(
        &self,
        _days_back: Option<i32>,
        _limit: Option<u32>,
    ) -> Result<Vec<intervals_icu_client::Event>, intervals_icu_client::IntervalsError> {
        Ok(vec![
            intervals_icu_client::Event {
                distance: None,
                indoor: None,
                moving_time: None,
                id: Some("ev-1".to_string()),
                start_date_local: "2026-03-15".to_string(),
                name: "Planned Run".to_string(),
                category: intervals_icu_client::EventCategory::Workout,
                description: None,
                r#type: None,
            },
            intervals_icu_client::Event {
                distance: None,
                indoor: None,
                moving_time: None,
                id: Some("ev-2".to_string()),
                start_date_local: "2026-03-17".to_string(),
                name: "Planned Intervals".to_string(),
                category: intervals_icu_client::EventCategory::Workout,
                description: None,
                r#type: None,
            },
        ])
    }

    // Stubs for remaining trait methods
    async fn create_event(
        &self,
        event: intervals_icu_client::Event,
    ) -> Result<intervals_icu_client::Event, intervals_icu_client::IntervalsError> {
        Ok(event)
    }
    async fn get_event(
        &self,
        event_id: &str,
    ) -> Result<intervals_icu_client::Event, intervals_icu_client::IntervalsError> {
        Ok(intervals_icu_client::Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: Some(event_id.to_string()),
            start_date_local: "2026-03-15".to_string(),
            name: "Mock".to_string(),
            category: intervals_icu_client::EventCategory::Workout,
            description: None,
            r#type: None,
        })
    }
    async fn delete_event(&self, _: &str) -> Result<(), intervals_icu_client::IntervalsError> {
        Ok(())
    }
    async fn bulk_create_events(
        &self,
        _: Vec<intervals_icu_client::Event>,
    ) -> Result<Vec<intervals_icu_client::Event>, intervals_icu_client::IntervalsError> {
        Ok(vec![])
    }
    async fn get_activity_streams(
        &self,
        _: &str,
        _: Option<Vec<String>>,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn get_activity_intervals(
        &self,
        _: &str,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn get_activity_details(
        &self,
        _: &str,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn get_best_efforts(
        &self,
        _: &str,
        _: Option<intervals_icu_client::BestEffortsOptions>,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn download_activity_file(
        &self,
        _: &str,
        _: Option<std::path::PathBuf>,
    ) -> Result<Option<String>, intervals_icu_client::IntervalsError> {
        Ok(None)
    }
    async fn download_activity_file_with_progress(
        &self,
        _: &str,
        _: Option<std::path::PathBuf>,
        _: tokio::sync::mpsc::Sender<intervals_icu_client::DownloadProgress>,
        _: tokio::sync::watch::Receiver<bool>,
    ) -> Result<Option<String>, intervals_icu_client::IntervalsError> {
        Ok(None)
    }
    async fn delete_activity(&self, _: &str) -> Result<(), intervals_icu_client::IntervalsError> {
        Ok(())
    }
    async fn get_activities_around(
        &self,
        _: &str,
        _: Option<u32>,
        _: Option<i64>,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn get_sport_settings(
        &self,
    ) -> Result<
        intervals_icu_client::domains::workout::SportSettings,
        intervals_icu_client::IntervalsError,
    > {
        Ok(intervals_icu_client::domains::workout::SportSettings::default())
    }
    async fn create_folder(
        &self,
        _: &serde_json::Value,
    ) -> Result<intervals_icu_client::domains::workout::Folder, intervals_icu_client::IntervalsError>
    {
        Ok(intervals_icu_client::domains::workout::Folder {
            id: 0,
            name: String::new(),
            description: None,
            parent_id: None,
            children: vec![],
        })
    }
    async fn update_folder(
        &self,
        _: &str,
        _: &serde_json::Value,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn delete_folder(&self, _: &str) -> Result<(), intervals_icu_client::IntervalsError> {
        Ok(())
    }
    async fn get_gear_list(
        &self,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!([]))
    }
    async fn create_gear(
        &self,
        _: &serde_json::Value,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn update_gear(
        &self,
        _: &str,
        _: &serde_json::Value,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn delete_gear(&self, _: &str) -> Result<(), intervals_icu_client::IntervalsError> {
        Ok(())
    }
    async fn create_gear_reminder(
        &self,
        _: &str,
        _: &serde_json::Value,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn update_gear_reminder(
        &self,
        _: &str,
        _: &str,
        _: bool,
        _: u32,
        _: &serde_json::Value,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn update_sport_settings(
        &self,
        _: &str,
        _: bool,
        _: &serde_json::Value,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn apply_sport_settings(
        &self,
        _: &str,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn create_sport_settings(
        &self,
        _: &serde_json::Value,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn delete_sport_settings(
        &self,
        _: &str,
    ) -> Result<(), intervals_icu_client::IntervalsError> {
        Ok(())
    }
    async fn get_power_curves(
        &self,
        _: Option<i32>,
        _: &str,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn get_hr_curves(
        &self,
        _: Option<i32>,
        _: &str,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn get_pace_curves(
        &self,
        _: Option<i32>,
        _: &str,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn get_gap_histogram(
        &self,
        _: &str,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn search_intervals(
        &self,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: Option<String>,
        _: Option<u32>,
        _: Option<u32>,
        _: Option<u32>,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn get_power_histogram(
        &self,
        _: &str,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn get_hr_histogram(
        &self,
        _: &str,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn get_pace_histogram(
        &self,
        _: &str,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn get_wellness_for_date(
        &self,
        _: &str,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn update_wellness(
        &self,
        _: &str,
        _: &serde_json::Value,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn get_upcoming_workouts(
        &self,
        _: Option<u32>,
        _: Option<u32>,
        _: Option<String>,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn update_event(
        &self,
        _: &str,
        _: &serde_json::Value,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn bulk_delete_events(
        &self,
        _: Vec<String>,
    ) -> Result<(), intervals_icu_client::IntervalsError> {
        Ok(())
    }
    async fn duplicate_event(
        &self,
        _: &str,
        _: Option<u32>,
        _: Option<u32>,
    ) -> Result<Vec<intervals_icu_client::Event>, intervals_icu_client::IntervalsError> {
        Ok(vec![])
    }
    async fn download_fit_file(
        &self,
        _: &str,
        _: Option<std::path::PathBuf>,
    ) -> Result<Option<String>, intervals_icu_client::IntervalsError> {
        Ok(None)
    }
    async fn download_gpx_file(
        &self,
        _: &str,
        _: Option<std::path::PathBuf>,
    ) -> Result<Option<String>, intervals_icu_client::IntervalsError> {
        Ok(None)
    }
    async fn search_activities(
        &self,
        _: &str,
        _: Option<u32>,
    ) -> Result<Vec<intervals_icu_client::ActivitySummary>, intervals_icu_client::IntervalsError>
    {
        Ok(vec![])
    }
    async fn search_activities_full(
        &self,
        _: &str,
        _: Option<u32>,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn get_activities_csv(&self) -> Result<String, intervals_icu_client::IntervalsError> {
        Ok(String::new())
    }
    async fn update_activity(
        &self,
        _: &str,
        _: &serde_json::Value,
    ) -> Result<serde_json::Value, intervals_icu_client::IntervalsError> {
        Ok(json!({}))
    }
    async fn get_activity_messages(
        &self,
        _: &str,
    ) -> Result<Vec<intervals_icu_client::ActivityMessage>, intervals_icu_client::IntervalsError>
    {
        Ok(vec![])
    }
    async fn get_workout_library(
        &self,
    ) -> Result<
        Vec<intervals_icu_client::domains::workout::WorkoutItem>,
        intervals_icu_client::IntervalsError,
    > {
        Ok(vec![])
    }
    async fn get_workouts_in_folder(
        &self,
        _: &str,
    ) -> Result<
        Vec<intervals_icu_client::domains::workout::WorkoutItem>,
        intervals_icu_client::IntervalsError,
    > {
        Ok(vec![])
    }
}

/// Build an IntentRouter with the mock client.
fn build_test_router() -> IntentRouter {
    let client: Arc<dyn IntervalsClient> = Arc::new(E2eMockClient);
    let idempotency = Arc::new(IdempotencyMiddleware::new());
    let handlers: Vec<Box<dyn IntentHandler>> = vec![
        Box::new(intervals_icu_mcp::intents::handlers::PlanTrainingHandler::new()),
        Box::new(intervals_icu_mcp::intents::handlers::AnalyzeTrainingHandler::new()),
        Box::new(intervals_icu_mcp::intents::handlers::ModifyTrainingHandler::new()),
        Box::new(intervals_icu_mcp::intents::handlers::ComparePeriodsHandler::new()),
        Box::new(intervals_icu_mcp::intents::handlers::AssessRecoveryHandler::new()),
        Box::new(intervals_icu_mcp::intents::handlers::ManageProfileHandler::new()),
        Box::new(intervals_icu_mcp::intents::handlers::ManageGearHandler::new()),
        Box::new(intervals_icu_mcp::intents::handlers::AnalyzeRaceHandler::new()),
    ];
    IntentRouter::new(handlers, client, idempotency)
}

#[tokio::test]
async fn e2e_analyze_training_period_returns_content() {
    let router = build_test_router();

    let result = router
        .route(
            "analyze_training",
            json!({
                "target_type": "period",
                "period_start": "2026-03-01",
                "period_end": "2026-03-20"
            }),
            Some("e2e-athlete"),
        )
        .await;

    assert!(
        result.is_ok(),
        "analyze_training should succeed: {:?}",
        result.err()
    );
    let output = result.unwrap();
    assert!(!output.content.is_empty(), "content should not be empty");
}

#[tokio::test]
async fn e2e_assess_recovery_returns_content() {
    let router = build_test_router();

    let result = router
        .route(
            "assess_recovery",
            json!({"days_back": 7}),
            Some("e2e-athlete"),
        )
        .await;

    assert!(
        result.is_ok(),
        "assess_recovery should succeed: {:?}",
        result.err()
    );
    let output = result.unwrap();
    assert!(!output.content.is_empty(), "content should not be empty");
}

#[tokio::test]
async fn e2e_compare_periods_returns_content() {
    let router = build_test_router();

    let result = router
        .route(
            "compare_periods",
            json!({
                "period_a_start": "2026-03-01",
                "period_a_end": "2026-03-10",
                "period_b_start": "2026-03-11",
                "period_b_end": "2026-03-20"
            }),
            Some("e2e-athlete"),
        )
        .await;

    assert!(
        result.is_ok(),
        "compare_periods should succeed: {:?}",
        result.err()
    );
    let output = result.unwrap();
    assert!(!output.content.is_empty(), "content should not be empty");
}

#[tokio::test]
async fn e2e_unknown_intent_returns_error() {
    let router = build_test_router();

    let result = router
        .route("intervals_nonexistent_tool", json!({}), None)
        .await;

    assert!(result.is_err(), "unknown intent should return error");
}

#[tokio::test]
async fn stream_window_preserves_shared_timestamps_for_both_upstream_shapes() {
    use rmcp::ServiceExt;
    use rmcp::model::CallToolRequestParams;
    use rmcp::transport::TokioChildProcess;
    use tokio::process::Command;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    let state = tempfile::tempdir().unwrap();
    let upstream = MockServer::start().await;
    let activity = json!({
        "id": "i123", "name": "Treadmill", "type": "VirtualRun",
        "start_date_local": "2026-12-10T09:00:00", "elapsed_time": 2400
    });
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/i111/activities"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([activity])))
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/activity/i123"))
        .respond_with(ResponseTemplate::new(200).set_body_json(activity))
        .mount(&upstream)
        .await;

    let mut command = Command::new(env!("CARGO_BIN_EXE_intervals_icu_mcp"));
    command
        .env("MCP_STATE_DB_PATH", state.path().join("state.sqlite3"))
        .env("MCP_STATE_ENCRYPTION_KEY", "11".repeat(32))
        .env("INTERVALS_ICU_BASE_URL", upstream.uri())
        .env("INTERVALS_ICU_ATHLETE_ID", "i111")
        .env("INTERVALS_ICU_API_KEY", "test-key")
        .env("MCP_TRANSPORT", "stdio")
        .env("RUST_LOG", "error")
        .env_remove("MCP_TOKEN_REGISTRY_PATH")
        .env_remove("INTERVALS_ICU_OPENAPI_SPEC")
        .env_remove("INTERVALS_ICU_DYNAMIC_DISPATCH_ENABLED");
    let service = ().serve(TokioChildProcess::new(command).unwrap()).await.unwrap();

    let descriptor = service
        .list_all_tools()
        .await
        .unwrap()
        .into_iter()
        .find(|tool| tool.name == "analyze_training")
        .unwrap();
    for bound in ["stream_start_s", "stream_end_s"] {
        assert_eq!(
            descriptor.input_schema["properties"][bound]["type"],
            "number"
        );
    }

    let times: Vec<_> = (0..2424)
        .filter(|time| !(1800..1825).contains(time))
        .collect();
    let is_effort = |t| {
        [600, 840, 1080, 1320]
            .into_iter()
            .any(|a| (a..a + 120).contains(&t))
    };
    let speed: Vec<_> = times
        .iter()
        .map(|&time| (time != 100).then_some(if is_effort(time) { 4.0 } else { 2.4 }))
        .collect();
    let hr: Vec<_> = times
        .iter()
        .map(|&time| if is_effort(time) { 165 } else { 132 })
        .collect();
    let streams = json!({"time": times, "velocity_smooth": speed, "heartrate": hr});

    let call = |bounds: serde_json::Value| {
        let mut args = json!({
            "target_type": "single", "analysis_type": "streams", "date": "2026-12-10",
        });
        args.as_object_mut()
            .unwrap()
            .extend(bounds.as_object().unwrap().clone());
        service.call_tool(
            CallToolRequestParams::new("analyze_training")
                .with_arguments(args.as_object().unwrap().clone()),
        )
    };

    for payload in [
        streams.clone(),
        json!([
            {"type": "time", "data": streams["time"]},
            {"type": "velocity_smooth", "data": streams["velocity_smooth"]},
            {"type": "heartrate", "data": streams["heartrate"]}
        ]),
    ] {
        let _mount = Mock::given(method("GET"))
            .and(path("/api/v1/activity/i123/streams"))
            .respond_with(ResponseTemplate::new(200).set_body_json(payload))
            .mount_as_scoped(&upstream)
            .await;

        let result = call(json!({"stream_start_s": 99, "stream_end_s": 102}))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let window = &result["metadata"]["stream_window"];
        assert_eq!(window["activity_id"], "i123", "{result}");
        assert_eq!(window["bounds"], json!({"start_s": 99.0, "end_s": 102.0}));
        assert_eq!(
            window["units"],
            json!({"elapsed_s": "s", "speed": "m/s", "heartrate": "bpm"})
        );
        assert_eq!(
            window["columns"],
            json!(["elapsed_s", "speed", "heartrate"])
        );
        assert_eq!(
            window["rows"],
            json!([
                [99.0, 2.4, 132.0],
                [100.0, null, 132.0],
                [101.0, 2.4, 132.0]
            ])
        );
        assert_eq!(window["source_rows"], 3);
        assert_eq!(window["returned_rows"], 3);
        assert_eq!(window["sampled"], false);
        assert_eq!(window["unavailable_signals"]["power"], "missing");

        let sampled = call(json!({"stream_start_s": 0, "stream_end_s": 2424}))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let window = &sampled["metadata"]["stream_window"];
        assert_eq!(window["source_rows"], 2399);
        assert_eq!(window["returned_rows"], 200);
        assert_eq!(window["sampled"], true);
        let rows = window["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 200);
        assert_eq!(rows.first().unwrap(), &json!([0.0, 2.4, 132.0]));
        assert_eq!(rows.last().unwrap(), &json!([2423.0, 2.4, 132.0]));
        assert!(
            rows.array_windows::<2>()
                .all(|[a, b]| a[0].as_f64() < b[0].as_f64())
        );
        for row in rows {
            let t = row[0].as_f64().unwrap() as i32;
            assert!(!(1800..1825).contains(&t));
            assert_eq!(
                row[1],
                json!((t != 100).then_some(if is_effort(t) { 4.0 } else { 2.4 }))
            );
            assert_eq!(row[2], json!(if is_effort(t) { 165.0 } else { 132.0 }));
        }
        assert_eq!(window["gap_count"], 1);
        assert_eq!(window["gap_examples"], json!([[1799.0, 1825.0]]));
        let action = sampled["next_actions"][0].as_str().unwrap();
        assert!(action.contains("narrow") && action.contains("stream_start_s"));

        let empty = call(json!({"stream_start_s": 1800, "stream_end_s": 1825}))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let window = &empty["metadata"]["stream_window"];
        assert_eq!(window["status"], "empty");
        assert_eq!(window["source_rows"], 0);
        assert_eq!(window["rows"], json!([]));
        assert_eq!(window["gap_count"], 1);
        assert_eq!(
            window["columns"],
            json!(["elapsed_s", "speed", "heartrate"])
        );

        let old = call(json!({})).await.unwrap().structured_content.unwrap();
        assert!(old["metadata"].get("stream_window").is_none());
        assert!(old["content"].as_array().unwrap().iter().any(|block| {
            block["markdown"]
                .as_str()
                .is_some_and(|text| text.starts_with("Stream Insights"))
        }));
    }

    for (bounds, correction) in [
        (json!({"stream_start_s": 99}), "stream_end_s"),
        (
            json!({"stream_start_s": -1, "stream_end_s": 3}),
            "nonnegative",
        ),
        (
            json!({"stream_start_s": "99", "stream_end_s": 102}),
            "nonnegative",
        ),
        (
            json!({"stream_start_s": 99, "stream_end_s": 99}),
            "greater than",
        ),
        (
            json!({"stream_start_s": 102, "stream_end_s": 99}),
            "greater than",
        ),
        (
            json!({"analysis_type": "summary", "stream_start_s": 99, "stream_end_s": 102}),
            "analysis_type 'streams'",
        ),
        (
            json!({"target_type": "period", "stream_start_s": 99, "stream_end_s": 102}),
            "target_type 'single'",
        ),
    ] {
        let result = call(bounds).await.unwrap();
        assert_eq!(result.is_error, Some(true));
        let error = result.structured_content.unwrap();
        assert_eq!(error["error"], "invalid_input");
        assert!(
            error["message"].as_str().unwrap().contains(correction),
            "{error}"
        );
    }

    let _mount = Mock::given(method("GET"))
        .and(path("/api/v1/activity/i123/streams"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "time": [99, 101, 100], "heartrate": [132, 133, 134]
        })))
        .mount_as_scoped(&upstream)
        .await;
    let unusable = call(json!({"stream_start_s": 99, "stream_end_s": 102}))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let window = &unusable["metadata"]["stream_window"];
    assert_eq!(window["status"], "unavailable");
    assert!(window["reason"].as_str().unwrap().contains("timestamps"));
    service.cancel().await.unwrap();
}
