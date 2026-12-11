# Reliable Workout Interval Analysis Through MCP

**Status:** Proposed.

## Problem Statement

An athlete asks whether they completed four two-minute treadmill efforts at the intended pace. An assistant can see thousands of heart-rate and speed observations yet receive only coarse upstream intervals. In v3.0.1, replacing one speed sample during the warm-up with null was enough to reproduce this switch on synthetic data. With complete streams, a single response displayed four two-minute surges, classified the session as fartlek, and suggested that two work intervals had been completed. A steady control workout also received grade A. These outputs leave the assistant without a reliable basis for explaining the workout or deciding when to ask the athlete for a file.

## Solution

Give the athlete one evidence-backed account of the efforts, the recoveries between them, the source of their boundaries, and which measurements support each conclusion. Let the assistant inspect a bounded time window of the same activity when it needs to check an ambiguous boundary. Keep the compact summary as the default. Make unavailable evidence explicit so the assistant can explain what it could verify.

## User Stories

1. As an athlete, I want my four recorded efforts to remain visible after an isolated missing warm-up sample, so that a sensor dropout does not erase the main set.
2. As an athlete, I want warm-up and cool-down distinguished from between-effort recovery, so that their duration does not make regular repetitions appear irregular.
3. As an athlete, I want genuinely irregular surges described as such, so that the analysis does not force my session to fit a planned pattern.
4. As a coach, I want elapsed start, duration, observed pace and heart rate per effort when available, so that I can compare the first and last efforts.
5. As a coach, I want between-effort recoveries identified, so that I can compare like portions of the workout.
6. As a coach, I want missing measurements and recording gaps visible, so that I can judge which comparisons the recording supports.
7. As an assistant, I want the heading, table, suggestions and next actions to agree about the detected efforts, so that I can report one defensible count.
8. As an assistant, I want to know whether boundaries came from local detection or Intervals.icu and why a fallback was used, so that I can distinguish a coarse lap from a fast repetition.
9. As an athlete, I want the basis of a workout grade stated, so that I can tell whether anyone actually compared my repetitions with the plan.
10. As an assistant, I want a time window with aligned elapsed time, speed and heart rate, so that I can check an ambiguous segment without requesting the athlete’s entire file.
11. As an assistant, I want window bounds, units, missing values and sampling information, so that I can interpret and narrow the result correctly.
12. As an MCP client, I want discoverable, readable activity stream resources, so that I can inspect an individual signal using ordinary MCP operations.
13. As an assistant, I want actionable guidance when neither local detection nor upstream boundaries suffice, so that I can communicate uncertainty and ask only for the missing evidence.

## Implementation Decisions

- Keep the existing single-workout `analyze_training` intent and the private upstream adapter described in [ADR-0001](../../adr/0001-two-layer-architecture-with-dynamic-upstream-adapter.md). Preserve existing summary calls, period calls, and the compact unwindowed streams view.
- Align measurements on the recorded elapsed-time axis. Keep missing signal values in their positions. Use valid contiguous evidence for detection and the existing per-signal coverage rules for segment metrics. A recording gap breaks continuity. Never shift later samples to fill a gap or count a gap as recovery. If alignment cannot be established, explain which signal or time boundary is unusable.
- Derive the classification, work count, effort rows and coaching guidance from the same selected analysis. Assess recovery regularity using the intervals between efforts. Preserve measured surges when a structured count is uncertain. Label upstream boundaries and the reason for using them. An upstream reference row alone cannot establish that the athlete completed one planned repetition.
- State the basis of the grade in the single-workout response. When the plan was not compared, say so explicitly. Claims about meeting a target require observed evidence for that target.
- Add an optional elapsed-time window to single-workout streams analysis. Define start as inclusive and end as exclusive, in seconds from activity start. Return the activity identity, applied bounds, units, and time-aligned observations for available signals. Distinguish recorded speed from treadmill settings. Use a bounded response of up to 200 rows per request. Report source and returned row counts, whether sampling occurred, and how to narrow the window. Keep all signals on the same selected timestamps. Invalid bounds should identify the correction, and an empty window should be distinguishable from a missing channel.
- Support both upstream stream representations already encountered by the intent, a list of typed streams and an object keyed by stream name. Existing concrete activity resource URIs remain readable. Advertise the parameterized URIs through MCP resource template discovery. A successful read returns the requested URI in `uri` and the JSON series in `text`. Preserve the existing single-signal array format and 200-point cap for these resources. Use the windowed intent for aligned multi-signal inspection.

## Testing Decisions

- The agreed acceptance seam is the public MCP protocol. Drive a real server with a deterministic synthetic upstream, using the existing MCP end-to-end harness and mocked Intervals.icu responses. Discover the intent, call it, discover the stream resource templates, then read a concrete resource for the same activity. Assert what a client can observe in the response envelope and on the wire. Existing structured-session, fartlek, recording-gap and segment-metric fixtures provide prior art.
- Use four 120-second efforts at 4 m/s (4:10/km), starting at elapsed seconds 600, 840, 1080 and 1320, with 120-second easy recoveries between them, a longer warm-up and a cool-down. Supply coarse upstream intervals that span effort boundaries. Expect four local work rows with the correct starts and durations, three between-effort recoveries, a structured classification and consistent guidance. Removing the outer easy blocks must preserve the work count and classification.
- Replay the same activity with one missing speed sample in the warm-up and with nine isolated missing values in a 2,399-timestamp recording. Expect the same four efforts and unchanged elapsed starts where the signal supports them. Inspect a window spanning a missing value at full resolution and verify that the next valid measurement retains its original timestamp.
- Vary one condition at a time. Exercise a long recording gap, unusable or missing timestamps, unavailable speed, usable coarse upstream boundaries, and neither source usable. Verify the source and explanation for each result. Exercise a steady run and a genuine fartlek as negative controls. Check the grade explanation independently of the repetition count.
- Use the same activity to check both upstream representations through the tool and resource paths. Verify JSON payload placement, URI round-trip and meaningful units. For a small window, compare returned samples against the fixture, including its exclusive end. For a large window, verify the bound, sampling disclosure, coverage across the requested period, and consistent timestamps across signals. Exercise invalid and empty windows and confirm an existing unwindowed caller still receives its compact summary.

## Out of Scope

FIT or CSV file export, a general upstream API tool, a new training-plan adherence score, estimation of treadmill incline or belt speed, changes to client security policies, and unrelated timing-sensitive HTTP or mutation-journal tests.

## Further Notes

The [interval detection benchmark design](2026-07-10-interval-detection-benchmark-design.md) defines the evidence needed for broader accuracy claims. The synthetic reproductions establish the specific behavior in v3.0.1. The original conversation and server log do not establish which arguments were sent, which production build was running, or why that specific workout fell back. Acceptance uses generated data and requires no athlete credentials or private workout files.
