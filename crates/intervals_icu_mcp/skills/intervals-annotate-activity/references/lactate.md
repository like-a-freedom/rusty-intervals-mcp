# Confirm the activity

Resolve one recording by ID or by local date. Check sport, start and athlete feedback. For manual completion, verify the planned event and exclude duplicate recordings before proceeding. Keep manual completion separate from rating and note edits. Use `mark_done_event_id` only after the athlete confirms completion. Pass the current `utc_offset_minutes` (−720 to 840, default UTC) so a workout near midnight is checked against the right local day. Show the planned workout in the preview and wait for approval.

Preview with `dry_run: true` and one `idempotency_token`. Check the selected ID and changes. After approval pass the same inputs and key with `dry_run: false` and the returned `preview_id`. If stale, review a fresh preview under a new key. In consultation mode stop after preview.

If the activity update succeeded but a comment is uncertain, check the activity and comments separately. Inspect `manage_profile` with `action: "operation_status"` and the original key. Run both returned `read_checks` directly without discovery when available. An accepted activity update still needs readback. A failed comment read leaves delivery unknown. Never send the combined change again to repair a missing comment.

## Blood lactate

Group CSV rows by local workout date, including reverse-ordered exports. Supply `lactate_samples` with `mmol_l` and a local `timestamp` (MM/DD/YYYY HH:MM, ISO or HH:MM), plus optional device and note. Inspect rep matches within 90 seconds after work and the `+MM:SS post` offsets. Correct a known meter drift with `clock_offset_s` and preview again.

The default description target upserts the `[Blood Lactate]` block and retains the athlete's prose. Use `merge_existing: true` to append samples. Check the block with `analyze_training`. Strava activities are read-only through this API.
