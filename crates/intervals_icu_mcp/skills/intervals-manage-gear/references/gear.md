# Gear changes

List the inventory first. Confirm the new name and type for `add`. For `retire` confirm the exact item. A name match ignores case. Stop on duplicates. Retirement leaves activity history intact.

Neither write supports dry_run. Ask for approval before calling. Use one `idempotency_token` per change. The standard server journals gear writes. For a lost response check `manage_profile` with `action: "operation_status"` and the original token, then list gear again.

Treat an unverified response or a missing ID as unresolved. Check the saved item and retirement date. Avoid a second add when the first may already have succeeded.
