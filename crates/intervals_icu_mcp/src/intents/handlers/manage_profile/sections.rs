use crate::domains::coach::FitnessMetrics;
use crate::intents::ContentBlock;
use serde_json::Value;

/// Extract sport-setting entries from the flat or nested API shape.
pub(super) fn sport_settings_entries(
    sport_settings: &Value,
) -> Vec<&serde_json::Map<String, Value>> {
    if let Some(entries) = sport_settings.as_array() {
        return entries.iter().filter_map(Value::as_object).collect();
    }

    let Some(object) = sport_settings.as_object() else {
        return Vec::new();
    };

    if let Some(entries) = object.get("sports").and_then(Value::as_array) {
        entries.iter().filter_map(Value::as_object).collect()
    } else {
        vec![object]
    }
}

pub(super) fn sport_display_name(setting: &serde_json::Map<String, Value>) -> String {
    setting
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| {
            setting
                .get("types")
                .and_then(Value::as_array)
                .and_then(|types| types.iter().find_map(Value::as_str))
        })
        .unwrap_or("Unknown")
        .to_string()
}

/// Select the primary running sport, falling back to the first configured sport.
pub(super) fn primary_sport_setting<'a>(
    settings: &'a [&serde_json::Map<String, Value>],
) -> Option<&'a serde_json::Map<String, Value>> {
    settings
        .iter()
        .copied()
        .find(|setting| {
            setting
                .get("types")
                .and_then(Value::as_array)
                .is_some_and(|types| {
                    types.iter().any(|value| {
                        matches!(value.as_str(), Some("Run" | "TrailRun" | "VirtualRun"))
                    })
                })
        })
        .or_else(|| settings.first().copied())
}

/// Read the first numeric value from a set of aliases.
pub(super) fn get_number(setting: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<f64> {
    keys.iter().find_map(|key| {
        setting.get(*key).and_then(|value| {
            value
                .as_f64()
                .or_else(|| value.as_i64().map(|number| number as f64))
        })
    })
}

/// Render the athlete overview section.
pub(super) fn render_overview(
    sport_settings_value: &Value,
    wellness_for_today: Option<&Value>,
) -> ContentBlock {
    let settings = sport_settings_value.as_object();
    let wellness = wellness_for_today.and_then(Value::as_object);
    let age = settings
        .and_then(|object| object.get("age"))
        .and_then(Value::as_i64)
        .map(|age| age.to_string())
        .unwrap_or_else(|| "Not set".to_string());
    let weight = settings
        .and_then(|object| object.get("weight"))
        .and_then(Value::as_f64)
        .or_else(|| {
            wellness
                .and_then(|object| object.get("weight"))
                .and_then(Value::as_f64)
        })
        .map(|weight| format!("{weight:.1} kg"))
        .unwrap_or_else(|| "Not set".to_string());

    ContentBlock::markdown(format!(
        "Overview\n| Parameter | Value |\n|-----------|-------|\n| Age | {age} |\n| Weight | {weight} |"
    ))
}

/// Render heart-rate zone sections for configured sports.
pub(super) fn render_zones(sport_entries: &[&serde_json::Map<String, Value>]) -> Vec<ContentBlock> {
    let mut content = Vec::new();
    for sport in sport_entries.iter().take(3) {
        if let Some(zones) = sport.get("hr_zones").and_then(Value::as_array) {
            let sport_name = sport_display_name(sport);
            let rendered_ranges = format_hr_zone_ranges(zones);

            content.push(ContentBlock::markdown(format!("Zones ({sport_name})")));

            let mut rows = vec![vec!["Zone".to_string(), "HR Range".to_string()]];
            for (index, range) in rendered_ranges.iter().enumerate() {
                rows.push(vec![format!("Z{}", index + 1), range.clone()]);
            }
            content.push(ContentBlock::table(rows[0].clone(), rows[1..].to_vec()));
        }
    }
    content
}

/// Render threshold values for the primary sport.
pub(super) fn render_thresholds(
    sport_entries: &[&serde_json::Map<String, Value>],
) -> Vec<ContentBlock> {
    let mut content = Vec::new();
    let mut rows = vec![vec!["Parameter".to_string(), "Value".to_string()]];

    if let Some(primary) = primary_sport_setting(sport_entries) {
        let sport_name = sport_display_name(primary);
        content.push(ContentBlock::markdown(format!("Thresholds ({sport_name})")));

        if let Some(lthr) = get_number(primary, &["lthr", "threshold_lt_hr"]) {
            rows.push(vec!["LTHR".to_string(), format!("{lthr:.0} bpm")]);
        }
        if let Some(max_hr) = get_number(primary, &["max_hr"]) {
            rows.push(vec!["Max HR".to_string(), format!("{max_hr:.0} bpm")]);
        }
        if let Some(ftp) = get_number(primary, &["ftp"]) {
            rows.push(vec!["FTP".to_string(), format!("{ftp:.0} W")]);
        }
        if let Some(threshold_pace) = get_number(primary, &["threshold_pace"]) {
            rows.push(vec![
                "Threshold Pace".to_string(),
                format_threshold_pace(
                    threshold_pace,
                    primary.get("pace_units").and_then(Value::as_str),
                ),
            ]);
        }
        if let Some(load_order) = primary.get("load_order").and_then(Value::as_str) {
            rows.push(vec!["Load Order".to_string(), load_order.to_string()]);
        }
    }

    if rows.len() > 1 {
        content.push(ContentBlock::table(rows[0].clone(), rows[1..].to_vec()));
    } else {
        content.push(ContentBlock::markdown(
            "No threshold data available. Update thresholds in Intervals.icu.",
        ));
    }
    content
}

/// Render the fitness and load metrics section.
pub(super) fn render_metrics(
    fitness: Option<FitnessMetrics>,
    wellness_for_today: Option<&Value>,
) -> Vec<ContentBlock> {
    let mut content = vec![ContentBlock::markdown("Metrics".to_string())];
    let fitness = fitness
        .or_else(|| crate::engines::coach_metrics::parse_fitness_metrics(wellness_for_today));

    if let Some(fitness) = fitness {
        let mut rows = vec![vec!["Metric".to_string(), "Value".to_string()]];
        if let Some(ctl) = fitness.ctl {
            rows.push(vec!["CTL (Fitness)".to_string(), format!("{ctl:.1}")]);
        }
        if let Some(atl) = fitness.atl {
            rows.push(vec!["ATL (Fatigue)".to_string(), format!("{atl:.1}")]);
        }
        if let Some(tsb) = fitness.tsb {
            rows.push(vec!["TSB (Form)".to_string(), format!("{tsb:+.1}")]);
        }
        if let Some(load_state) = fitness.load_state {
            rows.push(vec!["Load State".to_string(), load_state]);
        }
        if let Some(ramp_rate) = fitness.ramp_rate {
            rows.push(vec![
                "Ramp Rate (CTL/wk)".to_string(),
                format!("{ramp_rate:+.2}"),
            ]);
        }

        if rows.len() > 1 {
            content.push(ContentBlock::table(rows[0].clone(), rows[1..].to_vec()));
        } else {
            content.push(ContentBlock::markdown(
                "No fitness metrics available for this athlete yet.".to_string(),
            ));
        }
    } else {
        content.push(ContentBlock::markdown(
            "No fitness metrics available for this athlete yet.".to_string(),
        ));
    }
    content
}

/// Values rendered after a threshold update.
#[derive(Clone, Copy)]
pub(super) struct ThresholdUpdateView<'a> {
    pub(super) source: &'a str,
    pub(super) apply: bool,
    pub(super) sport_type: &'a str,
    pub(super) old_aet: i64,
    pub(super) old_lt: i64,
    pub(super) new_aet_hr: i64,
    pub(super) new_lt_hr: i64,
    pub(super) gap_change: f64,
}

/// Render the threshold-update result table.
pub(super) fn render_threshold_update(view: &ThresholdUpdateView<'_>) -> Vec<ContentBlock> {
    let ThresholdUpdateView {
        source,
        apply,
        sport_type,
        old_aet,
        old_lt,
        new_aet_hr,
        new_lt_hr,
        gap_change,
    } = *view;
    let mut content = vec![ContentBlock::markdown(format!(
        "# Threshold Update\nSource: {source}\nApply to history: {}",
        if apply { "Yes" } else { "No" }
    ))];

    let mut rows = vec![vec![
        "Parameter".into(),
        "Old".into(),
        "New".into(),
        "Δ".into(),
    ]];
    rows.push(vec![
        "AeT HR".into(),
        format!("{old_aet} bpm"),
        format!("{new_aet_hr} bpm"),
        format!("+{} bpm", new_aet_hr - old_aet),
    ]);
    rows.push(vec![
        "LT HR".into(),
        format!("{old_lt} bpm"),
        format!("{new_lt_hr} bpm"),
        format!("+{} bpm", new_lt_hr - old_lt),
    ]);
    rows.push(vec![
        "AeT-LT Gap".into(),
        format!("{:.1}%", (old_lt - old_aet) as f64 * 100.0 / old_aet as f64),
        format!(
            "{:.1}%",
            (new_lt_hr - new_aet_hr) as f64 * 100.0 / new_aet_hr as f64
        ),
        format!("{:+.1}%", gap_change),
    ]);
    content.push(ContentBlock::table(rows[0].clone(), rows[1..].to_vec()));
    content.push(ContentBlock::markdown(format!(
        "Updated sport settings for {sport_type} via Intervals.icu API.{}",
        if apply {
            " Historical activities were queued for recalculation."
        } else {
            " Historical activity recalculation was skipped."
        }
    )));
    content
}

pub(super) fn format_hr_zone_ranges(zones: &[Value]) -> Vec<String> {
    let bounds = zones
        .iter()
        .filter_map(|value| {
            value
                .as_i64()
                .or_else(|| value.as_f64().map(|number| number.round() as i64))
        })
        .collect::<Vec<_>>();

    bounds
        .iter()
        .enumerate()
        .map(|(index, upper)| {
            if index == 0 {
                format!("≤ {upper} bpm")
            } else {
                let lower = bounds[index - 1] + 1;
                format!("{lower}-{upper} bpm")
            }
        })
        .collect()
}

pub(super) fn format_threshold_pace(value: f64, units: Option<&str>) -> String {
    match units {
        Some("MINS_KM") => {
            let total_seconds = (value * 60.0).round() as i64;
            format!("{}:{:02} /km", total_seconds / 60, total_seconds % 60)
        }
        Some("SECS_100M") => format!("{:.1} sec/100m", value * 60.0),
        Some(unit) => format!("{value:.2} {unit}"),
        None => format!("{value:.2}"),
    }
}
