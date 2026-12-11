use rmcp::model::{Annotations, Resource, ResourceTemplate, Role};

use crate::engines::analysis_fetch::normalize_streams_payload;

/// Typed error for reading MCP resources so the protocol adapter can map
/// missing resources/channels to `RESOURCE_NOT_FOUND` (`-32002`) and upstream
/// failures to `INTERNAL_ERROR` (`-32603`).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum ResourceReadError {
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Upstream(String),
}

fn assistant_annotations(priority: f32) -> Annotations {
    Annotations::default()
        .with_audience(vec![Role::Assistant])
        .with_priority(priority)
}

/// Return a `Resource` descriptor for the athlete profile resource.
/// Kept small so `lib.rs` can delegate to it.
pub fn athlete_profile_resource() -> Resource {
    Resource::new("intervals-icu://athlete/profile", "Athlete Profile")
        .with_title("Athlete Profile")
        .with_description(
            "Athlete profile data including: profile (id, name), fitness metrics (ctl, atl, tsb, rampRate), \
             sport settings (ftp, lthr, max_hr, power_zones, hr_zones, pace_zones). \
             Returns JSON with fields: profile.id, profile.name, fitness.*, sport_settings[].",
        )
        .with_mime_type("application/json")
        .with_annotations(assistant_annotations(0.8))
}

/// Build the textual JSON payload for the athlete profile resource by fetching
/// data from the provided `IntervalsClient`.
pub async fn build_athlete_profile_text(
    client: &dyn intervals_icu_client::IntervalsClient,
) -> Result<String, intervals_icu_client::IntervalsError> {
    let profile = client.get_athlete_profile().await?;
    let fitness = client.get_fitness_summary().await?;
    let sport_settings = client.get_sport_settings().await?;

    let text = format!(
        r#"{{
  "profile": {{
    "id": "{}",
    "name": {}
  }},
  "fitness": {},
  "sport_settings": {},
  "timestamp": "{}"
}}"#,
        profile.id,
        profile
            .name
            .as_ref()
            .map(|n| format!("\"{}\"", n))
            .unwrap_or_else(|| "null".to_string()),
        serde_json::to_string_pretty(&fitness).unwrap_or_else(|_| "{}".to_string()),
        serde_json::to_string_pretty(&sport_settings).unwrap_or_else(|_| "[]".to_string()),
        chrono::Utc::now().to_rfc3339()
    );

    Ok(text)
}

// =============================================================================
// P4.3 — MCP Resources for Streaming Time-Series Data
// =============================================================================

const MAX_DOWNSAMPLE_POINTS: usize = 200;

/// Return activity stream descriptors for legacy MCP discovery and Rust callers.
/// MCP clients can also discover them through the resource templates method.
pub fn activity_stream_resources() -> Vec<Resource> {
    let stream_annotations = assistant_annotations(0.6);
    vec![
        Resource::new(
            "activity://{activity_id}/streams/power",
            "Activity Power Stream",
        )
        .with_title("Activity Power Stream")
        .with_description("Recorded power in watts as a JSON array of up to 200 points.")
        .with_mime_type("application/json")
        .with_annotations(stream_annotations.clone()),
        Resource::new(
            "activity://{activity_id}/streams/hr",
            "Activity Heart Rate Stream",
        )
        .with_title("Activity Heart Rate Stream")
        .with_description(
            "Recorded heart rate in beats per minute as a JSON array of up to 200 points.",
        )
        .with_mime_type("application/json")
        .with_annotations(stream_annotations.clone()),
        Resource::new(
            "activity://{activity_id}/streams/pace",
            "Activity Pace Stream",
        )
        .with_title("Activity Pace Stream")
        .with_description(
            "Recorded speed in meters per second as a JSON array of up to 200 points.",
        )
        .with_mime_type("application/json")
        .with_annotations(stream_annotations),
    ]
}

/// Return parameterized activity stream descriptors for MCP template discovery.
pub(crate) fn activity_stream_resource_templates() -> Vec<ResourceTemplate> {
    activity_stream_resources()
        .into_iter()
        .map(|resource| {
            let mut template = ResourceTemplate::new(resource.uri, resource.name);
            template.title = resource.title;
            template.description = resource.description;
            template.mime_type = resource.mime_type;
            template.annotations = resource.annotations;
            template
        })
        .collect()
}

/// Downsample a numeric stream to at most `max_points` points.
/// Uses uniform sampling: keeps every Nth point.
pub fn downsample_stream(data: &[f64], max_points: usize) -> Vec<f64> {
    if data.len() <= max_points {
        return data.to_vec();
    }
    let step = data.len() / max_points;
    let mut result = Vec::with_capacity(max_points);
    let mut i = 0;
    while i < data.len() && result.len() < max_points {
        result.push(data[i]);
        i += step;
    }
    result
}

/// Resolve a stream URI and return the downsampled data.
/// Supports: activity://{id}/streams/power, activity://{id}/streams/hr, activity://{id}/streams/pace
pub async fn resolve_stream_resource(
    uri: &str,
    client: &dyn intervals_icu_client::IntervalsClient,
) -> Result<String, String> {
    resolve_stream_resource_typed(uri, client)
        .await
        .map_err(|err| err.to_string())
}

/// Resolve a stream URI with typed error classification for MCP protocol mapping.
pub(crate) async fn resolve_stream_resource_typed(
    uri: &str,
    client: &dyn intervals_icu_client::IntervalsClient,
) -> Result<String, ResourceReadError> {
    let (activity_id, stream_type) = uri
        .strip_prefix("activity://")
        .and_then(|path| path.split_once("/streams/"))
        .filter(|(id, stream)| {
            !id.is_empty()
                && !matches!(*id, "." | "..")
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~'))
                && stream.bytes().all(|b| b.is_ascii_alphabetic())
        })
        .ok_or_else(|| ResourceReadError::NotFound(format!("Invalid resource URI: {uri}")))?;

    let stream_key = match stream_type {
        "power" => "watts",
        "hr" => "heartrate",
        "pace" => "velocity_smooth",
        _ => {
            return Err(ResourceReadError::NotFound(format!(
                "Unknown stream type: {stream_type}"
            )));
        }
    };

    let streams = client
        .get_activity_streams(activity_id, None)
        .await
        .map_err(|e| {
            if e.is_not_found() {
                ResourceReadError::NotFound(format!("Activity '{activity_id}' streams not found"))
            } else {
                ResourceReadError::Upstream(format!("Failed to fetch streams: {e}"))
            }
        })?;

    let streams = normalize_streams_payload(streams);
    let Some(stream_obj) = streams.as_object() else {
        return Err(ResourceReadError::Upstream(
            "Streams response is not an object".to_string(),
        ));
    };

    let Some(stream_data) = stream_obj.get(stream_key).and_then(|v| v.as_array()) else {
        return Err(ResourceReadError::NotFound(format!(
            "Stream type '{stream_type}' not found in activity streams"
        )));
    };

    let numeric: Vec<f64> = stream_data
        .iter()
        .filter_map(|v| v.as_f64().or_else(|| v.as_i64().map(|n| n as f64)))
        .collect();

    let downsampled = downsample_stream(&numeric, MAX_DOWNSAMPLE_POINTS);

    serde_json::to_string_pretty(&downsampled)
        .map_err(|e| ResourceReadError::Upstream(format!("Serialization error: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::mock::MockIntervalsClient;
    use intervals_icu_client::AthleteProfile;
    use serde_json::json;

    // ── downsample_stream edge cases ──

    #[test]
    fn downsample_returns_all_when_under_limit() {
        let data = vec![1.0, 2.0, 3.0];
        let result = downsample_stream(&data, 200);
        assert_eq!(result.len(), 3);
    }

    #[test]
    fn downsample_reduces_large_stream() {
        let data: Vec<f64> = (0..1000).map(|i| i as f64).collect();
        let result = downsample_stream(&data, 200);
        assert_eq!(result.len(), 200);
        assert!((result[0] - 0.0).abs() < 0.01);
    }

    #[test]
    fn downsample_empty() {
        let data: Vec<f64> = vec![];
        let result = downsample_stream(&data, 200);
        assert!(result.is_empty());
    }

    #[test]
    fn downsample_exactly_at_limit() {
        let data: Vec<f64> = (0..200).map(|i| i as f64).collect();
        let result = downsample_stream(&data, 200);
        assert_eq!(result.len(), 200);
        assert!((result[0] - 0.0).abs() < 0.01);
        assert!((result[199] - 199.0).abs() < 0.01);
    }

    #[test]
    fn downsample_single_element() {
        let data = vec![42.0];
        let result = downsample_stream(&data, 200);
        assert_eq!(result.len(), 1);
        assert!((result[0] - 42.0).abs() < 0.01);
    }

    #[test]
    fn downsample_exact_multiple() {
        let data: Vec<f64> = (0..400).map(|i| i as f64).collect();
        let result = downsample_stream(&data, 200);
        assert_eq!(result.len(), 200);
        assert!((result[0] - 0.0).abs() < 0.01);
        assert!((result[1] - 2.0).abs() < 0.01);
    }

    #[test]
    fn downsample_exactly_one_below_limit() {
        let data: Vec<f64> = (0..199).map(|i| i as f64).collect();
        let result = downsample_stream(&data, 200);
        assert_eq!(result.len(), 199);
    }

    // ── activity_stream_resources ──

    #[test]
    fn activity_stream_resources_returns_three_uris() {
        let resources = activity_stream_resources();
        assert_eq!(resources.len(), 3);
        assert!(resources.iter().any(|r| r.uri.contains("power")));
        assert!(resources.iter().any(|r| r.uri.contains("hr")));
        assert!(resources.iter().any(|r| r.uri.contains("pace")));
    }

    #[test]
    fn activity_stream_resources_all_have_descriptions_and_mime() {
        use rmcp::model::Role;

        let resources = activity_stream_resources();
        for r in &resources {
            assert!(r.title.is_some(), "resource {} missing title", r.uri);
            assert!(
                r.description.is_some(),
                "resource {} missing description",
                r.uri
            );
            assert_eq!(
                r.mime_type,
                Some("application/json".into()),
                "resource {} missing mime type",
                r.uri
            );
            let ann = r
                .annotations
                .as_ref()
                .expect("resource missing annotations");
            assert_eq!(ann.audience, Some(vec![Role::Assistant]));
            assert!(ann.priority.is_some());
        }
        let templates = activity_stream_resource_templates();
        for t in &templates {
            assert!(
                t.title.is_some(),
                "template {} missing title",
                t.uri_template
            );
            let ann = t
                .annotations
                .as_ref()
                .expect("template missing annotations");
            assert_eq!(ann.audience, Some(vec![Role::Assistant]));
            assert!(ann.priority.is_some());
        }
    }

    #[test]
    fn activity_stream_resources_uri_templates() {
        let resources = activity_stream_resources();
        for r in &resources {
            assert!(
                r.uri.contains("{activity_id}"),
                "URI doesn't contain template: {}",
                r.uri
            );
        }
    }

    // ── athlete_profile_resource ──

    #[test]
    fn athlete_profile_resource_basic() {
        use rmcp::model::Role;

        let resource = athlete_profile_resource();
        assert_eq!(resource.uri, "intervals-icu://athlete/profile");
        assert_eq!(resource.name, "Athlete Profile");
        assert_eq!(resource.title.as_deref(), Some("Athlete Profile"));
        assert!(resource.description.is_some());
        assert!(
            resource
                .description
                .as_ref()
                .unwrap()
                .contains("Athlete profile data")
        );
        assert_eq!(resource.mime_type, Some("application/json".to_string()));
        let ann = resource
            .annotations
            .as_ref()
            .expect("profile resource missing annotations");
        assert_eq!(ann.audience, Some(vec![Role::Assistant]));
        assert!(ann.priority.is_some());
    }

    // ── resolve_stream_resource error cases ──

    #[tokio::test]
    async fn resolve_stream_uri_too_short() {
        let client = MockIntervalsClient::default();
        let err = resolve_stream_resource("activity://a1/streams", &client)
            .await
            .unwrap_err();
        assert!(err.contains("Invalid resource URI"));
    }

    #[tokio::test]
    async fn resolve_stream_uri_unknown_type() {
        let client = MockIntervalsClient::default();
        let err = resolve_stream_resource("activity://a1/streams/unknown", &client)
            .await
            .unwrap_err();
        assert!(err.contains("Unknown stream type"));
    }

    #[tokio::test]
    async fn resolve_stream_not_an_object() {
        let client = MockIntervalsClient::builder().with_streams(json!([1, 2, 3]));
        let err = resolve_stream_resource("activity://a1/streams/power", &client)
            .await
            .unwrap_err();
        assert!(err.contains("not an object"));
    }

    #[tokio::test]
    async fn resolve_stream_type_not_found() {
        let client = MockIntervalsClient::builder().with_streams(json!({"heartrate": [100, 110]}));
        let err = resolve_stream_resource("activity://a1/streams/power", &client)
            .await
            .unwrap_err();
        assert!(err.contains("not found"));
    }

    #[tokio::test]
    async fn resolve_stream_empty_object() {
        let client = MockIntervalsClient::builder().with_streams(json!({}));
        let err = resolve_stream_resource("activity://a1/streams/power", &client)
            .await
            .unwrap_err();
        assert!(err.contains("not found"));
    }

    // ── resolve_stream_resource success cases ──

    #[tokio::test]
    async fn resolve_stream_power_success() {
        let client = MockIntervalsClient::builder()
            .with_streams(json!({"watts": [100, 200, 300, 400, 500]}));
        let result = resolve_stream_resource("activity://a1/streams/power", &client)
            .await
            .unwrap();
        let parsed: Vec<f64> = serde_json::from_str(&result).unwrap();
        assert_eq!(parsed.len(), 5);
        assert!((parsed[0] - 100.0).abs() < 0.01);
    }

    #[tokio::test]
    async fn resolve_stream_hr_success() {
        let client =
            MockIntervalsClient::builder().with_streams(json!({"heartrate": [120, 130, 140]}));
        let result = resolve_stream_resource("activity://a1/streams/hr", &client)
            .await
            .unwrap();
        let parsed: Vec<f64> = serde_json::from_str(&result).unwrap();
        assert_eq!(parsed.len(), 3);
        assert!((parsed[0] - 120.0).abs() < 0.01);
    }

    #[tokio::test]
    async fn resolve_stream_pace_success() {
        let client = MockIntervalsClient::builder()
            .with_streams(json!({"velocity_smooth": [3.5, 4.0, 4.5]}));
        let result = resolve_stream_resource("activity://a1/streams/pace", &client)
            .await
            .unwrap();
        let parsed: Vec<f64> = serde_json::from_str(&result).unwrap();
        assert_eq!(parsed.len(), 3);
        assert!((parsed[0] - 3.5).abs() < 0.01);
    }

    #[tokio::test]
    async fn resolve_stream_large_downsampled() {
        let watts: Vec<i64> = (0..1000).collect();
        let client = MockIntervalsClient::builder().with_streams(json!({"watts": watts}));
        let result = resolve_stream_resource("activity://a1/streams/power", &client)
            .await
            .unwrap();
        let parsed: Vec<f64> = serde_json::from_str(&result).unwrap();
        assert_eq!(parsed.len(), 200);
    }

    #[tokio::test]
    async fn resolve_stream_empty_numeric_data() {
        let client = MockIntervalsClient::builder().with_streams(json!({"watts": []}));
        let result = resolve_stream_resource("activity://a1/streams/power", &client)
            .await
            .unwrap();
        assert_eq!(result, "[]");
    }

    // ── build_athlete_profile_text ──

    #[tokio::test]
    async fn build_athlete_profile_text_success() {
        let client = MockIntervalsClient::builder()
            .with_athlete_profile(AthleteProfile {
                id: "athlete-1".into(),
                name: Some("Test Athlete".into()),
            })
            .with_fitness_summary(json!({"ctl": 80, "atl": 60, "tsb": 20}))
            .with_sport_settings(intervals_icu_client::domains::workout::SportSettings {
                sports: vec![intervals_icu_client::domains::workout::SportSetting {
                    name: Some("cycling".into()),
                    ftp: Some(250.0),
                    ..Default::default()
                }],
                age: None,
                weight: None,
            });
        let text = build_athlete_profile_text(&client).await.unwrap();
        assert!(text.contains("athlete-1"), "should contain athlete id");
        assert!(text.contains("Test Athlete"), "should contain athlete name");
        assert!(text.contains("ctl"), "should contain fitness data");
        assert!(text.contains("ftp"), "should contain sport settings");
    }

    #[tokio::test]
    async fn build_athlete_profile_text_no_name() {
        let client = MockIntervalsClient::builder()
            .with_athlete_profile(AthleteProfile {
                id: "athlete-2".into(),
                name: None,
            })
            .with_fitness_summary(json!({"ctl": 50}))
            .with_sport_settings(intervals_icu_client::domains::workout::SportSettings::default());
        let text = build_athlete_profile_text(&client).await.unwrap();
        assert!(text.contains("athlete-2"));
        assert!(text.contains("null"), "name should be null when None");
    }

    #[tokio::test]
    async fn build_athlete_profile_text_null_fitness() {
        let client = MockIntervalsClient::builder()
            .with_athlete_profile(AthleteProfile {
                id: "athlete-3".into(),
                name: None,
            })
            .with_fitness_summary(json!(null))
            .with_sport_settings(intervals_icu_client::domains::workout::SportSettings::default());
        let text = build_athlete_profile_text(&client).await.unwrap();
        assert!(text.contains("athlete-3"));
    }
}
