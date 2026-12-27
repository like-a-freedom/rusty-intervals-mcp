# Period review

Set `period_start` and `period_end`. Use the exact upstream `sport` when the question concerns one discipline. `workout_type` in comparisons remains a session-name filter.

For time and distance, start with a compact summary. It uses projected activity rows when available and avoids per-session details and streams.

```json
{"target_type":"period","period_start":"2026-12-01","period_end":"2026-12-07","analysis_type":"summary","metrics":["time","distance"]}
```

For a coaching review, use `coach_review`. It returns weekly facts, calendar obligations and named gaps without loading each session's details.

```json
{"target_type":"period","period_start":"2026-12-21","period_end":"2027-01-03","analysis_type":"coach_review","sport":"Run"}
```

Read `metadata.facts` before interpreting the prose. `recorded` contains the completed recordings. `planned` and `calendar` contain separate calendar evidence. `adherence` counts explicit recording links among due workout obligations. Future obligations have no denominator. A technical link does not confirm key work or the athlete's execution. Inspect `matches` and its candidate IDs when a pair is ambiguous.

Use `by_sport_week`, `load_coverage` and `unknowns` for a block review. A missing weekly load remains null. Intensity groups in `metadata.intensity` sum observed zone seconds per sport. They include coverage and an explicit approximation for the zone-number mapping. Entries marked `icu_ignore_time` stay visible as recordings and are excluded from time and distance totals.

Request `include_sessions` or `detailed` only when the individual evidence can change the decision. Opt into `include_plan_context` when the assigned plan matters. `next_read`, when present, suggests a useful read. It does not authorize a calendar change.

Use `compare_periods` for two explicit windows and `track_progress` for trailing load and comparable-effort evidence. For an unmapped field, inspect the active catalog and use an available read-only fallback. Return the supported finding, named gaps and one adjustment to discuss.

An explicit `etvs` request requires observed zone measurements and can fetch session details. After a calendar rate limit, the response keeps recorded facts and marks `calendar_coverage` unknown. Do not treat that state as an empty calendar.
