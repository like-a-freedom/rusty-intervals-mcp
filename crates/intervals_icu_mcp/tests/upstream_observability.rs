use intervals_icu_client::{
    IntervalsClient, IntervalsError,
    circuit_breaker::{CircuitBreaker, CircuitState},
    http_client::ReqwestIntervalsClient,
};
use metrics_exporter_prometheus::PrometheusBuilder;
use std::time::Duration;
use wiremock::{Mock, MockServer, ResponseTemplate, matchers::method};

fn recorder() -> metrics_exporter_prometheus::PrometheusRecorder {
    PrometheusBuilder::new()
        .set_buckets(&[1.0])
        .unwrap()
        .build_recorder()
}

fn client(server: &MockServer) -> ReqwestIntervalsClient {
    ReqwestIntervalsClient::new(
        &server.uri(),
        "i1",
        secrecy::SecretString::new("test".into()),
    )
    .unwrap()
}

#[test]
fn independent_breakers_report_live_states_and_release_on_drop() {
    let r = recorder();
    let _guard = metrics::set_default_local_recorder(&r);
    let handle = r.handle();
    let a = CircuitBreaker::new(1, Duration::from_secs(60));
    let b = CircuitBreaker::new(1, Duration::ZERO);
    a.record_failure();
    assert_eq!(a.state(), CircuitState::Open);
    assert!(a.acquire().is_none());
    b.record_failure();
    let probe = b.acquire().unwrap();
    assert_eq!(b.state(), CircuitState::HalfOpen);
    drop(probe);
    let snapshot = handle.render();
    assert!(snapshot.contains(r#"intervals_icu_client_circuit_breakers{state="half_open"} 1"#));
    b.acquire().unwrap().complete(true);
    let snapshot = handle.render();
    assert!(snapshot.contains(r#"intervals_icu_client_circuit_breakers{state="open"} 1"#));
    assert!(snapshot.contains(r#"intervals_icu_client_circuit_breakers{state="closed"} 1"#));
    a.record_success();
    assert_eq!(a.state(), CircuitState::Closed);
    drop((a, b));
    let snapshot = handle.render();
    for line in [
        r#"intervals_icu_client_circuit_breakers{state="closed"} 0"#,
        r#"intervals_icu_client_circuit_breaker_transitions_total{from="closed",to="open"} 2"#,
        r#"intervals_icu_client_circuit_breaker_transitions_total{from="open",to="closed"} 1"#,
        "intervals_icu_client_circuit_breaker_rejections_total 1",
    ] {
        assert!(
            snapshot.lines().any(|s| s == line),
            "{line} missing in {snapshot}"
        );
    }
}

#[tokio::test]
async fn malformed_2xx_json_is_decode_error_and_counted() {
    let r = recorder();
    let _guard = metrics::set_default_local_recorder(&r);
    for (count, body) in [(1, b"not-json!".as_slice()), (2, b"\"a\xff\"".as_slice())] {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
            .expect(1)
            .mount(&server)
            .await;
        let result = client(&server).get_power_curves(None, "Ride").await;
        assert!(
            matches!(result, Err(IntervalsError::JsonDecode(_))),
            "{result:?}"
        );
        assert!(r.handle().render().lines().any(|line| line
            == format!(
                r#"intervals_icu_client_upstream_errors_total{{error_type="decode"}} {count}"#
            )));
    }
}

#[tokio::test]
async fn only_retried_reads_measure_backoff() {
    let r = recorder();
    let _guard = metrics::set_default_local_recorder(&r);
    let server = MockServer::start().await;
    let limited = ResponseTemplate::new(429).insert_header("Retry-After", "0.01");
    Mock::given(method("DELETE"))
        .respond_with(limited.clone())
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(limited)
        .up_to_n_times(1)
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
        .expect(1)
        .mount(&server)
        .await;
    let client = client(&server);
    assert!(client.delete_event("1").await.is_err());
    client.get_power_curves(None, "Ride").await.unwrap();
    let output = r.handle().render();
    for sample in [
        "upstream_429_total 2",
        "upstream_acquire_wait_seconds_count 3",
        "upstream_429_retry_delay_seconds_count 1",
        "upstream_retries_total 1",
    ] {
        assert!(
            output
                .lines()
                .any(|line| line == format!("intervals_icu_client_{sample}")),
            "missing {sample}: {output}"
        );
    }
}
