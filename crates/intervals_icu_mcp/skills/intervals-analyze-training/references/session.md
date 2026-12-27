# Session review

Prefer the exact `activity_id`. Resolve several recordings on the same day before interpreting results. Use `detailed` for context and `intervals` for repetition or split questions.

```json
{"target_type":"single","activity_id":"recorded-42","analysis_type":"intervals"}
```

Read `metadata.facts.activity_id` and `segments`. Each observed segment identifies its source. `start_s` and `end_s` use elapsed recording seconds. Upstream indices remain indices when timestamps are unavailable. Do not convert a missing time bound into a guessed duration. The response includes at most 100 segment observations.

Compare prescribed work, recorded laps, aligned signals, athlete comments and available lactate readings. Explain disagreement when it changes the conclusion. A recording link and a detected surge do not confirm the intended repetitions. The default workout grade does not verify execution.

For strength, `detailed` returns `metadata.workout_evidence.strength` when the recording contains exercises. It shows at most 15 exercises and 40 sets. Preserve recorded set types, `kg`, `reps`, `reps_max`, `seconds`, `meters` and RPE. Missing weights, units and ratings remain unknown. `truncated` identifies a bounded preview.

Use `annotate_activity` for authorized notes, recorded RPE or lactate changes. A race debrief belongs in `analyze_race`. Return the supported execution finding and one practical adjustment.
