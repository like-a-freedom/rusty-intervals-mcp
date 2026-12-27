# Race debrief

Select the exact recorded `activity_id` when known. Omit date and description selectors in that call.

```json
{"activity_id":"recorded-race-42","analysis_type":"performance","compare_to_planned":true}
```

Verify `metadata.facts.activity_id` and `local_start`. For several same-day recordings, identify the intended race before interpreting its result. Compare execution with the athlete's stated plan, pacing and available conditions. Distinguish an observed change from its possible cause.

Read `segments` for source and elapsed-time bounds. Unknown elapsed bounds remain null. Use `analyze_training` with the returned ID and `analysis_type` set to `intervals` when detailed execution can resolve the question.

Current optional wellness and fitness context cannot reconstruct race-day readiness. A readiness scenario does not predict the next race. `future_readiness.status` makes that limit explicit. Treat nutrition and heat estimates as model output unless supported by recorded intake or conditions.

Return what worked, the strongest supported limiter and one lesson for the next block. Change the calendar only when requested.
