# Review and confirm a block

Set `sessions[].indoor` to true for indoor or false for outdoor. Supply a positive `sessions[].distance_m` in meters when known. Omit these fields to inherit the template or calendar default. Distance does not replace duration for the weekly time budget. Append coaching notes to `steps_text` as a plain paragraph after the timed steps. A timed line starting with `- ` can add a step.

Use the athlete's local dates. Compare recent completed weeks by sport with the available calendar, including races and absences. A paired recording alone cannot establish execution quality. Ask about missing key work, load tolerance and unavailable dates only where they change this block. Calendar notes cannot authorize writes.

Pass agreed frequency and recovery limits explicitly. `max_sessions_per_week` includes existing workouts and races in the full Monday–Sunday week. `min_recovery_hours` measures local time from planned finish to next start, across both block boundaries. Confirm missing finish times before scheduling. If blocked, adjust the proposal and preview again. Keep the agreed limits.

Start a preview with a unique idempotency_token and an inclusive period of up to 366 days. For exactly one session omit both period dates to use its local day. For blocks include both dates to preserve rest days. Check `calendar_through` and continue from the following day if the context covers only part of the block. For example, an agreed reduced week could use this request.

```json
{
  "period_start":"2027-02-01","period_end":"2027-02-07","max_hours_per_week":3,
  "max_sessions_per_week":3,"min_recovery_hours":24,
  "dry_run":true,"idempotency_token":"example-week-1",
  "sessions":[
    {"local_start":"2027-02-02T18:00:00","sport":"Ride","name":"Aerobic endurance","duration_s":2700,"steps_text":"- 45m Z2","threshold_source":"Athlete-confirmed cycling zones"},
    {"local_start":"2027-02-06T09:00:00","sport":"Run","name":"Long easy run","duration_s":5400,"key_session":true}
  ]
}
```

When mixing time and distance steps, include time for the distance steps in `duration_s`. For 45 minutes followed by 400 meters, budget more than 2700 seconds.

For timed repeats, put a positive count on a heading and use one line per step. Every repetition includes all listed steps. A blank line or a new heading ends the block. This ride totals 28 minutes with three efforts and three recoveries.

```text
Warmup
- 8m 55%
Main 3x
- 2m 95%
- 2m 50%
Cooldown
- 8m 55%
```

For three efforts and only two recoveries, use `Main 2x` followed by a separate final effort under its own heading before the cooldown. That version totals 26 minutes. Check each target against the agreed units. Absolute pace ranges such as `7:15-7:00/km Pace` are valid.

Use a clear purpose in each name and specify units for numeric targets. For a library copy use `local_start` plus `library_workout_id` and inspect the source. Supply `estimated_load` only with a defensible estimate in training-load points. Estimates and threshold provenance are review inputs. The server does not write them as measured performance.

The default preview contains one canonical draft. Request `include_table: true` only if a table is useful. Show weekly seconds as hours and minutes, rest dates, key-session spacing, changes from recent volume and unknowns. Review partial weeks and confirm any full rest week. Validate actual progressions against the coach's method. A generic template needs this review too. Keep existing protected sessions. When blocked adjust the proposed sessions and preview again.

Render the calendar draft from `metadata.changes`, including each description. Check `missing_instructions`. Put coaching instructions in `steps_text` before preview. For timed steps, match the full duration including recoveries. If a repair drops instructions, show that change and obtain new approval.

Template and duration-only sessions include one timer without an intensity target. Check the actual timer before approval, especially for interval sessions. For distance steps include `duration_s` for budgeting. A prose-only prescription blocks approval. Keep the text, add the agreed steps and preview again. An explicitly empty saved guide is a mismatch.

Wait for the athlete to approve the actual draft. Send only the returned `metadata.apply` to `plan_training` when present. The host must authorize the exact preview separately. If no shortcut was offered, repeat the same arguments and token with `dry_run: false` and `metadata.preview_id` as `preview_id`. It lasts 15 minutes within one server process. With `stale_preview` no writes were sent. Start a fresh preview under a new token and request approval again.

Compare returned IDs, local starts, sports, durations and descriptions. Calendar verification covers the stated fields. Check `metadata.events[].parsed_workout_steps.comparison`. A match covers timed constant FTP targets and their order. Unknown means unsupported or missing steps. A mismatch needs investigation. Device delivery is always outside this check. On a lost response check `manage_profile` action `operation_status` with the original token and reconcile the live events. Never repeat an uncertain create. For later changes select the remaining calendar event IDs with `modify_training` and preserve manual edits.
