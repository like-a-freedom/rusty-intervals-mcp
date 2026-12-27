---
{
  "name": "intervals-plan-training",
  "description": "Review and schedule an agreed training block with explicit sessions, rest days and calendar checks, or request a generic running template."
}
---

Start with the athlete's goal, race priority, available days, weekly budget and protected sessions. Read `manage_profile` action `coaching_context` with the current athlete-local `date` and `planning: true`. Inspect `metadata.planning.sources` before requesting missing evidence. Resolve only gaps that would change the proposed schedule. Read current recovery if it matters today.

Use `plan_training` with `dry_run: true` to show the block. Supply `sessions` to preserve an agreed schedule. Omitting them requests a generic template. In consultation mode stop after discussion and preview.

Read [block review and confirmation](references/planning.md) before constructing a draft or writing.
