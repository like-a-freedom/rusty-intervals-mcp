---
{
  "name": "intervals-manage-profile",
  "description": "Read goals, availability, profile, zones or write status. Update reported wellness and sport-specific heart-rate thresholds in Intervals.icu."
}
---

Use `manage_profile` with the smallest relevant action. Read selected sections with `get`.

- For planning with `coaching_context` or saving an agreed preference, read [calendar context](references/context.md).
- For heart rate changes, read [sport thresholds](references/thresholds.md).
- For `update_wellness` with reported daily scores, read [wellness](references/wellness.md).
- After a lost write response use `operation_status` with the original `idempotency_token`. Check the saved effect separately. Stop automatic retries if the outcome is unknown or unavailable.

Only save explicit athlete input. In consultation mode stop after preview.
