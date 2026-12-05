use super::planned_activity::PlannedActivity;
use crate::domains::coach::CoachGuidance;
use serde_json::Value;

/// Build recovery suggestions and add the key-workout lookahead warning.
pub(super) fn build_recovery_suggestions(
    guidance: &CoachGuidance,
    upcoming: Option<&Value>,
) -> Vec<String> {
    let mut suggestions = guidance.suggestions.clone();

    if let Some(workouts) = upcoming
        && let Some(workouts) = workouts.as_array()
    {
        let has_key_workout = workouts.iter().any(|workout| {
            let name = workout
                .get("name")
                .and_then(|value| value.as_str())
                .unwrap_or("")
                .to_lowercase();
            name.contains("race")
                || name.contains("interval")
                || name.contains("tempo")
                || name.contains("long")
        });
        if has_key_workout {
            suggestions.push(
                "Key workout or race scheduled in the next 7 days - prioritize recovery today."
                    .into(),
            );
        }
    }

    suggestions
}

/// Build activity-specific next actions with red-flag precedence.
pub(super) fn build_recovery_next_actions(
    guidance: &CoachGuidance,
    planned_activity: PlannedActivity,
    red_flags: &[String],
) -> Vec<String> {
    let mut next_actions = vec![
        format!(
            "To plan training: plan_training with focus: {}",
            planned_activity.as_str()
        ),
        "To analyze recent workouts: analyze_training with target_type: period".into(),
        "To add one workout to an empty day: inspect that date with analyze_training, then use modify_training with action: create and dry_run: true".into(),
    ];
    match planned_activity {
        PlannedActivity::Easy => {
            next_actions.insert(0, "Proceed with easy training and keep RPE low".into())
        }
        PlannedActivity::Intensity => next_actions.insert(
            0,
            "If signals worsen, replace the quality session with aerobic running".into(),
        ),
        PlannedActivity::Long => next_actions.insert(
            0,
            "Fuel early and shorten the session if fatigue rises mid-run".into(),
        ),
        PlannedActivity::Race => next_actions.insert(
            0,
            "Recheck recovery markers before committing to race effort".into(),
        ),
    }
    for action in &guidance.next_actions {
        if !next_actions.contains(action) {
            next_actions.insert(0, action.clone());
        }
    }
    if !red_flags.is_empty() {
        next_actions.insert(0, "Consider rest day before next hard session".into());
    }

    next_actions
}
