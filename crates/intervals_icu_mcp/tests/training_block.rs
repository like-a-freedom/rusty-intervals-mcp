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
