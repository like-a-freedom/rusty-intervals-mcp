# Progress evidence

Choose `period_weeks` from the user's horizon. The supported trailing range is 4 to 24 weeks. Set an exact upstream `sport` when comparing one discipline.

```json
{"period_weeks":12,"sport":"Ride","hypothesis_mode":true}
```

Read `metadata.facts.load_growth` as CTL evidence. Stable CTL describes stable training load. Check `performance_evidence` separately for identified pairs of efforts. Those observations use recorded sport and session names, duration, HR and available RPE. The response retains IDs, original values, units and uncontrolled conditions. They do not establish a cause or a performance plateau.

Inspect `tid_weeks` and `sampling` before interpreting intensity drift. Two four-week windows require zone evidence in each of eight calendar weeks. A four-week request remains insufficient for that comparison. Projected zones are used when available. The detail fallback samples across weeks and has a 60-call limit. Distinguish missing measurements, failed reads and sampling limits.

Intensity proportions use observed seconds. Entropy describes concentration across three zones. More even time does not establish physiological polarization. Mixed sports require a sport-specific review. Missing load or TID cannot support a hypothesis.

Heuristic support scores are fixed rule weights. The server provides no probability calibration. Compare an intervention with the athlete's goal, planned recovery phase, threshold history and feedback. If two explanations remain plausible, identify one useful follow-up before changing training.
