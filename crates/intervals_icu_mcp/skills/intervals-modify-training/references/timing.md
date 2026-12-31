# Workout timing

Use positive `new_duration_s` for seconds or `new_duration` for H:MM. If both are present they must agree. Creation can infer a duration from timed steps alone.

An edit keeps omitted fields. Compare the resulting duration with the full description for **each** event. If the preview omits the retained field, inspect the event. When changing the total, send the corrected duration and complete `new_description` together. Keep targets and coaching notes. One incompatible event blocks the entire batch before any update.

Every timed step and repeat count must be positive. Include every recovery. This example totals 1,800 seconds.

```json
{"action":"modify","target_event_ids":["4101"],"new_duration_s":1800,"new_description":"Main 3x\n- 8m Z3\n- 2m Z1","dry_run":true,"idempotency_token":"ride-30"}
```

A separate distance step needs extra time. For 30 minutes plus 400 meters, budget more than 1,800 seconds. A distance cue inside a timed step adds no extra time.

Use `new_distance_m` for positive meters. Omit it to preserve the event or inherit the template distance. For a race with no expected finish time, leave duration unset and keep any cutoff in the description. Check `distance` in the preview and in `events[].actual` after saving.

Each repeat includes its full recovery. Start the next section with a heading or blank line. For three efforts and only two recoveries, repeat the pair twice, then list the last effort outside the block. Use explicit pace units such as `7:15-7:00/km Pace`.

For a future workout, append notes as plain text after a blank line below all steps. Keep all existing steps because `new_description` replaces the full text. Avoid step prefixes and repeat markers in notes. Separate comments require a recorded activity.
