# Calendar checks

Identify calendar IDs with `analyze_training` and `include_sessions: true`. Use `target_event_ids` alone, or select one date or a complete range. A nonblank `target_description_contains` narrows a date selection by title or description. Omitting it selects every matching event.

For duration or step changes, check [workout timing](timing.md). For shifts or library copies, see [examples](examples.md).

Preview with `dry_run: true` and a unique `idempotency_token`. Check `metadata.changes`, selected IDs, original values, proposed fields, counts and conflicts. A preview makes zero writes. Resolve conflicts before approval. In consultation mode stop here.

Use `shift_days` to preserve local times or `new_date` for an exact start. For a new Workout set `new_type` or copy a library workout. For a sportless marker use `new_category: "PLAN"`. Create and edit normalize categories such as `RaceB` to `RACE_B`. Check the normalized fields.

For bulk deletion require distinct numeric IDs. Before creating a replacement, verify that `events_deleted` is positive and `status` is `verified`.

After separate approval repeat the exact arguments and token with `dry_run: false` and the returned `preview_id`. Edits, deletions and library copies require this receipt. It expires after 15 minutes or a restart. Changed selection, fields or destination calendar require a new preview and approval.

Inspect `events`, `mismatches`, `status` and `verification_scope`. Calendar readback cannot establish device delivery. After a timeout, cancellation, partial or unverified result, check `manage_profile` action `operation_status` with the original token and reconcile IDs before further writes. Never bypass an unknown result with a fresh token. On HTTP 429 wait for `Retry-After` and retry only missing previews.
