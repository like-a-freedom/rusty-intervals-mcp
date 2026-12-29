use super::{PlanInputs, context::PlanningContext};
use crate::engines::shared::parse_activity_date;
use crate::intents::IntentError;
use chrono::{Datelike, Days, NaiveDate, NaiveDateTime};
use intervals_icu_client::{Event, EventCategory};

pub(super) const MAX_SESSION_SECONDS: i64 = 7 * 86400;

pub(super) fn is_session(event: &Event) -> bool {
    event.category == EventCategory::Workout || is_race_category(&event.category)
}

pub(super) fn calendar_range(inputs: &PlanInputs) -> Result<(NaiveDate, NaiveDate), IntentError> {
    let (start, end) = (inputs.start_date, inputs.end_date);
    let (before, after) = if let Some(hours) = inputs.min_recovery_hours {
        // A session may last up to seven days. Cover both previous finishes
        // and the end of the last draft session, including adjacent ISO weeks.
        let padding = (MAX_SESSION_SECONDS / 86400) as u32 + (hours / 24.0).ceil() as u32;
        (padding, padding)
    } else if inputs.max_sessions_per_week.is_some() {
        (
            start.weekday().num_days_from_monday(),
            6 - end.weekday().num_days_from_monday(),
        )
    } else {
        (0, 0)
    };
    start
        .checked_sub_days(Days::new(before.into()))
        .zip(end.checked_add_days(Days::new(after.into())))
        .ok_or_else(|| IntentError::validation("Calendar limits exceed the supported dates."))
}

pub(super) fn limit_violation(
    inputs: &PlanInputs,
    calendar: &[Event],
    draft: &[Event],
) -> Option<String> {
    if let Some(limit) = inputs.max_sessions_per_week {
        let mut weeks = std::collections::BTreeMap::new();
        let week =
            |event: &Event| parse_activity_date(&event.start_date_local).map(|d| d.iso_week());
        for w in draft.iter().filter_map(week) {
            *weeks.entry(w).or_insert(0usize) += 1;
        }
        for w in calendar.iter().filter(|e| is_session(e)).filter_map(week) {
            if let Some(count) = weeks.get_mut(&w) {
                *count += 1;
            }
        }
        if let Some((w, count)) = weeks
            .into_iter()
            .find(|(_, count)| *count > usize::from(limit))
        {
            return Some(format!(
                "Blocked by max_sessions_per_week. {}-W{:02} would have {count} sessions, above the limit of {limit}.",
                w.year(),
                w.week()
            ));
        }
    }
    let hours = inputs.min_recovery_hours?;
    let mut sessions = Vec::with_capacity(draft.len());
    for session in draft {
        let Ok(start) = session.start_date_local.parse::<NaiveDateTime>() else {
            return Some("Cannot verify min_recovery_hours without a local start time.".into());
        };
        if let Some(&(prior, duration)) = sessions.last()
            && let Some(reason) = recovery_conflict(prior, duration, start, hours)
        {
            return Some(reason);
        }
        sessions.push((start, session.moving_time));
    }
    // The draft is sorted and non-overlapping. Only its nearest neighbors
    // can constrain each existing session. Ignore calendar-only conflicts.
    for existing in calendar.iter().filter(|e| is_session(e)) {
        let Some((earliest, latest)) = start_bounds(&existing.start_date_local) else {
            return Some(format!(
                "Cannot verify min_recovery_hours. Check the calendar start at {}.",
                existing.start_date_local
            ));
        };
        let index = sessions.partition_point(|(date, _)| *date <= earliest);
        let conflict = sessions[..index]
            .last()
            .and_then(|&(prior, duration)| recovery_conflict(prior, duration, earliest, hours))
            .or_else(|| {
                sessions.get(index).and_then(|&(next, _)| {
                    recovery_conflict(latest, existing.moving_time, next, hours)
                })
            });
        if let Some(reason) = conflict {
            return Some(if earliest == latest {
                reason
            } else {
                format!(
                    "Confirm the start time on {} to verify min_recovery_hours.",
                    existing.start_date_local
                )
            });
        }
    }
    None
}

// For date-only entries, prove the gap for every possible start in that day.
fn start_bounds(local: &str) -> Option<(NaiveDateTime, NaiveDateTime)> {
    if let Ok(start) = local.parse::<NaiveDateTime>() {
        return Some((start, start));
    }
    let day = local.parse::<NaiveDate>().ok()?;
    Some((
        day.and_time(chrono::NaiveTime::MIN),
        day.succ_opt()?.and_time(chrono::NaiveTime::MIN),
    ))
}

fn recovery_conflict(
    start: NaiveDateTime,
    duration: Option<i64>,
    next: NaiveDateTime,
    hours: f64,
) -> Option<String> {
    let spacing = (next - start).as_seconds_f64();
    let too_close = |seconds: i64| (spacing - seconds as f64) / 3600.0 < hours;
    let Some(seconds) = duration.filter(|s| *s > 0) else {
        return too_close(MAX_SESSION_SECONDS).then(|| format!(
            "Cannot verify min_recovery_hours before {next}. Confirm the duration of the session at {start}."
        ));
    };
    too_close(seconds).then(|| format!(
        "Blocked by min_recovery_hours. Sessions at {start} and {next} leave less than {hours} hours after the first finishes."
    ))
}

/// A race event used to anchor periodization.
#[must_use]
pub(super) struct RaceAnchor {
    pub(super) date: String,
    pub(super) name: String,
    pub(super) category: String,
}

/// Keep calendar notes as context and protect dates with races or other commitments.
pub(super) fn detect_schedule_conflicts(
    context: &PlanningContext,
    draft: &[Event],
    explicit_sessions: bool,
    start_date: chrono::NaiveDate,
    end_date: chrono::NaiveDate,
) -> Vec<Event> {
    context
        .past_events
        .iter()
        .filter(|event| event.category != EventCategory::Note)
        .filter(|event| {
            if !explicit_sessions && !is_race_category(&event.category) {
                return true;
            }
            let date = parse_activity_date(&event.start_date_local);
            draft
                .iter()
                .any(|session| parse_activity_date(&session.start_date_local) == date)
        })
        .filter(|event| {
            parse_activity_date(&event.start_date_local)
                .is_some_and(|date| date >= start_date && date <= end_date)
        })
        .cloned()
        .collect()
}

/// Collect race anchors from the requested calendar window.
pub(super) fn collect_race_anchors(
    context: &PlanningContext,
    start_date: chrono::NaiveDate,
    end_date: chrono::NaiveDate,
) -> Vec<RaceAnchor> {
    context
        .past_events
        .iter()
        .filter(|event| is_race_category(&event.category))
        .filter(|event| {
            parse_activity_date(&event.start_date_local)
                .is_some_and(|date| date >= start_date && date <= end_date)
        })
        .map(|event| RaceAnchor {
            date: event.start_date_local.clone(),
            name: event.name.clone(),
            category: format!("{:?}", event.category),
        })
        .collect()
}

fn is_race_category(category: &EventCategory) -> bool {
    matches!(
        category,
        EventCategory::RaceA | EventCategory::RaceB | EventCategory::RaceC
    )
}
