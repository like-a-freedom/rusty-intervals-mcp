# Daily report

For a supported update, start with `dry_run: true` and a unique `idempotency_token`. Show the proposed changes, then wait for approval. Keep the arguments and token, add the returned `preview_id` and set `dry_run: false`. With `stale_preview` start over with a new token. Never treat a completed journal entry as proof of the saved fields.

Use the athlete's local YYYY-MM-DD and only the fields they reported in `wellness`. Scores range from 1 to 4. Sleep duration uses `sleepSecs`. Confirm the meaning of any ambiguous rating. Report the readback verdict separately from acceptance.
