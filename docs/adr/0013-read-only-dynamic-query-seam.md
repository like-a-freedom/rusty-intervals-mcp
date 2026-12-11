# ADR-0013: Read-Only Dynamic Query Seam Alongside Curated Intents

| Field | Value |
|---|---|
| **Status** | Accepted (amends [ADR-0001](0001-two-layer-architecture-with-dynamic-upstream-adapter.md)) |
| **Date** | 2026-12-11 |
| **Deciders** | Architecture review (`grill-with-docs`) |

## Context

[ADR-0001](0001-two-layer-architecture-with-dynamic-upstream-adapter.md) restricted `tools/list` exclusively to the nine curated coaching intents and kept the OpenAPI dynamic runtime (`dynamic/`) completely hidden from MCP clients. That preserved a compact tool budget and protected writes with `dry_run`, `idempotency_token`, and the SQLite mutation journal ([ADR-0012](0012-single-process-sqlite-state.md)).

An audit of the live surface against the Intervals.icu OpenAPI specification (148 operations: 79 `GET`, 69 write) revealed a structural coverage gap:

- Only 25 of 148 operations (16.9%), including just 16 of 79 `GET` operations (20.3%), are reachable through the nine intents and existing resources.
- 63 read operations are completely unreachable, including power/pace/HR curves (`listAthletePowerCurves`, `getPowerHRCurve`), cross-history search (`searchForActivities`, `searchForIntervals`), weather (`getActivityWeatherSummary`, `getForecast`), routes (`listAthleteRoutes`), workout library (`listFolders`, `listWorkouts`), custom items (`listCustomItems`), and tags.
- Even on endpoints already fetched by intents, aggressive projection drops most upstream fields (e.g., ~11 of 174 `Activity` fields rendered; 7 averaged fields of 46 `Wellness` fields) and hardcoded lookback windows (30 days in `analyze_training(single)`, 60 days in `analyze_race`) hide older sessions.

Expanding the nine intents to wrap all 63 remaining `GET` operations and hundreds of raw fields would collapse the curated coaching boundary and recreate maintenance churn. At the same time, keeping those read capabilities unreachable forces agents to answer analytical questions with incomplete data.

## Decision

1. **Fix high-impact blind spots inside the curated intents first (Phase 1):** remove hardcoded 30d/60d lookback caps, add optional `activity_id` support to `analyze_training`, expose compact period session listings, fix broken power-curve/elevation field lookups, and surface missing high-value coaching fields in `analyze_training` and `assess_recovery`.
2. **Expose a bounded, strictly `GET`-only Read-Only Query Seam (Phase 2):** extend `tools/list` from 9 to 11 tools by default across both STDIO and HTTP transports by adding two meta-tools backed by the existing `dynamic/` runtime:
   - `discover_raw_data`: searches eligible `GET` operations by keyword/tag or inspects one `operation_id` (returning its parameter schema and resolved response field names from OpenAPI `components/schemas`).
   - `query_raw_data`: executes one eligible `GET` operation with path/query parameters, field projection (`fields`), array pagination (`limit`/`offset`), secret redaction, and a strict 48 KB response cap.
3. **Preserve opt-out strict mode:** operators can disable the seam via `MCP_READ_ONLY_QUERY_ENABLED=false` to restore the strict 9-tool contract.
4. **Keep hard safety invariants at the server boundary:**
   - **Writes stay exclusively in curated intents:** `POST`, `PUT`, `PATCH`, and `DELETE` are never discoverable or executable through the read-only query seam.
   - **JSON `GET` only:** binary/file download endpoints (`downloadActivityFile`, `downloadActivityFitFile`, `downloadActivityGpxFile`, `downloadActivitiesAsCSV`, `downloadWorkout_1`, `downloadWorkouts`) and non-JSON `{ext}`/`{format}` suffixes are rejected.
   - **Tenant isolation and secret redaction:** `athlete_id` path parameters remain auto-injected from verified credentials (JWT or STDIO env), HTTP mode constructs a per-request `DynamicRuntime` independently of `INTERVALS_ICU_DYNAMIC_DISPATCH_ENABLED`, all HTTP calls route through `ReqwestIntervalsClient::execute_raw` (preserving circuit breaker, rate limiting, and upstream metrics), and sensitive credential/token fields (such as `icu_api_key`, `icu_friend_invite_token`, `shareToken`, `has_password`) are stripped before returning results (preserving [ADR-0011](0011-server-side-token-registry.md)).
   - **Context protection:** serialized responses exceeding 48 KB return an actionable error listing the response shape and top-level keys rather than silently truncating or flooding the model context.
   - **Dedicated structured JSON output:** both tools emit compact structured JSON schemas with MCP read-only `ToolAnnotations` instead of Markdown `IntentOutput`.
5. **Three-tier OpenAPI freshness:** live `GET {base_url}/api/v1/docs` (with TTL refresh) remains primary; release/Docker builds opt into build-time refresh via `INTERVALS_ICU_FETCH_SPEC_AT_BUILD=1` in `build.rs` to embed a fresh fallback without breaking offline local/CI builds; fallback usage is surfaced explicitly in response metadata (`spec_source: "bundled_fallback"`).
6. **Evidence gate before any future Code Mode:** record structured audit logs (`operation_id`, `response_bytes`, `latency_ms`, `outcome`) and a low-cardinality Prometheus counter `intervals_icu_mcp_raw_query_total{outcome}` to measure real usage before considering server-side code execution.

## Considered Options

- **Keep strict 9-tool boundary and patch intents only (rejected as sole solution):** fixes immediate bugs (retained as Phase 1), but leaves the 63 long-tail `GET` operations and custom fields permanently inaccessible or drives endless parameter bloat across intents.
- **Expose all ~148 OpenAPI operations directly as MCP tools (rejected, consistent with ADR-0001):** explodes tool-list token cost, degrades tool selection, and exposes raw mutating endpoints without idempotency or journal protection.
- **Server-side Code Mode with embedded JS/Wasm sandbox (deferred):** offers single-call server-side joins and aggregations, but adds significant multi-tenant HTTP security surface, binary footprint, and sandbox resource-control complexity (`rquickjs` / `wasmtime`) before we have measured whether `discover_raw_data` + `query_raw_data` (plus client-side Code Mode in hosts that support it) leaves an actual bottleneck.

## Consequences

- **Positive:** Agents gain 100% access to Intervals.icu JSON read capabilities and raw fields for ~400-600 tokens of added tool-list overhead, with zero new runtime VM dependencies.
- **Positive:** All write safety invariants (`dry_run`, `idempotency_token`, SQLite mutation journal) and deterministic Rust coaching engines remain intact and primary.
- **Positive:** Reuses and exercises the existing `dynamic/` parser, runtime, dispatcher, and `compact.rs` projection code in production, fulfilling ADR-0001's adaptivity goal.
- **Negative:** Complex cross-endpoint joins in MCP hosts without client-side Code Mode still require multiple sequential `query_raw_data` calls.
- **Negative:** Tool descriptions across both the 9 intents and the 2 raw tools must clearly state routing boundaries so agents prefer curated coaching intents for standard analysis and reserve raw queries for gaps.
