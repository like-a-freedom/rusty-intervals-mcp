# Coaching decisions and verification

## Destination

Implement the coaching audit recommendations in priority order, starting with P0. A coach can distinguish planned and recorded sessions, preview a change, apply only the approved draft and check the outcome.

## Notes

This map includes execution. Use TDD and local logical commits. Follow the domain vocabulary in CONTEXT.md and the ownership rules in ADR-0012. Keep the ten curated intents and the optional GET-only query tools. Use synthetic data for calendar writes. Track decisions on child issues independently from code commits.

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

Depends on [Separate athlete testimony, constraints and permission to write](#separate-athlete-testimony,-constraints-and-permission-to-write).

## Decisions so far

## Not yet specified

Model-specific budgets and acceptance thresholds depend on comparable client runs. Revisit support for editing strength sets once round-trip evidence exists.

## Out of scope

Deployment, real athlete mutations, a public raw write tool, and overriding or clearing uncertain journal records.
