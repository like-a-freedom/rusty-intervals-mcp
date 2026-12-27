use intervals_icu_client::domains::workout::{FolderWorkoutListing, FolderWorkoutSource};
use serde::Serialize;
use serde_json::json;

use crate::engines::analysis_fetch::PlanAssignment;
use crate::intents::{ContentBlock, IntentOutput};

pub(in crate::intents::handlers) fn append_assignment(
    output: &mut IntentOutput,
    assignment: &PlanAssignment,
) {
    let message = match assignment {
        PlanAssignment::Assigned { plan_id, name, start_date } => {
            let label = name.as_ref().map_or_else(|| format!("Plan {plan_id}"), ToString::to_string);
            let start = start_date
                .as_ref()
                .map_or_default(|date| format!(", start date {date}"));
            format!("Current assigned plan: {label}{start}. This does not establish the workout planned for a specific day. Check the dated calendar event for that.")
        }
        PlanAssignment::NotAssigned => "No current training plan is assigned. Calendar workouts may still exist.".into(),
        PlanAssignment::Unavailable => "The current plan assignment could not be verified. Do not assume the athlete has no plan.".into(),
    };
    if matches!(assignment, PlanAssignment::Unavailable)
        && !output
            .metadata
            .extra
            .get("status")
            .is_some_and(|s| s == "verified")
    {
        output.next_actions.push(
            "To check the assignment again when Intervals.icu is reachable, use read-only analyze_training for a period with include_plan_context true.".into(),
        );
    }
    output.content.push(ContentBlock::markdown(message));
    output
        .metadata
        .extra
        .insert("plan_assignment".into(), json!(assignment));
}

const WORKOUT_PREVIEW_LIMIT: usize = 20;

#[derive(Serialize)]
struct LibraryWorkoutPreview<'a> {
    id: i64,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    sport_type: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_s: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    distance_m: Option<f64>,
}

pub(in crate::intents::handlers) fn append_folder(
    output: &mut IntentOutput,
    folder_id: i32,
    listing: Option<&FolderWorkoutListing>,
) {
    let data = match listing {
        None => {
            output.content.push(ContentBlock::markdown(format!(
                "Could not verify workout library folder {folder_id}. This does not mean the folder is empty."
            )));
            output.next_actions.push(format!(
                "Verify folder ID {folder_id} and its access in Intervals.icu, then repeat the same read-only period analysis."
            ));
            json!({"status":"unavailable", "folder_id":folder_id})
        }
        Some(listing) => {
            let source = match listing.source {
                FolderWorkoutSource::ScopedFolder => "scoped folder read",
                FolderWorkoutSource::LegacyLibrary => "filtered legacy library",
            };
            let count = listing.workouts.len();
            let previews: Vec<_> = listing
                .workouts
                .iter()
                .take(WORKOUT_PREVIEW_LIMIT)
                .map(|w| LibraryWorkoutPreview {
                    id: w.id,
                    name: w.name.chars().take(160).collect(),
                    sport_type: w.sport_type.as_deref().or_else(|| {
                        w.r#type
                            .as_deref()
                            .filter(|kind| !kind.eq_ignore_ascii_case("workout"))
                    }),
                    duration_s: w.duration_seconds.filter(|v| v.is_finite() && *v >= 0.0),
                    distance_m: w.distance_meters.filter(|v| v.is_finite() && *v >= 0.0),
                })
                .collect();
            output.content.push(ContentBlock::markdown(format!(
                "Library folder {folder_id} contains {count} workouts ({source}). These are templates, not workouts scheduled on the calendar."
            )));
            if count > previews.len() {
                output.next_actions.push(format!(
                    "Only the first {} workouts are shown. Open folder {folder_id} in Intervals.icu to view the full list.", previews.len(),
                ));
            }
            json!({
                "status":"available",
                "source":listing.source,
                "folder_id":folder_id,
                "workout_count":count,
                "truncated":count > previews.len(),
                "workouts":previews
            })
        }
    };
    output.metadata.extra.insert("library_folder".into(), data);
}
