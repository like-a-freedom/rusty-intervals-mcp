use intervals_icu_mcp::dynamic::{DynamicRegistry, dispatch_operation, parse_openapi_spec};
use rmcp::ServiceExt;
use rmcp::model::CallToolRequestParams;
use rmcp::model::JsonObject;
use rmcp::transport::TokioChildProcess;
use serde_json::{Value, json};
use tokio::process::Command;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path, query_param},
};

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

fn json_bytes(body: &Value) -> usize {
    serde_json::to_vec(body).unwrap().len()
}

fn stdio_command(db: &std::path::Path, upstream: &MockServer) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_intervals_icu_mcp"));
    command
        .env("MCP_STATE_DB_PATH", db)
        .env("MCP_STATE_ENCRYPTION_KEY", "11".repeat(32))
        .env("INTERVALS_ICU_BASE_URL", upstream.uri())
        .env("INTERVALS_ICU_ATHLETE_ID", ATHLETE)
        .env("INTERVALS_ICU_API_KEY", "test-key")
        .env("MCP_TRANSPORT", "stdio")
        .env("RUST_LOG", "error")
        .env_remove("INTERVALS_ICU_OPENAPI_SPEC")
        .env_remove("INTERVALS_ICU_DYNAMIC_DISPATCH_ENABLED")
        .env_remove("MCP_TOKEN_REGISTRY_PATH");
    command
}

struct Baseline {
    recorded_count: u64,
    activity_reads: usize,
    activity_json_bytes: usize,
}

fn activity_response(request: &wiremock::Request, activities: &[Value]) -> Value {
    let params = request
        .url
        .query_pairs()
        .collect::<std::collections::HashMap<_, _>>();
    let oldest = params
        .get("oldest")
        .map(|v| v.get(..10).unwrap_or(v))
        .unwrap_or(START);
    let newest = params
        .get("newest")
        .map(|v| v.get(..10).unwrap_or(v))
        .unwrap_or(END);
    let fields = params
        .get("fields")
        .map(|v| v.split(',').collect::<std::collections::HashSet<_>>());
    json!(
        activities
            .iter()
            .filter(|row| in_window(row, "start_date_local", oldest, newest))
            .map(|row| {
                let mut row = row.clone();
                if let Some(fields) = &fields {
                    row.as_object_mut()
                        .unwrap()
                        .retain(|key, _| fields.contains(key.as_str()));
                }
                row
            })
            .collect::<Vec<_>>()
    )
}

async fn replay_current_summary(upstream: &MockServer, fixture: &Value) -> Baseline {
    let state = tempfile::tempdir().unwrap();
    let activities = fixture["activities"].as_array().unwrap();
    let wellness = fixture["wellness"].as_array().unwrap();
    let source_rows = activities.clone();
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/athlete/{ATHLETE}/activities")))
        .respond_with(move |request: &wiremock::Request| {
            ResponseTemplate::new(200).set_body_json(activity_response(request, &source_rows))
        })
        .with_priority(10)
        .mount(upstream)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/athlete/{ATHLETE}/events")))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!([])))
        .mount(upstream)
        .await;
    for detail in activities {
        Mock::given(method("GET"))
            .and(path(format!(
                "/api/v1/activity/{}",
                detail["id"].as_str().unwrap()
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(detail))
            .mount(upstream)
            .await;
    }
    for day in wellness {
        Mock::given(method("GET"))
            .and(path(format!(
                "/api/v1/athlete/{ATHLETE}/wellness/{}",
                day["id"].as_str().unwrap()
            )))
            .respond_with(ResponseTemplate::new(200).set_body_json(day))
            .mount(upstream)
            .await;
    }

    let transport =
        TokioChildProcess::new(stdio_command(&state.path().join("mcp.sqlite3"), upstream)).unwrap();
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
    assert_eq!(summary_cell(&report, "Total Time"), "2:20:00");
    assert_eq!(summary_cell(&report, "Distance"), "34.0 km");
    let requests = upstream.received_requests().await.unwrap();
    // Count just source requests whose list/detail work the candidate might replace.
    // Calendar, fitness, previous-period metrics and date-specific wellness are not substitutes.
    let baseline_bodies: Vec<_> = requests
        .iter()
        .filter_map(|request| {
            let route = request.url.path();
            if route == format!("/api/v1/athlete/{ATHLETE}/activities") {
                return Some(activity_response(request, activities));
            }
            let id = route.strip_prefix("/api/v1/activity/")?;
            activities
                .iter()
                .find(|row| row["id"] == id && in_window(row, "start_date_local", START, END))
                .cloned()
        })
        .collect();
    assert_eq!(baseline_bodies.len(), 1);

    for (from, to, count, time, distance) in [
        (START, START, 1, "20:00", "4.0 km"),
        ("2026-09-28", END, 5, "2:00:00", "30.0 km"),
        (START, "2026-09-30", 3, "1:50:00", "24.0 km"),
        ("2026-10-01", END, 3, "30:00", "10.0 km"),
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

    Baseline {
        recorded_count: report["metadata"]["total_count"].as_u64().unwrap(),
        activity_reads: baseline_bodies.len(),
        activity_json_bytes: baseline_bodies.iter().map(json_bytes).sum(),
    }
}

async fn read_projected_activities(
    upstream: &MockServer,
    registry: &DynamicRegistry,
    activities: &[Value],
) -> Value {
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
                    .filter_map(|key| {
                        row.get(key)
                            .filter(|value| !value.is_null())
                            .map(|value| (key.into(), value.clone()))
                    })
                    .collect(),
            )
        })
        .collect();
    let oldest_activity = format!("{START}T00:00:00");
    let newest_activity = format!("{END}T23:59:59.999");
    let fields = PROJECTION.join(",");
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/athlete/{ATHLETE}/activities")))
        .and(query_param("oldest", oldest_activity.as_str()))
        .and(query_param("newest", newest_activity.as_str()))
        .and(query_param("fields", fields.as_str()))
        .respond_with(ResponseTemplate::new(200).set_body_json(&projection))
        .expect(1)
        .mount(upstream)
        .await;
    let projected = candidate_read(
        upstream,
        registry,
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

    for (id, missing) in [("i102", "distance"), ("i105", "moving_time")] {
        let row = projected_rows.iter().find(|r| r["id"] == id).unwrap();
        assert!(row.get(missing).is_none());
    }
    projected
}

async fn read_daily_wellness(upstream: &MockServer, wellness: &[Value]) -> Vec<Value> {
    let bounded_wellness: Vec<_> = wellness
        .iter()
        .filter(|row| in_window(row, "id", START, END))
        .cloned()
        .collect();
    Mock::given(method("GET"))
        .and(path(format!("/api/v1/athlete/{ATHLETE}/wellness")))
        .and(query_param("oldest", START))
        .and(query_param("newest", END))
        .respond_with(ResponseTemplate::new(200).set_body_json(&bounded_wellness))
        .expect(1)
        .mount(upstream)
        .await;
    reqwest::Client::new()
        .get(format!(
            "{}/api/v1/athlete/{ATHLETE}/wellness",
            upstream.uri()
        ))
        .query(&[("oldest", START), ("newest", END)])
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

struct TotalsCase<'a> {
    fixture_key: &'a str,
    group: &'a str,
    sport: Option<&'a str>,
    bucket_starts: &'a [&'a str],
}

async fn compare_totals(
    upstream: &MockServer,
    registry: &DynamicRegistry,
    payload: &Value,
    case: &TotalsCase<'_>,
    projected: &[Value],
    daily_wellness: &[Value],
    current_recorded_count: u64,
) -> usize {
    let TotalsCase {
        group,
        sport,
        bucket_starts,
        ..
    } = *case;
    let mut matcher = Mock::given(method("GET"))
        .and(path(format!("/api/v1/athlete/{ATHLETE}/totals")))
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
    let _mount = matcher
        .respond_with(ResponseTemplate::new(200).set_body_json(payload))
        .expect(1)
        .mount_as_scoped(upstream)
        .await;
    let totals = candidate_read(upstream, registry, "getAthleteTotals", args).await;
    assert_eq!(
        totals["unknownActivityFields"],
        json!(["future_activity_field"])
    );
    assert_eq!(
        totals["unknownWellnessFields"],
        json!(["future_wellness_field"])
    );
    let selected: Vec<_> = projected
        .iter()
        .filter(|row| sport.is_none_or(|sport| row["type"] == sport || row["type"] == "VirtualRun"))
        .cloned()
        .collect();
    let rows = totals["rows"].as_array().unwrap();
    assert_eq!(rows.len(), bucket_starts.len());
    for (index, (row, &start)) in rows.iter().zip(bucket_starts.iter()).enumerate() {
        let next = bucket_starts.get(index + 1).copied();
        let in_bucket = |day: &str| day >= start && next.is_none_or(|end| day < end);
        assert_eq!(row["date"], start);
        let workouts: Vec<_> = selected
            .iter()
            .filter(|r| {
                let time = r["start_date_local"].as_str().unwrap();
                in_bucket(time.split('T').next().unwrap())
            })
            .cloned()
            .collect();
        let days: Vec<_> = daily_wellness
            .iter()
            .filter(|r| in_bucket(r["id"].as_str().unwrap()))
            .cloned()
            .collect();
        assert_activity_totals(row, &workouts);
        assert_wellness(&row["wellness"], &days);
    }
    let overall = &totals["totals"];
    assert_activity_totals(overall, &selected);
    assert_wellness(&overall["wellness"], daily_wellness);
    if sport.is_some() {
        assert_eq!(overall["activities"], 5);
        assert_eq!(projected.iter().filter(|r| r["type"] == "Run").count(), 4);
    } else {
        assert_eq!(overall["activities"], current_recorded_count);
        assert_eq!(overall["activity"]["distance"]["total"], 34000);
        assert_eq!(overall["activity"]["moving_time"]["total"], 8400);
    }
    json_bytes(&totals)
}

fn assert_activity_totals(totals: &Value, workouts: &[Value]) {
    assert_eq!(totals["activities"], workouts.len());
    let included: Vec<_> = workouts
        .iter()
        .filter(|row| row["icu_ignore_time"] != true)
        .cloned()
        .collect();
    for field in ["distance", "moving_time"] {
        let (count, total) = numeric_values(&included, field);
        assert_eq!(totals["activity"][field]["count"], count);
        assert_eq!(totals["activity"][field]["total"].as_f64(), Some(total));
    }
}

#[tokio::test]
async fn historical_totals_trial_compares_identical_windows_without_changing_mcp() {
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/intervals-icu-totals-trial.json")).unwrap();
    let upstream = MockServer::start().await;
    let baseline = replay_current_summary(&upstream, &fixture).await;
    let openapi = serde_json::from_str(include_str!(
        "fixtures/intervals-icu-workout-openapi-2026-12-10.json"
    ))
    .unwrap();
    let registry = parse_openapi_spec(&openapi, &Default::default(), &Default::default()).unwrap();
    let projection = read_projected_activities(
        &upstream,
        &registry,
        fixture["activities"].as_array().unwrap(),
    )
    .await;
    let wellness = read_daily_wellness(&upstream, fixture["wellness"].as_array().unwrap()).await;

    let mut payload_sizes = Vec::new();
    for case in [
        TotalsCase {
            fixture_key: "week",
            group: "week",
            sport: None,
            bucket_starts: &["2026-09-21", "2026-09-28"],
        },
        TotalsCase {
            fixture_key: "month",
            group: "month",
            sport: None,
            bucket_starts: &["2026-09-01", "2026-10-01"],
        },
        TotalsCase {
            fixture_key: "run",
            group: "all",
            sport: Some("Run"),
            bucket_starts: &[START],
        },
    ] {
        payload_sizes.push(
            compare_totals(
                &upstream,
                &registry,
                &fixture[case.fixture_key],
                &case,
                projection.as_array().unwrap(),
                &wellness,
                baseline.recorded_count,
            )
            .await,
        );
    }
    let projection_bytes = json_bytes(&projection);
    assert!(projection_bytes < baseline.activity_json_bytes);
    eprintln!(
        "Synthetic current projected summary: {} reads, {} JSON bytes. \
         Projection: 1 read, {projection_bytes} bytes. \
         Totals: 1 read, {} weekly / {} monthly bytes (including wellness/unknown-field metadata).",
        baseline.activity_reads, baseline.activity_json_bytes, payload_sizes[0], payload_sizes[1],
    );
}
