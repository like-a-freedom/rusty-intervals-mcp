# ADR-0001 — Two-Layer Architecture with Dynamic Upstream Adapter

| Field | Value |
|---|---|
| **Status** | Accepted (Amended by [ADR-0013](0013-read-only-dynamic-query-seam.md)) |
| **Date** | 2026-07-25 |
| **Deciders** | Architecture review |

> **Amendment note ([ADR-0013](0013-read-only-dynamic-query-seam.md)):** The two-layer architecture, strangler-fig adapter, and the rule that all writes and core coaching workflows stay inside the nine curated intents remain in force. ADR-0013 amends the strict "no `operationId` ever visible" rule by introducing a bounded, strictly `GET`-only **read-only query seam** (`discover_raw_data` and `query_raw_data`) for long-tail read coverage.

## Context

The MCP server exposes a curated intent layer (nine coaching tools) on top of the Intervals.icu API. The upstream API is large (~156 operations) and changes over time. Two conflicting approaches were proposed:

1. **Expose all upstream operations as MCP tools** (`candidate-04-wire-dynamic-runtime.md`) — violates the capability boundary, creates CRUD-mirror anti-pattern, and exposes raw upstream schema to LLM clients.
2. **Delete the dynamic OpenAPI runtime entirely** (`restore-intent-driven-mcp-tool-boundary.md`) — removes all production readers of `dispatch_openapi`, leaving ~3,400 LOC of dynamic infrastructure fully dead.

Both approaches are wrong. The intent layer must stay curated and stable; the dynamic runtime must stay alive and wired.

## Decision

Adopt a **two-layer architecture with a strangler-fig adapter**:

| Layer | Module | Role | Stability |
|---|---|---|---|
| **Intent layer** (`intents/`) | Public MCP contract | Nine curated coaching tools with stable schemas | Stable |
| **Dynamic upstream adapter** (`dynamic/`) | Private capability catalogue | Fetches, parses, caches live OpenAPI spec; dispatches HTTP calls for intent layer | Adapts |

The two layers connect via an `IntervalsClient` adapter:

- The typed `IntervalsClient` trait stays as the intent-side contract (stable, curated).
- The `DynamicClientAdapter` wraps `Arc<DynamicRuntime>` + `Arc<dyn IntervalsClient>` (typed fallback) and implements the full `IntervalsClient` trait.
- New upstream operations arrive via dynamic dispatch immediately; typed methods migrate incrementally (strangler fig).

### Dispatch semantics

| Condition | Outcome |
|---|---|
| Registry unavailable | `Ok(None)` with a warning and a `registry_unavailable` metric. The typed client handles the request. |
| Operation unmapped | `Ok(None)` — silent fallthrough to typed fallback |
| Dispatch fails | `Err` — surface per this ADR |
| HTTP non-2xx | `Err(IntervalsError::from_status(...))` — preserves status so `is_not_found` / `is_auth_error` / `is_rate_limited` keep working |
| Decode fails | `Err(IntervalsError::from(serde_json::Error))` |

### Error handling

The adapter records `dispatched`, `registry_unavailable`, `dispatch_error`, `http_error` and `decode_error` in `intervals_icu_mcp_dynamic_dispatch_total{method, outcome}`. A successful HTTP dispatch can also record a decode error. Unmapped operations use the typed path silently. Errors after dispatch propagate to the caller.

## Consequences

- **Positive:** The dynamic runtime is wired through `DynamicClientAdapter` for mapped `IntervalsClient` methods when `INTERVALS_ICU_DYNAMIC_DISPATCH_ENABLED` is enabled.
- **Compatibility:** The public Rust helper `get_athlete_training_plan` is for dynamic-only access. The production plan reader uses `IntervalsClient::get_training_plan_assignment`, which also supports typed fallback.
- **Positive:** The curated tool boundary is preserved. [ADR-0013](0013-read-only-dynamic-query-seam.md) allows eligible GET operation IDs as data in the bounded query tools.
- **Negative:** Two code paths exist for each upstream operation (typed + dynamic). Migration is incremental, so some operations may never be typed. This is acceptable — the strangler fig is a migration pattern, not a mandate.

## Open Questions

1. **Mapping location:** Should operation-to-handler mappings live in code or in a config file? Current default: code (type-safe, compiled). Revisit after 2C if mapping churn becomes a problem.
2. **Error policy:** Should dispatch errors silently fall through to typed fallback? Current default: surface errors (per this ADR). Revisit if error rate is high during migration.
3. **Auto-generation:** Should `IntervalsClient` methods be auto-generated from the OpenAPI spec? Current default: no (manual, curated). Revisit after 2C.

## Verification Gate

Verify the production path through `analyze_training` with `include_plan_context: true`. With dynamic dispatch enabled and the operation mapped, the adapter must call `getAthleteTrainingPlan` once and return the selected assignment fields. With dispatch disabled, the typed client must produce the same assignment. Omission of the option must skip the plan read. A second call through the dynamic-only helper would duplicate this read.
