use chrono::NaiveDate;
use intervals_icu_client::ActivitySummary;

use crate::content::date::filter_activities_by_description;
use crate::engines::shared::parse_activity_date;
use crate::intents::IntentError;

/// Parse the race date accepted by the intent.
pub(super) fn parse_requested_date(value: &str) -> Result<NaiveDate, IntentError> {
    if value.eq_ignore_ascii_case("today") {
        return Ok(chrono::Local::now().date_naive());
    }

    NaiveDate::parse_from_str(value, "%Y-%m-%d")
        .map_err(|_| IntentError::validation(format!("Invalid race date: {value}")))
}

/// Classify an activity name using the race-name vocabulary.
pub(super) fn looks_like_race(name: Option<&str>) -> bool {
    let Some(name) = name else {
        return false;
    };
    let name = name.to_lowercase();
    [
        "race",
        "marathon",
        "half",
        "ultra",
        "10k",
        "5k",
        "triathlon",
        "trail",
        "skyrace",
        "vertical",
        "km vert",
    ]
    .iter()
    .any(|token| name.contains(token))
}

/// Select a race using the intent's date/description precedence.
pub(super) fn select_race<'a>(
    activities: &'a [ActivitySummary],
    date: Option<&str>,
    description_filter: Option<&str>,
) -> Result<Option<&'a ActivitySummary>, IntentError> {
    if matches!(date, Some("last_race")) {
        return Ok(activities
            .iter()
            .filter(|activity| looks_like_race(activity.name.as_deref()))
            .max_by_key(|activity| parse_activity_date(&activity.start_date_local)));
    }

    if let Some(date) = date {
        let target_date = parse_requested_date(date)?;
        return Ok(activities.iter().find(|activity| {
            parse_activity_date(&activity.start_date_local) == Some(target_date)
                && description_filter.is_none_or(|description| {
                    activity.name.as_ref().is_some_and(|name| {
                        name.to_lowercase().contains(&description.to_lowercase())
                    })
                })
        }));
    }

    if let Some(description) = description_filter {
        return Ok(filter_activities_by_description(activities, description)
            .first()
            .copied());
    }

    Ok(activities
        .iter()
        .find(|activity| looks_like_race(activity.name.as_deref()))
        .or_else(|| activities.first()))
}
