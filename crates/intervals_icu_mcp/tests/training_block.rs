//! Coach-facing draft invariants over a synthetic athlete calendar.
use intervals_icu_client::http_client::ReqwestIntervalsClient;
use intervals_icu_mcp::intents::{
    IdempotencyMiddleware, IntentRouter, handlers::PlanTrainingHandler,
};
use secrecy::SecretString;
use serde_json::{Value, json};
use std::sync::Arc;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

async fn fixture(events: Value) -> (MockServer, IntentRouter) {
    let server = MockServer::start().await;
    for (resource, payload) in [
        ("profile", json!({"athlete":{"id":"i111","name":"Demo"}})),
        ("events", events),
        ("sport-settings", json!([])),
    ] {
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/athlete/i111/{resource}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(payload))
            .mount(&server)
            .await;
    }
    let client =
        ReqwestIntervalsClient::new(&server.uri(), "i111", SecretString::new("fixture".into()))
            .unwrap();
    let router = IntentRouter::new(
        vec![Box::new(PlanTrainingHandler::new())],
        Arc::new(client),
        Arc::new(IdempotencyMiddleware::new()),
    );
    (server, router)
}

fn plan() -> Value {
    json!({"period_start":"2027-02-01","period_end":"2027-02-14","max_hours_per_week":3,
    "adaptive":false,"idempotency_token":"demo-block","dry_run":true,"sessions":[
        {"local_start":"2027-02-02T18:00:00","sport":"Ride","name":"Aerobic","duration_s":2700,"steps_text":"- 45m Z2"},
        {"local_start":"2027-02-06T09:00:00","sport":"Run","name":"Long","duration_s":5400},
        {"local_start":"2027-02-10T09:00:00","sport":"Run","name":"Easy","duration_s":2700}
    ]})
}

fn single_day_plan() -> Value {
    let mut args = plan();
    args["sessions"].as_array_mut().unwrap().truncate(1);
    args.as_object_mut().unwrap().remove("period_start");
    args.as_object_mut().unwrap().remove("period_end");
    args
}

#[tokio::test]
async fn weekly_limit_counts_only_sessions_in_the_same_iso_week() {
    let (api, router) = fixture(json!([
        {"id":22,"name":"Race","category":"RACE_B","start_date_local":"2026-12-28T07:00:00"},
        {"id":23,"name":"Workout","category":"WORKOUT","start_date_local":"2027-01-03T08:00:00"},
        {"id":24,"name":"Next week","category":"WORKOUT","start_date_local":"2027-01-04T08:00:00"},
        {"id":25,"name":"Reminder","category":"NOTE","start_date_local":"2027-01-02T08:00:00"}
    ]))
    .await;
    let mut args = single_day_plan();
    args["sessions"][0]["local_start"] = json!("2027-01-01T10:00:00");
    args["max_sessions_per_week"] = json!(2);
    let blocked = router
        .route("plan_training", args.clone(), Some("i111"))
        .await
        .unwrap();
    assert_eq!(blocked.metadata.extra["status"], "blocked");
    assert_eq!(blocked.metadata.extra["writes"], 0);
    assert!(!blocked.metadata.extra.contains_key("apply"));
    assert!(format!("{:?}", blocked.content).contains("max_sessions_per_week"));
    args["max_sessions_per_week"] = json!(3);
    let preview = router
        .route("plan_training", args, Some("i111"))
        .await
        .unwrap();
    assert_eq!(preview.metadata.extra["status"], "preview");
    assert_eq!(preview.metadata.extra["facts"]["rest_dates"], json!([]));
    let calls = api.received_requests().await.unwrap();
    assert!(calls.iter().all(|r| r.method.as_str() == "GET"));
    let ranges: Vec<_> = calls
        .iter()
        .filter(|r| r.url.path().ends_with("/events"))
        .collect();
    assert_eq!(ranges.len(), 2);
    for call in ranges {
        assert_eq!(
            call.url.query(),
            Some("oldest=2026-12-28&newest=2027-01-03")
        );
    }
}

#[tokio::test]
async fn weekly_limit_blocks_the_draft_itself_including_templates() {
    let (_api, router) = fixture(json!([])).await;
    let mut args = plan();
    args["max_sessions_per_week"] = json!(1);
    for template in [false, true] {
        if template {
            args.as_object_mut().unwrap().remove("sessions");
        }
        let blocked = router
            .route("plan_training", args.clone(), Some("i111"))
            .await
            .unwrap();
        assert_eq!(blocked.metadata.extra["status"], "blocked");
        assert!(!blocked.metadata.extra.contains_key("preview_id"));
    }
}

#[tokio::test]
async fn min_recovery_hours_uses_the_previous_end_with_fractional_hours() {
    let (_api, router) = fixture(json!([])).await;
    let mut args = plan();
    args["sessions"].as_array_mut().unwrap().truncate(2);
    for (hours, status) in [(86.25, "preview"), (86.26, "blocked")] {
        args["min_recovery_hours"] = json!(hours);
        let result = router
            .route("plan_training", args.clone(), Some("i111"))
            .await
            .unwrap();
        assert_eq!(result.metadata.extra["status"], status);
        if status == "blocked" {
            assert!(format!("{:?}", result.content).contains("min_recovery_hours"));
            assert!(!result.metadata.extra.contains_key("apply"));
        }
    }
}

#[tokio::test]
async fn min_recovery_hours_checks_both_edges_and_unknown_race_finish() {
    for (start, duration, status) in [
        ("2027-02-01T17:00:00", Some(3600), "preview"),
        ("2027-02-01T17:00:00", Some(3601), "blocked"),
        ("2027-02-01T08:00:00", None, "blocked"),
        ("2027-02-03T18:44:59", None, "blocked"),
        ("2027-02-03T18:45:00", None, "preview"),
        ("2027-02-03", None, "blocked"),
        ("2027-02-04", None, "preview"),
        ("2027-02-01", Some(3600), "blocked"),
        ("2027-01-31", Some(3600), "preview"),
    ] {
        let (api,router) = fixture(json!([
            {"id":15,"name":"Race","category":"RACE_A","start_date_local":start,"moving_time":duration},
            {"id":16,"name":"Note","category":"NOTE","start_date_local":"2027-02-01T23:59:59"}
        ])).await;
        let mut args = single_day_plan();
        args["min_recovery_hours"] = json!(24);
        let result = router
            .route("plan_training", args, Some("i111"))
            .await
            .unwrap();
        assert_eq!(
            result.metadata.extra["status"], status,
            "{start} {duration:?}"
        );
        let calls = api.received_requests().await.unwrap();
        assert!(calls.iter().all(|r| r.method.as_str() == "GET"));
        let read = calls
            .iter()
            .find(|r| r.url.path().ends_with("/events"))
            .unwrap();
        assert_eq!(
            read.url.query(),
            Some("oldest=2027-01-25&newest=2027-02-10")
        );
    }
}

#[tokio::test]
async fn changed_calendar_outside_the_day_invalidates_both_forms_of_apply() {
    for shortcut in [false, true] {
        let (api, router) = fixture(json!([])).await;
        let mut args = single_day_plan();
        args["max_sessions_per_week"] = json!(1);
        args["min_recovery_hours"] = json!(12);
        let preview = router
            .route("plan_training", args.clone(), Some("i111"))
            .await
            .unwrap();
        args["dry_run"] = json!(false);
        args["preview_id"] = preview.metadata.extra["preview_id"].clone();
        Mock::given(method("GET")).and(path("/api/v1/athlete/i111/events"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([
                {"id":17,"category":"WORKOUT","name":"Earlier","start_date_local":"2027-02-01T10:00:00","moving_time":3600}
            ]))).with_priority(1).expect(1).mount(&api).await;
        let apply = if shortcut {
            preview.metadata.extra["apply"].clone()
        } else {
            args
        };
        let result = router
            .route("plan_training", apply, Some("i111"))
            .await
            .unwrap();
        assert_eq!(result.metadata.extra["status"], "stale_preview");
        assert_eq!(result.metadata.extra["writes"], 0);
        assert!(
            api.received_requests()
                .await
                .unwrap()
                .iter()
                .all(|r| r.method.as_str() == "GET")
        );
    }
}

#[tokio::test]
async fn plan_limits_validate_before_io_and_default_to_the_original_range() {
    let (api, router) = fixture(json!([])).await;
    for (key, value) in [
        ("max_sessions_per_week", json!(0)),
        ("max_sessions_per_week", json!(1.5)),
        ("max_sessions_per_week", Value::Null),
        ("min_recovery_hours", Value::Null),
        ("min_recovery_hours", json!(-1)),
        ("min_recovery_hours", json!(169)),
    ] {
        let mut args = single_day_plan();
        args[key] = value;
        assert!(
            router
                .route("plan_training", args, Some("i111"))
                .await
                .is_err(),
            "{key}"
        );
    }
    assert!(api.received_requests().await.unwrap().is_empty());
    let result = router
        .route("plan_training", single_day_plan(), Some("i111"))
        .await
        .unwrap();
    assert_eq!(result.metadata.extra["status"], "preview");
    let calls = api.received_requests().await.unwrap();
    let calendar = calls
        .iter()
        .find(|r| r.url.path().ends_with("/events"))
        .unwrap();
    assert_eq!(
        calendar.url.query(),
        Some("oldest=2027-02-02&newest=2027-02-02")
    );
}

#[tokio::test]
async fn exact_decimal_recovery_is_not_rounded_up_an_extra_second() {
    let (_api, router) = fixture(json!([])).await;
    let mut args = plan();
    args["sessions"][1]["local_start"] = json!("2027-02-03T10:45:36");
    args["min_recovery_hours"] = json!(16.01);
    let response = router
        .route("plan_training", args, Some("i111"))
        .await
        .unwrap();
    assert_eq!(response.metadata.extra["status"], "preview");
}

#[tokio::test]
async fn race_day_is_protected_but_loading_a_coaching_note_never_requests_its_removal() {
    let (api,router)=fixture(json!([
        {"id":41,"category":"RACE_A","name":"Target race","start_date_local":"2027-02-06T10:00:00"},
        {"id":42,"category":"NOTE","name":"Coaching context","start_date_local":"2027-02-01T10:00:00"}
    ])).await;
    let mut args = plan();
    let conflict = router
        .route("plan_training", args.clone(), Some("i111"))
        .await
        .unwrap();
    assert_eq!(conflict.metadata.extra["status"], "blocked");
    assert_eq!(conflict.metadata.extra["conflicts"][0]["id"], "41");
    assert_eq!(conflict.metadata.extra["writes"], 0);
    assert!(!conflict.next_actions.join(" ").contains("delete"));
    args["sessions"][1]["local_start"] = json!("2027-02-04T09:00:00");
    let clear = router
        .route("plan_training", args, Some("i111"))
        .await
        .unwrap();
    assert_eq!(clear.metadata.extra["status"], "preview");
    assert!(
        api.received_requests()
            .await
            .unwrap()
            .iter()
            .all(|r| r.method.as_str() == "GET")
    );
}

#[tokio::test]
async fn block_review_distinguishes_reported_load_from_missing_data_and_shows_spacing() {
    let (api, router) = fixture(json!([])).await;
    let mut args = plan();
    args["sessions"][0]["key_session"] = json!(true);
    args["sessions"][1]["key_session"] = json!(true);
    args["sessions"][0]["estimated_load"] = json!(42);
    args["sessions"][1]["estimated_load"] = json!(65);
    args["sessions"][0]["threshold_source"] = json!("Ride test 2026-12-01");
    let report = router
        .route("plan_training", args, Some("i111"))
        .await
        .unwrap();
    let facts = &report.metadata.extra["facts"];
    assert_eq!(facts["weeks"][0]["seconds"], 8100);
    assert_eq!(
        facts["missing_instructions"],
        json!(["2027-02-06T09:00:00"])
    );
    assert!(report.next_actions.join(" ").contains("steps_text"));
    assert!(format!("{:?}", report.content).contains("No instructions"));
    assert_eq!(facts["weeks"][0]["estimated_load"], 107.0);
    assert_eq!(facts["weeks"][1]["estimated_load"], Value::Null);
    assert_eq!(facts["weeks"][1]["change_seconds"], -5400);
    assert_eq!(facts["key_start_gaps_s"], json!([87 * 3600]));
    assert_eq!(
        facts["threshold_sources"][0]["source"],
        "Ride test 2026-12-01"
    );
    assert_eq!(facts["rest_dates"].as_array().unwrap().len(), 11);
    assert!(
        api.received_requests()
            .await
            .unwrap()
            .iter()
            .all(|r| r.method.as_str() == "GET")
    );
}

#[tokio::test]
async fn a_numeric_target_requires_units_before_confirmation() {
    let (_server, router) = fixture(json!([])).await;
    for steps in ["- 45m 250", "- 45m 90-95"] {
        let mut args = plan();
        args["sessions"][0]["steps_text"] = json!(steps);
        let err = router
            .route("plan_training", args, Some("i111"))
            .await
            .unwrap_err();
        assert!(err.to_string().contains("target"), "{err}");
    }
}

#[tokio::test]
async fn template_steps_have_exact_duration_and_keep_the_original_note() {
    let (_api, router) = fixture(json!([])).await;
    let mut args = plan();
    args.as_object_mut().unwrap().remove("sessions");
    args["focus"] = json!("specific");
    let preview = router
        .route("plan_training", args, Some("i111"))
        .await
        .unwrap();
    let changes = preview.metadata.extra["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 8);
    for event in changes {
        let seconds = event["moving_time"].as_i64().unwrap();
        assert!(seconds > 0);
        assert!(
            event["description"]
                .as_str()
                .unwrap()
                .starts_with(&format!("- {seconds}s\n\n")),
            "{event}"
        );
    }
    assert!(
        changes[0]["description"]
            .as_str()
            .unwrap()
            .ends_with("Sustained race-specific effort")
    );
}

#[tokio::test]
async fn approved_schedule_is_the_only_payload_and_is_verified_even_if_the_reply_is_reordered() {
    let (api, router) = fixture(json!([])).await;
    let calendar = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let accepted = calendar.clone();
    Mock::given(method("POST"))
        .and(path("/api/v1/athlete/i111/events/bulk"))
        .respond_with(move |request: &wiremock::Request| {
            let mut rows: Vec<Value> = serde_json::from_slice(&request.body).unwrap();
            for (i, row) in rows.iter_mut().enumerate() {
                row["id"] = json!(100 + i);
            }
            *accepted.lock().unwrap() = rows.clone();
            rows.reverse();
            ResponseTemplate::new(200).set_body_json(rows)
        })
        .expect(1)
        .mount(&api)
        .await;
    for i in 0..3 {
        let saved = calendar.clone();
        Mock::given(method("GET"))
            .and(path(format!("/api/v1/athlete/i111/events/{}", 100 + i)))
            .respond_with(move |_: &wiremock::Request| {
                ResponseTemplate::new(200).set_body_json(saved.lock().unwrap()[i].clone())
            })
            .expect(1)
            .mount(&api)
            .await;
    }
    let mut args = plan();
    args["sessions"][0]["estimated_load"] = json!(44.5);
    let steps = "Warmup\n- 10m 55%\nMain 4x\n- 3m 105%\n- 2m 50%\nCooldown\n- 10m 55%";
    args["sessions"][2]["steps_text"] = json!(steps);
    args["sessions"][2]["sport"] = json!("Ride");
    args["sessions"][2]["duration_s"] = json!(2400);
    let preview = router
        .route("plan_training", args.clone(), Some("i111"))
        .await
        .unwrap();
    let expected = &preview.metadata.extra["changes"];
    assert_eq!(expected[0]["type"], "Ride");
    assert_eq!(expected[1]["type"], "Run");
    assert_eq!(expected[1]["description"], "- 5400s");
    assert_eq!(expected[2]["type"], "Ride");
    assert_eq!(expected[2]["moving_time"], 2400);
    assert_eq!(expected[2]["description"], steps);
    assert_eq!(expected[0]["moving_time"], 2700);
    assert_eq!(expected[0]["start_date_local"], "2027-02-02T18:00:00");
    args["preview_id"] = preview.metadata.extra["preview_id"].clone();
    args["dry_run"] = false.into();
    let apply = json!({"action":"apply","preview_id":args["preview_id"],"idempotency_token":args["idempotency_token"]});
    assert_eq!(preview.metadata.extra["apply"], apply);
    assert!(
        router
            .route("plan_training", apply.clone(), Some("another"))
            .await
            .is_err()
    );
    for (field, val) in [
        ("idempotency_token", json!("different")),
        ("sessions", json!([])),
        ("dry_run", json!(true)),
    ] {
        let mut tampered = apply.clone();
        tampered[field] = val;
        assert!(
            router
                .route("plan_training", tampered, Some("i111"))
                .await
                .is_err()
        );
    }
    for replay in [false, true] {
        let accepted = router
            .route(
                "plan_training",
                if replay { args.clone() } else { apply.clone() },
                Some("i111"),
            )
            .await
            .unwrap();
        assert_eq!(accepted.metadata.extra["replayed"], replay);
        assert!(
            accepted
                .suggestions
                .iter()
                .all(|note| !note.contains("85-95%")),
            "Generic template leaked into agreed sessions"
        );
        assert_eq!(
            accepted.metadata.extra["status"], "verified",
            "{accepted:?}"
        );
        assert_eq!(accepted.metadata.extra["events"][0]["id"], "100");
        assert!(
            accepted.next_actions.is_empty(),
            "{:?}",
            accepted.next_actions
        );
        assert!(!accepted.metadata.extra.contains_key("changes"));
    }
    let requests = api.received_requests().await.unwrap();
    let dispatches: Vec<_> = requests
        .iter()
        .filter(|r| r.method.as_str() != "GET")
        .collect();
    assert_eq!(dispatches.len(), 1);
    let body: Value = serde_json::from_slice(&dispatches[0].body).unwrap();
    assert_eq!(body, *expected);
    assert!(body[0].get("estimated_load").is_none());
    assert_eq!(calendar.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn incomplete_calendar_or_overlapping_sessions_never_authorize_a_block() {
    let (_api, router) = fixture(
        json!([{"id":11,"category":"WORKOUT","name":"Date lost","start_date_local":"unknown"}]),
    )
    .await;
    let err = router
        .route("plan_training", plan(), Some("i111"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("calendar"), "{err}");
    let (_api, router) = fixture(json!([])).await;
    let mut args = plan();
    args["sessions"][1]["local_start"] = json!("2027-02-02T18:44:00");
    let err = router
        .route("plan_training", args, Some("i111"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("overlap"), "{err}");
}

#[tokio::test]
async fn reject_unbounded_or_misspelled_plans_before_contacting_the_calendar() {
    let (api, router) = fixture(json!([])).await;
    for mistake in ["period_end", "session", "steps"] {
        let mut args = plan();
        match mistake {
            "period_end" => args["period_end"] = json!("2028-02-02"),
            "session" => {
                args["session"] = args.as_object_mut().unwrap().remove("sessions").unwrap()
            }
            _ => args["sessions"][0]["steps"] = json!("- 45m Z3"),
        }
        let result = router.route("plan_training", args, Some("i111")).await;
        assert!(result.is_err(), "invalid {mistake} accepted");
    }
    assert!(api.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn block_duration_error_names_the_session_and_both_totals() {
    let (api, router) = fixture(json!([])).await;
    let mut args = plan();
    args["sessions"][1]["steps_text"] = json!("- 10m Z1\n- 20m Z2");
    let err = router
        .route("plan_training", args, Some("i111"))
        .await
        .unwrap_err()
        .to_string();
    for clue in ["sessions[1]", "2027-02-06", "5400", "1800", "20m Z2"] {
        assert!(err.contains(clue), "{err}");
    }
    assert!(api.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn distance_steps_use_the_supplied_time_budget_without_becoming_minutes() {
    let (_api, router) = fixture(json!([])).await;
    for text in [
        "- 5km Z2",
        "- 400mtr Z2",
        "- 1mi Z2",
        "- 10m Z1\n- 3km Z2\n- 5m Z1",
    ] {
        let mut args = plan();
        args["sessions"][0]["steps_text"] = json!(text);
        let preview = router
            .route("plan_training", args, Some("i111"))
            .await
            .unwrap();
        let meta = &preview.metadata.extra;
        assert_eq!(meta["status"], "preview", "{text}");
        assert_eq!(meta["changes"][0]["description"], text);
        assert_eq!(meta["changes"][0]["moving_time"], 2700);
    }
}

#[tokio::test]
async fn instructions_without_workout_steps_are_preserved_but_cannot_be_applied() {
    let (api, router) = fixture(json!([])).await;
    for text in [
        "Alternate hard and easy for 45 minutes",
        "- Do not exceed 45mph",
        "- Maintain cadence at 180spm",
        "- Watch 160hr",
        "- Target pace 4:30/km",
        "- Alternate as agreed",
        "- 0s",
        "- 45min Z2",
    ] {
        let mut args = plan();
        args["sessions"][0]["steps_text"] = json!(text);
        if text.contains("180spm") {
            args["sessions"][0]
                .as_object_mut()
                .unwrap()
                .remove("duration_s");
        }
        let preview = router
            .route("plan_training", args, Some("i111"))
            .await
            .unwrap();
        let meta = &preview.metadata.extra;
        assert_eq!(meta["changes"][0]["description"], text);
        assert_eq!(meta["status"], "blocked", "{text}");
        if text.contains("180spm") {
            assert!(meta["changes"][0]["moving_time"].is_null());
        }
        assert_eq!(meta["writes"], 0);
        assert!(!meta.contains_key("apply") && !meta.contains_key("preview_id"));
        assert!(preview.next_actions.join(" ").contains("steps_text"));
    }
    assert!(
        api.received_requests()
            .await
            .unwrap()
            .iter()
            .all(|r| r.method.as_str() == "GET")
    );
}

#[tokio::test]
async fn compact_block_has_one_copy_of_instructions_and_an_optional_table() {
    let (_server, router) = fixture(json!([])).await;
    let mut args = plan();
    args["sessions"][0]["steps_text"] = json!("Unique instruction for review");
    let brief = router
        .route("plan_training", args.clone(), Some("i111"))
        .await
        .unwrap();
    let rendered = serde_json::to_string(&brief).unwrap();
    assert_eq!(rendered.matches("Unique instruction for review").count(), 1);
    args["include_table"] = json!(true);
    let full = router
        .route("plan_training", args, Some("i111"))
        .await
        .unwrap();
    assert_eq!(
        full.metadata.extra["changes"],
        brief.metadata.extra["changes"]
    );
    assert_eq!(full.metadata.extra["facts"], brief.metadata.extra["facts"]);
    assert!(serde_json::to_string(&full).unwrap().len() > rendered.len());
}

#[tokio::test]
async fn empty_saved_guide_cannot_verify_a_duration_only_session() {
    let (api, router) = fixture(json!([])).await;
    let mut args = plan();
    args["sessions"] = json!([args["sessions"][1]]);
    let preview = router
        .route("plan_training", args, Some("i111"))
        .await
        .unwrap();
    let mut saved = preview.metadata.extra["changes"][0].clone();
    assert_eq!(saved["description"], "- 5400s");
    saved["id"] = json!(88);
    Mock::given(method("POST"))
        .and(path("/api/v1/athlete/i111/events/bulk"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([saved])))
        .expect(1)
        .mount(&api)
        .await;
    saved["workout_doc"] = json!({"steps":[]});
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/i111/events/88"))
        .respond_with(ResponseTemplate::new(200).set_body_json(saved))
        .expect(1)
        .mount(&api)
        .await;
    let result = router
        .route(
            "plan_training",
            preview.metadata.extra["apply"].clone(),
            Some("i111"),
        )
        .await
        .unwrap();
    let meta = &result.metadata.extra;
    assert_eq!(meta["status"], "unverified");
    assert_eq!(
        meta["mismatches"][0]["fields"],
        json!(["workout_doc.steps"])
    );
    assert_eq!(
        meta["events"][0]["parsed_workout_steps"]["comparison"],
        "mismatch"
    );
}

#[tokio::test]
async fn readback_compares_order_duration_and_ftp_instead_of_trusting_saved_text() {
    for (pct, duration, result) in [
        (95, 180, "matched"),
        (85, 180, "mismatch"),
        (95, 150, "mismatch"),
        (95, 0, "unknown"),
    ] {
        let (api, router) = fixture(json!([])).await;
        let mut args = plan();
        args["sessions"].as_array_mut().unwrap().truncate(1);
        args["sessions"][0]["steps_text"] = json!("2x\n- 3m 95% FTP\n- 2m 50% FTP");
        args["sessions"][0]["duration_s"] = json!(600);
        let preview = router
            .route("plan_training", args, Some("i111"))
            .await
            .unwrap();
        let mut saved = preview.metadata.extra["changes"][0].clone();
        saved["id"] = json!(88);
        Mock::given(method("POST"))
            .and(path("/api/v1/athlete/i111/events/bulk"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!([saved])))
            .expect(1)
            .mount(&api)
            .await;
        if duration != 0 {
            saved["workout_doc"] = json!({"steps":[{"reps":2,"steps":[{"duration":duration,"power":{"units":"%ftp","value":pct}},{"duration":120,"power":{"units":"%ftp","value":50}}]}]});
        }
        Mock::given(method("GET"))
            .and(path("/api/v1/athlete/i111/events/88"))
            .respond_with(ResponseTemplate::new(200).set_body_json(saved))
            .expect(1)
            .mount(&api)
            .await;
        let accepted = router
            .route(
                "plan_training",
                preview.metadata.extra["apply"].clone(),
                Some("i111"),
            )
            .await
            .unwrap();
        let meta = accepted.metadata.extra;
        assert_eq!(
            meta["events"][0]["parsed_workout_steps"]["comparison"],
            result
        );
        assert_eq!(meta["status"] == "verified", result != "mismatch");
        assert_eq!(
            meta["mismatches"].as_array().unwrap().is_empty(),
            result != "mismatch"
        );
    }
}

#[tokio::test]
async fn single_session_preview_can_derive_its_day_without_guessing_block_boundaries() {
    let (_api, router) = fixture(json!([])).await;
    let mut args = plan();
    args["sessions"].as_array_mut().unwrap().truncate(1);
    let explicit = router
        .route(
            "plan_training",
            {
                let mut dated = args.clone();
                dated["period_start"] = json!("2027-02-02");
                dated["period_end"] = json!("2027-02-02");
                dated
            },
            Some("i111"),
        )
        .await
        .unwrap();
    args.as_object_mut().unwrap().remove("period_start");
    args.as_object_mut().unwrap().remove("period_end");
    let inferred = router
        .route("plan_training", args.clone(), Some("i111"))
        .await
        .unwrap();
    assert_eq!(
        explicit.metadata.extra["changes"],
        inferred.metadata.extra["changes"]
    );
    assert_eq!(
        explicit.metadata.extra["facts"],
        inferred.metadata.extra["facts"]
    );
    args["sessions"] = plan()["sessions"].clone();
    assert!(
        router
            .route("plan_training", args, Some("i111"))
            .await
            .is_err()
    );
}

#[test]
fn untimed_distance_repeats_end_before_the_timed_cooldown() {
    use intervals_icu_mcp::domains::workout_validator::sum_step_durations_with_repeats;
    assert_eq!(
        sum_step_durations_with_repeats("4x\n- 400mtr Z2\n\n- 10m Z1"),
        600
    );
}

#[test]
fn extreme_workout_seconds_cannot_wrap_to_a_shorter_ride() {
    use intervals_icu_mcp::domains::workout_validator::sum_step_durations_with_repeats;
    assert_eq!(
        sum_step_durations_with_repeats("4294967295x\n- 2s 90% FTP"),
        u32::MAX
    );
    assert_eq!(
        sum_step_durations_with_repeats("- 4294967295h 80% FTP"),
        u32::MAX
    );
}
