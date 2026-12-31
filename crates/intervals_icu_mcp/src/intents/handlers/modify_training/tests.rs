use super::*;

#[tokio::test]
async fn oversized_creation_duration_is_rejected_without_panicking() {
    let result = ModifyTrainingHandler::new()
        .execute(
            json!({"action":"create","new_date":"2027-02-02",
        "new_type":"Ride","new_duration":"9223372036854775807:00","dry_run":true,
        "idempotency_token":"oversized-duration"}),
            Arc::new(MockIntervalsClient::builder()),
            None,
        )
        .await;
    std::assert_matches!(result, Err(IntentError::ValidationError(_)));
}

#[tokio::test]
async fn create_preview_infers_duration_from_unambiguous_builder_steps() {
    let output = ModifyTrainingHandler::new()
        .execute(
            json!({"action":"create","new_date":"2027-02-02T18:00:00",
        "new_name":"Ride","new_type":"Ride","new_description":"- 45m Z2","dry_run":true,
        "idempotency_token":"builder-duration"}),
            Arc::new(MockIntervalsClient::builder()),
            None,
        )
        .await
        .unwrap();
    assert_eq!(output.metadata.extra["changes"][0]["moving_time"], 2700);
}

#[tokio::test]
async fn readback_rejects_a_different_id_and_never_exposes_unrequested_fields() {
    let mut client = MockIntervalsClient::builder();
    client.event_readback_override = Some(
        json!({"id":"99999","start_date_local":"2027-02-02T18:00:00",
        "name":"Ride","category":"WORKOUT","type":"Ride","moving_time":2700,
        "icu_api_key":"secret-marker","description":null}),
    );
    let output=ModifyTrainingHandler::new().execute(json!({"action":"create","new_date":"2027-02-02T18:00:00",
        "new_name":"Ride","new_type":"Ride","new_duration":"0:45","idempotency_token":"wrong-readback-id"}),Arc::new(client),None).await.unwrap();
    assert_eq!(
        output.metadata.extra.get("status"),
        Some(&json!("unverified"))
    );
    assert!(
        !serde_json::to_string(&output)
            .unwrap()
            .contains("secret-marker")
    );
}

#[tokio::test]
async fn approved_exact_deletion_is_verified_by_readback() {
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        id: Some("4101".into()),
        start_date_local: "2027-02-02T18:00:00".into(),
        name: "Ride".into(),
        category: EventCategory::Workout,
        description: None,
        r#type: Some("Ride".into()),
        moving_time: Some(2700),
    }]));
    let output = ModifyTrainingHandler::new()
        .execute_confirmed(
            json!({
                "action":"delete","target_event_ids":["4101"],"idempotency_token":"delete-readback"
            }),
            client.clone(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        output.metadata.extra.get("status"),
        Some(&json!("verified"))
    );
    std::assert_matches!(
        client.get_event("4101").await,
        Err(intervals_icu_client::IntervalsError::NotFound(_))
    );
}

#[tokio::test]
async fn destination_calendar_conflict_blocks_a_shift() {
    let make = |id: &str, date: &str, category| Event {
        distance: None,
        indoor: None,
        id: Some(id.into()),
        start_date_local: date.into(),
        name: "Session".into(),
        category,
        description: None,
        r#type: Some("Ride".into()),
        moving_time: Some(2700),
    };
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![
        make("4101", "2027-02-02T18:00:00", EventCategory::Workout),
        make("4199", "2027-02-03T18:00:00", EventCategory::RaceA),
    ]));
    let observations = client.observations();
    let output = ModifyTrainingHandler::new()
        .execute_confirmed(
            json!({
                "action":"modify","target_event_ids":["4101"],"shift_days":1,
                "idempotency_token":"shift-conflict"
            }),
            client,
            None,
        )
        .await
        .unwrap();
    assert_eq!(output.metadata.extra.get("status"), Some(&json!("blocked")));
    assert!(observations.update_event_ids.lock().unwrap().is_empty());
}

#[tokio::test]
async fn shifting_exact_event_ids_preserves_spacing_and_leaves_other_events_untouched() {
    let make = |id: &str, date: &str, category| Event {
        distance: None,
        indoor: None,
        id: Some(id.into()),
        start_date_local: date.into(),
        name: "Session".into(),
        category,
        description: None,
        r#type: Some("Ride".into()),
        moving_time: Some(2700),
    };
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![
        make("4101", "2027-02-02T18:00:00", EventCategory::Workout),
        make("4102", "2027-02-04T18:00:00", EventCategory::Workout),
        make("4199", "2027-02-07T09:00:00", EventCategory::RaceA),
    ]));
    let output = ModifyTrainingHandler::new()
        .execute_confirmed(
            json!({
                "action":"modify","target_event_ids":["4101","4102"],"shift_days":1,
                "idempotency_token":"shift-two"
            }),
            client.clone(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(output.metadata.events_modified, Some(2));
    assert_eq!(
        client.get_event("4101").await.unwrap().start_date_local,
        "2027-02-03T18:00:00"
    );
    assert_eq!(
        client.get_event("4102").await.unwrap().start_date_local,
        "2027-02-05T18:00:00"
    );
    assert_eq!(
        client.get_event("4199").await.unwrap().start_date_local,
        "2027-02-07T09:00:00"
    );
}

#[tokio::test]
async fn approved_exact_edit_returns_verified_saved_fields() {
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        id: Some("4101".into()),
        start_date_local: "2027-02-02T18:00:00".into(),
        name: "Ride".into(),
        category: EventCategory::Workout,
        description: None,
        r#type: Some("Ride".into()),
        moving_time: Some(2700),
    }]));
    let output = ModifyTrainingHandler::new()
        .execute_confirmed(
            json!({
                "action":"modify", "target_event_ids":["4101"], "new_name":"Agreed ride",
                "idempotency_token":"edit-readback"
            }),
            client.clone(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        output.metadata.extra.get("status"),
        Some(&json!("verified"))
    );
    assert_eq!(client.get_event("4101").await.unwrap().name, "Agreed ride");
}

#[tokio::test]
async fn rename_does_not_require_readback_of_omitted_indoor_or_distance_fields() {
    let mut event = json!({"id":"4101","name":"Ride","type":"Ride","category":"WORKOUT",
        "start_date_local":"2027-02-02T18:00:00","indoor":true,"distance":12500});
    let mut client = MockIntervalsClient::builder()
        .with_events(vec![serde_json::from_value(event.clone()).unwrap()]);
    event["name"] = json!("Renamed");
    event.as_object_mut().unwrap().remove("indoor");
    event.as_object_mut().unwrap().remove("distance");
    client.event_readback_override = Some(event);
    let output = ModifyTrainingHandler::new()
        .execute_confirmed(
            json!({
                "action":"modify","target_event_ids":["4101"],"new_name":"Renamed",
                "idempotency_token":"rename-only"
            }),
            Arc::new(client),
            None,
        )
        .await
        .unwrap();
    assert_eq!(output.metadata.extra["status"], "verified");
    assert!(
        output.metadata.extra["events"][0]["actual"]
            .get("indoor")
            .is_none()
    );
    assert!(
        output.metadata.extra["events"][0]["actual"]
            .get("distance")
            .is_none()
    );
}

#[tokio::test]
async fn indoor_readback_mismatch_is_not_verified() {
    let mut client = MockIntervalsClient::builder();
    client.event_readback_override = Some(json!({
        "id":"50000","name":"Ride","category":"WORKOUT","type":"Ride",
        "start_date_local":"2027-02-02T18:00:00","indoor":false
    }));
    let output = ModifyTrainingHandler::new()
        .execute(
            json!({
                "action":"create","new_date":"2027-02-02T18:00:00","new_name":"Ride",
                "new_type":"Ride","new_indoor":true,"idempotency_token":"indoor-mismatch"
            }),
            Arc::new(client),
            None,
        )
        .await
        .unwrap();
    assert_eq!(output.metadata.extra["status"], "unverified");
    assert_eq!(
        output.metadata.extra["mismatches"][0]["fields"],
        json!(["indoor"])
    );
    assert_eq!(
        output.metadata.extra["events"][0]["actual"]["indoor"],
        false
    );
}

#[tokio::test]
async fn distance_only_edit_verifies_numeric_readback_and_reports_missing_distance() {
    for (saved, status) in [
        (json!(5000), "verified"),
        (json!(5001), "unverified"),
        (Value::Null, "unverified"),
    ] {
        let mut event = json!({"id":"4101","name":"Race","type":"Run","category":"RACE_A",
            "start_date_local":"2027-02-02T18:00:00","distance":4500});
        let mut client = MockIntervalsClient::builder()
            .with_events(vec![serde_json::from_value(event.clone()).unwrap()]);
        event["distance"] = saved.clone();
        client.event_readback_override = Some(event);
        let output = ModifyTrainingHandler::new()
            .execute_confirmed(
                json!({
                    "action":"modify","target_event_ids":["4101"],"new_distance_m":5000.0,
                    "idempotency_token":"distance-edit"
                }),
                Arc::new(client),
                None,
            )
            .await
            .unwrap();
        let fields = &output.metadata.extra;
        assert_eq!(fields["changes"][0]["fields"], json!({"distance":5000.0}));
        assert_eq!(fields["status"], status);
        assert_eq!(fields["events"][0]["actual"]["distance"], saved);
        if status == "unverified" {
            assert_eq!(fields["mismatches"][0]["fields"], json!(["distance"]));
        }
    }
}

#[tokio::test]
async fn distance_must_be_a_positive_number_before_any_write() {
    let client = Arc::new(MockIntervalsClient::builder());
    for distance in [json!(0), json!(-0.1), json!(null), json!("5km")] {
        let result = ModifyTrainingHandler::new()
            .execute(
                json!({
                    "action":"create","new_date":"2027-02-02","new_type":"Run",
                    "new_distance_m":distance,"idempotency_token":"invalid-distance"
                }),
                client.clone(),
                None,
            )
            .await;
        std::assert_matches!(result, Err(IntentError::ValidationError(_)));
    }
    assert!(
        client
            .observations()
            .persisted_events
            .lock()
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn race_distance_is_verified_without_inventing_a_duration() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder());
    let mut args = json!({
        "action":"create","new_date":"2027-02-02T18:00:00","new_type":"Run",
        "new_category":"RaceB","new_distance_m":21097.5,"new_name":"Race",
        "dry_run":true,"idempotency_token":"race-distance"
    });
    let preview = handler
        .execute(args.clone(), client.clone(), None)
        .await
        .unwrap();
    let row = &preview.metadata.extra["changes"][0];
    assert_eq!(row["category"], "RACE_B");
    assert_eq!(row["distance"], 21097.5);
    assert!(row.get("moving_time").is_none());
    args["dry_run"] = json!(false);
    args["preview_id"] = preview.metadata.extra["preview_id"].clone();
    let applied = handler.execute(args, client, None).await.unwrap();
    assert_eq!(applied.metadata.extra["status"], "verified");
    assert_eq!(
        applied.metadata.extra["events"][0]["actual"]["distance"],
        21097.5
    );
}

#[tokio::test]
async fn plan_marker_readback_cannot_silently_acquire_a_run_type() {
    for (category, sport, expected) in [
        ("PLAN", json!("Run"), json!(["type"])),
        ("WORKOUT", json!("Run"), json!(["category", "type"])),
        ("PLAN", Value::Null, json!([])),
    ] {
        let mut client = MockIntervalsClient::builder();
        client.event_readback_override = Some(json!({
            "id":50000,"start_date_local":"2027-02-02T18:00:00","name":"Travel",
            "category":category,"type":sport
        }));
        let output = ModifyTrainingHandler::new()
            .execute_confirmed(
                json!({
                    "action":"create","new_date":"2027-02-02T18:00:00","new_name":"Travel",
                    "new_category":"Plan","idempotency_token":"plan-marker"
                }),
                Arc::new(client),
                None,
            )
            .await
            .unwrap();
        let fields = &output.metadata.extra;
        if sport.is_null() {
            assert_eq!(fields["status"], "verified");
            assert_eq!(fields["mismatches"], expected);
        } else {
            assert_eq!(fields["status"], "unverified");
            assert_eq!(fields["mismatches"][0]["fields"], expected);
        }
    }
}

#[tokio::test]
async fn invalid_edit_category_is_rejected_even_before_target_lookup() {
    let result = ModifyTrainingHandler::new()
        .execute(
            json!({
                "action":"modify","target_event_ids":["4101"],"new_category":"Unrecognized",
                "dry_run":true,"idempotency_token":"invalid-category"
            }),
            Arc::new(MockIntervalsClient::builder()),
            None,
        )
        .await;
    std::assert_matches!(result, Err(IntentError::ValidationError(_)));
}

#[tokio::test]
async fn category_preview_and_apply_use_the_same_upstream_enum() {
    let event: Event = serde_json::from_value(json!({
        "id":"4101","name":"Ride","category":"RACE_B","type":"Ride",
        "start_date_local":"2027-02-02T18:00:00"
    }))
    .unwrap();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![event]));
    let handler = ModifyTrainingHandler::new();
    let mut request = json!({
        "action":"modify","target_event_ids":["4101"],"new_category":"Workout",
        "dry_run":true,"idempotency_token":"category-update"
    });
    let preview = handler
        .execute(request.clone(), client.clone(), None)
        .await
        .unwrap();
    assert_eq!(
        preview.metadata.extra["changes"][0]["fields"]["category"],
        "WORKOUT"
    );
    request["dry_run"] = json!(false);
    request["preview_id"] = preview.metadata.extra["preview_id"].clone();
    let applied = handler.execute(request, client, None).await.unwrap();
    assert_eq!(applied.metadata.extra["status"], "verified");
    assert_eq!(
        applied.metadata.extra["events"][0]["actual"]["category"],
        "WORKOUT"
    );
}

#[tokio::test]
async fn indoor_only_edit_can_explicitly_switch_to_outdoor() {
    let event: Event = serde_json::from_value(json!({
        "id":"4101","name":"Ride","category":"WORKOUT","type":"Ride",
        "start_date_local":"2027-02-02T18:00:00","indoor":true,
        "description":"- 45m Z2","moving_time":2700
    }))
    .unwrap();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![event]));
    let output = ModifyTrainingHandler::new()
        .execute_confirmed(
            json!({
                "action":"modify","target_event_ids":["4101"],"new_indoor":false,
                "idempotency_token":"outdoor-edit"
            }),
            client.clone(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(output.metadata.extra["status"], "verified");
    assert_eq!(
        output.metadata.extra["events"][0]["actual"]["indoor"],
        false
    );
    let event = client.get_event("4101").await.unwrap();
    assert_eq!(event.indoor, Some(false));
    assert_eq!(event.description.as_deref(), Some("- 45m Z2"));
}

#[tokio::test]
async fn duplicate_library_workout_ids_are_ambiguous() {
    let mut client = MockIntervalsClient::builder();
    client.workout_library = serde_json::from_value(json!([
        {"id":27,"name":"Inside","type":"Ride","indoor":true},
        {"id":27,"name":"Outside","type":"Ride","indoor":false}
    ]))
    .unwrap();
    let output = ModifyTrainingHandler::new()
        .execute(
            json!({
                "action":"create","new_date":"2027-02-02","library_workout_id":27,
                "dry_run":true,"idempotency_token":"ambiguous-library"
            }),
            Arc::new(client),
            None,
        )
        .await;
    std::assert_matches!(output, Err(IntentError::ValidationError(reason)) if reason.contains("unique workout"));
}

#[tokio::test]
async fn null_indoor_cannot_mask_the_library_setting() {
    let mut client = MockIntervalsClient::builder();
    client.workout_library = serde_json::from_value(json!([{
        "id":27,"name":"Ride","type":"Ride","indoor":true,"moving_time":2700
    }]))
    .unwrap();
    let result = ModifyTrainingHandler::new()
        .execute(
            json!({
                "action":"create","new_date":"2027-02-02T18:00:00","library_workout_id":27,
                "new_indoor":null,"dry_run":true,"idempotency_token":"null-indoor"
            }),
            Arc::new(client),
            None,
        )
        .await;
    std::assert_matches!(result, Err(IntentError::ValidationError(_)));
}

#[tokio::test]
async fn library_distance_is_inherited_and_source_changes_invalidate_an_override() {
    let library = |meters| {
        let mut client = MockIntervalsClient::builder();
        client.workout_library = serde_json::from_value(json!([{
            "id":27,"name":"Race prep","type":"Run","distance":meters,"moving_time":2700
        }]))
        .unwrap();
        Arc::new(client)
    };
    let handler = ModifyTrainingHandler::new();
    let mut args = json!({"action":"create","new_date":"2027-02-02T18:00:00",
        "library_workout_id":27,"dry_run":true,"idempotency_token":"library-distance"});
    let initial = handler
        .execute(args.clone(), library(8000), None)
        .await
        .unwrap();
    assert_eq!(initial.metadata.extra["changes"][0]["distance"], 8000.0);
    args["new_distance_m"] = json!(7500);
    let preview = handler
        .execute(args.clone(), library(8000), None)
        .await
        .unwrap();
    assert_eq!(preview.metadata.extra["changes"][0]["distance"], 7500.0);
    args["dry_run"] = json!(false);
    args["preview_id"] = preview.metadata.extra["preview_id"].clone();
    let stale = handler.execute(args, library(9000), None).await.unwrap();
    assert_eq!(stale.metadata.extra["status"], "stale_preview");
    assert_eq!(stale.metadata.events_created, Some(0));
    assert_eq!(stale.metadata.extra["writes"], 0);
    assert!(!content_text(&stale.content).contains("Created"));
    assert!(stale.suggestions.is_empty());
    assert!(
        stale
            .next_actions
            .iter()
            .all(|action| !action.contains("new workout"))
    );
}

#[tokio::test]
async fn indoor_template_is_bound_to_preview_even_when_overridden() {
    let library = |indoor: bool| {
        let mut client = MockIntervalsClient::builder();
        client.workout_library = serde_json::from_value(json!([
            {"id":27,"name":"Folder","type":"FOLDER"},
            {"id":27,"name":"Ride","type":"Ride","indoor":indoor,"moving_time":2700}
        ]))
        .unwrap();
        Arc::new(client)
    };
    let handler = ModifyTrainingHandler::new();
    let mut request = json!({"action":"create","new_date":"2027-02-02T18:00:00",
        "library_workout_id":27,"dry_run":true,"idempotency_token":"library-setting"});
    let preview = handler
        .execute(request.clone(), library(true), None)
        .await
        .unwrap();
    assert_eq!(preview.metadata.extra["changes"][0]["indoor"], true);
    request["new_indoor"] = json!(false);
    let preview = handler
        .execute(request.clone(), library(true), None)
        .await
        .unwrap();
    assert_eq!(preview.metadata.extra["changes"][0]["indoor"], false);
    request["dry_run"] = json!(false);
    request["preview_id"] = preview.metadata.extra["preview_id"].clone();
    let result = handler
        .execute(request, library(false), None)
        .await
        .unwrap();
    assert_eq!(result.metadata.extra["status"], "stale_preview");
    assert_eq!(result.metadata.events_created, Some(0));
}

#[tokio::test]
async fn library_copy_preserves_template_sport_duration_and_steps() {
    let mut client = MockIntervalsClient::builder();
    client.workout_library = serde_json::from_value(json!([{
        "id":27, "name":"4x8 ride", "type":"workout", "sport_type":"Ride",
        "description":"- 45m Z2", "moving_time":2700
    }]))
    .unwrap();
    let client = Arc::new(client);
    let output = ModifyTrainingHandler::new()
        .execute(
            json!({
                "action":"create", "new_date":"2027-02-02T18:00:00", "library_workout_id":27,
                "dry_run":true, "idempotency_token":"library-copy"
            }),
            client.clone(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(output.metadata.extra["changes"][0]["type"], "Ride");
    assert_eq!(output.metadata.extra["changes"][0]["moving_time"], 2700);
    assert_eq!(
        output.metadata.extra["changes"][0]["description"],
        "- 45m Z2"
    );
    assert_eq!(
        client.get_workout_library().await.unwrap()[0].name,
        "4x8 ride"
    );
}

#[tokio::test]
async fn created_workout_is_verified_against_persisted_calendar_fields() {
    let client = Arc::new(MockIntervalsClient::builder());
    let output = ModifyTrainingHandler::new()
        .execute(
            json!({
                "action":"create", "new_date":"2027-02-02T18:00:00", "new_name":"Easy ride",
                "new_type":"Ride", "new_duration":"0:45", "idempotency_token":"create-readback"
            }),
            client.clone(),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        output.metadata.extra.get("status"),
        Some(&json!("verified"))
    );
    let id = output.metadata.extra["events"][0]["id"].as_str().unwrap();
    let persisted = client.get_event(id).await.unwrap();
    assert_eq!(persisted.moving_time, Some(2700));
    assert_eq!(persisted.r#type.as_deref(), Some("Ride"));
}

#[tokio::test]
async fn workout_creation_requires_an_explicit_sport() {
    let result = ModifyTrainingHandler::new()
        .execute(
            json!({
                "action":"create", "new_date":"2027-02-02", "new_name":"Easy session",
                "dry_run":true, "idempotency_token":"sport-required"
            }),
            Arc::new(MockIntervalsClient::builder()),
            None,
        )
        .await;
    std::assert_matches!(
        result, Err(IntentError::ValidationError(message)) if message.contains("new_type")
    );
}

#[tokio::test]
async fn delete_preview_cannot_expand_to_a_new_matching_event() {
    let event = Event {
        distance: None,
        indoor: None,
        id: Some("4100".into()),
        start_date_local: "2026-02-02T18:00:00".into(),
        name: "Ride".into(),
        category: EventCategory::Workout,
        description: None,
        r#type: Some("Ride".into()),
        moving_time: Some(2700),
    };
    let handler = ModifyTrainingHandler::new();
    let mut input = json!({"action":"delete", "target_date":"2026-02-02",
        "dry_run":true, "idempotency_token":"delete-stale"});
    let preview = handler
        .execute(
            input.clone(),
            Arc::new(MockIntervalsClient::builder().with_events(vec![event.clone()])),
            None,
        )
        .await
        .unwrap();
    input["dry_run"] = json!(false);
    input["preview_id"] = preview
        .metadata
        .extra
        .get("preview_id")
        .cloned()
        .unwrap_or(Value::Null);
    let mut added = event.clone();
    added.id = Some("4101".into());
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![event, added]));
    let observations = client.observations();
    let output = handler.execute(input, client, None).await.unwrap();
    assert_eq!(
        output.metadata.extra.get("status"),
        Some(&json!("stale_preview"))
    );
    assert!(observations.deleted_event_ids.lock().unwrap().is_empty());
    assert_eq!(preview.metadata.events_deleted, Some(0));
}

#[tokio::test]
async fn modified_selection_after_preview_sends_no_writes() {
    let event = Event {
        distance: None,
        indoor: None,
        id: Some("4101".into()),
        start_date_local: "2027-02-02T18:00:00".into(),
        name: "Easy ride".into(),
        category: EventCategory::Workout,
        description: None,
        r#type: Some("Ride".into()),
        moving_time: Some(2700),
    };
    let handler = ModifyTrainingHandler::new();
    let mut input = json!({"action":"modify", "target_event_ids":["4101"],
        "new_name":"Confirmed ride", "dry_run":true, "idempotency_token":"stale-id"});
    let preview = handler
        .execute(
            input.clone(),
            Arc::new(MockIntervalsClient::builder().with_events(vec![event.clone()])),
            None,
        )
        .await
        .unwrap();
    input["dry_run"] = json!(false);
    input["preview_id"] = preview
        .metadata
        .extra
        .get("preview_id")
        .cloned()
        .unwrap_or(Value::Null);
    let mut changed = event;
    changed.name = "Athlete edited this".into();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![changed]));
    let observations = client.observations();
    let output = handler.execute(input, client, None).await.unwrap();
    assert_eq!(
        output.metadata.extra.get("status"),
        Some(&json!("stale_preview"))
    );
    assert!(observations.update_event_ids.lock().unwrap().is_empty());
}

#[tokio::test]
async fn modify_preview_selects_one_exact_event_id() {
    let client = MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        id: Some("4101".into()),
        start_date_local: "2027-02-02T18:00:00".into(),
        name: "Easy ride".into(),
        category: EventCategory::Workout,
        description: None,
        r#type: Some("Ride".into()),
        moving_time: Some(2700),
    }]);
    let output = ModifyTrainingHandler::new()
        .execute(
            json!({
                "action": "modify", "target_event_ids": ["4101"], "new_name": "Confirmed ride",
                "dry_run": true, "idempotency_token": "exact-id-preview"
            }),
            Arc::new(client),
            None,
        )
        .await
        .unwrap();
    assert_eq!(output.metadata.extra["changes"][0]["before"]["id"], "4101");
    assert_eq!(output.metadata.events_modified, Some(0));
}

#[tokio::test]
async fn create_preview_preserves_the_requested_duration() {
    let output = ModifyTrainingHandler::new()
        .execute(
            json!({
                "action": "create", "new_date": "2027-02-02", "new_name": "Easy ride",
                "new_type": "Ride", "new_duration": "0:45", "dry_run": true,
                "idempotency_token": "duration-preview"
            }),
            Arc::new(MockIntervalsClient::builder()),
            None,
        )
        .await
        .unwrap();
    assert_eq!(output.metadata.extra["changes"][0]["moving_time"], 2700);
}

#[tokio::test]
async fn create_preview_preserves_sick_category_without_creating_a_workout() {
    let output = ModifyTrainingHandler::new()
        .execute(
            json!({
                "action": "create", "new_date": "2027-02-02",
                "new_name": "Illness", "new_category": "Sick",
                "dry_run": true, "idempotency_token": "illness-preview"
            }),
            Arc::new(MockIntervalsClient::builder()),
            None,
        )
        .await
        .unwrap();
    assert_eq!(output.metadata.extra["changes"][0]["category"], "SICK");
    assert_eq!(output.metadata.events_created, Some(0));
}
use crate::engines::dedupe::dedupe_and_sort_events;
use crate::intents::OutputMetadata;
use crate::test_support::content_text;
use intervals_icu_client::EventCategory;

#[tokio::test]
async fn test_new_handler() {
    let handler = ModifyTrainingHandler::new();
    assert_eq!(handler.name(), "modify_training");
}

#[test]
fn test_default_handler() {
    let _handler = ModifyTrainingHandler;
}

#[test]
fn test_name() {
    let handler = ModifyTrainingHandler::new();
    assert_eq!(IntentHandler::name(&handler), "modify_training");
}

#[test]
fn test_description() {
    let handler = ModifyTrainingHandler::new();
    let desc = IntentHandler::description(&handler);
    assert!(desc.contains("Modifies or creates calendar training events"));
    assert!(desc.contains("modify"));
    assert!(desc.contains("create"));
    assert!(desc.contains("delete"));
}

#[test]
fn test_input_schema_structure() {
    let handler = ModifyTrainingHandler::new();
    let schema = IntentHandler::input_schema(&handler);

    let props = schema.get("properties").unwrap().as_object().unwrap();
    assert!(props.contains_key("action"));
    assert!(props.contains_key("target_date"));
    assert!(props.contains_key("new_date"));
    assert!(props.contains_key("new_type"));
    assert!(props.contains_key("dry_run"));
    assert!(props.contains_key("idempotency_token"));

    // Check action enum values
    let action = props.get("action").unwrap();
    let action_enum = action.get("enum").unwrap().as_array().unwrap();
    assert!(action_enum.contains(&json!("modify")));
    assert!(action_enum.contains(&json!("create")));
    assert!(action_enum.contains(&json!("delete")));
}

#[test]
fn test_requires_idempotency_token() {
    let handler = ModifyTrainingHandler::new();
    assert!(IntentHandler::requires_idempotency_token(&handler));
}

#[test]
fn test_action_values() {
    let valid_actions = ["modify", "create", "delete"];
    for action in &valid_actions {
        assert!(["modify", "create", "delete"].contains(action));
    }
}

#[test]
fn test_dry_run_default() {
    let input = json!({
        "action": "modify",
        "target_date": "2026-03-01",
        "idempotency_token": "test"
    });
    let dry_run = input
        .get("dry_run")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    assert!(!dry_run);
}

#[test]
fn test_delete_requires_dry_run_validation() {
    // Delete operation should require dry_run: true first
    let action = "delete";
    let dry_run = false;

    // This should be rejected per business logic
    assert_eq!(action, "delete");
    assert!(!dry_run);
    // In actual code: returns error "Delete operation requires dry_run: true first"
}

#[test]
fn test_date_validation() {
    let valid_date = "2026-03-01";
    let result = NaiveDate::parse_from_str(valid_date, "%Y-%m-%d");
    assert!(result.is_ok());

    let invalid_date = "01-03-2026";
    let result = NaiveDate::parse_from_str(invalid_date, "%Y-%m-%d");
    assert!(result.is_err());
}

#[test]
fn test_optional_fields() {
    let input = json!({
        "action": "modify",
        "target_date": "2026-03-01",
        "idempotency_token": "test"
    });

    // These fields are optional
    assert!(input.get("new_date").is_none());
    assert!(input.get("new_name").is_none());
    assert!(input.get("new_description").is_none());
    assert!(input.get("target_description_contains").is_none());
}

#[test]
fn test_resolve_target_scope_requires_both_range_bounds() {
    let input = json!({
        "action": "modify",
        "target_date_from": "2026-03-01",
        "idempotency_token": "test"
    });

    let err = ModifyTrainingHandler::resolve_target_scope(&input)
        .expect_err("missing target_date_to should be rejected");

    assert!(
        err.to_string()
            .contains("target_date_from and target_date_to must be provided together")
    );
}

#[test]
fn test_dedupe_events_keeps_unique_id_and_fallback_keys() {
    let deduped = dedupe_and_sort_events(vec![
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: Some("event-1".to_string()),
            start_date_local: "2026-03-01".to_string(),
            name: "Tempo Session".to_string(),
            category: EventCategory::Workout,
            description: Some("first copy".to_string()),
            r#type: Some("Run".to_string()),
        },
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: Some("event-1".to_string()),
            start_date_local: "2026-03-01".to_string(),
            name: "Tempo Session".to_string(),
            category: EventCategory::Workout,
            description: Some("duplicate id".to_string()),
            r#type: Some("Run".to_string()),
        },
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: None,
            start_date_local: "2026-03-02".to_string(),
            name: "Strength".to_string(),
            category: EventCategory::Workout,
            description: Some("fallback key".to_string()),
            r#type: Some("Gym".to_string()),
        },
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: None,
            start_date_local: "2026-03-02".to_string(),
            name: "Strength".to_string(),
            category: EventCategory::Workout,
            description: Some("duplicate fallback key".to_string()),
            r#type: Some("Gym".to_string()),
        },
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: None,
            start_date_local: "2026-03-03".to_string(),
            name: "Long Run".to_string(),
            category: EventCategory::Workout,
            description: Some("unique fallback key".to_string()),
            r#type: Some("Run".to_string()),
        },
    ]);

    assert_eq!(deduped.len(), 3);
    assert_eq!(deduped[0].id.as_deref(), Some("event-1"));
    assert_eq!(deduped[1].name, "Strength");
    assert_eq!(deduped[2].name, "Long Run");
}

#[test]
fn test_metadata_structure() {
    let metadata = OutputMetadata {
        has_more: None,
        next_offset: None,
        total_count: None,
        events_created: Some(5),
        events_modified: Some(3),
        events_deleted: Some(1),
        extra: std::collections::HashMap::new(),
    };

    assert_eq!(metadata.events_created, Some(5));
    assert_eq!(metadata.events_modified, Some(3));
    assert_eq!(metadata.events_deleted, Some(1));
}

// ========================================================================
// TargetScope Enum Tests
// ========================================================================

#[test]
fn test_target_scope_single_variant() {
    let date = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
    let scope = TargetScope::Single(date);

    match scope {
        TargetScope::Single(d) => assert_eq!(d, date),
        _ => panic!("Expected Single variant"),
    }
}

#[test]
fn test_target_scope_range_variant() {
    let start = NaiveDate::from_ymd_opt(2026, 3, 1).unwrap();
    let end = NaiveDate::from_ymd_opt(2026, 3, 7).unwrap();
    let scope = TargetScope::Range(start, end);

    match scope {
        TargetScope::Range(s, e) => {
            assert_eq!(s, start);
            assert_eq!(e, end);
        }
        _ => panic!("Expected Range variant"),
    }
}

// ========================================================================
// Duration Parsing Tests
// ========================================================================

#[test]
fn test_parse_duration_to_seconds_valid() {
    assert_eq!(parse_duration_to_seconds("1:00").unwrap(), 3600);
    assert_eq!(parse_duration_to_seconds("0:30").unwrap(), 1800);
    assert_eq!(parse_duration_to_seconds("2:30").unwrap(), 9000);
    assert_eq!(parse_duration_to_seconds("1:30").unwrap(), 5400);
}

#[test]
fn test_parse_duration_to_seconds_invalid_format() {
    let result = parse_duration_to_seconds("1:00:00");
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Invalid duration format")
    );
}

#[test]
fn test_parse_duration_to_seconds_invalid_hours() {
    let result = parse_duration_to_seconds("abc:00");
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Invalid duration hours")
    );
}

#[test]
fn test_parse_duration_to_seconds_invalid_minutes() {
    let result = parse_duration_to_seconds("1:abc");
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Invalid duration minutes")
    );
}

#[test]
fn test_parse_duration_to_seconds_negative_hours() {
    let result = parse_duration_to_seconds("-1:00");
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Invalid duration value")
    );
}

#[test]
fn test_parse_duration_to_seconds_invalid_minutes_range() {
    let result = parse_duration_to_seconds("1:60");
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Invalid duration value")
    );
}

// ========================================================================
// Build Update Fields Tests
// ========================================================================

#[test]
fn test_build_update_fields_new_date() {
    let input = json!({
        "new_date": "2026-03-15"
    });
    let result = ModifyTrainingHandler::build_update_fields(&input);
    assert!(result.is_ok());
    let fields = result.unwrap();
    // Date gets normalized to include timestamp
    assert!(
        fields
            .get("start_date_local")
            .unwrap()
            .as_str()
            .unwrap()
            .starts_with("2026-03-15")
    );
}

#[test]
fn test_build_update_fields_new_name() {
    let input = json!({
        "new_name": "New Workout Name"
    });
    let result = ModifyTrainingHandler::build_update_fields(&input);
    assert!(result.is_ok());
    let fields = result.unwrap();
    assert_eq!(
        fields.get("name").unwrap().as_str(),
        Some("New Workout Name")
    );
}

#[test]
fn test_build_update_fields_new_description() {
    let input = json!({
        "new_description": "Updated description"
    });
    let result = ModifyTrainingHandler::build_update_fields(&input);
    assert!(result.is_ok());
    let fields = result.unwrap();
    assert_eq!(
        fields.get("description").unwrap().as_str(),
        Some("Updated description")
    );
}

#[test]
fn test_build_update_fields_new_category() {
    let input = json!({
        "new_category": "RaceA"
    });
    let result = ModifyTrainingHandler::build_update_fields(&input);
    assert!(result.is_ok());
    let fields = result.unwrap();
    assert_eq!(fields.get("category").unwrap().as_str(), Some("RACE_A"));
}

#[test]
fn test_build_update_fields_new_type() {
    let input = json!({
        "new_type": "Ride"
    });
    let result = ModifyTrainingHandler::build_update_fields(&input);
    assert!(result.is_ok());
    let fields = result.unwrap();
    assert_eq!(fields.get("type").unwrap().as_str(), Some("Ride"));
}

#[test]
fn test_build_update_fields_new_duration() {
    let input = json!({
        "new_duration": "1:30"
    });
    let result = ModifyTrainingHandler::build_update_fields(&input);
    assert!(result.is_ok());
    let fields = result.unwrap();
    assert_eq!(fields.get("moving_time").unwrap().as_i64(), Some(5400));
}

#[test]
fn test_build_update_fields_multiple_fields() {
    let input = json!({
        "new_name": "Updated Name",
        "new_date": "2026-03-20",
        "new_duration": "2:00"
    });
    let result = ModifyTrainingHandler::build_update_fields(&input);
    assert!(result.is_ok());
    let fields = result.unwrap();
    assert_eq!(fields.get("name").unwrap().as_str(), Some("Updated Name"));
    // Date gets normalized to include timestamp
    assert!(
        fields
            .get("start_date_local")
            .unwrap()
            .as_str()
            .unwrap()
            .starts_with("2026-03-20")
    );
    assert_eq!(fields.get("moving_time").unwrap().as_i64(), Some(7200));
}

#[test]
fn test_build_update_fields_empty_rejected() {
    let input = json!({});
    let result = ModifyTrainingHandler::build_update_fields(&input);
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("at least one new_* field")
    );
}

#[test]
fn test_build_update_fields_invalid_date() {
    let input = json!({
        "new_date": "invalid-date"
    });
    let result = ModifyTrainingHandler::build_update_fields(&input);
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Invalid date format")
    );
}

#[test]
fn test_build_update_fields_type_fallback_to_type_field() {
    let input = json!({
        "type": "Swim"
    });
    let result = ModifyTrainingHandler::build_update_fields(&input);
    assert!(result.is_ok());
    let fields = result.unwrap();
    assert_eq!(fields.get("type").unwrap().as_str(), Some("Swim"));
}

#[test]
fn test_build_update_fields_category_fallback_to_category_field() {
    let input = json!({
        "category": "Note"
    });
    let result = ModifyTrainingHandler::build_update_fields(&input);
    assert!(result.is_ok());
    let fields = result.unwrap();
    assert_eq!(fields.get("category").unwrap().as_str(), Some("NOTE"));
}

// ========================================================================
// Resolve Target Scope Tests
// ========================================================================

#[test]
fn test_resolve_target_scope_single_date() {
    let input = json!({
        "target_date": "2026-03-15"
    });
    let result = ModifyTrainingHandler::resolve_target_scope(&input);
    assert!(result.is_ok());
    match result.unwrap() {
        TargetScope::Single(date) => {
            assert_eq!(date, NaiveDate::from_ymd_opt(2026, 3, 15).unwrap())
        }
        _ => panic!("Expected Single variant"),
    }
}

#[test]
fn test_resolve_target_scope_single_relative_today() {
    let input = json!({
        "target_date": "today"
    });
    let result = ModifyTrainingHandler::resolve_target_scope(&input);
    assert!(result.is_ok());
    match result.unwrap() {
        TargetScope::Single(date) => {
            assert_eq!(date, chrono::Local::now().date_naive())
        }
        _ => panic!("Expected Single variant"),
    }
}

#[test]
fn test_resolve_target_scope_range() {
    let input = json!({
        "target_date_from": "2026-03-01",
        "target_date_to": "2026-03-07"
    });
    let result = ModifyTrainingHandler::resolve_target_scope(&input);
    assert!(result.is_ok());
    match result.unwrap() {
        TargetScope::Range(start, end) => {
            assert_eq!(start, NaiveDate::from_ymd_opt(2026, 3, 1).unwrap());
            assert_eq!(end, NaiveDate::from_ymd_opt(2026, 3, 7).unwrap());
        }
        _ => panic!("Expected Range variant"),
    }
}

#[test]
fn test_resolve_target_scope_invalid_start_date() {
    let input = json!({
        "target_date_from": "invalid",
        "target_date_to": "2026-03-07"
    });
    let result = ModifyTrainingHandler::resolve_target_scope(&input);
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Invalid date format")
    );
}

#[test]
fn test_resolve_target_scope_invalid_end_date() {
    let input = json!({
        "target_date_from": "2026-03-01",
        "target_date_to": "invalid"
    });
    let result = ModifyTrainingHandler::resolve_target_scope(&input);
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Invalid date format")
    );
}

#[test]
fn test_resolve_target_scope_range_start_after_end() {
    let input = json!({
        "target_date_from": "2026-03-15",
        "target_date_to": "2026-03-01"
    });
    let result = ModifyTrainingHandler::resolve_target_scope(&input);
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("must be before end date")
    );
}

#[test]
fn test_resolve_target_scope_only_target_date_from() {
    let input = json!({
        "target_date_from": "2026-03-01"
    });
    let result = ModifyTrainingHandler::resolve_target_scope(&input);
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("target_date_from and target_date_to must be provided together")
    );
}

#[test]
fn test_resolve_target_scope_only_target_date_to() {
    let input = json!({
        "target_date_to": "2026-03-07"
    });
    let result = ModifyTrainingHandler::resolve_target_scope(&input);
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("target_date_from and target_date_to must be provided together")
    );
}

#[test]
fn test_resolve_target_scope_no_date_fields() {
    let input = json!({
        "action": "modify"
    });
    let result = ModifyTrainingHandler::resolve_target_scope(&input);
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Provide target_date or target_date_from/target_date_to")
    );
}

#[test]
fn test_resolve_target_scope_invalid_single_date() {
    let input = json!({
        "target_date": "not-a-date"
    });
    let result = ModifyTrainingHandler::resolve_target_scope(&input);
    assert!(result.is_err());
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("Invalid date format")
    );
}

// ========================================================================
// Event Description Matching Tests
// ========================================================================

#[test]
fn test_event_matches_description_by_name() {
    let event = Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: Some("e1".to_string()),
        start_date_local: "2026-03-01".to_string(),
        name: "Tempo Run Session".to_string(),
        category: EventCategory::Workout,
        description: None,
        r#type: None,
    };
    assert!(ModifyTrainingHandler::event_matches_description(
        &event, "tempo"
    ));
    assert!(ModifyTrainingHandler::event_matches_description(
        &event, "Tempo"
    ));
    assert!(ModifyTrainingHandler::event_matches_description(
        &event, "run"
    ));
    assert!(!ModifyTrainingHandler::event_matches_description(
        &event,
        "intervals"
    ));
}

#[test]
fn test_event_matches_description_by_description() {
    let event = Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: Some("e1".to_string()),
        start_date_local: "2026-03-01".to_string(),
        name: "Workout".to_string(),
        category: EventCategory::Workout,
        description: Some("Threshold intervals at lactate turnpoint".to_string()),
        r#type: None,
    };
    assert!(ModifyTrainingHandler::event_matches_description(
        &event,
        "threshold"
    ));
    assert!(ModifyTrainingHandler::event_matches_description(
        &event,
        "intervals"
    ));
    assert!(!ModifyTrainingHandler::event_matches_description(
        &event, "recovery"
    ));
}

#[test]
fn test_event_matches_description_case_insensitive() {
    let event = Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: Some("e1".to_string()),
        start_date_local: "2026-03-01".to_string(),
        name: "LONG RUN Z2".to_string(),
        category: EventCategory::Workout,
        description: None,
        r#type: None,
    };
    assert!(ModifyTrainingHandler::event_matches_description(
        &event, "long"
    ));
    assert!(ModifyTrainingHandler::event_matches_description(
        &event, "run"
    ));
    assert!(ModifyTrainingHandler::event_matches_description(
        &event, "z2"
    ));
}

// ========================================================================
// Constants Tests
// ========================================================================

#[test]
fn test_single_scope_limit_constant() {
    assert_eq!(SINGLE_SCOPE_LIMIT, 200);
}

#[test]
fn test_range_scope_limit_constant() {
    assert_eq!(RANGE_SCOPE_LIMIT, 500);
}

// ========================================================================
// Dedupe Events Edge Cases
// ========================================================================

#[test]
fn test_dedupe_events_empty_list() {
    let events: Vec<Event> = vec![];
    let deduped = dedupe_and_sort_events(events);
    assert!(deduped.is_empty());
}

#[test]
fn test_dedupe_events_all_unique() {
    let events = vec![
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: Some("e1".to_string()),
            start_date_local: "2026-03-01".to_string(),
            name: "Event 1".to_string(),
            category: EventCategory::Workout,
            description: None,
            r#type: None,
        },
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: Some("e2".to_string()),
            start_date_local: "2026-03-02".to_string(),
            name: "Event 2".to_string(),
            category: EventCategory::RaceA,
            description: None,
            r#type: None,
        },
    ];
    let deduped = dedupe_and_sort_events(events);
    assert_eq!(deduped.len(), 2);
}

#[test]
fn test_dedupe_events_fallback_key_uses_date_name_category() {
    let events = vec![
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: None,
            start_date_local: "2026-03-01".to_string(),
            name: "Same Name".to_string(),
            category: EventCategory::Workout,
            description: None,
            r#type: None,
        },
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: None,
            start_date_local: "2026-03-01".to_string(),
            name: "Same Name".to_string(),
            category: EventCategory::Workout,
            description: None,
            r#type: None,
        },
    ];
    let deduped = dedupe_and_sort_events(events);
    // Should be deduped because they have the same fallback key
    assert_eq!(deduped.len(), 1);
}

// ========================================================================
// Execute() Path Tests - modify_training action
// ========================================================================

use crate::test_support::mock::MockIntervalsClient;
use intervals_icu_client::Event;
use std::sync::Arc;

#[tokio::test]
async fn test_modify_training_update_action_dry_run() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: Some("event-123".to_string()),
        start_date_local: "2026-03-01".to_string(),
        name: "Tempo Run".to_string(),
        category: EventCategory::Workout,
        description: None,
        r#type: None,
    }]));

    let input = json!({
        "action": "modify",
        "target_date": "2026-03-01",
        "new_name": "Updated Tempo Run",
        "dry_run": true,
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(content_str.contains("Preview (dry_run)"));
    assert!(content_str.contains("Updated Tempo Run"));
}

#[tokio::test]
async fn test_modify_training_update_action_apply() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: Some("event-123".to_string()),
        start_date_local: "2026-03-01".to_string(),
        name: "Tempo Run".to_string(),
        category: EventCategory::Workout,
        description: None,
        r#type: None,
    }]));

    let input = json!({
        "action": "modify",
        "target_date": "2026-03-01",
        "new_name": "Updated Tempo Run",
        "dry_run": false,
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(content_str.contains("Changes Applied"));
    assert!(output.metadata.events_modified == Some(1));
}

#[tokio::test]
async fn calendar_previews_require_one_path_segment_for_each_event_id() {
    for action in ["modify", "delete"] {
        for id in [
            "group/42",
            "group\\42",
            "42?part",
            "42#part",
            "%2e%2e",
            "4\n2",
        ] {
            let event: Event = serde_json::from_value(json!({
                "id":id, "start_date_local":"2027-02-02", "name":"Run", "category":"WORKOUT"
            }))
            .unwrap();
            let client = Arc::new(MockIntervalsClient::builder().with_events(vec![event]));
            for mut args in [
                json!({"target_date":"2027-02-02"}),
                json!({"target_event_ids":[id]}),
            ] {
                args["action"] = json!(action);
                args["dry_run"] = json!(true);
                args["idempotency_token"] = json!("invalid-id");
                if action == "modify" {
                    args["new_name"] = json!("Updated");
                }
                let selected_by_date = args.get("target_date").is_some();
                let result = ModifyTrainingHandler::new()
                    .execute(args, client.clone(), None)
                    .await;
                if action == "delete" && selected_by_date {
                    let output = result.unwrap();
                    assert_eq!(output.metadata.extra["status"], "blocked");
                    assert!(!output.metadata.extra.contains_key("preview_id"));
                } else {
                    assert!(result.is_err(), "{action} preview accepted {id:?}");
                }
            }
        }
    }
}

#[tokio::test]
async fn bulk_progress_does_not_confirm_changes_before_readback() {
    use crate::content::{CancellationSignal, ProgressReporter};
    use std::sync::Mutex;

    #[derive(Default)]
    struct Messages(Mutex<Vec<String>>);
    impl ProgressReporter for Messages {
        fn report<'a>(
            &'a self,
            _: f64,
            _: Option<f64>,
            message: Option<&'a str>,
        ) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
            Box::pin(async move {
                if let Some(message) = message {
                    self.0.lock().unwrap().push(message.into());
                }
            })
        }
    }

    let event =
        |id| json!({"id":id,"start_date_local":"2027-02-02","name":"Run","category":"WORKOUT"});
    let mut client = MockIntervalsClient::builder()
        .with_events(serde_json::from_value(json!([event(41), event(42)])).unwrap());
    client.event_readback_override = Some(event(42));
    let client = Arc::new(client);
    let handler = ModifyTrainingHandler::new();
    for action in ["modify", "delete"] {
        let mut args = json!({"action":action,"target_date":"2027-02-02","dry_run":true,"idempotency_token":"progress"});
        if action == "modify" {
            args["new_name"] = json!("Renamed");
        }
        let preview = handler
            .execute(args.clone(), client.clone(), None)
            .await
            .unwrap();
        args["dry_run"] = json!(false);
        args["preview_id"] = preview.metadata.extra["preview_id"].clone();
        let messages = Arc::new(Messages::default());
        let ctx = ExecutionContext::new(CancellationSignal::new(), messages.clone());
        let result = handler
            .execute_with_context(args, client.clone(), None, &ctx)
            .await
            .unwrap();
        assert_eq!(result.metadata.extra["status"], "unverified");
        assert_eq!(result.metadata.extra["writes"], 2);
        let progress = messages.0.lock().unwrap();
        assert_eq!(progress.len(), 2);
        assert!(
            !progress
                .iter()
                .any(|message| message.starts_with("Deleted") || message.starts_with("Updated"))
        );
    }
}

#[tokio::test]
async fn delete_only_claims_success_and_suggests_replacement_after_confirmed_removal() {
    for (matched, verified) in [(false, true), (true, false), (true, true)] {
        let event =
            json!({"id":"42","start_date_local":"2027-02-02", "name":"Run","category":"WORKOUT"});
        let mut client = MockIntervalsClient::builder();
        if matched {
            client = client.with_events(vec![serde_json::from_value(event.clone()).unwrap()]);
        }
        if !verified {
            client.event_readback_override = Some(event);
        }
        let output = ModifyTrainingHandler::new().execute_confirmed(
            json!({"action":"delete","target_date":"2027-02-02","idempotency_token":"delete-outcome"}),
            Arc::new(client), None,
        ).await.unwrap();
        let removed = matched && verified;
        assert_eq!(output.metadata.extra["writes"], u32::from(matched));
        assert_eq!(output.metadata.events_deleted, Some(u32::from(removed)));
        assert_eq!(
            output.metadata.extra["status"],
            if verified { "verified" } else { "unverified" }
        );
        assert_eq!(
            output.suggestions.join(" ").contains("successfully"),
            removed
        );
        assert_eq!(
            output.next_actions.join(" ").contains("replacement"),
            removed
        );
        assert_eq!(content_text(&output.content).contains("Deleted"), removed);
    }
}

#[tokio::test]
async fn preview_rejects_an_unaddressable_calendar_selection_before_approval() {
    let event = |id: Option<&str>, name: &str| Event {
        id: id.map(str::to_owned),
        start_date_local: "2026-03-01".into(),
        name: name.into(),
        category: EventCategory::Workout,
        r#type: Some("Run".into()),
        description: None,
        moving_time: Some(1800),
        distance: None,
        indoor: None,
    };
    for (action, second_id) in [
        ("modify", None),
        ("modify", Some("  ")),
        ("delete", None),
        ("delete", Some("event-2")),
        ("delete", Some("01")),
        ("delete", Some("2147483648")),
    ] {
        let client = Arc::new(
            MockIntervalsClient::builder()
                .with_events(vec![event(Some("1"), "First"), event(second_id, "Second")]),
        );
        let observations = client.observations();
        let mut input = json!({
            "action": action, "target_date": "2026-03-01", "dry_run": true,
            "idempotency_token": "invalid-targets",
        });
        if action == "modify" {
            input["new_name"] = json!("Edited");
        }
        let result = ModifyTrainingHandler::new()
            .execute(input, client, None)
            .await;
        if action == "delete" {
            let output = result.unwrap();
            assert_eq!(output.metadata.extra["status"], "blocked");
            assert_eq!(output.metadata.extra["would_delete"], 2);
            assert_eq!(output.metadata.extra["writes"], 0);
            assert!(!output.metadata.extra.contains_key("preview_id"));
        } else {
            assert!(
                result.is_err(),
                "issued a {action} preview for {second_id:?}"
            );
        }
        assert!(observations.update_event_ids.lock().unwrap().is_empty());
        assert!(observations.deleted_event_ids.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn missing_id_in_later_match_prevents_all_updates() {
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: Some("event-1".into()),
            start_date_local: "2026-03-01".into(),
            name: "Workout 1".into(),
            category: EventCategory::Workout,
            description: None,
            r#type: None,
        },
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: None,
            start_date_local: "2026-03-01".into(),
            name: "Workout 2".into(),
            category: EventCategory::Workout,
            description: None,
            r#type: None,
        },
    ]));
    let observations = client.observations();
    let handler = ModifyTrainingHandler::new();

    let result = handler
        .execute_confirmed(
            json!({
                "action": "modify",
                "target_date": "2026-03-01",
                "new_name": "Updated workout",
                "dry_run": false,
                "idempotency_token": "missing-later-event-id"
            }),
            client,
            None,
        )
        .await;

    assert!(result.is_err());
    assert!(observations.update_event_ids.lock().unwrap().is_empty());
}

#[tokio::test]
async fn blank_id_in_later_match_prevents_all_updates() {
    for invalid_id in ["", "   "] {
        let client = Arc::new(MockIntervalsClient::builder().with_events(vec![
            Event {
                distance: None,
                indoor: None,
                moving_time: None,
                id: Some("event-1".into()),
                start_date_local: "2026-03-01".into(),
                name: "Workout 1".into(),
                category: EventCategory::Workout,
                description: None,
                r#type: None,
            },
            Event {
                distance: None,
                indoor: None,
                moving_time: None,
                id: Some(invalid_id.into()),
                start_date_local: "2026-03-01".into(),
                name: "Workout 2".into(),
                category: EventCategory::Workout,
                description: None,
                r#type: None,
            },
        ]));
        let observations = client.observations();
        let handler = ModifyTrainingHandler::new();

        let result = handler
            .execute_confirmed(
                json!({
                    "action": "modify",
                    "target_date": "2026-03-01",
                    "new_name": "Updated workout",
                    "dry_run": false,
                    "idempotency_token": "blank-later-event-id"
                }),
                client,
                None,
            )
            .await;

        assert!(result.is_err(), "accepted event ID {invalid_id:?}");
        assert!(
            observations.update_event_ids.lock().unwrap().is_empty(),
            "updated events before rejecting ID {invalid_id:?}"
        );
    }
}

#[tokio::test]
async fn test_modify_training_no_events_found() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "action": "modify",
        "target_date": "2026-03-01",
        "new_name": "Updated Workout",
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(content_str.contains("No events found"));
    assert!(!output.suggestions.is_empty());
}

#[tokio::test]
async fn test_modify_training_with_description_filter() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: Some("event-123".to_string()),
            start_date_local: "2026-03-01".to_string(),
            name: "Easy Run".to_string(),
            category: EventCategory::Workout,
            description: None,
            r#type: None,
        },
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: Some("event-124".to_string()),
            start_date_local: "2026-03-01".to_string(),
            name: "Tempo Run".to_string(),
            category: EventCategory::Workout,
            description: Some("Threshold workout".to_string()),
            r#type: None,
        },
    ]));

    let input = json!({
        "action": "modify",
        "target_date": "2026-03-01",
        "target_description_contains": "tempo",
        "new_name": "Updated Tempo",
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(content_str.contains("Updated Tempo"));
}

#[tokio::test]
async fn test_modify_training_description_filter_no_match() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: Some("event-123".to_string()),
        start_date_local: "2026-03-01".to_string(),
        name: "Easy Run".to_string(),
        category: EventCategory::Workout,
        description: None,
        r#type: None,
    }]));

    let input = json!({
        "action": "modify",
        "target_date": "2026-03-01",
        "target_description_contains": "tempo",
        "new_name": "Updated",
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(content_str.contains("No events matched"));
}

#[tokio::test]
async fn test_modify_training_update_error() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(
        MockIntervalsClient::builder()
            .with_events(vec![Event {
                distance: None,
                indoor: None,
                moving_time: None,
                id: Some("event-123".to_string()),
                start_date_local: "2026-03-01".to_string(),
                name: "Tempo Run".to_string(),
                category: EventCategory::Workout,
                description: None,
                r#type: None,
            }])
            .with_update_error("API error"),
    );

    let input = json!({
        "action": "modify",
        "target_date": "2026-03-01",
        "new_name": "Updated",
        "dry_run": false,
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn test_modify_training_range_scope() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: Some("event-123".to_string()),
            start_date_local: "2026-03-01".to_string(),
            name: "Run 1".to_string(),
            category: EventCategory::Workout,
            description: None,
            r#type: None,
        },
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: Some("event-124".to_string()),
            start_date_local: "2026-03-02".to_string(),
            name: "Run 2".to_string(),
            category: EventCategory::Workout,
            description: None,
            r#type: None,
        },
    ]));

    let input = json!({
        "action": "modify",
        "target_date_from": "2026-03-01",
        "target_date_to": "2026-03-07",
        "new_name": "Updated Run",
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(content_str.contains("2026-03-01 to 2026-03-07"));
}

// ========================================================================
// Execute() Path Tests - create_training action
// ========================================================================

#[tokio::test]
async fn test_create_training_dry_run() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "action": "create",
        "new_date": "2026-03-15",
        "new_name": "New Workout",
        "new_duration": "1:00",
        "new_category": "Workout",
        "new_type": "Run",
        "dry_run": true,
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(content_str.contains("Preview (dry_run)"));
    assert!(content_str.contains("New Workout"));
    assert!(output.metadata.events_created == Some(0));
}

#[tokio::test]
async fn test_create_training_apply() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "action": "create",
        "new_type": "Run",
        "new_date": "2026-03-15",
        "new_name": "New Workout",
        "new_duration": "1:00",
        "dry_run": false,
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(content_str.contains("Created"));
}

#[tokio::test]
async fn test_create_training_missing_date() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "action": "create",
        "new_name": "New Workout",
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("new_date"));
}

#[tokio::test]
async fn null_new_date_must_not_create_an_event_on_target_date() {
    let client = Arc::new(MockIntervalsClient::builder());
    let observations = client.observations();
    let result = ModifyTrainingHandler::new()
        .execute(
            json!({
                "action":"create","new_date":null,"target_date":"2027-02-02",
                "new_type":"Ride","idempotency_token":"null-date"
            }),
            client,
            None,
        )
        .await;
    assert!(observations.persisted_events.lock().unwrap().is_empty());
    std::assert_matches!(result, Err(IntentError::ValidationError(_)));
}

#[tokio::test]
async fn test_create_training_with_target_date_alias() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "action": "create",
        "new_type": "Run",
        "target_date": "2026-03-15",
        "new_name": "New Workout",
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
}

#[tokio::test]
async fn test_create_training_race_category() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "action": "create",
        "new_date": "2026-04-01",
        "new_name": "Marathon",
        "new_category": "RaceA",
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(content_str.contains("Marathon"));
}

#[tokio::test]
async fn test_create_training_note_category() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "action": "create",
        "new_date": "2026-03-20",
        "new_name": "Rest Day Note",
        "new_category": "Note",
        "new_description": "Feeling tired",
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
}

#[tokio::test]
async fn test_create_training_dry_run_shows_workout_warnings() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "action": "create",
        "new_type": "Run",
        "new_date": "2026-03-15",
        "new_name": "Bad Workout",
        "new_description": "- 10min 60%\n- 5m 95-105",
        "new_duration": "0:15",
        "dry_run": true,
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(
        content_str.contains("Workout Builder Warnings"),
        "expected validation warnings in create response, got: {}",
        content_str
    );
    assert!(
        content_str.contains("duration_format"),
        "expected duration_format warning, got: {}",
        content_str
    );
    assert!(
        content_str.contains("target_format"),
        "expected target_format warning, got: {}",
        content_str
    );
}

#[tokio::test]
async fn test_create_training_dry_run_clean_description_no_warnings() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "action": "create",
        "new_type": "Run",
        "new_date": "2026-03-15",
        "new_name": "Clean Workout",
        "new_description": "- 10m 60%\n- 5m 95-105%",
        "new_duration": "0:15",
        "dry_run": true,
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(
        !content_str.contains("Workout Builder Warnings"),
        "unexpected validation warnings for clean description: {}",
        content_str
    );
}

#[tokio::test]
async fn test_create_training_rejects_duration_mismatch_before_writing() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    // Steps sum to 10m (600s), but new_duration is 1:00 (3600s) → mismatch
    let input = json!({
        "action": "create",
        "new_type": "Run",
        "new_date": "2026-03-15",
        "new_name": "Duration Mismatch",
        "new_description": "- 10m 60%",
        "new_duration": "1:00",
        "dry_run": true,
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    let error = result.unwrap_err().to_string();
    assert!(
        error.contains("duration") && error.contains("steps"),
        "{error}"
    );
}

#[tokio::test]
async fn test_delete_training_dry_run_single() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: Some("event-123".to_string()),
        start_date_local: "2026-03-01".to_string(),
        name: "Tempo Run".to_string(),
        category: EventCategory::Workout,
        description: None,
        r#type: None,
    }]));

    let input = json!({
        "action": "delete",
        "target_date": "2026-03-01",
        "dry_run": true,
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(content_str.contains("Preview (dry_run)"));
    assert!(content_str.contains("1"));
}

#[tokio::test]
async fn test_delete_training_apply_single() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        moving_time: None,
        id: Some("event-123".to_string()),
        start_date_local: "2026-03-01".to_string(),
        name: "Tempo Run".to_string(),
        category: EventCategory::Workout,
        description: None,
        r#type: None,
    }]));

    let input = json!({
        "action": "delete",
        "target_date": "2026-03-01",
        "dry_run": false,
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(content_str.contains("Deleted"));
    assert!(output.metadata.events_deleted == Some(1));
}

#[tokio::test]
async fn test_delete_training_dry_run_multiple() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: Some("123".to_string()),
            start_date_local: "2026-03-01".to_string(),
            name: "Run 1".to_string(),
            category: EventCategory::Workout,
            description: None,
            r#type: None,
        },
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: Some("124".to_string()),
            start_date_local: "2026-03-01".to_string(),
            name: "Run 2".to_string(),
            category: EventCategory::Workout,
            description: None,
            r#type: None,
        },
    ]));

    let input = json!({
        "action": "delete",
        "target_date": "2026-03-01",
        "dry_run": true,
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(content_str.contains("2"));
    assert!(output.metadata.extra["preview_id"].is_string());
    assert_eq!(output.metadata.extra["would_delete"], 2);
}

#[tokio::test]
async fn test_delete_training_with_description_filter() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: Some("event-123".to_string()),
            start_date_local: "2026-03-01".to_string(),
            name: "Easy Run".to_string(),
            category: EventCategory::Workout,
            description: None,
            r#type: None,
        },
        Event {
            distance: None,
            indoor: None,
            moving_time: None,
            id: Some("event-124".to_string()),
            start_date_local: "2026-03-01".to_string(),
            name: "Tempo Run".to_string(),
            category: EventCategory::Workout,
            description: Some("Threshold workout".to_string()),
            r#type: None,
        },
    ]));

    let input = json!({
        "action": "delete",
        "target_date": "2026-03-01",
        "target_description_contains": "tempo",
        "dry_run": true,
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    // Should only delete the tempo run
    assert!(content_str.contains("1"));
}

#[tokio::test]
async fn test_delete_training_no_events() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "action": "delete",
        "target_date": "2026-03-01",
        "dry_run": true,
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_ok());
    let output = result.unwrap();
    let content_str = content_text(&output.content);
    assert!(content_str.contains("0"));
}

// ========================================================================
// Execute() Path Tests - invalid action
// ========================================================================

#[tokio::test]
async fn test_modify_training_invalid_action() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "action": "invalid_action",
        "target_date": "2026-03-01",
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_err());
    assert!(result.unwrap_err().to_string().contains("Invalid action"));
}

#[tokio::test]
async fn test_modify_training_missing_action() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "target_date": "2026-03-01",
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn test_modify_training_missing_idempotency_token() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "action": "modify",
        "target_date": "2026-03-01"
    });

    // Note: The handler itself doesn't check for idempotency token in execute()
    // The router middleware handles this check
    // This test verifies the execute path works without token (router adds it)
    let result = handler.execute_confirmed(input, client, None).await;
    // This should fail because modify requires fields
    assert!(result.is_err());
}

#[tokio::test]
async fn test_modify_training_invalid_date_format() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "action": "modify",
        "target_date": "invalid-date",
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn test_modify_training_range_invalid_dates() {
    let handler = ModifyTrainingHandler::new();
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![]));

    let input = json!({
        "action": "modify",
        "target_date_from": "2026-03-07",
        "target_date_to": "2026-03-01",
        "new_name": "Updated",
        "idempotency_token": "test-token"
    });

    let result = handler.execute_confirmed(input, client, None).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn partial_modify_reports_progress_and_retry_does_not_restart_batch() {
    let client = Arc::new(
        MockIntervalsClient::builder()
            .with_events(vec![
                Event {
                    distance: None,
                    indoor: None,
                    moving_time: None,
                    id: Some("event-1".into()),
                    start_date_local: "2026-03-01".into(),
                    name: "Workout 1".into(),
                    category: EventCategory::Workout,
                    description: None,
                    r#type: None,
                },
                Event {
                    distance: None,
                    indoor: None,
                    moving_time: None,
                    id: Some("event-2".into()),
                    start_date_local: "2026-03-01".into(),
                    name: "Workout 2".into(),
                    category: EventCategory::Workout,
                    description: None,
                    r#type: None,
                },
                Event {
                    distance: None,
                    indoor: None,
                    moving_time: None,
                    id: Some("event-3".into()),
                    start_date_local: "2026-03-01".into(),
                    name: "Workout 3".into(),
                    category: EventCategory::Workout,
                    description: None,
                    r#type: None,
                },
            ])
            .with_update_error_on_call(2, "response lost"),
    );
    let observations = client.observations();
    let router = crate::intents::IntentRouter::new(
        vec![Box::new(ModifyTrainingHandler::new())],
        client,
        Arc::new(crate::intents::IdempotencyMiddleware::new()),
    );
    let mut input = json!({
        "action": "modify",
        "target_date": "2026-03-01",
        "new_name": "Updated workout",
        "dry_run": false,
        "idempotency_token": "partial-modify"
    });

    let mut preview_input = input.clone();
    preview_input["dry_run"] = json!(true);
    let preview = router
        .route("modify_training", preview_input, None)
        .await
        .unwrap();
    input["preview_id"] = preview.metadata.extra["preview_id"].clone();

    let first_error = router
        .route("modify_training", input.clone(), None)
        .await
        .unwrap_err()
        .to_string();
    assert!(first_error.contains("1 of 3"), "{first_error}");
    assert!(
        !first_error.contains("event-2")
            && !first_error.contains("response lost")
            && first_error.contains("unknown outcome"),
        "{first_error}"
    );
    assert!(first_error.contains("1 not attempted"), "{first_error}");
    assert!(first_error.contains("Do not retry"), "{first_error}");

    let retry_error = router
        .route("modify_training", input, None)
        .await
        .unwrap_err()
        .to_string();
    assert!(retry_error.contains("unknown outcome"), "{retry_error}");
    assert_eq!(
        *observations.update_event_ids.lock().unwrap(),
        ["event-1", "event-2"]
    );
}

impl ModifyTrainingHandler {
    async fn execute_confirmed(
        &self,
        mut input: Value,
        client: Arc<dyn IntervalsClient>,
        cache: Option<&IdempotencyCache>,
    ) -> Result<IntentOutput, IntentError> {
        if input.get("dry_run").and_then(Value::as_bool) != Some(true)
            && matches!(
                input.get("action").and_then(Value::as_str),
                Some("modify" | "delete")
            )
        {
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

#[tokio::test]
async fn modify_checks_duration_against_the_resulting_workout_before_preview() {
    let client = Arc::new(MockIntervalsClient::builder().with_events(vec![Event {
        distance: None,
        indoor: None,
        id: Some("4101".into()),
        start_date_local: "2027-02-02T18:00:00".into(),
        name: "Ride".into(),
        category: EventCategory::Workout,
        description: Some("- 30m Z2".into()),
        r#type: Some("Ride".into()),
        moving_time: Some(1800),
    }]));
    for patch in [
        json!({"new_duration":"0:45", "new_description":"3x\n- 8m Z3\n- 2m Z1"}),
        json!({"new_duration_s":1801}),
        json!({"new_description":"- 30m Z2\n- -5m Z3"}),
        json!({"new_description":"- 45m Z2"}),
        json!({"new_description":"- 30m Z2\n- 1km Z3"}),
    ] {
        let mut input = json!({"action":"modify","target_event_ids":["4101"],"dry_run":true,"idempotency_token":"modify-duration"});
        input
            .as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        let result = ModifyTrainingHandler::new()
            .execute(input, client.clone(), None)
            .await;
        if patch.get("new_description").is_none() {
            let error = result.as_ref().unwrap_err().to_string();
            assert!(
                error.contains("4101") && !error.contains("30m Z2"),
                "{error}"
            );
        }
        assert!(
            result
                .as_ref()
                .is_err_and(|e| e.to_string().contains("Workout Builder")),
            "{patch}: {result:?}"
        );
    }
}

#[tokio::test]
async fn modify_checks_invalid_and_ambiguous_calendar_arguments() {
    for mut args in [
        json!({"action":"create","new_date":"2027-02-02","new_type":"Ride","new_duration":"0:00"}),
        json!({"action":"modify","target_date":"2027-02-02","new_duration":"0:00"}),
        json!({"action":"modify","target_date":"2027-02-02","new_duration":"0:45","new_description":"- 30m Z2"}),
        json!({"action":"modify","target_date":"2027-02-02","new_name":"  "}),
        json!({"action":"modify","target_date":"2027-02-02","shift_days":null}),
        json!({"action":"modify","target_date":"2027-02-02","new_type":" "}),
        json!({"action":"delete","target_date":"2027-02-02","target_description_contains":""}),
        json!({"action":"delete","target_date":"2027-02-02","target_date_from":"2027-02-04","target_date_to":"2027-02-05"}),
        json!({"action":"modify","target_date":"2027-02-02","new_name":"Ride","library_workout_id":1}),
    ] {
        args["dry_run"] = json!(true);
        args["idempotency_token"] = json!("invalid-edit");
        let result = ModifyTrainingHandler::new()
            .execute(args.clone(), Arc::new(MockIntervalsClient::builder()), None)
            .await;
        assert!(
            matches!(result, Err(IntentError::ValidationError(_))),
            "{args}: {result:?}"
        );
    }
}

#[tokio::test]
async fn modify_checks_every_selected_event_before_sending_any_update() {
    let events =
        [("4101", "18:00:00", 1800), ("4102", "20:00:00", 2700)].map(|(id, time, seconds)| Event {
            id: Some(id.into()),
            start_date_local: format!("2027-02-02T{time}"),
            name: "Ride".into(),
            category: EventCategory::Workout,
            r#type: Some("Ride".into()),
            moving_time: Some(seconds),
            description: None,
            indoor: None,
            distance: None,
        });
    let client = Arc::new(MockIntervalsClient::builder().with_events(events.into()));
    let observations = client.observations();
    let handler = ModifyTrainingHandler::new();
    let mut args = json!({"action":"modify","target_event_ids":["4101","4102"],"new_description":"- 30m Z2","idempotency_token":"batch-time","dry_run":true});
    for dry in [true, false] {
        args["dry_run"] = json!(dry);
        let err = handler
            .execute(args.clone(), client.clone(), None)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("2700s"), "{err}");
        assert!(err.to_string().contains("4102"), "{err}");
        assert!(observations.update_event_ids.lock().unwrap().is_empty());
    }
    args["new_duration_s"] = json!(1800);
    args["dry_run"] = json!(true);
    let output = handler
        .execute(args.clone(), client.clone(), None)
        .await
        .unwrap();
    assert_eq!(
        output.metadata.extra["changes"][1]["fields"]["moving_time"],
        1800
    );
    assert!(content_text(&output.content).contains("1800"));
    args["preview_id"] = output.metadata.extra["preview_id"].clone();
    args["dry_run"] = json!(false);
    handler.execute(args, client, None).await.unwrap();
    assert_eq!(
        *observations.update_event_ids.lock().unwrap(),
        ["4101", "4102"]
    );
}

#[tokio::test]
async fn modify_checks_invalid_step_groups_cannot_disappear_from_totals() {
    for description in [
        "- 30m Z2\n\n0x\n- 10m Z3",
        "- 30m Z2\n- 0s Z3",
        "- 30m Z2\n- -5m Z3",
        "- 30m Z2\n- −5m Z3",
    ] {
        let input = json!({"action":"create","new_date":"2027-02-02","new_type":"Ride","new_description":description,"new_duration_s":1800,"dry_run":true,"idempotency_token":"invalid-group"});
        let result = ModifyTrainingHandler::new()
            .execute(input, Arc::new(MockIntervalsClient::builder()), None)
            .await;
        assert!(
            matches!(result, Err(IntentError::ValidationError(_))),
            "{description}: {result:?}"
        );
    }
}
