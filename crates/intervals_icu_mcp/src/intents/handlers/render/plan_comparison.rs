use serde_json::json;

use crate::engines::plan_comparison::{ComparisonCoverage, PlanComparison, PlanMatch};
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
        PlanMatch::Missing { event_id: None } => "No matching calendar event was found.".into(),
        PlanMatch::Unavailable { event_id: None, .. } => {
            "Calendar evidence was unavailable. The observed activity is still shown.".into()
        }
        PlanMatch::Missing { event_id: Some(id) } => {
            format!("Calendar event {id} could not be matched to the activity.")
        }
        PlanMatch::Unavailable {
            event_id: Some(id), ..
        } => {
            format!("Calendar event {id} was unavailable. The observed activity is still shown.")
        }
    }
}

pub(in crate::intents::handlers) fn append(
    output: &mut IntentOutput,
    activity_id: &str,
    analysis_type: &str,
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
            plan.target.unit.symbol(),
        ));
    }
    let coverage = match comparison.coverage {
        ComparisonCoverage::TargetCheckedByOrder => {
            "Matching uses the order of the structured efforts with similar durations. Pace is calculated from recorded speed."
        }
        ComparisonCoverage::Partial => {
            "Some efforts lack the recorded signal coverage needed to check the target."
        }
        ComparisonCoverage::EffortsUnmatched => {
            "The planned and observed efforts could not be associated confidently. Both are reported separately."
        }
        ComparisonCoverage::TargetsUnavailable => {
            "Comparable recorded plan targets are unavailable."
        }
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
    }
    if matches!(
        comparison.matching,
        PlanMatch::Ambiguous { .. } | PlanMatch::Inferred { .. }
    ) {
        output.next_actions.push(
            "Ask the athlete which calendar event applies. Then repeat this comparison by activity_id with the confirmed numeric planned_event_id.".into(),
        );
    }
    if let PlanMatch::Unavailable {
        event_id,
        athlete_selected,
    } = &comparison.matching
    {
        if let Some(first) = comparison.observed_efforts.first()
            && !output
                .metadata
                .extra
                .get("facts")
                .is_some_and(|f| f["recording"]["gap_count"].as_u64().unwrap_or_default() > 0)
        {
            output.next_actions.push(format!(
                "To inspect the recording while the plan is unavailable use analyze_training with target_type 'single', activity_id {}, analysis_type 'streams', stream_start_s {}, stream_end_s {}.",
                json!(activity_id),first.start_s,first.start_s+first.duration_s));
        }
        let selection = event_id
            .as_ref()
            .filter(|_| *athlete_selected)
            .map_or_default(|id| format!(", and planned_event_id {id}"));
        output.next_actions.push(format!(
            "If the calendar is reachable again, repeat analyze_training with target_type 'single', activity_id {}, analysis_type '{analysis_type}', compare_with_plan true{selection}.",
            json!(activity_id),
        ));
    }
    let mut data = json!(comparison);
    let efforts = &comparison.observed_efforts;
    let checked = efforts
        .iter()
        .filter(|e| e.in_target_range.is_some())
        .count();
    let planned = comparison
        .planned_set
        .as_ref()
        .map(|plan| plan.repetitions as usize);
    data["execution"] = json!({"planned":planned,"recorded":efforts.len(),"checked":checked,
        "within_target":efforts.iter().filter(|e|e.in_target_range==Some(true)).count(),
        "unconfirmed":planned.map(|n|n.saturating_sub(checked))});
    data["activity_id"] = json!(activity_id);
    output.metadata.extra.insert("plan_comparison".into(), data);
}
