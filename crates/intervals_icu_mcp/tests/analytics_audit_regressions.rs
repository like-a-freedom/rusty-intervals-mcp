#![cfg(feature = "test-support")]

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
