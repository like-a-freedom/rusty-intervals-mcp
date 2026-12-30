#![cfg(feature = "test-support")]
//! Regression test: production SSE responses must not lead with a priming
//! event.
//!
//! rmcp's default `sse_retry` makes the server prepend
//! `data: \nid: 0\nretry: 3000` (empty `data:`) before every session SSE
//! response. That is legal SSE, but a client that JSON-parses the first
//! `data:` payload fails on the empty string. The production builders
//! (`build_mcp_rmcp_config`, `build_session_manager`) disable priming, so
//! every `data:` payload here must be JSON-RPC, starting with the first one.

use std::sync::Arc;

use intervals_icu_mcp::test_support::mock::MockIntervalsClient;
use intervals_icu_mcp::{IntervalsMcpHandler, build_mcp_rmcp_config, build_session_manager};

/// Assert every `data:` payload in `body` parses as JSON and return them.
fn parse_all_data_payloads(body: &str) -> Vec<serde_json::Value> {
    assert!(
        !body.lines().any(|line| line.starts_with("retry:")),
        "priming event must not be emitted: {body:?}"
    );
    let payloads: Vec<_> = body
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .collect();
    assert!(!payloads.is_empty(), "expected data: events in {body:?}");
    payloads
        .iter()
        .map(|payload| {
            serde_json::from_str(payload.trim()).unwrap_or_else(|e| {
                panic!("data: payload is not JSON ({e}): {payload:?} in {body:?}")
            })
        })
        .collect()
}

#[tokio::test]
async fn session_sse_responses_have_no_empty_priming_event() {
    let handler = IntervalsMcpHandler::new(Arc::new(MockIntervalsClient::default()));
    let service = rmcp::transport::streamable_http_server::tower::StreamableHttpService::new(
        move || -> Result<_, std::io::Error> { Ok(handler.clone()) },
        Arc::new(build_session_manager()),
        build_mcp_rmcp_config(""),
    );
    let app = axum::Router::new().nest_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/mcp", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let http = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap();
    let initialize = http
        .post(&url)
        .header("Accept", "application/json, text/event-stream")
        .json(
            &serde_json::json!({"jsonrpc":"2.0","id":0,"method":"initialize","params":{
                "protocolVersion":"2025-03-26","capabilities":{},
                "clientInfo":{"name":"sse-no-priming","version":"1"}
            }}),
        )
        .send()
        .await
        .unwrap();
    let session_id = initialize
        .headers()
        .get("mcp-session-id")
        .and_then(|value| value.to_str().ok())
        .expect("initialize must create a session")
        .to_owned();
    let body = initialize.text().await.unwrap();
    let messages = parse_all_data_payloads(&body);
    assert_eq!(
        messages[0]["id"], 0,
        "first payload must be the response: {body:?}"
    );
    assert!(messages[0]["result"]["serverInfo"].is_object(), "{body:?}");

    http.post(&url)
        .header("Accept", "application/json, text/event-stream")
        .header("mcp-session-id", &session_id)
        .json(&serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    let list = http
        .post(&url)
        .header("Accept", "application/json, text/event-stream")
        .header("mcp-session-id", &session_id)
        .json(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}))
        .send()
        .await
        .unwrap();
    let body = list.text().await.unwrap();
    let messages = parse_all_data_payloads(&body);
    assert_eq!(
        messages[0]["id"], 1,
        "first payload must be the response: {body:?}"
    );
    assert!(messages[0]["result"]["tools"].is_array(), "{body:?}");

    server.abort();
}
