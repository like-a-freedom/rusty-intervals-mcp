#![cfg(feature = "test-support")]

use intervals_icu_mcp::intents::handlers::AnalyzeRaceHandler;

use std::sync::Arc;

use intervals_icu_client::ActivitySummary;
use intervals_icu_mcp::intents::handlers::{
    AnalyzeTrainingHandler, AssessRecoveryHandler, ComparePeriodsHandler, TrackProgressHandler,
};
use intervals_icu_mcp::intents::{ContentBlock, IntentHandler, IntentOutput};
use intervals_icu_mcp::test_support::mock::MockIntervalsClient;
use serde_json::json;

fn text(output: &IntentOutput) -> String {
    output
        .content
        .iter()
        .map(|block| match block {
            ContentBlock::Markdown { markdown } => markdown.clone(),
            ContentBlock::Text { text } => text.clone(),
            ContentBlock::Table { headers, rows } => format!("{headers:?}{rows:?}"),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[tokio::test]
async fn single_interval_facts_preserve_identity_source_and_unknown_elapsed_bounds() {
    let client = MockIntervalsClient::with_activity(
        "selected",
        &MockIntervalsClient::relative_date(-1),
        "Intervals",
    )
    .with_activity_detail(
        "selected",
        json!({"id":"selected","type":"Run","moving_time":600}),
    )
    .with_intervals(json!([{"type":"WORK","start_index":10,"end_index":20,"moving_time":60}]));
    let output = AnalyzeTrainingHandler::new()
        .execute(
            json!({"target_type":"single","activity_id":"selected","analysis_type":"intervals"}),
            Arc::new(client),
            None,
        )
        .await
        .unwrap();
    let facts = &output.metadata.extra["facts"];
    assert_eq!(facts["activity_id"], "selected");
    assert_eq!(facts["segments"][0]["source"], "intervals_icu");
    assert_eq!(facts["segments"][0]["start_index"], 10);
    assert!(facts["segments"][0]["start_s"].is_null());
}

#[tokio::test]
async fn race_review_uses_the_selected_recording_and_separates_future_scenarios() {
    let day = MockIntervalsClient::relative_date(-1);
    let client = MockIntervalsClient::builder()
        .with_activities(vec![
            ActivitySummary {
                id: "first".into(),
                name: Some("First race".into()),
                start_date_local: day.clone(),
                ..Default::default()
            },
            ActivitySummary {
                id: "selected".into(),
                name: Some("Second race".into()),
                start_date_local: day.clone(),
                ..Default::default()
            },
        ])
        .with_activity_detail(
            "selected",
            json!({"id":"selected","type":"Run","start_date_local":day,"moving_time":3600}),
        );
    let output = AnalyzeRaceHandler::new()
        .execute(
            json!({"activity_id":"selected","compare_to_planned":false}),
            Arc::new(client),
            None,
        )
        .await
        .unwrap();
    assert_eq!(output.metadata.extra["facts"]["activity_id"], "selected");
    assert_eq!(
        output.metadata.extra["facts"]["future_readiness"]["status"],
        "not_predicted"
    );
    assert!(text(&output).contains("Second race"));
    assert!(!text(&output).contains("First race"));
}

#[tokio::test]
async fn comparison_filters_recorded_sport_instead_of_guessing_from_session_names() {
    let mut client = MockIntervalsClient::builder();
    let mut activities = Vec::new();
    for (period, age, seconds) in [("earlier", 20, 1800), ("later", 2, 3600)] {
        for sport in ["Run", "Ride"] {
            let id = format!("{period}-{sport}");
            let moving = if sport == "Run" { seconds } else { 10000 };
            activities.push(ActivitySummary {
                id: id.clone(),
                name: Some("Session".into()),
                start_date_local: MockIntervalsClient::relative_date(-age),
                moving_time: Some(moving),
                ..Default::default()
            });
            client = client.with_activity_detail(&id, json!({"type":sport,"moving_time":moving}));
        }
    }
    let output = ComparePeriodsHandler::new().execute(json!({
        "period_a_start":MockIntervalsClient::relative_date(-7),"period_a_end":MockIntervalsClient::relative_date(-1),
        "period_b_start":MockIntervalsClient::relative_date(-28),"period_b_end":MockIntervalsClient::relative_date(-14),"sport":"Run"
    }),Arc::new(client.with_activities(activities)),None).await.unwrap();
    let facts = &output.metadata.extra["facts"];
    assert_eq!(facts["earlier"]["recorded"]["sessions"], 1);
    assert_eq!(facts["later"]["recorded"]["moving_seconds"], 3600);
    assert_eq!(facts["later"]["by_sport_week"][0]["sport"], "Run");
}

#[tokio::test]
async fn comparison_does_not_render_unknown_training_load_as_zero() {
    let client = MockIntervalsClient::builder()
        .with_activities(vec![ActivitySummary {
            id: "without-load".into(),
            start_date_local: MockIntervalsClient::relative_date(-2),
            moving_time: Some(1800),
            ..Default::default()
        }])
        .with_activity_detail("without-load", json!({"type":"Run","moving_time":1800}));
    let output = ComparePeriodsHandler::new().execute(json!({
        "period_a_start":MockIntervalsClient::relative_date(-7),"period_a_end":MockIntervalsClient::relative_date(-1),
        "period_b_start":MockIntervalsClient::relative_date(-28),"period_b_end":MockIntervalsClient::relative_date(-14),"metrics":["tss","intensity"]
    }),Arc::new(client),None).await.unwrap();
    let rows = output
        .content
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Table { rows, .. } => Some(rows),
            _ => None,
        })
        .flatten()
        .filter(|row| row[0] == "TSS")
        .collect::<Vec<_>>();
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|row| row[1] == "n/a"), "{}", text(&output));
    assert_eq!(
        output.metadata.extra["facts"]["later"]["load_coverage"]["observed"],
        0
    );
    assert!(output.metadata.extra["facts"]["later"]["by_sport_week"][0]["load"].is_null());
}

#[tokio::test]
async fn empty_coach_review_keeps_machine_readable_zero_recordings_and_unknowns() {
    let output = AnalyzeTrainingHandler::new().execute(json!({"target_type":"period",
        "period_start":MockIntervalsClient::relative_date(-7),"period_end":MockIntervalsClient::relative_date(7),
        "analysis_type":"coach_review"}),Arc::new(MockIntervalsClient::builder()),None).await.unwrap();
    assert_eq!(output.metadata.extra["facts"]["recorded"]["sessions"], 0);
    assert!(
        output.metadata.extra["facts"]["unknowns"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
    );
    assert_eq!(output.metadata.extra["writes"], 0);
}

#[tokio::test]
async fn calendar_rate_limit_does_not_trigger_a_second_wider_calendar_read() {
    use intervals_icu_client::http_client::ReqwestIntervalsClient;
    use secrecy::SecretString;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/i111/activities"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/i111/events"))
        .respond_with(ResponseTemplate::new(429).set_body_string("rate limited"))
        .mount(&server)
        .await;
    let client =
        ReqwestIntervalsClient::new(&server.uri(), "i111", SecretString::new("synthetic".into()))
            .unwrap();
    let output=AnalyzeTrainingHandler::new().execute(json!({"target_type":"period","period_start":"2026-12-01","period_end":"2026-12-07","analysis_type":"summary"}),Arc::new(client),None).await.unwrap();
    assert!(
        output.metadata.extra["facts"]["unknowns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|value| value == "calendar_coverage")
    );
    let requests = server.received_requests().await.unwrap();
    assert!(
        requests
            .iter()
            .filter(|r| r.url.path().ends_with("/events"))
            .all(|r| r
                .url
                .query_pairs()
                .any(|(key, value)| key == "newest" && value == "2026-12-07")),
        "{requests:?}"
    );
}

#[tokio::test]
async fn explicit_summary_etvs_fetches_required_measurements_and_retains_partial_coverage() {
    let day = MockIntervalsClient::relative_date(-2);
    let client = MockIntervalsClient::builder()
        .with_activities(vec![
            ActivitySummary {
                id: "zoned".into(),
                start_date_local: day.clone(),
                moving_time: Some(1800),
                ..Default::default()
            },
            ActivitySummary {
                id: "unzoned".into(),
                start_date_local: day.clone(),
                moving_time: Some(1800),
                ..Default::default()
            },
        ])
        .with_activity_detail(
            "zoned",
            json!({"moving_time":1800,"icu_zone_times":[{"id":"Z1","secs":1800}]}),
        )
        .with_activity_detail("unzoned", json!({"moving_time":1800}));
    let output = AnalyzeTrainingHandler::new()
        .execute(
            json!({"target_type":"period","period_start":day,"period_end":day,
        "analysis_type":"summary","metrics":["etvs"]}),
            Arc::new(client),
            None,
        )
        .await
        .unwrap();
    assert!(
        text(&output).contains("30.0 weighted min"),
        "{}",
        text(&output)
    );
    assert!(text(&output).contains("Coverage: 50.0% (1/2 activities)"));
}

#[tokio::test]
async fn recorded_link_counts_once_and_unplanned_recording_does_not_close_another_session() {
    let day = MockIntervalsClient::relative_date(-2);
    let client = MockIntervalsClient::builder()
        .with_activities(vec![ActivitySummary {
            id: "recorded-1".into(), name: Some("Ride".into()),
            start_date_local: format!("{day}T08:00:00"), moving_time: Some(3600),
            ..Default::default()
        }, ActivitySummary {
            id: "walk".into(), name: Some("Walk".into()),
            start_date_local: format!("{day}T15:00:00"), moving_time: Some(600),
            ..Default::default()
        }])
        .with_activity_detail("recorded-1", json!({"moving_time":3600,"type":"Ride","paired_event_id":4100}))
        .with_activity_detail("walk", json!({"moving_time":600,"type":"Walk"}))
        .with_events(serde_json::from_value(json!([
            {"id":4100,"start_date_local":format!("{day}T08:00:00"),"name":"Ride","category":"WORKOUT","type":"Ride","moving_time":3600},
            {"id":4101,"start_date_local":format!("{day}T12:00:00"),"name":"Intervals","category":"WORKOUT","type":"Run","moving_time":1800}
        ])).unwrap());
    let output = AnalyzeTrainingHandler::new().execute(json!({
        "target_type":"period", "period_start":day,"period_end":day,"analysis_type":"detailed"
    }), Arc::new(client), None).await.unwrap();
    let facts = &output.metadata.extra["facts"];
    assert_eq!(
        facts["recorded"]["moving_seconds"],
        4200,
        "{}",
        text(&output)
    );
    assert_eq!(facts["adherence"]["due"], 2);
    assert_eq!(facts["adherence"]["linked"], 1);
    assert_eq!(facts["adherence"]["ratio"], 0.5);
}

#[tokio::test]
async fn future_calendar_workouts_are_not_recorded_sessions() {
    let output = AnalyzeTrainingHandler::new()
        .execute(
            json!({
                "target_type": "period",
                "period_start": MockIntervalsClient::relative_date(1),
                "period_end": MockIntervalsClient::relative_date(2),
                "analysis_type": "detailed"
            }),
            Arc::new(MockIntervalsClient::with_future_workouts_only()),
            None,
        )
        .await
        .unwrap();
    assert_eq!(output.metadata.total_count, Some(0), "{}", text(&output));
    assert!(text(&output).contains("Recovery Run Z1"));
}

#[tokio::test]
async fn period_intensity_is_time_weighted_and_independent_of_session_order() {
    let day = MockIntervalsClient::relative_date(-2);
    for (easy_id, hard_id) in [("a", "b"), ("b", "a")] {
        let client = MockIntervalsClient::builder()
            .with_activities(vec![
                ActivitySummary {
                    id: easy_id.into(),
                    start_date_local: format!("{day}T08:00:00"),
                    ..Default::default()
                },
                ActivitySummary {
                    id: hard_id.into(),
                    start_date_local: format!("{day}T16:00:00"),
                    ..Default::default()
                },
            ])
            .with_activity_detail(
                easy_id,
                json!({"type":"Run","moving_time":7200,"icu_zone_times":[{"id":"Z1","secs":7200}]}),
            )
            .with_activity_detail(
                hard_id,
                json!({"type":"Run","moving_time":600,"icu_zone_times":[{"id":"Z5","secs":600}]}),
            );
        let output = AnalyzeTrainingHandler::new().execute(json!({
            "target_type":"period","period_start":day,"period_end":day,"analysis_type":"detailed"
        }), Arc::new(client), None).await.unwrap();
        let rendered = text(&output);
        assert!(
            rendered.contains("Z1: 92.3%  Z2: 0.0%  Z3: 7.7%"),
            "{rendered}"
        );
    }
}

#[tokio::test]
async fn missing_recovery_observations_never_authorize_a_key_workout() {
    let output = AssessRecoveryHandler::new()
        .execute(
            json!({"for_activity":"intensity"}),
            Arc::new(
                MockIntervalsClient::builder()
                    .with_wellness(json!([]))
                    .with_fitness_summary(json!({})),
            ),
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        output.metadata.extra["facts"]["status"],
        "insufficient_data",
        "{}",
        text(&output)
    );
    let rendered = text(&output);
    for unsupported in [
        "Ready for key workout",
        "Risk: Low",
        "Load Accepting",
        "Green light",
    ] {
        assert!(!rendered.contains(unsupported), "{rendered}");
    }
    assert!(
        !output
            .next_actions
            .iter()
            .any(|a| a.starts_with("Proceed with"))
    );
}

#[tokio::test]
async fn stable_ctl_with_unknown_load_and_zones_does_not_recommend_increasing_volume() {
    let wellness = (0..84)
        .rev()
        .map(|age| {
            json!({
                "id":MockIntervalsClient::relative_date(-age), "ctl":50.0
            })
        })
        .collect::<Vec<_>>();
    let output = TrackProgressHandler::new()
        .execute(
            json!({"period_weeks":12}),
            Arc::new(MockIntervalsClient::builder().with_wellness(json!(wellness))),
            None,
        )
        .await
        .unwrap();
    assert!(
        !output
            .suggestions
            .iter()
            .any(|s| s.contains("Increase weekly volume")),
        "{}",
        text(&output)
    );
    assert!(!text(&output).contains("Volume (55%)"));
    assert!(text(&output).contains("load coverage") || text(&output).contains("Load coverage"));
}

#[tokio::test]
async fn old_sparse_wellness_is_not_presented_as_current_sleep() {
    let wellness = (0..7).map(|i| json!({
        "id":MockIntervalsClient::relative_date(-8-i*5), "sleep_hours":8.0,"hrv":60.0,"restingHR":50.0
    })).collect::<Vec<_>>();
    let output = AssessRecoveryHandler::new()
        .execute(
            json!({"for_activity":"intensity"}),
            Arc::new(
                MockIntervalsClient::builder()
                    .with_wellness(json!(wellness))
                    .with_fitness_summary(json!({"form":10.0})),
            ),
            None,
        )
        .await
        .unwrap();
    let facts = &output.metadata.extra["facts"];
    assert!(facts["evidence"]["sleep_hours"].is_null(), "{facts}");
    assert_eq!(facts["status"], "insufficient_data");
    assert_eq!(facts["wellness_coverage"]["observed_days"], 0);
    assert_eq!(
        facts["wellness_coverage"]["latest_observed_date"],
        MockIntervalsClient::relative_date(-8)
    );
}

#[tokio::test]
async fn comparison_does_not_count_future_obligations_as_completed_work() {
    let output = ComparePeriodsHandler::new()
        .execute(
            json!({
                "period_a_start":MockIntervalsClient::relative_date(1),
                "period_a_end":MockIntervalsClient::relative_date(2),
                "period_b_start":MockIntervalsClient::relative_date(-7),
                "period_b_end":MockIntervalsClient::relative_date(-1)
            }),
            Arc::new(MockIntervalsClient::with_future_workouts_only()),
            None,
        )
        .await
        .unwrap();
    let facts = &output.metadata.extra["facts"]["later"];
    assert_eq!(facts["recorded"]["sessions"], 0);
    assert_eq!(facts["adherence"]["due"], 0);
    assert!(facts["adherence"]["ratio"].is_null());
}

#[tokio::test]
async fn weekly_progress_intensity_uses_observed_seconds() {
    let mut activities = Vec::new();
    let mut client = MockIntervalsClient::builder();
    let today = chrono::Utc::now().date_naive();
    let monday = today
        - chrono::Duration::days(i64::from(
            chrono::Datelike::weekday(&today).num_days_from_monday(),
        ));
    for week in 0..8 {
        for (kind, seconds, zone) in [("easy", 7200, "Z1"), ("hard", 600, "Z5")] {
            let id = format!("{week}-{kind}");
            let date = monday - chrono::Duration::weeks(week);
            activities.push(ActivitySummary {
                id: id.clone(),
                start_date_local: date.to_string(),
                ..Default::default()
            });
            client = client.with_activity_detail(&id,json!({"type":"Run","moving_time":seconds,"icu_zone_times":[{"id":zone,"secs":seconds}]}));
        }
    }
    let output = TrackProgressHandler::new()
        .execute(
            json!({"period_weeks":12}),
            Arc::new(client.with_activities(activities)),
            None,
        )
        .await
        .unwrap();
    assert!(
        text(&output).contains("Entropy recent 4w: 0.391"),
        "{}",
        text(&output)
    );
}

#[tokio::test]
async fn simple_summary_uses_bounded_projected_rows_without_detail_or_stream_reads() {
    use intervals_icu_client::http_client::ReqwestIntervalsClient;
    use secrecy::SecretString;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };
    let server = MockServer::start().await;
    Mock::given(method("GET")).and(path("/api/v1/athlete/i111/activities"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([
            {"id":"a","name":"Ride","type":"Ride","start_date_local":"2026-12-02T08:00:00","moving_time":3600,"distance":20000.0},
            {"id":"b","name":"Run","type":"Run","start_date_local":"2026-12-03T08:00:00","moving_time":600,"distance":2000.0},
            {"id":"ignored","type":"VirtualRun","start_date_local":"2026-12-03T10:00:00","moving_time":200,"distance":1000.0,"icu_ignore_time":true}
        ]))).mount(&server).await;
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/i111/events"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&server)
        .await;
    let client =
        ReqwestIntervalsClient::new(&server.uri(), "i111", SecretString::new("synthetic".into()))
            .unwrap();
    let output = AnalyzeTrainingHandler::new().execute(json!({"target_type":"period",
        "period_start":"2026-12-01","period_end":"2026-12-07","analysis_type":"summary","metrics":["time","distance"]
    }),Arc::new(client),None).await.unwrap();
    let requests = server.received_requests().await.unwrap();
    assert!(
        !requests
            .iter()
            .any(|r| r.url.path().starts_with("/api/v1/activity/")),
        "{requests:?}"
    );
    let list = requests
        .iter()
        .find(|r| r.url.path().ends_with("/activities"))
        .unwrap();
    assert!(
        list.url
            .query_pairs()
            .any(|(key, value)| key == "oldest" && value == "2026-12-01")
    );
    assert!(list.url.query_pairs().any(|(key, _)| key == "fields"));
    assert_eq!(
        output.metadata.extra["facts"]["recorded"]["moving_seconds"],
        4200
    );
    assert_eq!(
        output.metadata.extra["facts"]["recorded"]["distance_meters"],
        22000.0
    );
    assert!(text(&output).contains("1.2"), "{}", text(&output));
}

#[tokio::test]
async fn coach_review_returns_weekly_facts_and_named_unknowns_without_session_details() {
    let client = MockIntervalsClient::builder().with_activities(vec![ActivitySummary {
        id: "recorded".into(),
        start_date_local: MockIntervalsClient::relative_date(-1),
        moving_time: Some(3600),
        training_load: Some(50),
        ..Default::default()
    }]);
    let calls = client.activity_details_calls.clone();
    let output = AnalyzeTrainingHandler::new().execute(json!({"target_type":"period",
        "period_start":MockIntervalsClient::relative_date(-7),"period_end":MockIntervalsClient::relative_date(7),
        "analysis_type":"coach_review"}),Arc::new(client),None).await.unwrap();
    assert!(calls.lock().unwrap().is_empty());
    let facts = &output.metadata.extra["facts"];
    assert_eq!(facts["by_sport_week"][0]["moving_seconds"], 3600);
    assert_eq!(facts["load_coverage"]["observed"], 1);
    assert!(
        facts["unknowns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "training_goal")
    );
    assert_eq!(output.metadata.extra["writes"], 0);
}

#[tokio::test]
async fn high_frequency_progress_samples_all_eight_required_weeks() {
    let today = chrono::Utc::now().date_naive();
    let mut client = MockIntervalsClient::builder();
    let mut activities = Vec::new();
    for age in 0..84 {
        for session in 0..2 {
            let id = format!("a-{age}-{session}");
            activities.push(ActivitySummary {
                id: id.clone(),
                start_date_local: (today - chrono::Duration::days(age)).to_string(),
                training_load: Some(20),
                ..Default::default()
            });
            client = client.with_activity_detail(&id,json!({"type":"Ride","moving_time":1800,"icu_zone_times":[{"id":"Z1","secs":1800}]}));
        }
    }
    let calls = client.activity_details_calls.clone();
    let output = TrackProgressHandler::new()
        .execute(
            json!({"period_weeks":12}),
            Arc::new(client.with_activities(activities)),
            None,
        )
        .await
        .unwrap();
    assert!(
        text(&output).contains("TID Drift\n- Supported: true"),
        "{}",
        text(&output)
    );
    assert!(calls.lock().unwrap().len() <= 60);
    let coverage = output.metadata.extra["facts"]["tid_weeks"]
        .as_array()
        .unwrap();
    assert_eq!(coverage.len(), 8);
    assert!(
        coverage
            .iter()
            .all(|week| week["observed_sessions"].as_u64().unwrap() > 0)
    );
}

#[tokio::test]
async fn progress_reports_identified_comparable_efforts_without_claiming_causation() {
    let mut client = MockIntervalsClient::builder();
    let mut activities = Vec::new();
    for (id, age, watts) in [("reference", 60, 200.0), ("recent", 1, 210.0)] {
        activities.push(ActivitySummary {
            id: id.into(),
            name: Some("Steady endurance".into()),
            start_date_local: MockIntervalsClient::relative_date(-age),
            moving_time: Some(3600),
            training_load: Some(40),
            ..Default::default()
        });
        client = client.with_activity_detail(id,json!({"type":"Ride","moving_time":3600,"average_heartrate":140.0,"average_watts":watts,"icu_rpe":4}));
    }
    let output = TrackProgressHandler::new()
        .execute(
            json!({"period_weeks":12}),
            Arc::new(client.with_activities(activities)),
            None,
        )
        .await
        .unwrap();
    let evidence = &output.metadata.extra["facts"]["performance_evidence"];
    assert_eq!(evidence["status"], "observations");
    assert_eq!(evidence["pairs"][0]["earlier_id"], "reference");
    assert_eq!(evidence["pairs"][0]["later_id"], "recent");
    assert_eq!(evidence["pairs"][0]["change_pct"], 5.0);
    assert!(
        evidence["limitations"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
    );
}
