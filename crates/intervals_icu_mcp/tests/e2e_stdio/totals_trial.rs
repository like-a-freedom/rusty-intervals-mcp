use super::*;
use intervals_icu_mcp::dynamic::{DynamicRegistry, dispatch_operation, parse_openapi_spec};
use rmcp::model::JsonObject;
use serde_json::Value;
use wiremock::matchers::query_param;

const START: &str = "2026-09-27";
const END: &str = "2026-10-04";
const ATHLETE: &str = "i111";
const ACTIVITY_FIELDS: &str = "distance,moving_time,future_activity_field";
const WELLNESS_FIELDS: &str = "sleepSecs,restingHR,future_wellness_field";
const PROJECTION: [&str; 6] = [
    "id",
    "type",
    "start_date_local",
    "moving_time",
    "distance",
    "icu_ignore_time",
];

fn in_window(row: &Value, date_field: &str, oldest: &str, newest: &str) -> bool {
    let date = row[date_field].as_str().unwrap().split('T').next().unwrap();
    (oldest..=newest).contains(&date)
}

fn numeric_values(rows: &[Value], field: &str) -> (usize, f64) {
    let values: Vec<_> = rows.iter().filter_map(|row| row[field].as_f64()).collect();
    (values.len(), values.iter().sum())
}

fn assert_wellness(totals: &Value, daily: &[Value]) {
    let (sleep_count, sleep_total) = numeric_values(daily, "sleepSecs");
    let (hr_count, hr_sum) = numeric_values(daily, "restingHR");
    assert_eq!(totals["sleepSecs"]["count"], sleep_count);
    assert_eq!(totals["sleepSecs"]["total"].as_f64(), Some(sleep_total));
    assert_eq!(totals["restingHR"]["count"], hr_count);
    assert!(
        (totals["restingHR"]["avg"].as_f64().unwrap() - hr_sum / hr_count as f64).abs() < 1e-10
    );
}

fn summary_cell<'a>(report: &'a Value, label: &str) -> &'a str {
    report["content"][1]["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row[0] == label)
        .unwrap()[1]
        .as_str()
        .unwrap()
}

async fn candidate_read(
    upstream: &MockServer,
    registry: &DynamicRegistry,
    operation: &str,
    args: JsonObject,
) -> Value {
    let result = dispatch_operation(
        &reqwest::Client::new(),
        &upstream.uri(),
        ATHLETE,
        "test-key",
        registry.operation(operation).unwrap(),
        Some(&args),
    )
    .await
    .unwrap();
    assert_ne!(result.is_error, Some(true), "{result:?}");
    result.structured_content.unwrap()
}

#[tokio::test]
async fn historical_totals_trial_compares_identical_windows_without_changing_mcp() {
    let fixture: Value =
        serde_json::from_str(include_str!("../fixtures/intervals-icu-totals-trial.json")).unwrap();
    let upstream = MockServer::start().await;
    let state = tempfile::tempdir().unwrap();
    let activities = fixture["activities"].as_array().unwrap();
    let wellness = fixture["wellness"].as_array().unwrap();

    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/i111/activities"))
        .and(|r: &wiremock::Request| !r.url.query_pairs().any(|(key, _)| key == "fields"))
        .respond_with(ResponseTemplate::new(200).set_body_json(activities))
        .mount(&upstream)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/i111/events"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(&upstream)
        .await;
    for detail in activities {
        Mock::given(method("GET"))
            .and(path(format!(
                "/api/v1/activity/{}",
                detail["id"].as_str().unwrap()
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(detail))
            .mount(&upstream)
            .await;
    }
    for day in wellness {
        Mock::given(method("GET"))
            .and(path(format!(
                "/api/v1/athlete/i111/wellness/{}",
                day["id"].as_str().unwrap()
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(day))
            .mount(&upstream)
            .await;
    }

    let transport = TokioChildProcess::new(stdio_command(
        &state.path().join("mcp.sqlite3"),
        &upstream.uri(),
        ATHLETE,
    ))
    .unwrap();
    let service = ().serve(transport).await.unwrap();
    let period = |start: &str, end: &str| {
        let args = json!({
            "target_type": "period", "period_start":start,"period_end":end,"analysis_type":"summary"
        });
        service.call_tool(
            CallToolRequestParams::new("analyze_training")
                .with_arguments(args.as_object().unwrap().clone()),
        )
    };

    let report = period(START, END)
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(report["metadata"]["total_count"], 6);
    assert_eq!(summary_cell(&report, "Total Time"), "3:00:00");
    assert_eq!(summary_cell(&report, "Distance"), "40.0 km");
    let requests = upstream.received_requests().await.unwrap();
    // Count just source requests whose list/detail work the candidate might replace.
    // Calendar, fitness, previous-period metrics and date-specific wellness are not substitutes.
    let baseline_bodies: Vec<_> = requests
        .iter()
        .filter_map(|request| {
            let route = request.url.path();
            if route == "/api/v1/athlete/i111/activities" {
                return Some(&fixture["activities"]);
            }
            let id = route.strip_prefix("/api/v1/activity/")?;
            activities
                .iter()
                .find(|row| row["id"] == id && in_window(row, "start_date_local", START, END))
        })
        .collect();
    assert_eq!(baseline_bodies.len(), 7);

    for (from, to, count, time, distance) in [
        (START, START, 1, "20:00", "4.0 km"),
        ("2026-09-28", END, 5, "2:40:00", "36.0 km"),
        (START, "2026-09-30", 3, "1:50:00", "24.0 km"),
        ("2026-10-01", END, 3, "1:10:00", "16.0 km"),
    ] {
        let report = period(from, to).await.unwrap().structured_content.unwrap();
        assert_eq!(report["metadata"]["total_count"], count);
        assert_eq!(summary_cell(&report, "Total Time"), time);
        assert_eq!(summary_cell(&report, "Distance"), distance);
    }
    assert!(
        upstream
            .received_requests()
            .await
            .unwrap()
            .iter()
            .all(|request| request.method == wiremock::http::Method::GET
                && !request.url.path().ends_with("/totals"))
    );
    service.cancel().await.unwrap();

    let openapi = serde_json::from_str(include_str!(
        "../fixtures/intervals-icu-workout-openapi-2026-12-10.json"
    ))
    .unwrap();
    let registry = parse_openapi_spec(&openapi, &Default::default(), &Default::default()).unwrap();
    let day_scoped: Vec<_> = activities
        .iter()
        .filter(|row| in_window(row, "start_date_local", START, END))
        .cloned()
        .collect();
    let projection: Vec<Value> = day_scoped
        .iter()
        .map(|row| {
            Value::Object(
                PROJECTION
                    .into_iter()
                    .map(|key| (key.into(), row[key].clone()))
                    .collect(),
            )
        })
        .collect();
    let oldest_activity = format!("{START}T00:00:00");
    let newest_activity = format!("{END}T23:59:59.999");
    let fields = PROJECTION.join(",");
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/i111/activities"))
        .and(query_param("oldest", oldest_activity.as_str()))
        .and(query_param("newest", newest_activity.as_str()))
        .and(query_param("fields", fields.as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(&projection))
        .expect(1)
        .mount(&upstream)
        .await;
    let projected = candidate_read(
        &upstream,
        &registry,
        "listActivities",
        JsonObject::from_iter([
            ("oldest".into(), json!(oldest_activity)),
            ("newest".into(), json!(newest_activity)),
            ("fields".into(), json!(fields)),
        ]),
    )
    .await;
    let projected_rows = projected.as_array().unwrap();
    assert_eq!(projected_rows.len(), 6);
    assert_eq!(numeric_values(projected_rows, "distance"), (5, 40000.0));
    assert_eq!(numeric_values(projected_rows, "moving_time"), (5, 10800.0));

    let bounded_wellness: Vec<_> = wellness
        .iter()
        .filter(|row| in_window(row, "id", START, END))
        .cloned()
        .collect();
    Mock::given(method("GET"))
        .and(path("/api/v1/athlete/i111/wellness"))
        .and(query_param("oldest", START))
        .and(query_param("newest", END))
        .respond_with(ResponseTemplate::new(200).set_body_json(&bounded_wellness))
        .expect(1)
        .mount(&upstream)
        .await;
    let raw: Vec<Value> = reqwest::Client::new()
        .get(format!("{}/api/v1/athlete/i111/wellness", upstream.uri()))
        .query(&[("oldest", START), ("newest", END)])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();

    for (group, sport, expected_rows) in [
        (
            "week",
            None,
            [("2026-09-21", 4000, 1200), ("2026-09-28", 30000, 7200)].as_slice(),
        ),
        (
            "month",
            None,
            [("2026-09-01", 24000, 6600), ("2026-10-01", 10000, 1800)].as_slice(),
        ),
        ("all", Some("Run"), [("2026-09-27", 14000, 4800)].as_slice()),
    ] {
        let mut matcher = Mock::given(method("GET"))
            .and(path("/api/v1/athlete/i111/totals"))
            .and(query_param("oldest", START))
            .and(query_param("newest", END))
            .and(query_param("activityFields", ACTIVITY_FIELDS))
            .and(query_param("wellnessFields", WELLNESS_FIELDS))
            .and(query_param("groupBy", group));
        let mut args = JsonObject::from_iter([
            ("oldest".into(), json!(START)),
            ("newest".into(), json!(END)),
            ("activityFields".into(), json!(ACTIVITY_FIELDS)),
            ("wellnessFields".into(), json!(WELLNESS_FIELDS)),
            ("groupBy".into(), json!(group)),
        ]);
        if let Some(sport) = sport {
            matcher = matcher.and(query_param("type", sport));
            args.insert("type".into(), json!(sport));
        }
        let fixture_key = if sport.is_some() { "run" } else { group };
        let _mount = matcher
            .respond_with(ResponseTemplate::new(200).set_body_json(&fixture[fixture_key]))
            .expect(1)
            .mount_as_scoped(&upstream)
            .await;
        let totals = candidate_read(&upstream, &registry, "getAthleteTotals", args).await;
        assert_eq!(
            totals["unknownActivityFields"],
            json!(["future_activity_field"])
        );
        assert_eq!(
            totals["unknownWellnessFields"],
            json!(["future_wellness_field"])
        );
        let rows = totals["rows"].as_array().unwrap();
        assert_eq!(rows.len(), expected_rows.len());
        for (index, (row, &(date, distance, time))) in rows.iter().zip(expected_rows).enumerate() {
            assert_eq!(row["date"], date);
            assert_eq!(row["activity"]["distance"]["total"], distance);
            assert_eq!(row["activity"]["moving_time"]["total"], time);
            let next_bucket = expected_rows.get(index + 1).map(|row| row.0);
            let days: Vec<_> = raw
                .iter()
                .filter(|r| {
                    let day = r["id"].as_str().unwrap();
                    day >= date && next_bucket.is_none_or(|next| day < next)
                })
                .cloned()
                .collect();
            assert_wellness(&row["wellness"], &days);
        }
        let overall = &totals["totals"];
        assert_wellness(&overall["wellness"], &raw);
        let included_values: Vec<_> = projected_rows
            .iter()
            .filter(|row| row["icu_ignore_time"] == false)
            .filter(|row| {
                sport.is_none_or(|sport| row["type"] == sport || row["type"] == "VirtualRun")
            })
            .cloned()
            .collect();
        for field in ["distance", "moving_time"] {
            let (count, total) = numeric_values(&included_values, field);
            assert_eq!(overall["activity"][field]["count"], count);
            assert_eq!(overall["activity"][field]["total"].as_f64(), Some(total));
        }
        if sport.is_some() {
            assert_eq!(overall["activities"], 5);
            assert_eq!(
                projected_rows.iter().filter(|r| r["type"] == "Run").count(),
                4
            );
        } else {
            assert_eq!(overall["activities"], report["metadata"]["total_count"]);
            assert_eq!(overall["activity"]["distance"]["total"], 34000);
            assert_eq!(overall["activity"]["moving_time"]["total"], 8400);
            assert_eq!(overall["activity"]["distance"]["count"], 4);
            assert_eq!(overall["activity"]["moving_time"]["count"], 4);
        }
    }

    let bytes = |data: &Value| serde_json::to_vec(data).unwrap().len();
    let baseline_bytes: usize = baseline_bodies.iter().map(|body| bytes(body)).sum();
    let projected_bytes = bytes(&projected);
    assert!(projected_bytes < baseline_bytes);
    eprintln!(
        "Synthetic activity-list/detail baseline: {} reads, {baseline_bytes} JSON bytes. \
         Projection: 1 read, {projected_bytes} bytes. \
         Totals: 1 read, {} weekly / {} monthly bytes (including wellness/unknown-field metadata).",
        baseline_bodies.len(),
        bytes(&fixture["week"]),
        bytes(&fixture["month"]),
    );
}
