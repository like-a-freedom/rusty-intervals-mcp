//! MCP descriptor construction at the protocol boundary.

use rmcp::model::{Annotations, Resource, ResourceTemplate, Role};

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

/// Return legacy stream descriptors for existing Rust callers.
/// MCP discovery publishes these only as resource templates, never concrete URIs.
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

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn adapter_preserves_legacy_descriptors_and_template_metadata() {
        let profile = super::athlete_profile_resource();
        let legacy_profile = crate::domains::resources::athlete_profile_resource();
        assert_eq!(
            serde_json::to_value(profile).unwrap(),
            serde_json::to_value(legacy_profile).unwrap()
        );
        let resources = super::activity_stream_resources();
        let legacy = crate::domains::resources::activity_stream_resources();
        assert_eq!(
            serde_json::to_value(&resources).unwrap(),
            serde_json::to_value(legacy).unwrap()
        );
        let templates = super::activity_stream_resource_templates();
        assert_eq!(templates.len(), 3);
        for (resource, template) in resources.iter().zip(templates) {
            assert_eq!(template.uri_template, resource.uri);
            assert_eq!(template.name, resource.name);
            assert_eq!(template.title, resource.title);
            assert_eq!(template.description, resource.description);
            assert_eq!(template.mime_type, resource.mime_type);
            assert_eq!(
                serde_json::to_value(template.annotations).unwrap(),
                serde_json::to_value(&resource.annotations).unwrap()
            );
        }
    }
}
