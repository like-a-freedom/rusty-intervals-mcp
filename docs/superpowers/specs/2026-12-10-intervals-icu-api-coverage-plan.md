# Intervals.icu API coverage plan

- **Status** · First slice, plan/library context and conditional workout evidence implemented. Totals and projections trialed with synthetic data and left out of production calculations.
- **Compared revision** · `v3.1.0` (`a84b759`)
- **Upstream snapshot** · 2026-12-10 UTC, OpenAPI 3.0.1, API v1.0.0, SHA-256 `c4dbc0027541c726d91223c7a72781cbbcb4aeb4b437ca7841449305f9bc560c`. [Official OpenAPI](https://intervals.icu/api/v1/docs)

Compared endpoint keys by HTTP method and path, then compared operation objects and component schemas as parsed JSON. The baseline is the local, ignored `docs/intervals_icu_api.json` with SHA-256 `5dfd625b2d2eadc45e672954895113917907389f8fde3ec728b23b9735562394`. Its publication date is unknown. The delta describes these two documents. The audit separately checked whether the current typed client, dynamic adapter and MCP intents use the affected operations. Only the public spec was fetched from the live service.

## Upstream delta

| Item | Local snapshot | Live | Delta |
| --- | ---: | ---: | --- |
| Path templates | 117 | 121 | +4 net |
| HTTP operations | 148 | 154 | 7 added, 1 removed, 17 modified |
| Component schemas | 110 | 126 | 17 added, 1 removed, 13 modified |

| New operation | Current coverage and proposed priority |
| --- | --- |
| `GET /api/v1/activity/{id}/sft-analysis` (`getSFTAnalysis`) | P2. No dedicated read. Consider a conditional explanation for an activity with a submaximal fatigue test. |
| `GET /api/v1/athlete/{id}/folders/{folderId}/workouts` (`listFolderWorkouts`) | P1. The typed method for a folder currently ignores its ID and fetches the whole library. |
| `GET /api/v1/athlete/{id}/totals` (`getAthleteTotals`) | P2. Trial for long-period summaries. Current period analysis fetches individual activities and calculates its own metrics. |
| `GET /api/v1/folder-search` (`searchForFolders`) | P3. Revisit when plan discovery is a product requirement. |
| `POST /api/v1/activity/{id}/file` (`replaceActivityFile`) | Defer. Existing file download support uses GET. This operation replaces and reprocesses a recording. |
| `POST /api/v1/athlete/{id}/folders/{folderId}/share-with-me` (`shareFolderWithMe`) | Defer. Changes library sharing. |
| `PUT /api/v1/chats/{id}/block` (`updateChatBlocked`) | Defer. Chat administration sits outside coaching intents. |

The removed operation is `PUT /api/v1/athlete/{athleteId}/sport-settings/{id}/apply` (`applyToActivities`). The updated operations add optional `fields` to interval, event and selected curve reads, clarify nested projections on `listActivities`, add dates to CSV export and matching-activity queries, change the latter's response from `ActivityMini[]` to `ActivitySearchResult[]`, clarify sport-curve filtering, and revise access documentation for `listAthletes`. No newly required query parameter was found on the retained operations. [Official OpenAPI](https://intervals.icu/api/v1/docs)

New activity and interval evidence includes running dynamics and, on activities, `strength`, `submax_fatigue_test` and the `HEVY` source. The `Wellness` property delta adds `floorsClimbed`. Athlete and sport-settings schemas add connection, sharing and test configuration fields. These additions matter when a current DTO drops evidence a user can act on. [Official OpenAPI](https://intervals.icu/api/v1/docs)

## P0. Close contract gaps on existing reads

1. **Resolve the missing sport-settings operation.** The typed method and its mock still send the removed PUT. The opt-in live spec smoke fails on that precise assertion. Check upstream support for the legacy route and verify the semantics of any documented replacement before using it. Update compatibility behavior and the test together. If no equivalent is supported, report application as unavailable before attempting a write. No live writes are needed for this audit. [Typed client](../../../crates/intervals_icu_client/src/http_client/sport.rs#L137) · [Mock and live coverage](../../../crates/intervals_icu_client/tests/http_client_contract.rs#L419)
2. **Verify stream selector and response variants.** The live `getActivityStreams` operation declares `types` and `includeDefaults`. The client sends `streams` for selected channels. Current workout analysis, stream windows and resources use the unfiltered call. Check whether the documented selector works as described, then add a wire assertion for explicit and default selection. Preserve JSON at the empty suffix, both stream representations, missing sample positions and the distinction between `watts` and `raw_watts`. Also exercise an empty or hidden activity and an interval DTO with no bounds. [Typed client](../../../crates/intervals_icu_client/src/http_client/activities.rs#L80) · [Public MCP tests](../../../crates/intervals_icu_mcp/tests/e2e_stdio.rs)
3. **Make upstream drift checks reproducible.** Check in a minimal, dated fixture for the operations each intent relies on. Assert path, method, operation ID, query encoding and a representative normalized response. Test live-spec metadata cases for `*/*` and a `default` Activity response in the dynamic registry, plus comma-separated selectors before projecting fields upstream. A separate opt-in smoke can report changes in the public document. Test the default typed path and dynamic opt-in path wherever both are shipped. Counting parsed operations does not establish that an intent reaches them. Keep the nine-intent public boundary. [Live smoke](../../../crates/intervals_icu_client/tests/http_client_contract.rs#L419) · [Dynamic parser](../../../crates/intervals_icu_mcp/src/dynamic/parser.rs#L394) · [ADR-0001](../../adr/0001-two-layer-architecture-with-dynamic-upstream-adapter.md)

## P1. Cover the athlete's planned versus completed workflow

4. **Join a completed activity to its dated event.** Keep `Activity.paired_event_id` and retrieve the event using `showEvent`. Prefer the paired event's recorded workout targets over a mutable library template. If the pairing is absent, limit the fallback search to the activity's local date and report inferred or ambiguous matches. This also addresses the current retrospective race lookup, which searches upcoming events and can select a similarly named future event. Start by showing that an event was found and what its targets were. Compare per-effort targets only where the recorded evidence supports the match. Accept with public MCP fixtures for a historical paired event, duplicate titles, a local-day boundary, inaccessible plan, and a 4 × 2-minute session with one changed effort. [Workout grading](../../../crates/intervals_icu_mcp/src/engines/analyze_training/single.rs#L364) · [Race lookup](../../../crates/intervals_icu_mcp/src/intents/handlers/analyze_race.rs#L100) · [Interval-analysis spec](2026-12-10-mcp-workout-interval-analysis-spec.md)
5. **Add read-only plan and folder context.** Use `getAthleteTrainingPlan` for assignment context in the existing planning intent. Its adapter mapping is present but has no production caller, and the assignment does not give the date-specific prescription. Exercise a successful dispatch, a missing assignment and an upstream error separately. Use the new scoped `listFolderWorkouts` for library reads when the caller gives a folder ID. Test two distinct folders and an empty folder. Preserve older behavior when upstream capability is absent and expose which source was used. [Dynamic adapter](../../../crates/intervals_icu_mcp/src/dynamic/adapter.rs#L73) · [Folder client](../../../crates/intervals_icu_client/src/http_client/sport.rs#L53)

## P2. Add evidence where it changes decisions

6. **Trial upstream totals and projections against current summaries.** Compare `getAthleteTotals` week and month results to the same explicitly bounded activities and wellness data. Include a week boundary, missing/null measures, a sport filter, and unknown fields. Use parity and measured reductions in calls or bytes to select the metrics that can move upstream. Keep interval analysis and evidence that requires per-activity streams on their existing paths. [Current period fetch](../../../crates/intervals_icu_mcp/src/engines/analysis_fetch/fetch.rs#L97) · [Official OpenAPI](https://intervals.icu/api/v1/docs)
7. **Add conditional strength or submaximal-test evidence.** For strength, preserve recorded exercise and set units, warm-up sets, and optional RPE. For a submaximal test, show the upstream reasons and evidence status only when the recorded activity has a corresponding test. Cover absent data, incomparable tests and insufficient wellness data. Keep running dynamics optional until sample semantics and coaching value are clear. A file-export capability can be evaluated separately if aligned stream windows cannot answer a real use case. [Official OpenAPI](https://intervals.icu/api/v1/docs)

## MCP tool and response contract

The first slice extends existing intents. Keep OpenAPI operation IDs, upstream field projections and transport formats internal. The public schema should express the athlete's choices, while the tool response explains the evidence and gives the assistant a valid next call.

| Surface | Proposed change |
| --- | --- |
| `analyze_training`, single workout | Add an optional opaque `activity_id` as an alternative to `date`. Keep `description_contains` for date lookup. When a date produces several activities, return candidate IDs, local start times and sport types, with a follow-up that uses one of those IDs. Honor the same selection in interval analysis and stream windows. Validate IDs against the authenticated athlete context. |
| `analyze_training`, planned versus completed | Propose `compare_with_plan: true` in single-workout `detailed` and `intervals` modes. Existing calls keep their current depth and fetch budget. Return the calendar targets next to the observed work, with the source of each. Keep planned-but-unmatched and observed-but-unmatched efforts visible. |
| `analyze_race` | Reuse the same historical pairing rules and evidence states. Keep the existing race tool inputs. Surface whether the event was paired, inferred, ambiguous, missing or unavailable. |
| `manage_profile` | Make the advertised effect of `apply_to_activities` match verified upstream capability. The handler currently updates thresholds before calling the legacy apply route, and omitted `apply_to_activities` means true. An unavailable requested apply must be detected before the threshold update. A threshold-only retry should be suggested only when the server knows the first request performed no write, and the user still wants that narrower effect. Preserve mutation-journal semantics for partial or uncertain outcomes. |
| `plan_training` | Use the assigned plan as context when creating calendar events. Keep its credentials, idempotency and write semantics. Reading an assignment alone must never require calling this write intent. If agents need that read independently, first add an opt-in plan-context view to the existing read-only period analysis. |
| Stream resources and windowed analysis | Preserve existing resource URIs and the 200-row window contract. Keep `types` and `includeDefaults` in the adapter. If a signal selector becomes useful to agents, use stable signal names and distinguish recorded speed, power and raw power explicitly. Present absence and sampling in the response. |

[Training input and window parameters](../../../crates/intervals_icu_mcp/src/intents/handlers/analyze_training.rs#L60) · [Threshold update ordering](../../../crates/intervals_icu_mcp/src/intents/handlers/manage_profile.rs#L172) · [Planning write behavior](../../../crates/intervals_icu_mcp/src/intents/handlers/plan_training.rs#L167) · [Current window response](../../../crates/intervals_icu_mcp/src/intents/handlers/render/stream_window.rs#L18)

### Evidence and follow-up

- Add a structured `plan_comparison` section alongside the existing human-readable report when requested. Give the activity ID, event ID when known, and matching basis. Keep plan lookup state separate from comparison coverage. A paired event can lack usable targets. A failed fetch leaves plan availability unknown. An inferred match can show candidate targets while deferring a definitive verdict.
- Include per-effort target and observed duration, pace or power where supported, with units, boundary provenance and coverage. Report omitted comparisons and why. Device-recorded speed should carry its source on treadmill workouts. The current workout grade retains its own basis and may not be used as evidence of plan execution.
- Choose follow-up guidance from the result. For several activity candidates, ask which activity and supply the ID-based call. For ambiguous plan matches, show the event candidates and ask the athlete to select one before comparing. If selection needs an MCP argument, add optional `planned_event_id` in comparison mode and verify that the event belongs to the athlete. For a transient upstream failure, preserve observed data and offer a retry of the affected read. For an invalid time axis, offer the summary and explain why a window cannot help.
- Update tool descriptions and parameter descriptions together with the handlers. The agent should discover when to request a comparison, when to narrow a stream window and what unavailable evidence means. Keep longer field definitions in the schema and concrete recovery guidance in the result. Add new arguments and structured sections without renaming tools or changing existing default calls. Validate incompatible arguments at the schema and runtime entry points before upstream calls.
- Keep totals, strength and submaximal-test evidence in the existing period or single-workout tools when there is a concrete decision they improve. Defer a separate library-browsing tool until there is an independent user workflow that needs it. File replacement, plan application and sharing remain outside this slice.

### MCP acceptance tests

1. Start a real MCP server with a synthetic upstream. Discover the tools through `tools/list`, use the advertised schemas to select one of two same-day activities, and run interval analysis and an elapsed-time window for that same ID. Verify existing date-based calls and resource discovery still work.
2. Use a past paired workout with an altered effort, a missing target, an ambiguous same-day match, and an unavailable event fetch. Assert the structured section, prose and follow-up agree in every case. The successful case should fetch one paired event by ID without scanning unrelated future events. Verify no comparison request performs calendar writes.
3. Exercise threshold-only, apply unavailable before write, confirmed apply, and failure after an update has started. Assert the actual upstream calls, the report of known effects, token replay behavior and unknown-outcome handling. A timeout after starting a write must never produce a blanket suggestion to retry with a new token.
4. Assert that public schema, runtime validation and guidance agree about required fields and mutually exclusive combinations. Validate real success, partial and unavailable responses. Include an agent-facing regression for the original conversation, from a date query through plan matching and interval evidence, with a bounded data window as the fallback when the result needs inspection.

## Recommended first slice

Start with the stream contract and guard the threshold tool's apply path before it can make a partial write. Then deliver stable activity selection and one end-to-end historical plan comparison using an explicit paired event and the existing interval report. Make the plan assignment, folder browsing and new physiology evidence independent follow-ups. This order protects existing calls and addresses the original question of whether an observed workout matched that day's prescription.

The public MCP replay discovers activity candidates, selects the recording by ID, compares it with its dated event, and reads an aligned window and pace resource. It uses a minimal dated OpenAPI fixture in dynamic mode and the same synthetic upstream in the default typed mode. The comparison currently accepts one structured, time-based repeat block with absolute pace or power targets. It preserves observed efforts when the calendar or targets are unavailable and withholds an ordinal target verdict if counts or effort durations do not support the match. The existing workout grade remains independent. [Public replay](../../../crates/intervals_icu_mcp/tests/e2e_stdio.rs) · [Dated OpenAPI fixture](../../../crates/intervals_icu_mcp/tests/fixtures/intervals-icu-workout-openapi-2026-12-10.json)

## Plan assignment and library follow-up

- Read the current assignment through period `analyze_training` with `include_plan_context: true`. Keep it out of ordinary reads to avoid changing their fetch budget. Return `assigned`, `not_assigned`, or `unavailable`. Show the assignment as current context even for historical periods. A current assignment does not identify a prescription on a past date.
- Show the same assignment evidence in `plan_training` reports. Read it only after the journaled calendar result and refresh it on replay without repeating the mutation. Do not copy or apply assigned workouts or bypass conflict detection.
- Accept `library_folder_id` as a period-only read in `analyze_training`. Return a bounded workout summary and identify the source as a scoped folder read or a filtered legacy library. Never substitute workouts from another folder or equate an inaccessible folder with an empty one.
- Verify through the existing public MCP replay seam with a synthetic upstream. Cover opt-in and default calls, missing and inaccessible assignments, two different folders, an empty folder, a scoped read unavailable on an older upstream, and no calendar writes during inspection.

## P2 totals and projection trial

The trial ran the existing public `analyze_training` period summary unchanged. The
candidate reads used the internal dynamic dispatcher and a synthetic upstream
derived from the documented API. No candidate read was enabled in production.
The inclusive local range, September 27 through October 4, covers a Sunday–Monday
boundary and a month boundary. It has six recordings, two outside controls,
null time and distance samples, and one recording flagged `icu_ignore_time`.
[Official OpenAPI](https://intervals.icu/api/v1/docs)

| Metric | Current MCP or bounded raw data | Model of `getAthleteTotals` | Decision |
| --- | ---: | ---: | --- |
| Recorded activity count | 6 | 6 | Matches this historical unfiltered example. Check mixed actual/planned periods and sport settings before using it. |
| Moving time | 10,800 s | 8,400 s | Do not substitute. Upstream counts the flagged session but excludes its measurements. |
| Distance | 40,000 m | 34,000 m | Do not substitute for the same reason. |
| Observed sleep total | 97,200 s across 4 days in raw wellness | Same, for both groupings | A candidate for a separate historical wellness roll-up, not a substitute for dated wellness or recovery. |

Both weekly and monthly buckets reconcile with the explicitly bounded raw rows
under their respective rules. The sport fixture's `type=Run` uses configured sport
grouping and includes VirtualRun, so it matches five activities compared with four
for an exact activity type filter. The wellness aggregations are unchanged by this
sport query. Unknown fields are returned as diagnostics and missing measurements
add no observations. Raw `icu_training_load` is distinct from wellness `ctlLoad`
and `atlLoad`, which are all-sport adjustments. Those fields, weighted averages,
and future periods were not validated for replacement.
[Official OpenAPI](https://intervals.icu/api/v1/docs)

The measured slice was one activity-list request and six in-range detail requests
on the existing path (2,470 JSON bytes). The bounded list with six projected fields
used one read (736 bytes) and reproduced the current count, moving time, and
distance. The projection removed null-valued fields as documented without changing
observation counts. The totals candidate used one read (827 bytes for either grouping,
including wellness and unknown-field diagnostics). These are serialized fixture
bodies only. Calendar, fitness, previous-period metrics, out-of-range details,
headers and transport time were not counted. This is not a production benchmark.

**Decision.** Keep current MCP calculations and all per-activity analysis. Trial
the list projection on real read-only historical samples first, preserving
null coverage and checking which detail consumers still need requests. Do not
enable either replacement on fixture evidence alone. The smoke check verifies
the live public specification, not private athlete responses.

Run the public MCP replay with
`cargo test --locked -p intervals_icu_mcp --all-features --test totals_trial -- --nocapture`.
[Replay](../../../crates/intervals_icu_mcp/tests/totals_trial.rs) ·
[Synthetic data](../../../crates/intervals_icu_mcp/tests/fixtures/intervals-icu-totals-trial.json)

## P2 recorded strength and submaximal tests

Detailed single-workout analysis includes recorded strength exercises and set
types, keeping original kg, rep, second, metre and optional RPE values. Summary
mode and interval calculations are unchanged. Only a recorded pace or power
test that is not marked ignored triggers a bounded read of the upstream analysis.
The response carries the upstream status and reason text, or explicitly marks
the evidence unavailable. It never uses this status as the workout grade.
[Official OpenAPI](https://intervals.icu/api/v1/docs)

The public MCP replay exercises ordinary recordings, warm-up sets, missing RPE,
ignored tests, access failure, insufficient comparison/wellness evidence, and a
valid status in both client modes. The dated registry fixture also exercises
default activity metadata and wildcard JSON content. Running dynamics, file
export and the projection pilot on private history are outside this release.
[Public MCP replay](../../../crates/intervals_icu_mcp/tests/e2e_stdio.rs)
