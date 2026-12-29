# Preview and apply

Inspect affected dates with `analyze_training` and `include_sessions: true`. Identify each calendar event ID. A recorded activity ID identifies a different object.

Space out batch previews. On HTTP 429 wait for `Retry-After` and retry only missing dry runs with the original payloads and tokens. If a write outcome is unclear, stop and check operation status and the calendar before doing anything else.

For modification or deletion, prefer `target_event_ids`. Do not combine IDs with date or text selectors. Review `changes`, `would_modify`, `would_delete` and any conflicts. Preview counters for actual writes are zero.

Bulk deletion requires distinct numeric IDs. If a selected ID is missing or invalid, inspect the calendar and preview the corrected selection. Create a replacement only after a nonempty deletion is verified.

Call with `dry_run: true` and an `idempotency_token`. After the user authorizes the displayed changes, repeat the same arguments with `dry_run: false` and the returned `preview_id`. The preview expires after 15 minutes. A server restart invalidates open previews. Changed selection, fields or destination calendar require a new preview. A preview token does not establish human consent.

Use `shift_days` to move selected IDs together while preserving local times and spacing. Exclude protected races, rest days and manually edited sessions from the selected IDs. Inspect destination conflicts. Use `new_date` for an exact new local start. Set `new_type` explicitly when creating a Workout. Non-workout categories include Sick, Injured, Holiday, Note and RaceA/B/C. Unknown categories are rejected.

Create and edit normalize `new_category` before preview and write. For example, `Workout` becomes `WORKOUT` and `RaceB` becomes `RACE_B`. To create an informational marker, use `PLAN` and omit `new_type`. Inspect any category or sport mismatch before further changes.

Use `new_duration_s` for exact seconds, or `new_duration` in H:MM. If both are supplied, they must agree. Keep Workout Builder targets and units in `new_description`. Creation can derive duration from unambiguous timed steps. A supplied duration must match the timed steps plus any time needed for separate distance steps.

Use `new_distance_m` for positive meters. Omit it to preserve the event or inherit the template distance. For a race with no expected finish time, leave duration unset and keep any cutoff in the description. Check `distance` in the preview and in `events[].actual` after saving.

Each repeat includes its full recovery. Start the next section with a heading or blank line. For three efforts and only two recoveries, repeat the pair twice, then list the last effort outside the block. Use explicit pace units such as `7:15-7:00/km Pace`.

For a future workout, append notes as plain text after a blank line below all steps. Keep all existing steps because `new_description` replaces the full text. Avoid step prefixes and repeat markers in notes. Separate comments require a recorded activity.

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

After apply, inspect `events`, `mismatches`, `status` and `verification_scope`. Calendar-field verification covers the saved fields shown in the response. Parsed workout steps can be unavailable. Report that limit instead of claiming device delivery or full target verification.

After a timeout, cancellation, partial result or `unverified` status, reconcile the returned IDs before further writes. Already-dispatched changes may have completed. Retry an identical confirmed write only with its original token. Never use a new token to bypass an unknown outcome.

For remaining weeks, select only affected IDs. Review the identity and original values in `changes[].before` against `fields`. Unchanged descriptions can be omitted from this view. The complete selection still guards the apply.
