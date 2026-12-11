# Implementation Plan: Intent Coverage Fixes & Read-Only Dynamic Query Seam

**Spec:** [2026-12-11-read-only-dynamic-query-seam-spec.md](../specs/2026-12-11-read-only-dynamic-query-seam-spec.md)  
**ADR:** [ADR-0013](../../adr/0013-read-only-dynamic-query-seam.md)  
**Date:** 2026-12-11

Follow repository conventions throughout: pathless module layout (`<name>.rs` next to `<name>/`), no `unwrap()`/`expect()` in non-test code, `?` error propagation, structured `key=value` tracing logs, and `cargo gc` for local Cargo checks.

---

## Phase 1: Close High-Impact Blind Spots in Curated Intents

### Task 1.1: `analyze_training(single)`: remove 30d cap, add `activity_id`, fix terrain & detailed fields
- **Files:**
  - `crates/intervals_icu_mcp/src/intents/handlers/analyze_training.rs`
  - `crates/intervals_icu_mcp/src/engines/analyze_training/single.rs`
  - `crates/intervals_icu_mcp/src/intents/handlers/render/analyze_single/sections.rs`
  - `crates/intervals_icu_mcp/src/intents/handlers/render/presentation/rows.rs`
  - `crates/intervals_icu_mcp/src/intents/handlers/render/presentation/single.rs`
- **Steps:**
  1. Add optional `activity_id` to `AnalyzeTrainingHandler::input_schema()` and update `allOf` so `target_type: "single"` accepts either `date` or `activity_id`.
  2. In `analyze_single()`:
     - If `activity_id` is given, fetch `get_activity_details(activity_id)` directly and derive `target_date` and synthetic `ActivitySummary` from the response.
     - Otherwise compute `days_back = (Utc::now().date_naive() - target_date).num_days().max(0) as i32 + 7` (guarding future dates so `days_back >= 7` and capping at 1825 days with a clear hint to use `activity_id` for older dates) and pass `limit: None` when `days_back > 30`.
  3. Update multi-activity retry hint in `presentation/single.rs` to show `activity_id: "<id>"`.
  4. In `render/analyze_single/sections.rs`, read `total_elevation_gain` with fallback to `elevation_gain`.
  5. In `render/presentation/rows.rs`, expand `build_detailed_workout_rows()` (and add a compact workout notes/zones helper) to render populated `type`/`sub_type`, `trainer`/`race`, `description`, `tags`, `feel`, `icu_rpe`/`perceived_exertion`, `session_rpe`, `max_heartrate`, `icu_weighted_avg_watts`, `icu_intensity`, `icu_variability_index`, `gap`, `icu_hr_zone_times`, and `paired_event_id`.
- **Tests:** unit tests in `intents/handlers/analyze_training/tests.rs`, `engines/analyze_training/single.rs`, and `render/analyze_single.rs` covering >30d lookup, `activity_id` direct path, `total_elevation_gain`, and new `detailed` fields.

### Task 1.2: `analyze_training(period)`: compact session list & real power-curve comparison
- **Files:**
  - `crates/intervals_icu_mcp/src/intents/handlers/analyze_training.rs`
  - `crates/intervals_icu_mcp/src/engines/analyze_training/period.rs`
  - `crates/intervals_icu_mcp/src/engines/analysis_fetch.rs` & `engines/analysis_fetch/fetch.rs`
  - `crates/intervals_icu_mcp/src/intents/handlers/render/analyze_period.rs`
  - `crates/intervals_icu_mcp/src/intents/handlers/render/analyze_period/sessions.rs`
  - `crates/intervals_icu_mcp/src/intents/handlers/render/analyze_period/power.rs`
- **Steps:**
  1. Add optional `include_sessions` boolean to `analyze_training` schema (effective default: `true` for `detailed`, `false` for `summary`, always honoring explicit boolean).
  2. Render a compact Markdown table of period activities (`Date | ID | Name | Type | Duration | Distance | Load | Avg HR`), capped at 60 most recent sessions with total-count disclosure when capped.
  3. Wire `client.get_power_curves(...)` (`GET /api/v1/athlete/{id}/activity-power-curves`, returning `ActivityPowerCurvePayload { secs, curves: [{ id, start_date_local, watts }] }`) into period analysis (when `analysis_type != "summary"` and power data is present) and store fetched curve payload on `FetchedAnalysisData` so `render/analyze_period/power.rs` resolves `secs` indices for `60`/`300`/`1200`/`3600` and aggregates max watts per window instead of reading nonexistent `icu_pm_1m/5m/20m/60m` fields. Keep clean degradation when unavailable.
- **Tests:** unit tests for session list rendering, 60-row cap, `include_sessions: false` override, and real power-curve anchor extraction + degradation.

### Task 1.3: `analyze_race`: remove 60d cap & expand `last_race` window
- **Files:**
  - `crates/intervals_icu_mcp/src/intents/handlers/analyze_race.rs`
  - `crates/intervals_icu_mcp/src/intents/handlers/analyze_race/tests.rs`
- **Steps:**
  1. When `date` / `target_date` parses as an explicit date, compute `days_back = (today - target_date).num_days().max(0) as i32 + 7` with `limit: None`.
  2. When searching for `last_race` or by `description_contains` without an explicit date, fetch up to 365 days (`days_back = Some(365)`, `limit = Some(500)`).
- **Tests:** unit tests for explicit historical race date (>60 days ago) and `last_race` within 365 days.

### Task 1.4: `assess_recovery`: daily 7-day wellness table & extended wellness fields
- **Files:**
  - `crates/intervals_icu_mcp/src/domains/coach.rs`
  - `crates/intervals_icu_mcp/src/engines/coach_metrics/parse.rs`
  - `crates/intervals_icu_mcp/src/engines/coach_metrics_constants.rs`
  - `crates/intervals_icu_mcp/src/intents/handlers/assess_recovery/report.rs`
  - `crates/intervals_icu_mcp/src/intents/handlers/assess_recovery/recovery_rows.rs`
- **Steps:**
  1. Add a lightweight `DailyWellnessEntry` struct (date, sleep hours, resting HR, HRV, soreness, fatigue, mood, readiness, weight, sleep score, injury, motivation, comments) populated from the ordered recent wellness entries (last 7 days).
  2. Add optional summary fields on `WellnessMetrics` for `soreness`, `injury`, `motivation`, `weight`, `sleep_score`, and recent daily entries.
  3. Render a compact 7-day daily table and optional notes block in `assess_recovery/report.rs`, omitting columns/sections when empty.
- **Tests:** unit tests covering full wellness payload, partial/sparse wellness payload, and empty comments omission.

**Phase 1 Verification Gate:**
- `cargo gc fmt --all -- --check`
- `cargo gc clippy --all-targets --all-features -- -D warnings`
- `cargo gc test --all-targets --all-features`

---

## Phase 2: Read-Only Dynamic Query Seam (`discover_raw_data` & `query_raw_data`)

### Task 2.1: Enrich `dynamic/` OpenAPI metadata (tags, `$ref` response field resolution, `spec_source`)
- **Files:**
  - `crates/intervals_icu_mcp/src/dynamic/types.rs`
  - `crates/intervals_icu_mcp/src/dynamic/parser.rs`
  - `crates/intervals_icu_mcp/src/dynamic/runtime.rs`
- **Steps:**
  1. Add `tags: Vec<String>`, `response_shape: Option<String>` (`"object"` / `"array"` / `"unknown"`), and `response_fields: Vec<String>` to `DynamicOperation`.
  2. In `parser.rs`, capture `tags` and implement a bounded recursive `$ref` resolver against `spec["components"]["schemas"]` (max depth 2, cycle-safe) to populate `response_fields` (excluding redacted secret keys).
  3. Add a `SpecSource` enum (`Live`, `Configured`, `BundledFallback`, `LocalFallback`) stored alongside `DynamicRegistry` inside `DynamicRuntime` so tools can expose `meta.spec_source`.
- **Tests:** unit tests parsing `docs/intervals_icu_api.json` (and synthetic specs) verifying tags, `$ref` resolution for `Activity`, `Wellness`, `AthleteRoute`, cycle safety, and secret key omission from `response_fields`.

### Task 2.2: Three-tier OpenAPI freshness via `build.rs` & `Dockerfile`
- **Files:**
  - `crates/intervals_icu_mcp/build.rs` (new)
  - `crates/intervals_icu_mcp/Cargo.toml` (zero new Rust dependencies required: `build.rs` uses `std::process::Command` with `curl` falling back to `python3` stdlib `urllib.request`, which is already installed in `Dockerfile` builder image)
  - `crates/intervals_icu_mcp/src/dynamic/runtime.rs`
  - `Dockerfile`
  - `.env.example`
- **Steps:**
  1. Create `crates/intervals_icu_mcp/build.rs`:
     - Emit `cargo:rerun-if-env-changed=INTERVALS_ICU_FETCH_SPEC_AT_BUILD` and `cargo:rerun-if-env-changed=INTERVALS_ICU_BUILD_SPEC_URL`.
     - Register `cargo:rustc-check-cfg=cfg(has_bundled_openapi_spec)`.
     - Only when `INTERVALS_ICU_FETCH_SPEC_AT_BUILD=1`, fetch `https://intervals.icu/api/v1/docs` (or override URL), validate `"paths"` exists, write `$OUT_DIR/intervals_icu_api.json`, and emit `cargo:rustc-cfg=has_bundled_openapi_spec`.
  2. In `dynamic/runtime.rs`, wire `#[cfg(has_bundled_openapi_spec)]` `include_str!(concat!(env!("OUT_DIR"), "/intervals_icu_api.json"))` as Tier 2 fallback before local dev `docs/intervals_icu_api.json`.
  3. In `Dockerfile` (confirm before editing Docker/CI per AGENTS.md), pass `INTERVALS_ICU_FETCH_SPEC_AT_BUILD=1` on the builder stage (`python3` and `ca-certificates` are already installed in the builder stage; distroless runtime image stays untouched).
- **Tests:** unit tests verifying fallback order (`live` -> `bundled_fallback` -> `local_fallback`) and `SpecSource` reporting.

### Task 2.3: Dot-path field projection, pagination, secret redaction, and 48 KB cap
- **Files:**
  - `crates/intervals_icu_mcp/src/compact.rs`
  - `crates/intervals_icu_mcp/src/dynamic/raw_query.rs` (new, pathless layout next to `dynamic/raw_query/` if split)
  - `crates/intervals_icu_mcp/src/dynamic/raw_query/policy.rs` (eligibility, denylist, secret redaction)
  - `crates/intervals_icu_mcp/src/dynamic/raw_query/discover.rs` (`discover_raw_data` schema & handler)
  - `crates/intervals_icu_mcp/src/dynamic/raw_query/execute.rs` (`query_raw_data` schema & handler)
- **Steps:**
  1. Extend `compact.rs` with dot-path field projection (`project_value_fields(&Value, &[String]) -> Value`) supporting both flat keys (`"gap"`) and dotted paths (`"gear.name"`), preserving existing `filter_fields` / `filter_array_fields` behavior.
  2. Implement `policy.rs`:
     - `is_eligible_read_operation(op: &DynamicOperation) -> Result<(), RawQueryDenial>` enforcing `GET` only, binary/download denylist, and path suffix rules.
     - `validate_query_params(op, params)` rejecting non-JSON `ext`/`format` values (path or query) and rejecting caller overrides of auto-injected `athlete_id` params.
     - `redact_sensitive_fields(value: &mut Value) -> Vec<String>` recursively removing sensitive credential/token keys (`icu_api_key`, `icu_friend_invite_token`, `shareToken`, `share_token`, `has_password`, `api_key`, `access_token`, `refresh_token`, `oauth_token`, `password`, `secret`).
  3. Implement `discover.rs` using native `rmcp 3.13` typed schemas and wrappers:
     - Define `DiscoverRawDataInput` (`#[derive(Debug, Deserialize, JsonSchema)] #[serde(deny_unknown_fields)]`) and `DiscoverRawDataOutput` (`#[derive(Debug, Serialize, JsonSchema)]`).
     - Build `discover_raw_data_tool() -> rmcp::model::Tool` via `Tool::new(...).with_title(...).with_input_schema::<DiscoverRawDataInput>().with_output_schema::<DiscoverRawDataOutput>().annotate(ToolAnnotations::new().read_only(true).destructive(false).idempotent(true).open_world(true))`.
     - Parse args with `rmcp::handler::server::tool::parse_json_object::<DiscoverRawDataInput>(args)` and return success via `rmcp::handler::server::wrapper::Json(output).into_call_tool_result()`.
     - Support search mode (`query`, `tag`, `limit`) and inspect mode (`operation_id`).
  4. Implement `execute.rs` using native `rmcp 3.13` typed schemas and wrappers:
     - Define `QueryRawDataInput` (`#[derive(Debug, Deserialize, JsonSchema)] #[serde(deny_unknown_fields)]`) and `QueryRawDataOutput` (`#[derive(Debug, Serialize, JsonSchema)]`).
     - Build `query_raw_data_tool() -> rmcp::model::Tool` via `Tool::new(...).with_title(...).with_input_schema::<QueryRawDataInput>().with_output_schema::<QueryRawDataOutput>().annotate(ToolAnnotations::new().read_only(true).destructive(false).idempotent(true).open_world(true))`.
     - Parse args with `rmcp::handler::server::tool::parse_json_object::<QueryRawDataInput>(args)`.
     - Dispatch via `DynamicRuntime::dispatch_for_request` (HTTP) or `DynamicRuntime::dispatch_openapi` (STDIO), always routed through `ReqwestIntervalsClient::execute_raw`.
     - Apply secret redaction -> array slicing (`offset`/`limit`, default 50, max 200) -> field projection (`fields`) -> 48 KB serialized size check (`MAX_RAW_RESPONSE_BYTES = 49_152`).
     - On >48 KB or policy denial, return `CallToolResult::structured_error` with `response_too_large` / policy details, shape summary, `sample_keys`, and guidance.
     - On success, return `rmcp::handler::server::wrapper::Json(output).into_call_tool_result()` (`CallToolResult::structured`, populating both `structuredContent` and compact JSON `content[0]` text).
- **Tests:** thorough unit tests for eligibility filter, write rejection, binary download rejection, non-JSON `ext` rejection, secret redaction (flat + nested + array), dot-path projection, array pagination (`has_more`, `next_offset`), and >48 KB error payload.

### Task 2.4: Wire read-only query seam into `IntervalsMcpHandler` & Observability
- **Files:**
  - `crates/intervals_icu_mcp/src/lib.rs`
  - `crates/intervals_icu_mcp/src/metrics.rs`
  - `crates/intervals_icu_mcp/src/intents/handlers/*.rs` (optional concise boundary note in key read intents if needed)
- **Steps:**
  1. Add `read_only_query_enabled()` reading `MCP_READ_ONLY_QUERY_ENABLED` (default `true`; `"0"` / `"false"` disables) and update `IntervalsMcpHandler::tool_count()` to reflect active public tools (11 when enabled, 9 when disabled).
  2. Add a dedicated `dynamic_runtime_for_request(&self, extensions)` helper in `lib.rs` (decoupled from `INTERVALS_ICU_DYNAMIC_DISPATCH_ENABLED`) that resolves and caches the per-`base_url` `DynamicRuntime` bound to the per-request `ReqwestIntervalsClient` so HTTP mode works out of the box when `MCP_READ_ONLY_QUERY_ENABLED=true`.
  3. In `IntervalsMcpHandler::list_tools()` and `get_tool()`:
     - Always emit the 9 intent tools from `IntentRouter`.
     - When enabled, append `discover_raw_data` and `query_raw_data`.
     - Tag `ListToolsResult::with_all_items(public_tools).with_cache_scope(CacheScope::Public)` (`rmcp 3.13` auto-strips cache hints for legacy peers).
     - Implement native `ServerHandler::get_tool(&self, name)` to return the matching `Tool` (replacing the `None` stub).
     - Update `ServerHandler::initialize()` to return `self.negotiate_initialize(&request)` after logging and `set_peer_info` so `rmcp 3.13` negotiates MCP `2026-07-28` and legacy revisions cleanly.
  4. In `IntervalsMcpHandler::call_tool()`:
     - If `intent_name` is `"discover_raw_data"` or `"query_raw_data"` and enabled, dispatch to the read-only query seam using `dynamic_runtime_for_request()` + `DecryptedCredentials` (HTTP) or STDIO runtime.
     - If disabled, fall through to `IntentRouter` (which returns `UnknownIntent`).
  5. Add Prometheus metric `intervals_icu_mcp_raw_query_total{tool, outcome}` in `metrics.rs` and structured audit log fields (`operation_id`, `spec_source`, `response_bytes`, `latency_ms`, `outcome`, `redacted_count`) in `lib.rs`.
  6. Update `get_info()` instructions string to accurately describe the active tool surface (9 vs 11 tools).
- **Tests:**
  - Update existing 9-tool assertions to cover both default (11 tools) and opt-out (`MCP_READ_ONLY_QUERY_ENABLED=false` -> 9 tools) in:
    - `crates/intervals_icu_mcp/src/lib.rs` (`handler_tool_count_matches_all_intent_handlers`)
    - `crates/intervals_icu_mcp/tests/main_initialization.rs` (`test_handler_initialization_with_mock_client`)
    - `crates/intervals_icu_mcp/tests/e2e_stdio.rs` (`e2e_stdio_lists_tools_and_calls_profile`)
  - Add E2E tests in `crates/intervals_icu_mcp/tests/` (`e2e_stdio`, `e2e_http`, `http_mode_integration`, `metrics_tests`):
    - Verify multi-tenant HTTP isolation (Tenant A and Tenant B JWTs call `query_raw_data` against wiremock with `INTERVALS_ICU_DYNAMIC_DISPATCH_ENABLED` unset and each receives only their own `athlete_id` in upstream path).
    - Verify `discover_raw_data` -> `query_raw_data` end-to-end flow over both STDIO and HTTP transports.
    - Verify `intervals_icu_mcp_raw_query_total` increments on `/metrics`.

### Task 2.5: Documentation & Verification Sign-Off
- **Files:**
  - `README.md` (update tool surface section: 9 curated intents + 2 read-only query seam tools, env var `MCP_READ_ONLY_QUERY_ENABLED`, updated OpenAPI runtime behavior)
  - `docs/ARCHITECTURE.md` (update capability boundary diagram/text and Prometheus metrics table)
  - `.env.example` (add `MCP_READ_ONLY_QUERY_ENABLED=true` placeholder)
- **Final Verification Gate:**
  - `cargo gc fmt --all -- --check`
  - `cargo gc clippy --all-targets --all-features -- -D warnings`
  - `cargo gc test --all-targets --all-features`
  - `cargo gc test --all --all-features --no-fail-fast`
  - Run representative 8-10 complex agent prompts over live/mocked MCP transport and verify tool selection, call count, and token cost per `mcp-design/references/verification.md`.

---

## Open Approval Gates Before Execution (per `AGENTS.md`)

- **No new Cargo dependencies** are required for Phases 1 and 2 (keep `build.rs` dependency-free or confirm first if a crate is desired).
- **Public MCP surface expansion** (9 -> 11 tools by default) and **Dockerfile build arg** (`INTERVALS_ICU_FETCH_SPEC_AT_BUILD=1`) are explicitly covered by ADR-0013 and user approval during `grill-with-docs`; confirm before touching any CI/release workflow files.
