# Changes and scope

For a supported update, start with `dry_run: true` and a unique `idempotency_token`. Show the proposed changes, then wait for approval. Keep the arguments and token, add the returned `preview_id` and set `dry_run: false`. With `stale_preview` start over with a new token. Never treat a completed journal entry as proof of the saved fields.

## Heart rate

Choose `sport_type` or `sport_settings_id` from the athlete's actual settings. If several settings match, ask which to use. Check all sports sharing the selected setting. Confirm `new_aet_hr` and `new_lt_hr` in bpm, plus `thresholds_source` (manual or lab_test). A workout estimate alone cannot authorize an update.

Show the selected sport and setting, old and new bpm, source and history choice. Stop for separate approval. For example, when the athlete supplied manual cycling thresholds and excluded history, preview with

```json
{"action":"update_thresholds","sport_type":"Ride","new_aet_hr":155,"new_lt_hr":175,"thresholds_source":"manual","apply_to_activities":false,"dry_run":true,"idempotency_token":"example-ride-1"}
```

Set `apply_to_activities` explicitly. There is no default. When history application is unavailable, no thresholds change. Ask before switching to false. Check `threshold_update` for the separate readbacks of AeT and LT and the history outcome. Missing values remain unknown.

## Daily report

Use the athlete's local YYYY-MM-DD and only the fields they reported in `wellness`. Scores range from 1 to 4. Sleep duration uses `sleepSecs`. Confirm the meaning of any ambiguous rating. Report the readback verdict separately from acceptance.

## Calendar context

Save only an expressly agreed rule. Use `modify_training` to preview a NOTE with `new_name` exactly `Coaching context`, effective date in `new_date` and this kind of JSON string in `new_description`.

```json
{"kind":"availability","value":"No Friday sessions","confirmed_on":"2026-12-01","valid_until":"2026-12-18"}
```

Use one of goal, availability, constraint, preference, phase or race_priority. Limit the value to 512 UTF-8 bytes and validity to 365 days from the note date. Read back `coaching_context` on the effective date. If rules disagree, ask the athlete before planning.

Planning adds four trailing seven-day windows by sport before the local date, wellness on that date, current settings and 84 days ahead. Inspect `metadata.planning.sources`. Empty means no rows, missing means observations lack the requested measurements, unavailable means the read failed. Treat unconfirmed sessions as unresolved. Check missing counts, skipped rows and both truncation flags before inferring a trend.
