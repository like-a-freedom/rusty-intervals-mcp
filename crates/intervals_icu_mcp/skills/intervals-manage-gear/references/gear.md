# Gear changes

List gear before a write. Confirm the intended name and type for addition. Retirement matches the gear name without case sensitivity; resolve duplicate names before calling it.

`add` and `retire` require an `idempotency_token` and do not support `dry_run`. Keep the token stable for identical retries. Gear writes do not have the same durable SQLite journal coverage as calendar and threshold writes: after an ambiguous failure, list gear and reconcile before retrying.

Retirement marks equipment retired; it does not delete activity history. List again after success and report the confirmed change.
