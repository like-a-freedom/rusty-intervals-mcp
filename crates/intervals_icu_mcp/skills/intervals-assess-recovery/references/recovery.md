# Recovery evidence

Set `for_activity` to `easy`, `intensity`, `long` or `race` when the intended session is known. `period_days` sets the lookback (1–366 days, default 7). The assessment uses the current date and fetches additional history for personal baselines.

```json
{"for_activity":"intensity","period_days":7}
```

Read `metadata.facts.status`, `evidence` and `wellness_coverage`. `observed_days` covers seven calendar days. `latest_observed_date` describes measurement freshness. Several old observations do not become current evidence because they were fetched today.

`insufficient_data` cannot authorize a session. Absence of detected alerts is limited to the evidence available. Preserve known adverse signals when other measurements are missing. Ask the one question that can change the decision, such as how the last workout felt.

Compare sleep, personal HRV and resting-HR baselines, load and athlete feedback. Do not invent a baseline or infer a diagnosis from a label. For another date, use dated evidence and state what cannot be reconstructed. Calendar changes require separate authorization.
