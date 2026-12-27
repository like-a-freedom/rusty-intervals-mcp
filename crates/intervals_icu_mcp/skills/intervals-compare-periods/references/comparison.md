# Comparison rules

Set both date ranges and useful labels. `sport` selects an exact recorded upstream sport. `workout_type` filters session names such as intervals or tempo. Avoid inferring sport from a workout's title.

```json
{"period_a_start":"2026-12-01","period_a_end":"2026-12-07","period_b_start":"2026-11-01","period_b_end":"2026-11-07","period_a_label":"December","period_b_label":"November","sport":"Run","metrics":["volume","tss"]}
```

The server orders periods by start date. Delta means `(later - earlier) / earlier`. Labels follow their windows. Inspect `metadata.facts.later` and `earlier` for dates, units, recorded counts and load coverage. Totals from different window lengths require that context. A zero or missing baseline cannot establish a percentage gain.

Future obligations are separate from recorded sessions. Adherence describes explicit links for due workouts. Missing training load cannot support a zero-load comparison. `metadata.intensity` keeps time-weighted zone evidence separate by period and sport.

For performance questions, check comparable effort, purpose, duration and conditions. Name terrain, heat, phase or threshold changes only as observed facts or explicit unknowns. Return the main supported difference and its consequence for the user's question.

Specify the exact sport for both windows. The server filters known other sports before detail reads. Check coverage when the sport is missing.
