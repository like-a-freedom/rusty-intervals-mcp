# Workout syntax

Before writing, check [approval and readback](approval.md). Use the approved `preview_id` only with its original draft. On `stale_preview` preview again. For an uncertain result check `operation_status` before any retry.

Set `sessions[].indoor` to true for indoor or false for outdoor. Supply a positive `sessions[].distance_m` in meters when known. Omit these fields to inherit the template or calendar default. Distance does not replace duration for the weekly time budget. Append coaching notes to `steps_text` as a plain paragraph after the timed steps. A timed line starting with `- ` can add a step.

When mixing time and distance steps, include time for the distance steps in `duration_s`. For 45 minutes followed by 400 meters, budget more than 2700 seconds.

For timed repeats, put a positive count on a heading and use one line per step. Every repetition includes all listed steps. A blank line or a new heading ends the block. This ride totals 28 minutes with three efforts and three recoveries.

```text
Warmup
- 8m 55%
Main 3x
- 2m 95%
- 2m 50%
Cooldown
- 8m 55%
```

For three efforts and only two recoveries, use `Main 2x` followed by a separate final effort under its own heading before the cooldown. That version totals 26 minutes. Check each target against the agreed units. Absolute pace ranges such as `7:15-7:00/km Pace` are valid.

Include `threshold_source` when targets depend on athlete zones. Use a clear purpose in each name and specify units for numeric targets. For a library copy use `local_start` plus `library_workout_id` and inspect the source. Supply `estimated_load` only with a defensible estimate in training-load points. Estimates and threshold provenance are review inputs. The server does not write them as measured performance.

Template and duration-only sessions include one timer without an intensity target. Check the actual timer before approval, especially for interval sessions. For distance steps include `duration_s` for budgeting. A prose-only prescription blocks approval. Keep the text, add the agreed steps and preview again. An explicitly empty saved guide is a mismatch.
