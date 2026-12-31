use super::*;

#[tokio::test]
async fn null_sessions_cannot_select_generated_training_instead() {
    let result = PlanTrainingHandler::new()
        .execute(
            json!({
                "period_start":"2027-02-01","period_end":"2027-02-07","adaptive":false,
                "dry_run":true,"idempotency_token":"null-sessions","sessions":null
            }),
            Arc::new(MockIntervalsClient::builder()),
            None,
        )
        .await;
    std::assert_matches!(result, Err(IntentError::ValidationError(_)));
}

#[tokio::test]
async fn null_indoor_is_not_a_valid_planned_session_flag() {
    let result = PlanTrainingHandler::new()
        .execute(
            json!({
                "period_start":"2027-02-01","period_end":"2027-02-07","adaptive":false,
                "dry_run":true,"idempotency_token":"null-indoor",
                "sessions":[{"local_start":"2027-02-02T18:00:00","name":"Ride","sport":"Ride",
                    "indoor":null,"duration_s":2700}]
            }),
            Arc::new(MockIntervalsClient::builder()),
            None,
        )
        .await;
    std::assert_matches!(result, Err(IntentError::ValidationError(_)));
}

#[tokio::test]
async fn block_preview_never_places_a_workout_on_a_protected_race_date() {
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        id: Some("900".into()),
        start_date_local: "2027-02-02T09:00:00".into(),
        name: "Priority race".into(),
        category: EventCategory::RaceA,
        description: None,
        r#type: Some("Ride".into()),
        moving_time: None,
    }]));
    let output=PlanTrainingHandler::new().execute(json!({"period_start":"2027-02-01","period_end":"2027-02-07",
        "adaptive":false,"dry_run":true,"idempotency_token":"protected-race",
        "sessions":[{"local_start":"2027-02-02T18:00:00","sport":"Ride","name":"Extra ride","duration_s":2700}]
    }),client,None).await.unwrap();
    assert_eq!(output.metadata.extra.get("status"), Some(&json!("blocked")));
    assert_eq!(output.metadata.events_created, Some(0));
}

async fn preview_45_minute_run(steps: &str) -> Result<IntentOutput, IntentError> {
    PlanTrainingHandler::new()
        .execute(
            json!({
                "period_start":"2027-02-01","period_end":"2027-02-07","adaptive":false,
                "dry_run":true,"idempotency_token":"run-preview","max_hours_per_week":0.75,
                "sessions":[{"local_start":"2027-02-02T18:00:00","sport":"Run",
                    "duration_s":2700,"steps_text":steps}]
            }),
            Arc::new(MockIntervalsClient::builder()),
            None,
        )
        .await
}

#[tokio::test]
async fn mixed_session_must_leave_time_for_the_distance_step() {
    let result = preview_45_minute_run("- 45m Z2\n- 400mtr Z2").await;
    std::assert_matches!(result, Err(IntentError::ValidationError(_)));
}

#[tokio::test]
async fn distance_mentioned_in_a_timed_step_needs_no_extra_time() {
    let steps = "- 45m 7:15-7:00/km Pace (aim for 6km today)";
    let preview = preview_45_minute_run(steps).await.unwrap();
    assert_eq!(preview.metadata.extra["status"], "preview");
    assert_eq!(preview.metadata.extra["changes"][0]["description"], steps);
}

#[tokio::test]
async fn distance_cues_in_notes_cannot_supply_a_missing_or_zero_step() {
    for steps in [
        "- 0s Z2 (aim for 6km today)",
        "- Easy (aim for 6km today)",
        "- 0m Z2 6km",
        "- Easy (try 45m today)",
    ] {
        let preview = preview_45_minute_run(steps).await.unwrap();
        let meta = &preview.metadata.extra;
        assert_eq!(meta["status"], "blocked", "{steps}");
        assert!(!meta.contains_key("preview_id") && !meta.contains_key("apply"));
    }
}

#[tokio::test]
async fn punctuation_after_coaching_cues_cannot_hide_a_distance_step() {
    for step in [
        "- 400mtr Z2 (easy).",
        "- 400mtr Z2 .",
        "- 400mtr, Z2",
        "- 400mtr (easy);",
    ] {
        let result = preview_45_minute_run(&format!("- 45m Z2\n{step}")).await;
        std::assert_matches!(result, Err(IntentError::ValidationError(_)));
    }
}

#[tokio::test]
async fn repeat_after_a_label_containing_x_still_counts_every_interval() {
    let too_long = preview_45_minute_run("VO2max:3x\n- 45m Z2").await;
    std::assert_matches!(too_long, Err(IntentError::ValidationError(_)));
    let valid = preview_45_minute_run("VO2max:3x\n- 15m Z2").await.unwrap();
    assert_eq!(valid.metadata.extra["status"], "preview");
}

#[tokio::test]
async fn only_the_repeat_marker_outside_notes_controls_the_workout() {
    let invalid = preview_45_minute_run("Main (was 2x) -2x\n- 22m30s Z2")
        .await
        .unwrap();
    assert_eq!(invalid.metadata.extra["status"], "blocked");
    assert!(!invalid.metadata.extra.contains_key("preview_id"));
    for steps in [
        "Main (was 2x) 3x\n- 15m Z2",
        "Main 3x (was 2x)\n- 15m Z2",
        "Main (was 2x)\n- 45m Z2",
    ] {
        let preview = preview_45_minute_run(steps).await.unwrap();
        assert_eq!(preview.metadata.extra["status"], "preview", "{steps}");
    }
}

#[tokio::test]
async fn invalid_repeat_counts_cannot_turn_into_positive_intervals() {
    for steps in [
        "Main -2x\n- 22m30s Z2",
        "−2x\n- 22m30s Z2",
        "4294967296x\n- 45m Z2",
    ] {
        let preview = preview_45_minute_run(steps).await.unwrap();
        assert_eq!(preview.metadata.extra["status"], "blocked", "{steps}");
        assert!(!preview.metadata.extra.contains_key("preview_id"));
    }
}

#[tokio::test]
async fn instructions_in_parentheses_do_not_invalidate_a_timed_step() {
    let steps = "- 45m Z2 (aim for 6km in 45 minutes)";
    let preview = preview_45_minute_run(steps).await.unwrap();
    assert_eq!(preview.metadata.extra["status"], "preview");
    assert_eq!(preview.metadata.extra["changes"][0]["description"], steps);
}

#[tokio::test]
async fn invalid_timing_blocks_approval_even_alongside_real_steps() {
    for steps in [
        "- 45m Z2\n- -5m Z3",
        "- 45m Z2\n- 0s Z3",
        "0x\n- 45m Z2",
        "- 45m Z2\n\nMain Set 0x\n- 2m Z4",
        "0x\n- 400mtr Z2",
    ] {
        let preview = preview_45_minute_run(steps).await.unwrap();
        let meta = &preview.metadata.extra;
        assert_eq!(meta["status"], "blocked", "{steps}");
        assert!(!meta.contains_key("preview_id") && !meta.contains_key("apply"));
    }
}

#[tokio::test]
async fn planned_distance_survives_preview_and_bulk_create() {
    let client = Arc::new(MockIntervalsClient::builder());
    let handler = PlanTrainingHandler::new();
    let mut args = json!({
        "period_start":"2027-02-01","period_end":"2027-02-07","adaptive":false,
        "dry_run":true,"idempotency_token":"planned-distance",
        "sessions":[{"local_start":"2027-02-02T18:00:00","sport":"Run",
            "steps_text":"- 30m Z2","duration_s":1800,"distance_m":5000.5}]
    });
    let preview = handler
        .execute(args.clone(), client.clone(), None)
        .await
        .unwrap();
    assert_eq!(preview.metadata.extra["changes"][0]["distance"], 5000.5);
    args["dry_run"] = json!(false);
    args["preview_id"] = preview.metadata.extra["preview_id"].clone();
    let result = handler.execute(args, client, None).await.unwrap();
    assert_eq!(result.metadata.extra["status"], "verified");
    assert_eq!(
        result.metadata.extra["events"][0]["actual"]["distance"],
        5000.5
    );
}

#[tokio::test]
async fn indoor_session_preserves_coach_notes_and_recovery_through_apply() {
    let client = Arc::new(MockIntervalsClient::builder());
    let handler = PlanTrainingHandler::new();
    let steps = "3x\n- 5m 90%\n- 2m 50%\n\nКомментарий тренера. Держи ровное усилие.";
    let mut request = json!({
        "period_start":"2027-02-01","period_end":"2027-02-07","adaptive":false,
        "dry_run":true,"idempotency_token":"indoor-notes",
        "sessions":[{"local_start":"2027-02-02T18:00:00","name":"Indoor ride",
            "sport":"Ride","duration_s":1260,"steps_text":steps,"indoor":true}]
    });
    let preview = handler
        .execute(request.clone(), client.clone(), None)
        .await
        .unwrap();
    let event = &preview.metadata.extra["changes"][0];
    assert_eq!(event["indoor"], true);
    assert_eq!(event["description"], steps);
    assert_eq!(event["moving_time"], 1260);
    request["dry_run"] = json!(false);
    request["preview_id"] = preview.metadata.extra["preview_id"].clone();
    let applied = handler.execute(request, client, None).await.unwrap();
    assert_eq!(applied.metadata.extra["status"], "verified");
    assert_eq!(
        applied.metadata.extra["events"][0]["actual"]["indoor"],
        true
    );
}

#[tokio::test]
async fn agreed_block_can_place_a_versioned_library_workout() {
    let mut client = MockIntervalsClient::builder();
    client.workout_library = serde_json::from_value(json!([{"id":27,"name":"Endurance ride",
        "type":"workout","sport_type":"Ride","indoor":false,"description":"- 45m Z2","moving_time":2700}]))
    .unwrap();
    let output = PlanTrainingHandler::new()
        .execute(
            json!({
                "period_start":"2027-02-01","period_end":"2027-02-07","adaptive":false,
                "dry_run":true,"idempotency_token":"block-library",
                "sessions":[{"local_start":"2027-02-02T18:00:00","library_workout_id":27}]
            }),
            Arc::new(client),
            None,
        )
        .await
        .unwrap();
    assert_eq!(output.metadata.extra["changes"][0]["moving_time"], 2700);
    assert_eq!(output.metadata.extra["library_sources"][0]["id"], 27);
    assert_eq!(output.metadata.extra["changes"][0]["indoor"], false);
}

#[tokio::test]
async fn template_preview_does_not_invent_a_load_forecast() {
    let output = PlanTrainingHandler::new()
        .execute(
            json!({
                "period_start":"2027-02-01", "period_end":"2027-02-07",
                "dry_run":true, "idempotency_token":"honest-forecast"
            }),
            Arc::new(
                MockIntervalsClient::builder()
                    .with_fitness_summary(json!({"fitness":65,"fatigue":45})),
            ),
            None,
        )
        .await
        .unwrap();
    let text = format!("{:?}", output.content);
    assert!(!text.contains("TSB Forecast"));
    assert!(text.contains("unavailable"));
}

#[tokio::test]
async fn template_preview_scales_duration_and_keeps_recovery_sessions() {
    let handler = PlanTrainingHandler::new();
    let mut totals = Vec::new();
    for hours in [3, 10] {
        let output = handler.execute(json!({"period_start":"2027-02-01", "period_end":"2027-02-28",
            "max_hours_per_week":hours, "adaptive":false, "dry_run":true, "idempotency_token":"template-budget"}),
            Arc::new(MockIntervalsClient::builder()), None).await.unwrap();
        totals.push(
            output.metadata.extra["facts"]["total_seconds"]
                .as_i64()
                .unwrap(),
        );
        assert!(
            output.metadata.extra["changes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["start_date_local"].as_str().unwrap() >= "2027-02-22")
        );
    }
    assert!(totals[0] > 0 && totals[0] < totals[1]);
}

#[tokio::test]
async fn applying_the_agreed_block_returns_verified_saved_sessions() {
    let client = Arc::new(MockIntervalsClient::builder());
    let handler = PlanTrainingHandler::new();
    let mut input = json!({"period_start":"2027-02-01", "period_end":"2027-02-07",
        "adaptive":false, "dry_run":true, "idempotency_token":"block-readback",
        "sessions":[{"local_start":"2027-02-06T09:00:00", "sport":"Ride", "name":"Endurance", "duration_s":5400, "steps_text":"- 90m Z2"}]});
    let preview = handler
        .execute(input.clone(), client.clone(), None)
        .await
        .unwrap();
    input["dry_run"] = json!(false);
    input["preview_id"] = preview.metadata.extra["preview_id"].clone();
    let output = handler.execute(input, client.clone(), None).await.unwrap();
    assert_eq!(
        output.metadata.extra.get("status"),
        Some(&json!("verified"))
    );
    let id = output.metadata.extra["events"][0]["id"].as_str().unwrap();
    let saved = client.get_event(id).await.unwrap();
    assert_eq!(saved.start_date_local, "2027-02-06T09:00:00");
    assert_eq!(saved.moving_time, Some(5400));
}

#[tokio::test]
async fn agreed_block_preview_contains_the_exact_mixed_sport_sessions() {
    let client = Arc::new(MockIntervalsClient::builder());
    let observations = client.observations();
    let output = PlanTrainingHandler::new().execute(json!({
        "period_start":"2027-02-01", "period_end":"2027-02-07", "max_hours_per_week":3,
        "adaptive":false, "dry_run":true, "idempotency_token":"mixed-block",
        "sessions":[
            {"local_start":"2027-02-02T18:00:00", "sport":"Ride", "name":"Easy ride", "duration_s":2700, "steps_text":"- 45m Z2"},
            {"local_start":"2027-02-06T09:00:00", "sport":"Run", "name":"Long run", "duration_s":5400, "steps_text":"- 90m Z2"}
        ]
    }), client, None).await.unwrap();
    assert_eq!(output.metadata.extra["changes"][0]["type"], "Ride");
    assert_eq!(
        output.metadata.extra["changes"][1]["start_date_local"],
        "2027-02-06T09:00:00"
    );
    assert_eq!(output.metadata.extra["facts"]["total_seconds"], 8100);
    assert_eq!(output.metadata.events_created, Some(0));
    assert!(observations.bulk_events.lock().unwrap().is_empty());
}

#[tokio::test]
async fn plan_refuses_to_write_when_calendar_read_fails() {
    let client = Arc::new(MockIntervalsClient::builder().with_events_on_error(
        intervals_icu_client::IntervalsError::from_status(503, "calendar unavailable"),
    ));
    let observations = client.observations();
    let result = PlanTrainingHandler::new()
        .execute(
            json!({
                "period_start":"2027-02-01", "period_end":"2027-02-07",
                "adaptive":false, "idempotency_token":"calendar-read-error"
            }),
            client,
            None,
        )
        .await;
    assert!(result.is_err());
    assert!(observations.bulk_events.lock().unwrap().is_empty());
}
use chrono::NaiveDate;
use intervals_icu_client::{ActivitySummary, Event, EventCategory};
use std::sync::Arc;

use crate::test_support::mock::MockIntervalsClient;

// ========================================================================
// Constructor Tests
// ========================================================================

#[test]
fn test_new_handler() {
    let handler = PlanTrainingHandler::new();
    assert_eq!(handler.name(), "plan_training");
}

#[test]
fn test_default_handler() {
    let _handler = PlanTrainingHandler;
}

// ========================================================================
// IntentHandler Trait Implementation Tests
// ========================================================================

#[test]
fn test_name() {
    let handler = PlanTrainingHandler::new();
    assert_eq!(IntentHandler::name(&handler), "plan_training");
}

#[test]
fn test_description() {
    let handler = PlanTrainingHandler::new();
    let desc = IntentHandler::description(&handler);
    assert!(desc.contains("Plans training"));
    assert!(desc.contains("periodized"));
}

#[test]
fn test_input_schema_structure() {
    let handler = PlanTrainingHandler::new();
    let schema = IntentHandler::input_schema(&handler);

    assert!(schema.get("type").is_some());
    assert_eq!(schema.get("type").unwrap().as_str(), Some("object"));

    let props = schema.get("properties").unwrap().as_object().unwrap();
    assert!(props.contains_key("period_start"));
    assert!(props.contains_key("period_end"));
    assert!(props.contains_key("focus"));
    assert!(props.contains_key("max_hours_per_week"));
    assert!(props.contains_key("idempotency_token"));

    let required = schema.get("required").unwrap().as_array().unwrap();
    let full = schema["else"]["anyOf"][0]["required"].as_array().unwrap();
    assert!(full.contains(&json!("period_start")));
    assert!(full.contains(&json!("period_end")));
    assert_eq!(schema["then"]["required"], json!(["preview_id"]));
    assert!(required.contains(&json!("idempotency_token")));
}

// ========================================================================
// build_periodization() Tests
// ========================================================================

#[test]
fn test_build_periodization_aerobic_base_short() {
    let handler = PlanTrainingHandler::new();
    let (phases, structure) = handler.build_periodization(4, TrainingFocus::AerobicBase, 10.0);

    assert_eq!(phases.len(), 1);
    assert_eq!(phases[0].name, "Base Period");
    assert_eq!(phases[0].weeks, "1-4");
    assert_eq!(phases[0].volume, "6-8 hrs");
    assert_eq!(phases[0].focus, "Z1-Z2 85-95%");

    assert!(structure.contains("Base Period"));
    assert!(structure.contains("Recovery weeks"));
}

#[test]
fn test_build_periodization_aerobic_base_long() {
    let handler = PlanTrainingHandler::new();
    let (phases, structure) = handler.build_periodization(12, TrainingFocus::AerobicBase, 10.0);

    assert_eq!(phases.len(), 2);
    assert_eq!(phases[0].name, "Base Period");
    assert_eq!(phases[0].weeks, "1-8");
    assert_eq!(phases[1].name, "Build Period");
    assert_eq!(phases[1].weeks, "9-12");
    assert_eq!(phases[1].volume, "8-10 hrs");
    assert_eq!(phases[1].focus, "Z3 introduction");

    // Structure contains recovery weeks info for aerobic_base
    assert!(structure.contains("Recovery weeks"));
}

#[test]
fn test_build_periodization_taper() {
    let handler = PlanTrainingHandler::new();
    let (phases, structure) = handler.build_periodization(3, TrainingFocus::Taper, 10.0);

    assert_eq!(phases.len(), 1);
    assert_eq!(phases[0].name, "Taper Period");
    assert_eq!(phases[0].weeks, "1-3");
    assert_eq!(phases[0].volume, "4-6 hrs");
    assert_eq!(phases[0].focus, "Race-specific, reduced volume");

    assert!(structure.contains("Taper"));
    assert!(structure.contains("volume -50-60%"));
}

#[test]
fn test_build_periodization_intensity() {
    let handler = PlanTrainingHandler::new();
    let (phases, structure) = handler.build_periodization(6, TrainingFocus::Intensity, 10.0);

    assert_eq!(phases.len(), 1);
    assert_eq!(phases[0].name, "Intensity Block");
    assert_eq!(phases[0].weeks, "1-6");
    assert_eq!(phases[0].volume, "8-10 hrs");
    assert_eq!(phases[0].focus, "Threshold + VO2");

    assert!(structure.contains("Intensity development"));
}

#[test]
fn test_build_periodization_specific() {
    let handler = PlanTrainingHandler::new();
    let (phases, structure) = handler.build_periodization(8, TrainingFocus::Specific, 12.0);

    assert!(!phases.is_empty());
    assert_eq!(phases[0].name, "Specific Preparation");
    assert_eq!(phases[0].volume, "10-12 hrs");
    assert!(structure.contains("Race-specific preparation"));
}

#[test]
fn test_build_periodization_recovery() {
    let handler = PlanTrainingHandler::new();
    let (phases, structure) = handler.build_periodization(2, TrainingFocus::Recovery, 8.0);

    assert_eq!(phases.len(), 1);
    assert_eq!(phases[0].name, "Recovery Block");
    assert_eq!(phases[0].volume, "3-5 hrs");
    assert!(structure.contains("Recovery emphasis"));
}

#[test]
fn test_low_volume_scaling() {
    let handler = PlanTrainingHandler::new();
    let (phases, _) = handler.build_periodization(4, TrainingFocus::AerobicBase, 5.0);
    assert_eq!(phases[0].volume, "3-4 hrs");
}

#[test]
fn test_high_volume_scaling() {
    let handler = PlanTrainingHandler::new();
    let (phases, _) = handler.build_periodization(4, TrainingFocus::AerobicBase, 15.0);
    assert_eq!(phases[0].volume, "9-12 hrs");
}

// ========================================================================
// build_sample_week() Tests
// ========================================================================

#[test]
fn test_build_sample_week_aerobic_base() {
    let handler = PlanTrainingHandler::new();
    let week = handler.build_sample_week(TrainingFocus::AerobicBase, 10.0, None);

    assert!(week.contains("Sample Week"));
    assert!(week.contains("Monday: REST"));
    assert!(week.contains("Tuesday: Easy Run"));
    assert!(week.contains("Z1-Z2"));
    assert!(week.contains("Saturday: Long Run"));
    assert!(week.contains("Sunday: Active Recovery"));
}

#[test]
fn test_build_week_intensity() {
    let handler = PlanTrainingHandler::new();
    let week = handler.build_sample_week(TrainingFocus::Intensity, 10.0, None);
    assert!(week.contains("Threshold / VO2 session"));
}

#[test]
fn test_build_week_specific() {
    let handler = PlanTrainingHandler::new();
    let week = handler.build_sample_week(TrainingFocus::Specific, 10.0, None);
    assert!(week.contains("Race-pace intervals"));
}

#[test]
fn test_build_week_taper() {
    let handler = PlanTrainingHandler::new();
    let week = handler.build_sample_week(TrainingFocus::Taper, 10.0, None);
    assert!(week.contains("Sharpening session"));
}

#[test]
fn test_build_week_recovery() {
    let handler = PlanTrainingHandler::new();
    let week = handler.build_sample_week(TrainingFocus::Recovery, 10.0, None);
    assert!(week.contains("Easy 30-45 min aerobic session"));
}

#[test]
fn test_build_sample_week_time_formatting() {
    let handler = PlanTrainingHandler::new();
    let week = handler.build_sample_week(TrainingFocus::AerobicBase, 10.0, None);

    // For 10 hrs: Easy runs = 2hrs each = 120 min, Long run = 3:20 = 200 min
    assert!(week.contains("Easy Run"));
    assert!(week.contains("120:00"));
}

// ========================================================================
// Input Validation Tests (execute method prerequisites)
// ========================================================================

// Note: Full execute() tests require mocking the IntervalsClient trait.
// Integration tests for execute() are in: crates/intervals_icu_mcp/tests/

#[test]
fn test_validation_missing_period_start() {
    // Test validation logic directly
    let input = json!({
        "period_end": "2026-03-31",
        "idempotency_token": "test-token"
    });

    // Verify the field is missing
    assert!(input.get("period_start").is_none());
}

#[test]
fn test_validation_missing_period_end() {
    let input = json!({
        "period_start": "2026-03-01",
        "idempotency_token": "test-token"
    });

    assert!(input.get("period_end").is_none());
}

#[test]
fn test_validation_date_format() {
    // Test that parse_date would reject invalid format
    let result = parse_date("invalid-date", "period_start");
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("date format"));

    // Test valid format
    let result = parse_date("2026-03-01", "period_start");
    assert!(result.is_ok());
}

#[test]
fn test_validation_date_order() {
    let start = parse_date("2026-03-31", "start").unwrap();
    let end = parse_date("2026-03-01", "end").unwrap();

    // Start > end should be invalid
    assert!(start > end);
}

#[test]
fn test_default_values_in_schema() {
    let handler = PlanTrainingHandler::new();
    let schema = IntentHandler::input_schema(&handler);

    let props = schema.get("properties").unwrap().as_object().unwrap();

    // Check focus default
    let focus = props.get("focus").unwrap();
    assert_eq!(focus.get("default").and_then(|v| v.as_str()), None); // No default in schema

    // Check max_hours_per_week exists
    assert!(props.contains_key("max_hours_per_week"));

    // Check adaptive default
    let adaptive = props.get("adaptive").unwrap();
    assert_eq!(
        adaptive.get("default").and_then(|v| v.as_bool()),
        Some(true)
    );
}

// ========================================================================
// Output Structure Tests
// ========================================================================

#[test]
fn test_output_content_types() {
    // Test that the handler produces the right content structure
    // (Full execution tests require mocking the client)
    let handler = PlanTrainingHandler::new();

    // Verify the handler can be constructed and has correct metadata
    assert_eq!(handler.name(), "plan_training");
    assert!(handler.description().len() > 50);
}

// ========================================================================
// Week Calculation Tests
// ========================================================================

#[test]
fn test_week_calculation_single_week() {
    let start = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
    let end = NaiveDate::from_ymd_opt(2026, 3, 7).unwrap();
    let weeks: u32 = ((end - start).num_days() / 7 + 1) as u32;
    assert_eq!(weeks, 1);
}

#[test]
fn test_week_calculation_multiple_weeks() {
    let start = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
    let end = NaiveDate::from_ymd_opt(2026, 3, 28).unwrap();
    let weeks: u32 = ((end - start).num_days() / 7 + 1) as u32;
    assert_eq!(weeks, 4);
}

#[test]
fn test_week_calculation_partial_week() {
    let start = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
    let end = NaiveDate::from_ymd_opt(2026, 3, 10).unwrap();
    let weeks: u32 = ((end - start).num_days() / 7 + 1) as u32;
    assert_eq!(weeks, 2);
}

// ========================================================================
// ExtractedSportSettings Tests
// ========================================================================

#[test]
fn test_extract_sport_settings_full() {
    let value = json!({
        "sports": [{"name": "Running", "ftp": 280.0, "lthr": 172.0}]
    });
    let sport_settings = intervals_icu_client::domains::workout::SportSettings::from_value(&value)
        .expect("parse sport settings");
    let settings = ExtractedSportSettings::from_sport_settings(&sport_settings);
    assert_eq!(settings.sport_name.as_deref(), Some("Running"));
    assert_eq!(settings.ftp, Some(280.0));
    assert_eq!(settings.lthr, Some(172.0));
}

#[test]
fn test_extract_sport_settings_empty() {
    let value = json!({});
    let sport_settings = intervals_icu_client::domains::workout::SportSettings::from_value(&value)
        .expect("parse sport settings");
    let settings = ExtractedSportSettings::from_sport_settings(&sport_settings);
    assert!(settings.sport_name.is_none());
    assert!(settings.ftp.is_none());
    assert!(settings.lthr.is_none());
}

#[test]
fn test_extract_sport_settings_no_ftp() {
    let value = json!({
        "sports": [{"name": "Cycling"}]
    });
    let sport_settings = intervals_icu_client::domains::workout::SportSettings::from_value(&value)
        .expect("parse sport settings");
    let settings = ExtractedSportSettings::from_sport_settings(&sport_settings);
    assert_eq!(settings.sport_name.as_deref(), Some("Cycling"));
    assert!(settings.ftp.is_none());
    assert!(settings.lthr.is_none());
}

// ========================================================================
// WellnessSnapshot Tests
// ========================================================================

#[test]
fn test_wellness_snapshot_from_value() {
    let value = json!([
        {"readiness": 3.0, "hrv": 30.0, "sleep": 5.0},
        {"readiness": 8.0, "hrv": 70.0, "sleep": 8.0}
    ]);
    let snap = WellnessSnapshot::from_value(&value);
    // Uses latest entry (last), not average
    assert_eq!(snap.readiness, Some(8.0));
    assert_eq!(snap.hrv, Some(70.0));
    assert_eq!(snap.sleep_avg, Some(8.0));
}

#[test]
fn test_wellness_snapshot_reads_sleep_secs_from_api() {
    // Real Intervals.icu API returns sleepSecs, not sleep.
    let value = json!([
        {"id": "2026-03-15", "readiness": 3.0, "hrv": 30.0, "sleepSecs": 18000},
        {"id": "2026-03-16", "readiness": 8.0, "hrv": 70.0, "sleepSecs": 28800}
    ]);
    let snap = WellnessSnapshot::from_value(&value);
    assert_eq!(snap.readiness, Some(8.0));
    assert_eq!(snap.hrv, Some(70.0));
    assert_eq!(snap.sleep_avg, Some(8.0), "sleepSecs must convert to hours");
}

#[test]
fn test_wellness_snapshot_uses_latest_by_date_not_position() {
    // Newest-first API order must not make the snapshot read the oldest day.
    let value = json!([
        {"id": "2026-03-16", "readiness": 8.0, "hrv": 70.0, "sleepSecs": 28800},
        {"id": "2026-03-15", "readiness": 3.0, "hrv": 30.0, "sleepSecs": 18000}
    ]);
    let snap = WellnessSnapshot::from_value(&value);
    assert_eq!(snap.readiness, Some(8.0));
    assert_eq!(snap.hrv, Some(70.0));
    assert_eq!(snap.sleep_avg, Some(8.0));
}

#[test]
fn test_wellness_snapshot_filters_implausible_sleep() {
    // 12.8 h artifact must not flow into the snapshot average.
    let value = json!([
        {"id": "2026-03-16", "readiness": 8.0, "hrv": 70.0, "sleepSecs": 46080}
    ]);
    let snap = WellnessSnapshot::from_value(&value);
    assert!(
        snap.sleep_avg.is_none(),
        "implausible 12.8h sleep must yield None, got {:?}",
        snap.sleep_avg
    );
}

#[test]
fn test_wellness_snapshot_accepts_integer_metrics() {
    // Integer payloads convert like floats (mirrors shared extractors).
    let value = json!([
        {"id": "2026-03-16", "readiness": 8, "hrv": 70, "sleepSecs": 28800}
    ]);
    let snap = WellnessSnapshot::from_value(&value);
    assert_eq!(snap.readiness, Some(8.0));
    assert_eq!(snap.hrv, Some(70.0));
    assert_eq!(snap.sleep_avg, Some(8.0));
}

#[test]
fn test_wellness_snapshot_rejects_implausible_hrv() {
    // A dropout (0) or glitch spike on the latest day must not poison the
    // plan context — same plausibility bar as the wellness parser.
    for hrv in [0.0, -5.0, 9999.0] {
        let value = json!([
            {"id": "2026-03-16", "readiness": 8.0, "hrv": hrv, "sleepSecs": 28800}
        ]);
        let snap = WellnessSnapshot::from_value(&value);
        assert!(
            snap.hrv.is_none(),
            "hrv {hrv} must be rejected, got {:?}",
            snap.hrv
        );
        assert_eq!(snap.sleep_avg, Some(8.0));
    }
}

#[test]
fn test_wellness_snapshot_rejects_negative_readiness() {
    // Readiness is zero-floored on every scale: a negative is corruption.
    let value = json!([
        {"id": "2026-03-16", "readiness": -2.0, "hrv": 70.0, "sleepSecs": 28800}
    ]);
    let snap = WellnessSnapshot::from_value(&value);
    assert_eq!(snap.readiness, None);
    assert_eq!(snap.hrv, Some(70.0));
}

#[test]
fn test_wellness_snapshot_empty() {
    let value = json!([]);
    let snap = WellnessSnapshot::from_value(&value);
    assert!(snap.readiness.is_none());
    assert!(snap.hrv.is_none());
    assert!(snap.sleep_avg.is_none());
}

#[test]
fn test_wellness_snapshot_partial() {
    let value = json!([
        {"readiness": 5.0},
        {"readiness": 7.0}
    ]);
    let snap = WellnessSnapshot::from_value(&value);
    // Latest entry only
    assert_eq!(snap.readiness, Some(7.0));
    assert!(snap.hrv.is_none());
}

// ========================================================================
// Conflict Detection Tests
// ========================================================================

#[test]
fn test_conflict_detection_logic() {
    let start = chrono::NaiveDate::parse_from_str("2026-03-01", "%Y-%m-%d").unwrap();
    let end = chrono::NaiveDate::parse_from_str("2026-03-31", "%Y-%m-%d").unwrap();
    let event_date = chrono::NaiveDate::parse_from_str("2026-03-15", "%Y-%m-%d").unwrap();
    assert!(event_date >= start && event_date <= end);

    let outside = chrono::NaiveDate::parse_from_str("2026-04-15", "%Y-%m-%d").unwrap();
    assert!(outside > end);
}

// ========================================================================
// Event Generation Tests
// ========================================================================

#[test]
fn test_generate_events_aerobic_base() {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 3, 2).unwrap(); // Monday
    let events = generate_events(start, TrainingFocus::AerobicBase, 4);
    // 4 weeks, week 4 is recovery (skip) -> 3 weeks * 4 events = 12
    assert_eq!(events.len(), 16);
    assert!(
        events
            .iter()
            .all(|e| e.category == intervals_icu_client::EventCategory::Workout)
    );
    assert!(events.iter().all(|e| e.id.is_none()));
}

#[test]
fn test_generate_events_include_recovery_weeks() {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
    let events = generate_events(start, TrainingFocus::AerobicBase, 8);
    // Weeks 1-8, recovery at week 4 and 8 -> 6 active weeks * 4 = 24
    assert_eq!(events.len(), 32);
}

#[test]
fn test_generate_events_dates_are_valid() {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
    let events = generate_events(start, TrainingFocus::AerobicBase, 4);
    for event in &events {
        assert!(
            chrono::NaiveDate::parse_from_str(&event.start_date_local, "%Y-%m-%d").is_ok(),
            "Invalid date: {}",
            event.start_date_local
        );
        assert!(!event.name.is_empty());
        assert!(event.description.is_some());
    }
}

#[test]
fn test_generate_events_intensity() {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
    let events = generate_events(start, TrainingFocus::Intensity, 6);
    // 6 weeks, week 4 is recovery -> 5 * 4 = 20
    assert_eq!(events.len(), 24);
    assert!(events.iter().all(|e| e.name.contains("Session")
        || e.name.contains("Intervals")
        || e.name.contains("Aerobic")
        || e.name.contains("Strides")));
}

#[test]
fn test_generate_events_taper_no_recovery_skip() {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
    let events = generate_events(start, TrainingFocus::Taper, 3);
    // Taper: no recovery skip, 3 weeks * 4 = 12
    assert_eq!(events.len(), 12);
}

#[test]
fn test_conflict_detection_excludes_races() {
    let race_a = intervals_icu_client::EventCategory::RaceA;
    let race_b = intervals_icu_client::EventCategory::RaceB;
    let workout = intervals_icu_client::EventCategory::Workout;
    // Races should be excluded from conflicts
    std::assert_matches!(
        race_a,
        intervals_icu_client::EventCategory::RaceA | intervals_icu_client::EventCategory::RaceB
    );
    std::assert_matches!(
        race_b,
        intervals_icu_client::EventCategory::RaceA | intervals_icu_client::EventCategory::RaceB
    );
    // Workouts are conflicts
    assert!(!matches!(
        workout,
        intervals_icu_client::EventCategory::RaceA | intervals_icu_client::EventCategory::RaceB
    ));
}

// ========================================================================
// Regression: generated events must pass validate_and_prepare_event
// ========================================================================

#[test]
fn test_generated_events_pass_validation_aerobic_base() {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
    let events = generate_events(start, TrainingFocus::AerobicBase, 4);

    for event in &events {
        let result = validate_and_prepare_event(event.clone());
        assert!(
            result.is_ok(),
            "Event '{}' failed validation: {:?}",
            event.name,
            result.err()
        );
    }
}

#[test]
fn test_generated_events_have_type_after_validation() {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
    let events = generate_events(start, TrainingFocus::AerobicBase, 4);

    for event in &events {
        assert!(
            event.r#type.is_none(),
            "Generated event should have type=None before validation"
        );
        let validated = validate_and_prepare_event(event.clone()).unwrap();
        assert_eq!(
            validated.r#type.as_deref(),
            Some("Run"),
            "Validated WORKOUT event must have type='Run'"
        );
    }
}

#[test]
fn test_generated_events_all_workout_category() {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
    let events = generate_events(start, TrainingFocus::Intensity, 6);

    assert!(!events.is_empty());
    for event in &events {
        assert_eq!(
            event.category,
            intervals_icu_client::EventCategory::Workout,
            "All generated events should be WORKOUT category"
        );
    }
}

#[test]
fn test_generated_events_valid_dates_after_validation() {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 3, 2).unwrap();
    let events = generate_events(start, TrainingFocus::Taper, 4);

    for event in &events {
        let validated = validate_and_prepare_event(event.clone()).unwrap();
        assert!(
            validated.start_date_local.contains("T"),
            "Validated event should have ISO datetime, got: {}",
            validated.start_date_local
        );
    }
}

#[test]
fn test_validate_and_prepare_event_rejects_unknown_category_in_generated() {
    let ev = intervals_icu_client::Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: None,
        start_date_local: "2026-03-02".into(),
        name: "Bad Event".into(),
        category: intervals_icu_client::EventCategory::Unknown,
        description: Some("test".into()),
        r#type: None,
    };
    let result = validate_and_prepare_event(ev);
    assert!(
        result.is_err(),
        "Unknown category should be rejected by validation"
    );
}

// ========================================================================
// Execute() Integration Tests (via MockIntervalsClient)
// ========================================================================

#[tokio::test]
async fn test_execute_start_date_after_end_date() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder());
    let input = json!({
        "period_start": "2026-03-31",
        "period_end": "2026-03-01",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("must be before end date"),
        "Expected start-after-end error, got: {err}"
    );
}

#[tokio::test]
async fn test_execute_adaptive_false() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder());
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-28",
        "idempotency_token": "test-token",
        "adaptive": false
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Training Plan"));
    assert!(content_str.contains("AEROBIC BASE"));
    assert_eq!(output.metadata.events_created, Some(16));
}

#[tokio::test]
async fn test_execute_basic_success() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder());
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-28",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Training Plan"));
    assert!(content_str.contains("Test Athlete"));
    assert_eq!(output.metadata.events_created, Some(16));
}

#[tokio::test]
async fn test_execute_partial_week_bulk_payload_stays_within_inclusive_period() {
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: None,
        start_date_local: "2026-03-07".into(),
        name: "Outside period".into(),
        category: EventCategory::Workout,
        description: None,
        r#type: None,
    }]));
    let observations = client.observations();
    let output = PlanTrainingHandler::new()
        .execute_confirmed(
            json!({
                "period_start": "2026-03-03",
                "period_end": "2026-03-05",
                "adaptive": false
            }),
            client,
            None,
        )
        .await
        .unwrap();

    let payloads = observations.bulk_events.lock().unwrap();
    assert_eq!(payloads.len(), 1);
    let dates: Vec<_> = payloads[0]
        .iter()
        .map(|event| event.start_date_local.as_str())
        .collect();
    assert_eq!(dates, ["2026-03-03T00:00:00", "2026-03-05T00:00:00"]);
    assert_eq!(output.metadata.events_created, Some(2));
}

#[tokio::test]
async fn test_execute_empty_period_skips_bulk_create() {
    for include_dry_run in [false, true] {
        let client = Arc::new(MockIntervalsClient::builder());
        let observations = client.observations();
        let mut input = json!({
            "period_start": "2026-03-02",
            "period_end": "2026-03-02",
            "adaptive": false
        });
        if include_dry_run {
            input["dry_run"] = json!(false);
        }
        let output = PlanTrainingHandler::new()
            .execute_confirmed(input, client, None)
            .await
            .unwrap();

        assert!(observations.bulk_events.lock().unwrap().is_empty());
        assert_eq!(output.metadata.events_created, Some(0));
        let content = format!("{:?}", output.content);
        assert!(content.contains("No workouts generated"), "{content}");
        assert!(!content.contains("successfully created"), "{content}");
    }
}

#[tokio::test]
async fn test_router_previews_a_block_and_rejects_invalid_preview_types() {
    let client = Arc::new(MockIntervalsClient::builder());
    let observations = client.observations();
    let router = crate::intents::IntentRouter::new(
        vec![Box::new(PlanTrainingHandler::new())],
        client,
        Arc::new(crate::intents::IdempotencyMiddleware::new()),
    );
    for (index, dry_run) in [json!(true), json!("true"), Value::Null]
        .into_iter()
        .enumerate()
    {
        let result = router
            .route(
                "plan_training",
                json!({
                    "period_start": "2026-03-03",
                    "period_end": "2026-03-05",
                    "adaptive": false,
                    "idempotency_token": format!("test-dry-run-{index}"),
                    "dry_run": dry_run
                }),
                None,
            )
            .await;

        assert!(observations.bulk_events.lock().unwrap().is_empty());
        if index == 0 {
            let output = result.unwrap();
            assert_eq!(output.metadata.extra["status"], "preview");
            assert_eq!(output.metadata.events_created, Some(0));
        } else {
            assert!(result.is_err());
        }
    }
}

#[tokio::test]
async fn test_execute_with_existing_conflicts() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: None,
        start_date_local: "2026-03-15".into(),
        name: "Existing Workout".into(),
        category: EventCategory::Workout,
        description: None,
        r#type: None,
    }]));
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-31",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Conflict Detected"));
    assert!(content_str.contains("Existing Workout"));
    assert_eq!(output.metadata.events_created, Some(0));
}

#[tokio::test]
async fn test_execute_with_upcoming_conflicts_only() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(
        MockIntervalsClient::builder().with_upcoming_workouts(json!([
            {"id":"91", "start_date_local": "2026-03-15", "name": "Planned Workout", "category":"WORKOUT"}
        ])),
    );
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-31",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Conflict Detected"));
    assert!(content_str.contains("Planned Workout"));
    assert_eq!(output.metadata.events_created, Some(0));
}

#[tokio::test]
async fn test_execute_conflict_detects_iso_datetime_event_dates() {
    // Real API rows may carry full ISO datetimes; date-only parsing must not
    // silently skip the conflict.
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: None,
        start_date_local: "2026-03-15T10:00:00".into(),
        name: "Existing Workout".into(),
        category: EventCategory::Workout,
        description: None,
        r#type: None,
    }]));
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-31",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Conflict Detected"));
    assert!(content_str.contains("Existing Workout"));
    assert_eq!(output.metadata.events_created, Some(0));
}

#[tokio::test]
async fn test_execute_upcoming_conflict_accepts_iso_datetime_dates() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(
        MockIntervalsClient::builder().with_upcoming_workouts(json!([
            {"id":"92", "start_date_local": "2026-03-15T10:00:00", "name": "Planned Workout", "category":"WORKOUT"}
        ])),
    );
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-31",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Conflict Detected"));
    assert_eq!(output.metadata.events_created, Some(0));
}

#[tokio::test]
async fn test_execute_with_both_conflicts() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(
        MockIntervalsClient::builder()
            .with_events(vec![Event {
                distance: None,
                indoor: None,
                moving_time: None,
                id: None,
                start_date_local: "2026-03-15".into(),
                name: "Existing Event".into(),
                category: EventCategory::Workout,
                description: None,
                r#type: None,
            }])
            .with_upcoming_workouts(json!([
                {"id":"93", "start_date_local": "2026-03-20", "name": "Upcoming Workout", "category":"WORKOUT"}
            ])),
    );
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-31",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Conflict Detected"));
    assert!(content_str.contains("Existing Event"));
    assert!(content_str.contains("Conflict Detected"));
    assert_eq!(output.metadata.events_created, Some(0));
}

#[tokio::test]
async fn test_execute_with_race_anchors() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: None,
        start_date_local: "2026-03-15".into(),
        name: "Big Race".into(),
        category: EventCategory::RaceA,
        description: None,
        r#type: None,
    }]));
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-31",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Race Anchors"));
    assert!(content_str.contains("Big Race"));
}

#[tokio::test]
async fn test_execute_race_anchors_accept_iso_datetime_event_dates() {
    // Race events with ISO datetime dates must still anchor the plan;
    // date-only parsing dropped them from the period filter.
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: None,
        start_date_local: "2026-03-15T09:00:00".into(),
        name: "Big Race".into(),
        category: EventCategory::RaceA,
        description: None,
        r#type: None,
    }]));
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-31",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Race Anchors"));
    assert!(content_str.contains("Big Race"));
}

#[tokio::test]
async fn test_execute_with_sport_settings() {
    let handler = PlanTrainingHandler::new();
    let settings = intervals_icu_client::domains::workout::SportSettings {
        sports: vec![intervals_icu_client::domains::workout::SportSetting {
            name: Some("Running".into()),
            ftp: Some(280.0),
            lthr: Some(172.0),
            ..Default::default()
        }],
        age: None,
        weight: None,
    };
    let client = Arc::new(MockIntervalsClient::builder().with_sport_settings(settings));
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-28",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Running"));
    assert!(content_str.contains("FTP"));
    assert!(content_str.contains("LTHR"));
}

#[tokio::test]
async fn test_execute_with_tsb_fresh_and_good_wellness() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(
        MockIntervalsClient::builder()
            .with_fitness_summary(json!({"tsb": 15.0}))
            .with_wellness(json!([{"readiness": 7.5, "hrv": 70.0, "sleep": 8.0}])),
    );
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-14",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Fresh"));
    assert!(content_str.contains("Good"));
    assert!(
        output
            .suggestions
            .iter()
            .any(|s| s.contains("TSB positive"))
    );
    assert!(output.suggestions.iter().any(|s| s.contains("Readiness")));
    assert!(!output.suggestions.iter().any(|s| s.contains("HRV")));
    assert!(!output.suggestions.iter().any(|s| s.contains("Sleep")));
}

#[tokio::test]
async fn test_execute_header_includes_ctl_atl_ramp_rate() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(
        MockIntervalsClient::builder()
            .with_fitness_summary(json!({
                "fitness": 65.0,
                "fatigue": 45.0,
                "form": 10.0,
                "rampRate": 2.5
            }))
            .with_wellness(json!([{"readiness": 7.0, "hrv": 65.0, "sleep": 7.5}])),
    );
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-14",
        "idempotency_token": "test-token-ctl"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let content_str = format!("{:?}", result.unwrap().content);
    assert!(
        content_str.contains("Current CTL"),
        "header should contain CTL"
    );
    assert!(content_str.contains("65"), "CTL value should be 65");
    assert!(
        content_str.contains("Current ATL"),
        "header should contain ATL"
    );
    assert!(content_str.contains("45"), "ATL value should be 45");
    assert!(
        content_str.contains("Ramp Rate"),
        "header should contain Ramp Rate"
    );
    assert!(content_str.contains("2.5"), "ramp rate value should be 2.5");
}

#[tokio::test]
async fn test_execute_with_tsb_fatigued() {
    let handler = PlanTrainingHandler::new();
    let client =
        Arc::new(MockIntervalsClient::builder().with_fitness_summary(json!({"tsb": -15.0})));
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-07",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Fatigued"));
    assert!(
        output
            .suggestions
            .iter()
            .any(|s| s.contains("TSB negative"))
    );
}

#[tokio::test]
async fn test_execute_with_tsb_balanced() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_fitness_summary(json!({"tsb": 5.0})));
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-07",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Balanced"));
    assert!(!output.suggestions.iter().any(|s| s.contains("TSB")));
}

#[tokio::test]
async fn test_execute_with_wellness_fair() {
    let handler = PlanTrainingHandler::new();
    let client =
        Arc::new(MockIntervalsClient::builder().with_wellness(json!([{"readiness": 6.0}])));
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-07",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Fair"));
}

#[tokio::test]
async fn test_execute_with_all_suggestions_and_volume_overshoot() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(
        MockIntervalsClient::builder()
            .with_activities(vec![
                ActivitySummary {
                    id: "1".into(),
                    name: Some("Run 1".into()),
                    start_date_local: "2026-02-01".into(),
                    moving_time: Some(3600),
                    elapsed_time: Some(4500),
                    ..Default::default()
                },
                ActivitySummary {
                    id: "2".into(),
                    name: Some("Run 2".into()),
                    start_date_local: "2026-02-08".into(),
                    moving_time: Some(5400),
                    elapsed_time: Some(7200),
                    ..Default::default()
                },
            ])
            .with_fitness_summary(json!({"tsb": -15.0}))
            .with_wellness(json!([{"readiness": 3.0, "hrv": 35.0, "sleep": 6.0}])),
    );
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-07",
        "idempotency_token": "test-token",
        "max_hours_per_week": 8.0
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Low"));
    assert!(content_str.contains("Fatigued"));
    assert!(
        output
            .suggestions
            .iter()
            .any(|s| s.contains("Low readiness"))
    );
    assert!(output.suggestions.iter().any(|s| s.contains("HRV")));
    assert!(output.suggestions.iter().any(|s| s.contains("Sleep")));
    assert!(
        output
            .suggestions
            .iter()
            .any(|s| s.contains("TSB negative"))
    );
    assert!(output.suggestions.iter().any(|s| s.contains("exceeds")));
}

#[tokio::test]
async fn test_execute_with_historical_activities_no_overshoot() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_activities(vec![
        ActivitySummary {
            id: "1".into(),
            name: Some("Run 1".into()),
            start_date_local: "2026-02-01".into(),
            moving_time: Some(3600),
            elapsed_time: Some(4500),
            ..Default::default()
        },
        ActivitySummary {
            id: "2".into(),
            name: Some("Run 2".into()),
            start_date_local: "2026-02-08".into(),
            moving_time: Some(3600),
            elapsed_time: Some(4500),
            ..Default::default()
        },
    ]));
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-07",
        "idempotency_token": "test-token",
        "max_hours_per_week": 1.0
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Historical Avg"));
    assert!(!output.suggestions.iter().any(|s| s.contains("exceeds")));
}

#[tokio::test]
async fn incomplete_volume_samples_do_not_set_a_weekly_baseline() {
    let handler = PlanTrainingHandler::new();
    for size in [2, 60] {
        let activities = (0..size)
            .map(|id| ActivitySummary {
                id: format!("i{id}"),
                start_date_local: format!("2026-02-{:02}T08:00:00", id % 28 + 1),
                moving_time: if size == 2 && id == 1 {
                    None
                } else {
                    Some(3600)
                },
                elapsed_time: Some(3600),
                ..Default::default()
            })
            .collect();
        let client = Arc::new(MockIntervalsClient::builder().with_activities(activities));
        let input = json!({"period_start":"2026-03-01","period_end":"2026-03-07","dry_run":true,"idempotency_token":"baseline"});
        let preview = handler.execute(input, client, None).await.unwrap();
        assert_eq!(
            preview.metadata.extra["facts"]["recent_weekly_moving_seconds"],
            serde_json::Value::Null
        );
    }
}

#[tokio::test]
async fn test_execute_historical_avg_accepts_iso_datetime_activity_dates() {
    // Historical volume must compute from ISO datetime activity dates too.
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_activities(vec![
        ActivitySummary {
            id: "1".into(),
            name: Some("Run 1".into()),
            start_date_local: "2026-02-01T10:00:00".into(),
            moving_time: Some(3600),
            elapsed_time: Some(4500),
            ..Default::default()
        },
        ActivitySummary {
            id: "2".into(),
            name: Some("Run 2".into()),
            start_date_local: "2026-02-08T07:30:00".into(),
            moving_time: Some(3600),
            elapsed_time: Some(4500),
            ..Default::default()
        },
    ]));
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-07",
        "idempotency_token": "test-token"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    // 2 activities x 1h moving over a 7-day span => 2.0 hrs/wk moving,
    // 4500s x 2 => 2.5 hrs/wk elapsed, both computed from ISO datetime dates.
    assert!(
        content_str.contains("Historical Avg (1wk): 2.0 hrs/wk (moving), 2.5 hrs/wk (elapsed)"),
        "Expected computed historical averages, got: {content_str}"
    );
}

#[tokio::test]
async fn test_execute_with_target_race() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder());
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-28",
        "idempotency_token": "test-token",
        "target_race": "Boston Marathon"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("Boston Marathon"));
}

#[tokio::test]
async fn test_execute_with_intensity_focus() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder());
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-28",
        "idempotency_token": "test-token",
        "focus": "intensity"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("INTENSITY"));
}

#[tokio::test]
async fn test_execute_with_specific_focus() {
    let handler = PlanTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder());
    let input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-28",
        "idempotency_token": "test-token",
        "focus": "specific"
    });
    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = format!("{:?}", output.content);
    assert!(content_str.contains("SPECIFIC"));
}

#[tokio::test]
async fn ambiguous_bulk_create_failure_warns_and_same_key_retry_does_not_dispatch() {
    use intervals_icu_client::IntervalsError;

    let client = Arc::new(MockIntervalsClient::builder().with_bulk_create_error(
        IntervalsError::Decode {
            message: "response did not match Event schema".into(),
            snippet: "{}".into(),
        },
    ));
    let observations = client.observations();
    let router = crate::intents::IntentRouter::new(
        vec![Box::new(PlanTrainingHandler::new())],
        client,
        Arc::new(crate::intents::IdempotencyMiddleware::new()),
    );
    let mut input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-28",
        "adaptive": false,
        "idempotency_token": "ambiguous-bulk-create"
    });
    let mut preview_input = input.clone();
    preview_input["dry_run"] = json!(true);
    let preview = router
        .route("plan_training", preview_input, None)
        .await
        .unwrap();
    input["preview_id"] = preview.metadata.extra["preview_id"].clone();

    let first_error = router
        .route("plan_training", input.clone(), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        first_error.contains("may have been applied") && first_error.contains("Do not retry"),
        "ambiguous bulk error must tell the caller not to retry: {first_error}"
    );

    let retry_error = router
        .route("plan_training", input, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(retry_error.contains("unknown outcome"), "{retry_error}");
    assert_eq!(observations.bulk_events.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn lost_bulk_create_response_warns_that_upstream_may_have_applied_events() {
    use intervals_icu_client::{IntervalsError, TransportError};

    let client = Arc::new(MockIntervalsClient::builder().with_bulk_create_error(
        IntervalsError::Transport(TransportError {
            message: "response timed out".into(),
            is_timeout: true,
            is_connect: false,
        }),
    ));
    let router = crate::intents::IntentRouter::new(
        vec![Box::new(PlanTrainingHandler::new())],
        client,
        Arc::new(crate::intents::IdempotencyMiddleware::new()),
    );
    let error = router
        .route_confirmed_plan(json!({
            "period_start": "2026-03-01",
            "period_end": "2026-03-28",
            "adaptive": false,
            "idempotency_token": "lost-bulk-response"
        }))
        .await
        .unwrap_err()
        .to_string();

    assert!(
        error.contains("may have been applied") && error.contains("Do not retry"),
        "lost response must be treated as an uncertain write: {error}"
    );
}

async fn assert_invalid_bulk_response_ids_are_unknown(ids: Vec<Option<String>>, token: &str) {
    let client = Arc::new(MockIntervalsClient::builder().with_bulk_create_response_ids(ids));
    let observations = client.observations();
    let router = crate::intents::IntentRouter::new(
        vec![Box::new(PlanTrainingHandler::new())],
        client,
        Arc::new(crate::intents::IdempotencyMiddleware::new()),
    );
    let mut input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-28",
        "adaptive": false,
        "idempotency_token": token
    });
    let mut preview_input = input.clone();
    preview_input["dry_run"] = json!(true);
    let preview = router
        .route("plan_training", preview_input, None)
        .await
        .unwrap();
    input["preview_id"] = preview.metadata.extra["preview_id"].clone();

    let first = router.route("plan_training", input.clone(), None).await;
    assert!(first.is_err(), "invalid response IDs were accepted");
    assert!(first.unwrap_err().to_string().contains("unknown outcome"));

    let retry = router.route("plan_training", input, None).await;
    assert!(retry.unwrap_err().to_string().contains("unknown outcome"));
    assert_eq!(observations.bulk_events.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn bulk_create_response_without_ids_is_unknown_and_not_retried() {
    assert_invalid_bulk_response_ids_are_unknown(vec![None], "missing-bulk-response-id").await;
}

#[tokio::test]
async fn bulk_create_response_with_blank_id_is_unknown_and_not_retried() {
    assert_invalid_bulk_response_ids_are_unknown(vec![Some("  ".into())], "blank-bulk-response-id")
        .await;
}

#[tokio::test]
async fn bulk_create_response_with_duplicate_ids_is_unknown_and_not_retried() {
    assert_invalid_bulk_response_ids_are_unknown(
        vec![Some("duplicate".into()), Some("duplicate".into())],
        "duplicate-bulk-response-id",
    )
    .await;
}

#[tokio::test]
async fn oversized_bulk_response_is_unknown_and_not_retried() {
    let extra_event = Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: Some("unexpected-extra-event".into()),
        start_date_local: "2026-03-28".into(),
        name: "Unexpected Extra Workout".into(),
        category: EventCategory::Workout,
        description: None,
        r#type: None,
    };
    let client =
        Arc::new(MockIntervalsClient::builder().with_bulk_create_extra_events(vec![extra_event]));
    let observations = client.observations();
    let router = crate::intents::IntentRouter::new(
        vec![Box::new(PlanTrainingHandler::new())],
        client,
        Arc::new(crate::intents::IdempotencyMiddleware::new()),
    );
    let mut input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-28",
        "adaptive": false,
        "idempotency_token": "oversized-bulk-response"
    });
    let mut preview_input = input.clone();
    preview_input["dry_run"] = json!(true);
    let preview = router
        .route("plan_training", preview_input, None)
        .await
        .unwrap();
    input["preview_id"] = preview.metadata.extra["preview_id"].clone();

    let first_error = router
        .route("plan_training", input.clone(), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        first_error.contains("unknown outcome: 0 of") && first_error.contains("events confirmed"),
        "oversized bulk response must confirm zero writes: {first_error}"
    );

    let retry_error = router
        .route("plan_training", input, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(retry_error.contains("unknown outcome"), "{retry_error}");
    assert_eq!(observations.bulk_events.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn short_bulk_response_is_unknown_and_retry_after_reopen_does_not_dispatch() {
    let client = Arc::new(MockIntervalsClient::builder().with_bulk_create_return_count(1));
    let observations = client.observations();
    let directory = tempfile::tempdir().unwrap();
    let database_path = directory.path().join("operations.sqlite3");
    let store = crate::state_store::StateStore::open(database_path.clone(), [9; 32]).unwrap();
    let router = crate::intents::IntentRouter::new(
        vec![Box::new(PlanTrainingHandler::new())],
        client.clone(),
        Arc::new(crate::intents::IdempotencyMiddleware::with_journal(
            crate::intents::journal::OperationJournal::new(store),
        )),
    );
    let mut input = json!({
        "period_start": "2026-03-01",
        "period_end": "2026-03-28",
        "adaptive": false,
        "idempotency_token": "short-bulk-response"
    });
    let mut preview_input = input.clone();
    preview_input["dry_run"] = json!(true);
    let preview = router
        .route("plan_training", preview_input, None)
        .await
        .unwrap();
    input["preview_id"] = preview.metadata.extra["preview_id"].clone();

    let first_error = router
        .route("plan_training", input.clone(), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(
        first_error.contains("1 of")
            && first_error.contains("events confirmed")
            && first_error.contains("unknown outcome"),
        "partial bulk response must be reported as uncertain: {first_error}"
    );

    let restarted_store = crate::state_store::StateStore::open(database_path, [9; 32]).unwrap();
    let restarted_router = crate::intents::IntentRouter::new(
        vec![Box::new(PlanTrainingHandler::new())],
        client,
        Arc::new(crate::intents::IdempotencyMiddleware::with_journal(
            crate::intents::journal::OperationJournal::new(restarted_store),
        )),
    );
    let retry_error = restarted_router
        .route("plan_training", input, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(retry_error.contains("unknown outcome"), "{retry_error}");
    assert_eq!(observations.bulk_events.lock().unwrap().len(), 1);
}

impl PlanTrainingHandler {
    async fn execute_confirmed(
        &self,
        mut input: Value,
        client: Arc<dyn IntervalsClient>,
        cache: Option<&IdempotencyCache>,
    ) -> Result<IntentOutput, IntentError> {
        if input.get("dry_run").and_then(Value::as_bool) != Some(true) {
            let mut preview_input = input.clone();
            preview_input["dry_run"] = json!(true);
            let preview = self.execute(preview_input, client.clone(), cache).await?;
            let Some(id) = preview.metadata.extra.get("preview_id") else {
                return Ok(preview);
            };
            input["preview_id"] = id.clone();
        }
        self.execute(input, client, cache).await
    }
}

impl crate::intents::IntentRouter {
    async fn route_confirmed_plan(&self, mut input: Value) -> Result<IntentOutput, IntentError> {
        let mut preview_input = input.clone();
        preview_input["dry_run"] = json!(true);
        let preview = self.route("plan_training", preview_input, None).await?;
        if let Some(id) = preview.metadata.extra.get("preview_id") {
            input["preview_id"] = id.clone();
        }
        self.route("plan_training", input, None).await
    }
}
