# Bounded queries

1. Search `discover_raw_data` with a focused `query` or `tag`.
2. Inspect the returned `operation_id` with `discover_raw_data`. Use its parameter schema and response fields; do not guess an operation ID.
3. Call `query_raw_data` with that ID, required `params` and a small `fields` projection. Athlete identity is injected from authentication; omit `athlete_id` and credentials.

Only eligible GET JSON operations are exposed. Writes and file downloads are unavailable. Arrays use `limit` and `offset`; inspect returned pagination metadata before claiming completeness. Projection accepts top-level keys and dot paths. A 48 KB response cap requires narrower fields or a smaller result window.

Preserve units, dates and provenance when joining raw evidence to an intent result. Empty results, redacted values and unavailable fields are different states. Stop once the named evidence gap is resolved.
