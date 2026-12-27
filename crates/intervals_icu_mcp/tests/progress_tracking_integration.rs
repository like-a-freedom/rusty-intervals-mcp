use std::collections::HashMap;

use intervals_icu_client::ActivitySummary;
use intervals_icu_mcp::domains::coach::AnalysisWindow;
use intervals_icu_mcp::domains::progress::{HypothesisDomain, TidDriftState, TrendState};
use intervals_icu_mcp::engines::progress_tracking::{build_progress_report, compute_tid_drift};
use serde_json::json;

#[test]
fn tid_drift_requires_two_complete_four_week_windows() {
    for weeks in 4..8 {
        let result = compute_tid_drift(&vec![(100.0, 0.0, 0.0); weeks]);
        assert!(
            !result.supported,
            "{weeks} weeks must not support a comparison"
        );
        assert!(result.entropy_prior_4w.is_none());
        assert!(result.entropy_recent_4w.is_none());
    }
}

#[test]
fn tid_drift_compares_only_the_two_latest_four_week_windows() {
    let mut weeks = vec![(100.0, 0.0, 0.0); 4];
    weeks.extend(vec![(1.0, 1.0, 1.0); 4]);
    weeks.extend(vec![(100.0, 0.0, 0.0); 4]);

    let result = compute_tid_drift(&weeks);
    let without_old_data = compute_tid_drift(&weeks[4..]);
    assert!(result.supported);
    assert_eq!(result.drift_state, TidDriftState::MoreConcentrated);
    assert_eq!(result.entropy_prior_4w, without_old_data.entropy_prior_4w);
    assert_eq!(result.entropy_recent_4w, without_old_data.entropy_recent_4w);
    assert!(result.entropy_prior_4w.unwrap() > 0.9);
    assert_eq!(result.entropy_recent_4w, Some(0.0));
}

#[test]
fn tid_drift_does_not_bridge_missing_calendar_weeks() {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    let activities: Vec<_> = (0..8)
        .map(|week| ActivitySummary {
            id: format!("activity-{week}"),
            start_date_local: (start
                + chrono::Duration::weeks(if week < 4 { week } else { week + 1 }))
            .to_string(),
            ..Default::default()
        })
        .collect();
    let details = activities
        .iter()
        .map(|activity| {
            (
                activity.id.clone(),
                json!({"icu_zone_times": [{"id": "Z1", "secs": 1000}]}),
            )
        })
        .collect();
    let window = AnalysisWindow::new(start, start + chrono::Duration::weeks(8));
    let report = build_progress_report(&json!([]), &activities, &details, &window);
    assert!(
        !report.tid_drift.supported,
        "missing weeks must not be silently skipped"
    );
    assert!(report.warnings.iter().any(|warning| warning.contains("8 consecutive weeks") && warning.contains("7 week(s)")));
}

#[test]
fn tid_drift_uses_weeks_ending_at_analysis_window_end() {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    let activities: Vec<_> = (0..8)
        .map(|week| ActivitySummary {
            id: format!("old-{week}"),
            start_date_local: (start + chrono::Duration::weeks(week)).to_string(),
            ..Default::default()
        })
        .collect();
    let details = activities
        .iter()
        .map(|activity| {
            (
                activity.id.clone(),
                json!({"icu_zone_times": [{"id": "Z1", "secs": 1000}]}),
            )
        })
        .collect();
    let window = AnalysisWindow::new(
        start,
        start + chrono::Duration::weeks(9) + chrono::Duration::days(2),
    );
    let report = build_progress_report(&json!([]), &activities, &details, &window);
    assert!(
        !report.tid_drift.supported,
        "old weeks must not replace the two empty most recent weeks"
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("6 week(s)"))
    );
}

#[test]
fn tid_drift_excludes_history_before_short_analysis_window() {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    let activities: Vec<_> = (0..12)
        .map(|week| ActivitySummary {
            id: format!("week-{week}"),
            start_date_local: (start + chrono::Duration::weeks(week)).to_string(),
            ..Default::default()
        })
        .collect();
    let details = activities
        .iter()
        .map(|activity| {
            (
                activity.id.clone(),
                json!({"icu_zone_times": [{"id": "Z1", "secs": 1000}]}),
            )
        })
        .collect();
    let window = AnalysisWindow::new(
        start + chrono::Duration::weeks(8),
        start + chrono::Duration::weeks(12) - chrono::Duration::days(1),
    );
    let report = build_progress_report(&json!([]), &activities, &details, &window);
    assert!(
        !report.tid_drift.supported,
        "older history must not extend the requested four-week period"
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("4 week(s)"))
    );
}

#[test]
fn tid_drift_excludes_out_of_window_activity_in_first_iso_week() {
    let monday = chrono::NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    let mut activities: Vec<_> = (0..8)
        .map(|week| ActivitySummary {
            id: format!("week-{week}"),
            start_date_local: (monday + chrono::Duration::weeks(week) + chrono::Duration::days(2))
                .to_string(),
            ..Default::default()
        })
        .collect();
    activities.push(ActivitySummary {
        id: "before-start".into(),
        start_date_local: monday.to_string(),
        ..Default::default()
    });
    let details = activities
        .iter()
        .map(|activity| {
            let zones = if activity.id == "before-start" {
                json!([{"id": "Z3", "secs": 1000}])
            } else {
                json!([{"id": "Z1", "secs": 1000}])
            };
            (activity.id.clone(), json!({"icu_zone_times": zones}))
        })
        .collect();
    let window = AnalysisWindow::new(
        monday + chrono::Duration::days(2),
        monday + chrono::Duration::weeks(7) + chrono::Duration::days(2),
    );
    let report = build_progress_report(&json!([]), &activities, &details, &window);
    assert!(report.tid_drift.supported);
    assert_eq!(report.tid_drift.entropy_prior_4w, Some(0.0));
}

#[test]
fn tid_drift_excludes_activities_after_analysis_window_end() {
    let start = chrono::NaiveDate::from_ymd_opt(2026, 1, 5).unwrap();
    let activities: Vec<_> = (0..9)
        .map(|week| ActivitySummary {
            id: format!("week-{week}"),
            start_date_local: (start + chrono::Duration::weeks(week)).to_string(),
            ..Default::default()
        })
        .collect();
    let details = activities
        .iter()
        .map(|activity| {
            (
                activity.id.clone(),
                json!({"icu_zone_times": [{"id": "Z1", "secs": 1000}]}),
            )
        })
        .collect();
    let window = AnalysisWindow::new(
        start,
        start + chrono::Duration::weeks(7) + chrono::Duration::days(2),
    );
    let report = build_progress_report(&json!([]), &activities, &details, &window);
    assert!(report.tid_drift.supported);
    assert_eq!(report.tid_drift.weekly_samples, 8);
}

#[test]
fn full_report_does_not_promote_volume_from_unavailable_tid() {
    let mut wellness_entries = Vec::new();
    for day in 0..28 {
        wellness_entries.push(json!({
            "date": format!("2026-01-{:02}", day + 1),
            "ctl": 55.0 + (day as f64 * 0.4),
            "hrv": 65.0,
        }));
    }
    for day in 28..56 {
        wellness_entries.push(json!({
            "date": format!("2026-02-{:02}", day - 27),
            "ctl": 66.0,
            "hrv": 64.0,
        }));
    }
    let wellness = json!(wellness_entries);

    let activities = vec![
        ActivitySummary {
            id: "act-1".into(),
            start_date_local: "2026-02-20".into(),
            training_load: Some(70),
            ..Default::default()
        },
        ActivitySummary {
            id: "act-2".into(),
            start_date_local: "2026-02-21".into(),
            training_load: Some(72),
            ..Default::default()
        },
        ActivitySummary {
            id: "act-3".into(),
            start_date_local: "2026-02-22".into(),
            training_load: Some(68),
            ..Default::default()
        },
    ];

    let details = HashMap::from([
        (
            "act-1".to_string(),
            json!({"icu_zone_times": [{"id": "Z1", "secs": 1800}, {"id": "Z2", "secs": 600}, {"id": "Z3", "secs": 300}], "icu_training_load": 70, "polarization_index": 0.88}),
        ),
        (
            "act-2".to_string(),
            json!({"icu_zone_times": [{"id": "Z1", "secs": 1700}, {"id": "Z2", "secs": 700}, {"id": "Z3", "secs": 300}], "icu_training_load": 72, "polarization_index": 0.85}),
        ),
        (
            "act-3".to_string(),
            json!({"icu_zone_times": [{"id": "Z1", "secs": 1900}, {"id": "Z2", "secs": 500}, {"id": "Z3", "secs": 200}], "icu_training_load": 68, "polarization_index": 0.91}),
        ),
    ]);

    let window = AnalysisWindow::new(
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        chrono::NaiveDate::from_ymd_opt(2026, 2, 25).unwrap(),
    );

    let report = build_progress_report(&wellness, &activities, &details, &window);
    assert!(report.plateau.plateau_detected);
    assert_eq!(report.plateau.trend, TrendState::Flat);
    assert!(!report.hypotheses.is_empty());
    assert!(!report.tid_drift.supported);
    assert_eq!(report.hypotheses[0].domain, HypothesisDomain::Recovery);
}

#[test]
fn report_degrades_gracefully_without_activity_details() {
    let wellness = json!([
        {"date": "2026-01-01", "ctl": 60.0, "hrv": 65.0},
        {"date": "2026-01-02", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-03", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-04", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-05", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-06", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-07", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-08", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-09", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-10", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-11", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-12", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-13", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-14", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-15", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-16", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-17", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-18", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-19", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-20", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-21", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-22", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-23", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-24", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-25", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-26", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-27", "ctl": 60.0, "hrv": 64.0},
        {"date": "2026-01-28", "ctl": 60.0, "hrv": 64.0}
    ]);

    let activities = vec![ActivitySummary {
        id: "act-1".into(),
        start_date_local: "2026-01-28".into(),
        training_load: Some(60),
        ..Default::default()
    }];

    let window = AnalysisWindow::new(
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        chrono::NaiveDate::from_ymd_opt(2026, 1, 28).unwrap(),
    );

    let report = build_progress_report(&wellness, &activities, &HashMap::new(), &window);
    assert!(
        report
            .warnings
            .iter()
            .any(|warning| warning.contains("TID drift unavailable"))
    );
}

#[test]
fn personal_baselines_computed_with_enough_wellness_history() {
    let mut entries = Vec::new();
    for day in 1..=61 {
        entries.push(json!({
            "date": format!("2026-01-{:02}", day),
            "hrv": 60.0,
            "resting_hr": 55.0,
            "ctl": if day <= 35 { 50.0 } else { 55.0 },
        }));
    }
    let wellness = json!(entries);
    let window = AnalysisWindow::new(
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        chrono::NaiveDate::from_ymd_opt(2026, 3, 2).unwrap(),
    );

    let report = build_progress_report(&wellness, &[], &HashMap::new(), &window);
    assert!(
        report.hrv_personal_baseline.is_some(),
        "HRV baseline should be computed with 61 days of data"
    );
    assert!(
        report.resting_hr_personal_baseline.is_some(),
        "RHR baseline should be computed with 61 days of data"
    );

    let hrv = report.hrv_personal_baseline.unwrap();
    assert_eq!(hrv.recent_sample_count, 7);
    assert!(hrv.baseline_sample_count >= 14);
    assert!(hrv.baseline_span_days >= 28);
    assert_eq!(hrv.metric, "lnRMSSD");
}

#[test]
fn personal_baselines_absent_without_wellness_history() {
    let wellness = json!([]);
    let window = AnalysisWindow::new(
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        chrono::NaiveDate::from_ymd_opt(2026, 2, 1).unwrap(),
    );

    let report = build_progress_report(&wellness, &[], &HashMap::new(), &window);
    assert!(
        report.hrv_personal_baseline.is_none(),
        "HRV baseline should be None with no wellness data"
    );
    assert!(
        report.resting_hr_personal_baseline.is_none(),
        "RHR baseline should be None with no wellness data"
    );
}

#[test]
fn personal_baselines_absent_with_too_few_days() {
    let mut entries = Vec::new();
    // Only 10 days of data — insufficient for baseline (needs 14+ baseline days)
    for day in 1..=10 {
        entries.push(json!({
            "date": format!("2026-01-{:02}", day),
            "hrv": 60.0,
            "resting_hr": 55.0,
            "ctl": 50.0,
        }));
    }
    let wellness = json!(entries);
    let window = AnalysisWindow::new(
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        chrono::NaiveDate::from_ymd_opt(2026, 1, 15).unwrap(),
    );

    let report = build_progress_report(&wellness, &[], &HashMap::new(), &window);
    assert!(
        report.hrv_personal_baseline.is_none(),
        "HRV baseline should be None with only 10 days of data"
    );
    assert!(
        report.resting_hr_personal_baseline.is_none(),
        "RHR baseline should be None with only 10 days of data"
    );
}

#[test]
fn personal_baselines_computed_from_id_dates() {
    // Real Intervals.icu wellness entries carry the day in `id`, not `date`.
    let start = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
    let mut entries = Vec::new();
    for day in 0..61 {
        let date = start + chrono::Duration::days(day);
        entries.push(json!({
            "id": date.format("%Y-%m-%d").to_string(),
            "hrv": 60.0,
            "resting_hr": 55.0,
            "ctl": if day < 35 { 50.0 } else { 55.0 },
        }));
    }
    let wellness = json!(entries);
    let window = AnalysisWindow::new(
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        chrono::NaiveDate::from_ymd_opt(2026, 3, 3).unwrap(),
    );

    let report = build_progress_report(&wellness, &[], &HashMap::new(), &window);
    assert!(
        report.hrv_personal_baseline.is_some(),
        "HRV baseline should be computed from id-dated entries"
    );
    assert!(
        report.resting_hr_personal_baseline.is_some(),
        "RHR baseline should be computed from id-dated entries"
    );
}

#[test]
fn personal_baselines_accept_canonical_resting_hr_keys() {
    // The progress engine must honor the same resting-HR key set as the
    // wellness parser (`resting_hr_bpm`, `avgSleepingHR`), not just the
    // two most common aliases.
    let start = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
    let mut entries = Vec::new();
    for day in 0..61 {
        let date = start + chrono::Duration::days(day);
        let rhr_key = if day % 2 == 0 {
            "resting_hr_bpm"
        } else {
            "avgSleepingHR"
        };
        let mut entry = serde_json::Map::new();
        entry.insert("id".to_string(), json!(date.format("%Y-%m-%d").to_string()));
        entry.insert("hrv".to_string(), json!(60.0));
        entry.insert(rhr_key.to_string(), json!(55.0));
        entries.push(serde_json::Value::Object(entry));
    }
    let wellness = json!(entries);
    let window = AnalysisWindow::new(
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        chrono::NaiveDate::from_ymd_opt(2026, 3, 3).unwrap(),
    );

    let report = build_progress_report(&wellness, &[], &HashMap::new(), &window);
    assert!(
        report.resting_hr_personal_baseline.is_some(),
        "RHR baseline should build from resting_hr_bpm/avgSleepingHR keys"
    );
}

#[test]
fn personal_baseline_ignores_rhr_sensor_dropouts() {
    // Weekly zero-dropouts must not drag the resting-HR personal baseline:
    // 61 days at 55 bpm with every 7th day at 0 still means ~55.
    let start = chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap();
    let mut entries = Vec::new();
    for day in 0..61 {
        let date = start + chrono::Duration::days(day);
        let rhr = if day % 7 == 0 { 0.0 } else { 55.0 };
        entries.push(json!({
            "id": date.format("%Y-%m-%d").to_string(),
            "hrv": 60.0,
            "restingHR": rhr,
        }));
    }
    let wellness = json!(entries);
    let window = AnalysisWindow::new(
        chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
        chrono::NaiveDate::from_ymd_opt(2026, 3, 3).unwrap(),
    );

    let report = build_progress_report(&wellness, &[], &HashMap::new(), &window);
    let baseline = report
        .resting_hr_personal_baseline
        .expect("RHR baseline should build despite dropouts");
    assert!(
        (baseline.baseline_mean_60d - 55.0).abs() < 1.0,
        "dropouts must be excluded, got mean {}",
        baseline.baseline_mean_60d
    );
}
