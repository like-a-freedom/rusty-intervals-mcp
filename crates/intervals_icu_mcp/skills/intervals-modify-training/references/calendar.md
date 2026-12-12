# Preview and apply

Inspect the affected dates with `analyze_training` and `include_sessions: true`. Narrow broad description matches and date ranges before applying an edit.

Call `modify_training` with `dry_run: true` to inspect the proposed action. Include the required `idempotency_token`. Review the matched scope; resolve ambiguity before writing. Preview is not a reservation: the calendar may change before apply.

Apply the authorized change with `dry_run: false`. Reuse the token for retries of the identical write; changed parameters describe a new operation. Do not switch tokens to bypass a conflict or unknown outcome.

After a timeout, cancellation or partial result, inspect the calendar before retrying. Already-dispatched writes may have completed. Verify the affected dates and report confirmed changes separately from unresolved outcomes.
