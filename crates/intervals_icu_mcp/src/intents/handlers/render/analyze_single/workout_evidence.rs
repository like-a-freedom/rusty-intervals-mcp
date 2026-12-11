use crate::engines::analysis_fetch::{SubmaxStatus, WorkoutEvidence};
use crate::intents::{ContentBlock, IntentOutput};

pub(super) fn append(output: &mut IntentOutput, evidence: &WorkoutEvidence) {
    if let Some(strength) = &evidence.strength {
        let note = if strength.truncated {
            "The preview is limited to 15 exercises and 40 sets. See the recorded workout in Intervals.icu for the remainder."
        } else {
            "Missing units or ratings are not inferred."
        };
        output.content.push(ContentBlock::markdown(format!(
            "Recorded strength sets\n{} exercises with recorded set types, units and optional RPE. {note}",
            strength.exercises.len(),
        )));
    }
    if let Some(test) = &evidence.submax_test {
        let meaning = match test.status {
            SubmaxStatus::Ignored => {
                "The recorded test is marked ignored. No classification was requested."
            }
            SubmaxStatus::Unavailable => {
                "The recorded test could not be evaluated by Intervals.icu. No fatigue verdict is available."
            }
            SubmaxStatus::InsufficientData => {
                "Intervals.icu did not have enough evidence to classify this test."
            }
            _ => {
                "This is the Intervals.icu classification for the recorded test, independent of the workout grade."
            }
        };
        let mut summary = format!(
            "Recorded submaximal test ({})\n{meaning}",
            test.status.label()
        );
        if let Some(reason) = test.reasons.first() {
            summary.push_str("\nReason reported by Intervals.icu: ");
            summary.push_str(reason);
        }
        output.content.push(ContentBlock::markdown(summary));
    }
    output
        .metadata
        .extra
        .insert("workout_evidence".into(), serde_json::json!(evidence));
}
