use serde_json::json;

use crate::engines::plan_comparison::{PlanComparison, PlanMatch};
use crate::intents::{ContentBlock, IntentOutput};

pub(in crate::intents::handlers) fn matching_message(matching: &PlanMatch) -> String {
    match matching {
        PlanMatch::Paired { event, .. } => format!(
            "Paired calendar event {} on {} ({})",
            event.id, event.local_start, event.name
        ),
        PlanMatch::Selected { event, .. } => format!(
            "Athlete-selected calendar event {} on {} ({})",
            event.id, event.local_start, event.name
        ),
        PlanMatch::Inferred { candidate } => format!(
            "Same-day candidate {} on {} ({}). Confirm the pairing before assessing the plan.",
            candidate.id, candidate.local_start, candidate.name
        ),
        PlanMatch::Ambiguous {
            candidate_count, ..
        } => format!(
            "Found {candidate_count} possible events on the activity's local day. A plan could not be selected."
        ),
        PlanMatch::Missing => "No matching calendar event was found.".into(),
        PlanMatch::Unavailable => {
            "Calendar evidence was unavailable. The observed activity is still shown.".into()
        }
    }
}

pub(in crate::intents::handlers) fn append(
    output: &mut IntentOutput,
    activity_id: &str,
    comparison: &PlanComparison,
) {
    let mut summary = format!(
        "Comparison to Plan\n{}",
        matching_message(&comparison.matching)
    );
    if let Some(plan) = &comparison.planned_set {
        summary.push_str(&format!(
            "\nTarget set: {} × {} s, {} s recovery, {}–{} {}.",
            plan.repetitions,
            plan.effort_duration_s,
            plan.recovery_duration_s,
            plan.target.min,
            plan.target.max,
            plan.target.unit,
        ));
    }
    let coverage = match comparison.coverage {
        "target_checked_by_order" => {
            "Matching uses the order of the structured efforts. Pace is calculated from recorded speed."
        }
        "partial" => "Some efforts lack the recorded signal coverage needed to check the target.",
        "efforts_unmatched" => {
            "The planned and observed efforts could not be associated confidently. Both are reported separately."
        }
        _ => "Comparable recorded plan targets are unavailable.",
    };
    summary.push('\n');
    summary.push_str(coverage);
    output.content.push(ContentBlock::markdown(summary));
    if !comparison.observed_efforts.is_empty() {
        let rows = comparison
            .observed_efforts
            .iter()
            .map(|effort| {
                let metric = |n: Option<f64>| n.map_or_else(|| "n/a".into(), |n| format!("{n:.1}"));
                vec![
                    format!("{:.1}", effort.start_s),
                    format!("{:.1}", effort.duration_s),
                    metric(effort.recorded_pace_s_per_km),
                    metric(effort.recorded_power_w),
                    effort
                        .planned_effort
                        .map_or_else(|| "n/a".into(), |i| i.to_string()),
                    match effort.in_target_range {
                        Some(true) => "within range",
                        Some(false) => "outside range",
                        None => "not checked",
                    }
                    .into(),
                ]
            })
            .collect();
        output.content.push(ContentBlock::table(
            [
                "Elapsed start (s)",
                "Duration (s)",
                "Recorded pace (s/km)",
                "Recorded power (W)",
                "Planned effort",
                "Pace or power target",
            ]
            .map(str::to_owned)
            .to_vec(),
            rows,
        ));
        let first = &comparison.observed_efforts[0];
        let id = json!(activity_id);
        output.next_actions.push(format!(
            "Use analyze_training with target_type 'single', activity_id {id}, analysis_type 'streams', stream_start_s {}, and stream_end_s {} to inspect the first observed effort.",
            first.start_s, first.start_s + first.duration_s,
        ));
    }
    if matches!(
        comparison.matching,
        PlanMatch::Ambiguous { .. } | PlanMatch::Inferred { .. }
    ) {
        output.next_actions.push(
            "Ask the athlete which calendar event applies. Then repeat this comparison by activity_id with the confirmed numeric planned_event_id.".into(),
        );
    }
    if matches!(comparison.matching, PlanMatch::Unavailable) {
        output.next_actions.push(format!(
            "If the calendar is reachable again, repeat analyze_training with target_type 'single', activity_id {}, analysis_type 'intervals', and compare_with_plan true.",
            json!(activity_id),
        ));
    }
    let mut data = json!(comparison);
    data["activity_id"] = json!(activity_id);
    output.metadata.extra.insert("plan_comparison".into(), data);
}
