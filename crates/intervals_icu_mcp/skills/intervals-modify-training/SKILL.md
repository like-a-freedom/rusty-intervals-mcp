---
{
  "name": "intervals-modify-training",
  "description": "Create, change or delete calendar events in Intervals.icu. Use for targeted rescheduling and calendar edits, with preview support."
}
---

Use `modify_training` for calendar events and copies of library workouts. Prefer exact `target_event_ids` when changing existing events. For completed workout feedback, use `annotate_activity`.

Read [preview and apply](references/calendar.md) before writing. Changes and deletion require a matching `preview_id`. Keep the user's authorization separate from the preview token.
