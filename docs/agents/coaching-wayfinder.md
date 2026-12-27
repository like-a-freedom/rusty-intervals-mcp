# Coaching decisions and verification

## Destination

Implement the coaching audit recommendations in priority order, starting with P0. A coach can distinguish planned and recorded sessions, preview a change, apply only the approved draft and check the outcome.

## Notes

This map includes execution. Use TDD and local logical commits. Follow the domain vocabulary in CONTEXT.md and the ownership rules in ADR-0012. Keep the ten curated intents and the optional GET-only query tools. Use synthetic data for calendar writes.

## Local decision tickets

The repository owner requested a local map. Each heading names one decision. Blocking refers to the linked question. No tracker publication or remote branch is required.

### Bind calendar writes to the approved selection

Which event fields and draft inputs must remain unchanged between preview and apply, and which legacy requests can still write directly? Prove that a changed selection produces zero writes, a confirmed retry produces one write in total, a sick day never becomes a workout, and a 45-minute session retains its duration. Include exact sport settings selection and threshold readback.

### Distinguish scheduled work from evidence of execution

What evidence supports plan adherence, intensity distribution, recovery and progress? Reproduce a future-only ride, a single paired recording, 120 low-intensity minutes plus 10 high-intensity minutes, and missing recovery and load signals. Establish which metrics must remain unknown.

### Reconcile an agreed training block with the live calendar

Can a generated template and an athlete-supplied block use one validated draft from preview through readback? Cover recovery weeks, time caps, protected events, race days, incomplete windows, explicit rest, and unavailable calendars. Compare the confirmed draft to the resulting events.

Depends on [Bind calendar writes to the approved selection](#bind-calendar-writes-to-the-approved-selection).

### Choose the minimum data for coaching decisions

Which fields and requests are sufficient for weekly reviews, tomorrow's adjustment and progress comparisons? Verify measured coverage by sport and week, exact dates and totals, and the number of upstream calls on a dense calendar. Include provenance and unknown values.

Depends on [Distinguish scheduled work from evidence of execution](#distinguish-scheduled-work-from-evidence-of-execution).

### Recover partial writes without duplicating activity notes

What can the original owner learn after a partial upstream response? Establish per-step evidence, retained uncertainty, replay and privacy guarantees across token changes. Permit inspection only, never automatic re-dispatch or resolution of uncertain writes.

Depends on [Bind calendar writes to the approved selection](#bind-calendar-writes-to-the-approved-selection).

### Separate athlete testimony, constraints and permission to write

How should typed exertion, wellness, undetected work, workout templates and time-bounded availability be recorded? Verify correct ownership, reversible previews, conflict detection, consultation mode and isolation of untrusted text from permission to write.

Depends on [Recover partial writes without duplicating activity notes](#recover-partial-writes-without-duplicating-activity-notes).

### Evaluate discovery and coaching outcomes across clients

Which guidance, field aliases and response shapes help a client select a tool without expanding the write surface? Compare English and Russian tasks with full discovery, deferred discovery and no skills. Verify the resulting state, calls and evidence independently of model wording.

Depends on [Separate athlete testimony, constraints and permission to write](#separate-athlete-testimony-constraints-and-permission-to-write).

## Decisions and local evidence

The numbers below refer to the audit. Each row describes the implementation in this checkout and the failure its tests reproduce. See [running the checks](../../evals/README.md) for the distinction between server tests and client evaluation.

| Priority | Audit | Decision and observable result | Regression evidence |
|---|---|---|---|
| P0 | 1 | Recorded totals exclude planned workouts. A link counts toward due obligations. A future-only calendar has no adherence denominator, and pairing does not certify key work. | [Analytics](../../crates/intervals_icu_mcp/tests/analytics_audit_regressions.rs) |
| P0 | 2 | Select event IDs, review the live selection and destination, then apply identical arguments. An expired or changed preview cannot authorize a different change. | [Calendar](../../crates/intervals_icu_mcp/tests/modify_training_integration.rs) |
| P0 | 3 | One draft feeds the displayed dates, weekly totals, write payload and verification. Reordered bulk replies cannot silently swap sessions. | [Block and HTTP payload](../../crates/intervals_icu_mcp/tests/training_block.rs) |
| P0 | 4 | Read the entire requested date range. An unusable calendar stops creation. Protect races, health absences and occupied dates. A note remains available for context. | [Block conflicts](../../crates/intervals_icu_mcp/tests/training_block.rs) |
| P0 | 5 | Preserve category, sport and seconds. Reject inconsistent timed steps. Bind a threshold change to a unique sport setting and show the history option. | [Calendar](../../crates/intervals_icu_mcp/tests/modify_training_integration.rs), [profile](../../crates/intervals_icu_mcp/tests/profile_gear_intents_integration.rs) |
| P0 | 6 | Sum valid zone seconds first. A 120-minute low effort and a 10-minute high effort yield 92.3% and 7.7%. Report coverage. | [Metric definitions](../METRIC_METHODS.md), [numeric tests](../../crates/intervals_icu_mcp/tests/analytics_audit_regressions.rs) |
| P0 | 7 | Absent wellness, load or zone observations cannot justify a readiness verdict, a zero load or confident training advice. | [Evidence gaps](../../crates/intervals_icu_mcp/tests/analytics_audit_regressions.rs) |
| P1 | 8 | Accept explicit sessions or a generic running template. Review rest dates, ISO weeks, key-session spacing, threshold sources and coach-estimated loads. Only calendar fields go to the calendar. | [Planning guide](../../crates/intervals_icu_mcp/skills/intervals-plan-training/references/planning.md) |
| P1 | 9 | Use `analysis_type: "coach_review"` for weekly evidence and planning. Return machine-readable facts, provenance, coverage and gaps alongside human-readable conclusions. | [Period guide](../../crates/intervals_icu_mcp/skills/intervals-analyze-training/references/period.md) |
| P1 | 10 | Fetch selected activity fields over the actual period. Simple summaries and progress avoid per-ride reads. Detailed metrics can still require them. | [Request assertions](../../crates/intervals_icu_mcp/tests/analytics_audit_regressions.rs) |
| P1 | 11 | Distinguish CTL trends from comparable cycling power or running pace. Missing weeks, effort and sport context constrain the conclusion. | [Progress guide](../../crates/intervals_icu_mcp/skills/intervals-track-progress/references/progress.md) |
| P1 | 12 | Surface operation identity, replay, per-step uncertainty and readback. The original owner can inspect journal state after restart. An uncertain comment cannot trigger another activity edit. | [STDIO restart](../../crates/intervals_icu_mcp/tests/e2e_stdio.rs), [HTTP ownership](../../crates/intervals_icu_mcp/tests/http_mode_integration.rs) |
| P2 | 13 | Shift selected sessions, copy a library workout, record RPE and feel, update supplied wellness fields, mark a past workout done after checking for duplicates and edit a selected threshold. Review strength sets through recorded evidence. | [Coaching actions](../../crates/intervals_icu_mcp/tests/coaching_actions.rs), [modify guide](../../crates/intervals_icu_mcp/skills/intervals-modify-training/references/calendar.md) |
| P2 | 14 | Keep dated goals, constraints and preferences in a structured calendar note. Return the source, validity and coverage. Text has no authority to write. | [Context format](../../crates/intervals_icu_mcp/skills/intervals-manage-profile/references/thresholds.md) |
| P2 | 15 | Advertise ten coaching tools and optional raw reads. Match common coaching terms and variant response fields. Hide the raw skill when its tools are disabled. | [Registry](../../crates/intervals_icu_mcp/tests/dynamic_registry_tests.rs), [discovery](../../crates/intervals_icu_mcp/tests/read_only_query_seam_verification.rs) |
| P2 | 16 | Eight bilingual scenarios record attempted calls, final state and independent verification. The offline scorer rejects unsafe extra actions even if the final state is correct. | [Cases and scoring](../../evals/coaching.py), [controls](../../evals/test_coaching.py) |

## Why these choices

- The [Intervals.icu connector](https://www.intervals.icu/connector/) presents a week for approval. The [MCP tools specification](https://modelcontextprotocol.io/specification/2025-11-25/server/tools) calls for user control. Keep the existing planning tool and add a guarded preview so hosts can show the exact batch. `MCP_READ_ONLY=true` permits consultation and previews. Approval remains a host decision.
- [AWS on safe retries](https://aws.amazon.com/builders-library/making-retries-safe-with-idempotent-apis/) distinguishes caller intent from identical parameters. The existing journal tracks an operation token. A separate 15-minute receipt binds the proposed effect to the caller, athlete, arguments and snapshot. Restart invalidates open previews. The journal survives restart with persistent storage.
- [Google Calendar](https://developers.google.com/workspace/calendar/api/guides/version-resources) illustrates how conditional requests can protect competing edits. No equivalent atomic guarantee was established for [Intervals.icu](https://intervals.icu/api/v1/docs). A concurrent edit can land between the last read and dispatch. A multi-request write can partially succeed. Reconcile uncertain outcomes with a fresh read.
- A [community implementation](https://forum.intervals.icu/t/ai-coach-cloud-claude-intervals-icu-agentic-workout-posting-and-manipulation-looking-for-founding-members-to-join-use-and-give-feedback/129804/11) mirrors absences as Holiday and restrictions as Note. Here a dated note avoids another athlete database. The structured note is a project convention. The coach must interpret its text and respect its validity. The [Intervals.icu feel scale](https://forum.intervals.icu/t/solved-api-returns-inverted-feel-for-activities-ans-not-a-bug/123020) runs from 1 strong to 5 weak.
- [Anthropic's tool design guidance](https://www.anthropic.com/engineering/writing-tools-for-agents) motivates returning task-specific evidence. [τ-bench](https://arxiv.org/abs/2406.12045) checks the resulting state over repeated interactions. For calendar work, also count attempted extra writes, since state alone can hide a duplicate or an unauthorized edit.

## Limits of the evidence

The three test boundaries are the public MCP response, actual loopback HTTP calls and public calculations. Calendar readback verifies the stated calendar fields. Returned parsed steps help inspection. Numerical equivalence of all device targets, device sync and live service behavior remain unverified. A generic template is illustrative. Coach-supplied load estimates stay separate from actual observations.

A block covers up to 366 local dates, bounding the calendar read and daily review. The recent-volume comparison is a sample over observed dates. It is omitted for incomplete or capped samples and spans shorter than one week. For longer goals and calendar context, inspect the reported coverage and continue in bounded windows.

## Synthetic verification on 2026-12-27

The before and after runs used local STDIO and a loopback HTTP fixture with 168 half-hour rides over 84 days. Each ride covered 12.5 km and had 30 load points and time in zones. Date bounds were honored. One observation per case, using the full JSON-RPC response size. These results do not measure model tokens or production latency.

| Request | HTTP at `bd08745` | HTTP after | Bytes before | Bytes after |
|---|---:|---:|---:|---:|
| 7-day summary | 33 | 2 | 758 | 1,824 |
| 28-day summary | 117 | 2 | 793 | 2,210 |
| 12-week progress | 63 | 3 | 2,489 | 5,373 |

The 28-day summary returned 56 rides, 100,800 moving seconds and 700,000 metres. Progress used projected fields, with 14 of 14 rides in each of the eight weeks needed for its intensity comparison. All three requests avoided detail and stream calls. Responses grew with the added evidence and coverage. Progress reads extra history for training load calculations. The athlete's timezone may be unknown, so inspect the fallback marker before making a day-boundary decision.

With the refreshed OpenAPI snapshot (121 paths, 154 operation IDs), discovery returned 14 matches for `RPE`, six for `availability` and two for `план`. Inspection of `getActivity` classified `icu_rpe` as conditional. The full 12-tool catalog measured 39,508 bytes. Search counts alone say little about the agent's eventual choice.

The full workspace checks passed with the locked dependency graph. The all-targets run passed 2,990 tests and skipped 32. The CI-compatible run including doctests passed 2,991 and skipped 33. These suites overlap. Formatting, Clippy with warnings denied and the six offline scorer controls passed. Live tests requiring credentials or network access were left disabled.

## Not yet specified

External model trials were not run. Model-specific budgets and acceptance thresholds depend on comparable client runs. Revisit support for editing strength sets once round-trip evidence exists.

## Out of scope

Deployment, real athlete mutations, a public raw write tool, and overriding or clearing uncertain journal records.
