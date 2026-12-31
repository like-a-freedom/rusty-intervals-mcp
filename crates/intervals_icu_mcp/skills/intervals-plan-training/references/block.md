# Block constraints

Start with the athlete's goal, race priority, available days, weekly budget and protected sessions. Request `manage_profile` action `coaching_context` with the current athlete-local `date` and `planning: true`. Inspect `metadata.planning.sources` before asking about missing evidence. Read current recovery only if it matters today.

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
