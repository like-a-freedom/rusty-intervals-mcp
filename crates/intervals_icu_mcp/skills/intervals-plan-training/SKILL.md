---
{
  "name": "intervals-plan-training",
  "description": "Review and schedule an agreed training block with explicit sessions, rest days and calendar checks, or request a generic running template."
}
---

Check availability with `manage_profile` action `coaching_context`. Preview a new schedule with `plan_training` and `dry_run: true`. Supply `sessions` for an agreed plan. Omit them only to request a generic running template. Use `modify_training` for existing events.

- Before scheduling, read [block constraints](references/block.md) for availability, coverage and recovery limits.
- For intervals or mixed steps, read [workout syntax](references/planning.md).
- Before presenting a draft or writing, read [approval and readback](references/approval.md). In consultation mode stop after preview.
