# Race debrief

Compare execution with the athlete's stated plan, pacing and available terrain or conditions. Distinguish observed slowing from an explanation for it.

If splits or stream behavior would resolve a material question, call `analyze_training` with `target_type: "single"`, `analysis_type: "intervals"` and the race's `activity_id` or date. Resolve multiple same-day activities before analysis.

Do not reconstruct race-day readiness from today's `assess_recovery` result. Treat nutrition or heat estimates as model output unless supported by recorded intake or conditions.

Return what worked, the strongest supported limiter and the next-block lesson. Do not change the calendar during a debrief unless requested.
