# Blood lactate

Before saving samples, check [identity and approval](confirmation.md). Apply the approved `preview_id` only once. If the result is unclear, inspect `operation_status` before another write.

Group CSV rows by local workout date, including reverse-ordered exports. Supply `lactate_samples` with `mmol_l` and a local `timestamp` (MM/DD/YYYY HH:MM, ISO or HH:MM), plus optional device and note. Inspect rep matches within 90 seconds after work and the `+MM:SS post` offsets. Correct a known meter drift with `clock_offset_s` and preview again.

The default description target upserts the `[Blood Lactate]` block and retains the athlete's prose. Use `merge_existing: true` to append samples. Check the block with `analyze_training`. Strava activities are read-only through this API.
