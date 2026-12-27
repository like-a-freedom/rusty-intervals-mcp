---
{
  "name": "intervals-annotate-activity",
  "description": "Record an athlete's feedback, lactate or notes on a completed activity, or confirm an unrecorded calendar workout."
}
---

Use `annotate_activity` with an exact `activity_id` when available. Put reported exertion in `icu_rpe` (1–10) and feeling in `feel` (1 strongest, 5 weakest). Never infer either value from sensors.

Use `mark_done_event_id` alone with confirmation arguments only when the athlete explicitly completed a workout without a recording. This creates a manual activity. Stop if a device recording or pairing might exist. For a planned calendar change use `modify_training`.

Read [confirmation and sample alignment](references/lactate.md) before any write.
