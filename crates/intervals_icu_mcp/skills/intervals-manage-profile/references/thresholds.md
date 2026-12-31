# Changes and scope

For a supported update, start with `dry_run: true` and a unique `idempotency_token`. Show the proposed changes, then wait for approval. Keep the arguments and token, add the returned `preview_id` and set `dry_run: false`. With `stale_preview` start over with a new token. Never treat a completed journal entry as proof of the saved fields.

## Heart rate

Choose `sport_type` or `sport_settings_id` from the athlete's actual settings. If several settings match, ask which to use. Check all sports sharing the selected setting. Confirm `new_aet_hr` and `new_lt_hr` in bpm, plus `thresholds_source` (manual or lab_test). A workout estimate alone cannot authorize an update.

Show the selected sport and setting, old and new bpm, source and history choice. Stop for separate approval. For example, when the athlete supplied manual cycling thresholds and excluded history, preview with

```json
{"action":"update_thresholds","sport_type":"Ride","new_aet_hr":155,"new_lt_hr":175,"thresholds_source":"manual","apply_to_activities":false,"dry_run":true,"idempotency_token":"example-ride-1"}
```

Set `apply_to_activities` explicitly. There is no default. When history application is unavailable, no thresholds change. Ask before switching to false. Check `threshold_update` for the separate readbacks of AeT and LT and the history outcome. Missing values remain unknown.
