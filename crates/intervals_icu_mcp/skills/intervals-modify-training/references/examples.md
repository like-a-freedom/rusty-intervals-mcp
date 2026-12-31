# Move or copy

Use `shift_days` for relative moves that preserve local time and spacing, or `new_date` for an exact local start. Select only the remaining events that need changes. Exclude protected races, rest days and manual edits. Check destination conflicts and obtain approval between preview and apply.

To place a library workout, use `action: create`, `library_workout_id` and `new_date`. The server copies its current sport, duration, name, description and indoor setting. Use `new_indoor` to choose indoor (`true`) or outdoor (`false`). Omit it to preserve the template or event setting. The template remains unchanged. Review the source fingerprint and use preview/apply. If the template changes, preview again.

```json
{"action":"modify","target_event_ids":["4101","4102"],"shift_days":1,"dry_run":true,"idempotency_token":"move-block-7"}
```

```json
{"action":"modify","target_event_ids":["4101","4102"],"shift_days":1,"dry_run":false,"preview_id":"<returned preview_id>","idempotency_token":"move-block-7"}
```

```json
{"action":"create","library_workout_id":27,"new_date":"2027-02-02T18:00:00","dry_run":true,"idempotency_token":"copy-library-27"}
```
