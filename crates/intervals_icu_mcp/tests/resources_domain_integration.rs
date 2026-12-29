use intervals_icu_mcp::domains::resources::{
    activity_stream_resources, athlete_profile_resource, build_athlete_profile_text,
};
use intervals_icu_mcp::test_support::mock::MockIntervalsClient;
use serde_json::{Value, json};

#[test]
fn athlete_profile_resource_exposes_expected_metadata() {
    let resource = athlete_profile_resource();

    assert_eq!(resource.uri, "intervals-icu://athlete/profile");
    assert_eq!(resource.name, "Athlete Profile");
    assert_eq!(resource.mime_type.as_deref(), Some("application/json"));

    let description = resource
        .description
        .expect("resource description should exist");
    assert!(description.contains("fitness metrics"));
    assert!(description.contains("sport settings"));
}

#[tokio::test]
async fn build_athlete_profile_text_returns_json_with_all_sections() {
    let client = MockIntervalsClient::builder()
        .with_fitness_summary(json!([{ "fitness": 50, "fatigue": 30, "form": 20 }]));
    let text = build_athlete_profile_text(&client)
        .await
        .expect("athlete profile resource should render");

    let value: Value = serde_json::from_str(&text).expect("resource payload should be valid json");

    assert_eq!(value["profile"]["id"], "test_athlete");
    assert_eq!(value["profile"]["name"], "Test Athlete");
    assert!(value.get("fitness").is_some());
    assert!(value.get("sport_settings").is_some());
    assert!(value["timestamp"].as_str().is_some());
}

#[tokio::test]
async fn public_discovery_preserves_legacy_descriptor_metadata() {
    use intervals_icu_mcp::IntervalsMcpHandler;
    use rmcp::ServiceExt;
    use std::sync::Arc;

    let handler = IntervalsMcpHandler::new(Arc::new(MockIntervalsClient::default()));
    let (server_io, client_io) = tokio::io::duplex(8192);
    let (server, client) = tokio::join!(handler.serve(server_io), ().serve(client_io));
    let server = server.unwrap();
    let client = client.unwrap();
    let resources = client.list_resources(None).await.unwrap();
    assert!(
        resources
            .resources
            .iter()
            .all(|resource| !resource.uri.contains(['{', '}']))
    );
    let profile = resources
        .resources
        .iter()
        .find(|resource| resource.uri == "intervals-icu://athlete/profile")
        .unwrap();
    assert_eq!(
        serde_json::to_value(profile).unwrap(),
        serde_json::to_value(athlete_profile_resource()).unwrap()
    );

    let templates = client.list_resource_templates(None).await.unwrap();
    let legacy = activity_stream_resources();
    assert_eq!(templates.resource_templates.len(), legacy.len());
    for (template, resource) in templates.resource_templates.iter().zip(legacy) {
        let mut expected = serde_json::to_value(resource).unwrap();
        let object = expected.as_object_mut().unwrap();
        let uri = object.remove("uri").unwrap();
        object.insert("uriTemplate".to_string(), uri);
        assert_eq!(serde_json::to_value(template).unwrap(), expected);
    }
    client.cancel().await.unwrap();
    server.cancel().await.unwrap();
}
