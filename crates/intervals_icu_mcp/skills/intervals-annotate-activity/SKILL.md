---
{
  "name": "intervals-annotate-activity",
  "description": "Record an athlete's feedback, lactate or notes on a completed activity, or confirm an unrecorded calendar workout."
}
---

Use `annotate_activity` for recordings. Prefer the exact `activity_id`. Use `modify_training` for planned events.

- Before any write, read [identity and approval](references/confirmation.md). Strava recordings are read-only.
- For reported ratings, use `icu_rpe` (1–10) and `feel` (1 strongest, 5 weakest). Never infer them from sensors.
- For meter readings, read [sample alignment](references/lactate.md).
- Only for confirmed completion without a recording, use `mark_done_event_id` separately. Stop if a device recording or pairing might exist.
