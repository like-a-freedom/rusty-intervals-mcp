# Native `rmcp 3.x` and Dual-Era MCP Specification Alignment

**Status:** Implemented ([ADR-0014](../../adr/0014-native-rmcp-and-mcp-spec-alignment.md))
**Date:** 2026-12-11  
**Target Crate:** `crates/intervals_icu_mcp` (zero changes to `crates/intervals_icu_client`, zero new Cargo dependencies)

---

## 1. Problem Statement & Scope

`rusty-intervals-mcp` runs on `rmcp 3.13.0` and implicitly advertises support for all MCP revisions known to the SDK (`2024-11-05`, `2025-03-26`, `2025-06-18`, `2025-11-25`, and `2026-07-28`), yet several transport, metadata, execution, and capability surfaces remain incomplete or follow `rmcp 2.x` patterns.

This specification defines three backward-compatible delivery phases grounded in SOLID, DDD, DRY, KISS, and TDD:

- **Phase 1 (P0): Protocol Parity, Tool Annotations, and HTTP Transport Hardening**
- **Phase 2 (P1): Execution Port (Cancellation & Progress), Error Boundary Alignment, and Typed Schema DRYing**
- **Phase 3 (P2): Native `Prompts` and `Completions` Capabilities**

Skills are now implemented under [ADR-0015](../../adr/0015-skills-over-mcp.md).

Out of scope (explicitly deferred in [ADR-0014](../../adr/0014-native-rmcp-and-mcp-spec-alignment.md)): `Elicitation` / `MRTR`, `Tasks` (`SEP-2663`), `resources/subscribe` / `subscriptions/listen`, `logging/setLevel`, and external `SessionStore`.

---

## 2. Architectural Invariants (DDD / SOLID / DRY / KISS)

1. **DDD Dependency Rule:** `content/`, `domains/`, and `engines/` MUST NOT import `rmcp`. All `rmcp` types (`ServerConfig`, `Tool`, `ToolAnnotations`, `Resource`, `Prompt`, `ErrorData`, `RequestContext`, `StreamableHttpServerConfig`) remain isolated in the boundary adapters (`lib.rs`, `http_server.rs`, `session.rs`, `domains/resources.rs` metadata builder or a dedicated boundary mapper, and `dynamic/raw_query/`).
2. **DIP (`ExecutionContext`):** Long-running engines and handlers depend on an abstract `ExecutionContext` (`CancellationSignal` + optional `Arc<dyn ProgressReporter>`), never `RequestContext<RoleServer>`. Unit tests run with a lightweight no-op or fake `ExecutionContext` without constructing `rmcp` peers.
3. **OCP (`IntentHandler` metadata & validation):** Tool metadata (`title`, `ToolAnnotationsSpec`), conditional idempotency checks, and pre-write validation live on `IntentHandler` implementations rather than `match name` branches inside `IntentRouter`.
4. **DRY:** One `ToolDefinition -> rmcp::model::Tool` mapper in `IntervalsMcpHandler::public_tools()`, one `CacheScope` + `ttl_ms` helper for cacheable discovery lists, and shared `schemars::JsonSchema` + `parse_json_object` decoding for typed intent DTOs.
5. **KISS & Zero Dependency Bloat:** Reuse `rmcp 3.13.0`'s existing APIs (`StreamableHttpServerConfig::cancellation_token`, `RequestContext::client_info()`, `ErrorData::resource_not_found()`, `List*Result::with_cache_scope`/`with_ttl_ms`, `CompleteRequestParams`, `Prompt`) without adding crates to `Cargo.toml`.

---

## 3. Phase 1 (P0): Protocol Parity, Tool Annotations, and HTTP Hardening

### 3.1 `serverInfo` and Discovery Metadata (`lib.rs`, `domains/resources.rs`)

- **Requirement P1.1 (`serverInfo`):** `IntervalsMcpHandler::get_info()` MUST construct an explicit `rmcp::model::Implementation`:
  - `name`: `env!("CARGO_PKG_NAME")` (`"intervals_icu_mcp"`)
  - `version`: `env!("CARGO_PKG_VERSION")`
  - `title`: `Some("Intervals.icu MCP Server")`
  - `description`: `Some("Intent-driven training analysis, planning, recovery, and read-only Intervals.icu data access.")`
  - `website_url`: `Some("https://github.com/like-a-freedom/rusty-intervals-mcp")`
- **Requirement P1.2 (Cache Hints for `2026-07-28`):**
  - `list_tools`: `CacheScope::Public` + `ttl_ms = 300_000` (5 minutes; consistent with `INTERVALS_ICU_SPEC_REFRESH_SECS` default).
  - `list_resources`: `CacheScope::Public` + `ttl_ms = 300_000`.
  - `list_resource_templates`: `CacheScope::Public` + `ttl_ms = 300_000`.
  - `rmcp::handler::server::shape_result_for_protocol_version` automatically strips `cacheScope`, `ttlMs`, and `resultType` for peers negotiating `< 2026-07-28`.
- **Requirement P1.3 (Resource Metadata):**
  - `athlete_profile_resource()` and `activity_stream_resources()` / `activity_stream_resource_templates()` MUST include `.with_title(...)` and `.with_annotations(Annotations::default().with_audience(vec![Role::Assistant]).with_priority(...))` (e.g., `0.8` for athlete profile, `0.6` for stream templates).
- **Requirement P1.4 (Dual-Era Client Identity):**
  - `IntervalsMcpHandler::request_client(context)` MUST call `context.client_info()` instead of `context.peer.peer_info()`. This resolves client identity both from legacy `initialize` sessions and from `2026-07-28` per-request `_meta.io.modelcontextprotocol/clientInfo`.
- **Requirement P1.5 (`read_resource` Error Codes):**
  - Unknown resource URIs, invalid activity/stream resource URIs (`Invalid resource URI`, `Unknown stream type`), and missing activity stream keys (`not found`) MUST return `ErrorData::resource_not_found(...)` (`-32002`).
  - Upstream client transport/5xx/decode failures continue returning `ErrorData::internal_error(...)` (`-32603`).
  - Under `2026-07-28`, `rmcp` automatically translates `RESOURCE_NOT_FOUND` (`-32002`) into `INVALID_PARAMS` (`-32602`), while legacy peers (`2024-11-05..2025-11-25`) receive `-32002`.

### 3.2 `ToolAnnotations` and `title` on All Curated Intents

Introduce a pure value object in `crates/intervals_icu_mcp/src/intents/types.rs` (no `rmcp` dependency):

```rust
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolAnnotationsSpec {
    pub read_only: bool,
    pub destructive: bool,
    pub idempotent: bool,
    pub open_world: bool,
}
```

Extend `IntentHandler`:
- `fn title(&self) -> &'static str;`
- `fn annotations(&self) -> ToolAnnotationsSpec;`

Exact per-tool contract across all 9 curated intents:

| Tool | `title` | `read_only` | `destructive` | `idempotent` | `open_world` | Rationale |
|---|---|---|---|---|---|---|
| `analyze_training` | `"Analyze Training"` | `true` | `false` | `true` | `true` | Read-only analysis of workouts, periods, and fitness |
| `analyze_race` | `"Analyze Race"` | `true` | `false` | `true` | `true` | Read-only race debrief and pacing review |
| `assess_recovery` | `"Assess Recovery"` | `true` | `false` | `true` | `true` | Read-only wellness and readiness evaluation |
| `compare_periods` | `"Compare Training Periods"` | `true` | `false` | `true` | `true` | Read-only two-window comparison |
| `track_progress` | `"Track Training Progress"` | `true` | `false` | `true` | `true` | Read-only trend and goal tracking |
| `plan_training` | `"Plan Training Block"` | `false` | `false` | `false` | `true` | Additive calendar creation; required token protects retries for 24 hours, not unbounded idempotence |
| `modify_training` | `"Modify Training Calendar"` | `false` | `true` | `false` | `true` | Supports `create`, `modify`, and `delete` of calendar events |
| `manage_profile` | `"Manage Athlete Profile & Thresholds"` | `false` | `true` | `false` | `true` | `get` plus `update_thresholds` (mutates thresholds and historical activities) |
| `manage_gear` | `"Manage Athlete Gear"` | `false` | `true` | `false` | `true` | `list`, `add`, and `retire` gear |

`ToolDefinition` gains `pub title: Option<String>` and `pub annotations: Option<ToolAnnotationsSpec>`. `IntervalsMcpHandler::public_tools()` maps `title` to `Tool::with_title` (falling back to `name` only if `None`) and `ToolAnnotationsSpec` to `rmcp::model::ToolAnnotations::new().read_only(...).destructive(...).idempotent(...).open_world(...)`.

### 3.3 HTTP Transport Hardening (`http_server.rs`, `.env.example`, `docs/HTTP_RELIABILITY.md`)

- **Requirement P1.6 (Origin Validation):**
  - Add `allowed_origins: String` to `HttpServerConfig`, populated from `MCP_ALLOWED_ORIGINS` (comma-separated RFC 6454 origins, e.g. `"https://app.example.com, http://localhost:*"`).
  - `build_mcp_rmcp_config(allowed_hosts_input, allowed_origins_input)` (preserve backward-compatible wrapper `build_mcp_rmcp_config(allowed_hosts_input)` if needed by `pub` signature in `tests/http_mode_integration.rs`, or add `build_mcp_rmcp_config_with_origins`):
    - If `allowed_origins_input` is empty/whitespace: call `.enforce_origin_validation()` (rejects any request carrying an `Origin` header with `403 Forbidden`, while non-browser MCP clients without an `Origin` header still pass).
    - If non-empty: call `.with_allowed_origins(origins)`.
- **Requirement P1.7 (Graceful Shutdown Token):**
  - Clone `mcp_rmcp_config.cancellation_token` before passing `mcp_rmcp_config` into `StreamableHttpService::new`.
  - When `shutdown_signal` fires in `run_http_server`, cancel that `CancellationToken` so active stateful session workers and SSE streams inside `rmcp` terminate alongside `axum`'s graceful shutdown.
- **Requirement P1.8 (`json_response` & Body Size Sync):**
  - Set `.with_json_response(true)` on `StreamableHttpServerConfig` so stateless (`2026-07-28`) calls without intermediate notifications return `Content-Type: application/json` instead of forcing SSE, while still falling back to SSE whenever notifications occur.
  - Set `.with_max_request_body_bytes(max_body_size)` so `rmcp`'s streaming JSON parser enforces the same `MAX_HTTP_BODY_SIZE` limit as `axum::extract::DefaultBodyLimit`.
  - Keep `legacy_session_mode: true` and `stateless_protocol_metadata_required: false` so legacy (`2024-11-05..2025-11-25`) and modern (`2026-07-28`) clients coexist on `/mcp`.

---

## 4. Phase 2 (P1): Execution Port, Error Boundary, and Typed Schema DRYing

### 4.1 `ExecutionContext`: Cooperative Cancellation & Progress Reporting

Define in `crates/intervals_icu_mcp/src/content/execution.rs` (pure Rust, zero `rmcp` types, re-exported via `intents::types`):

- `CancellationSignal`: lightweight cloneable async cancellation primitive backed by `Arc<AtomicBool>` + `Arc<tokio::sync::Notify>` (zero new dependencies). Methods: `cancel()`, `is_cancelled() -> bool`, `async fn cancelled(&self)`.
- `ProgressReporter` trait (`Send + Sync`):
  - `async fn report(&self, progress: f64, total: Option<f64>, message: Option<&str>);`
- `ExecutionContext`:
  - `pub cancel: CancellationSignal`
  - `pub progress: Option<Arc<dyn ProgressReporter>>`
  - `ExecutionContext::noop()` for standalone callers and unit tests.

At the `lib.rs` boundary (`call_tool` and `call_raw_query_tool`):
- Bridge `context.ct` to `CancellationSignal` via a lightweight spawned watcher aborted on scope drop (or `tokio::select!`).
- If `context.meta.get_progress_token()` is `Some(token)`, construct `RmcpProgressReporter { peer: context.peer.clone(), token }` calling `peer.notify_progress(ProgressNotificationParam { progress_token, progress, total, message })`, ignoring closed-channel errors best-effort.

**Cancellation Safety Policy (Critical Invariant):**
- **Read-only operations** (`analyze_training`, `analyze_race`, `assess_recovery`, `compare_periods`, `track_progress`, `manage_profile(get)`, `manage_gear(list)`, `discover_raw_data`, `query_raw_data`):
  - Pass `ExecutionContext` into `fetch_period_data` and multi-step fetchers; check `cancel.is_cancelled()` between loop iterations (such as per-activity `get_activity_details` in `engines/analysis_fetch/fetch.rs`) and `tokio::select!` on upstream awaits.
  - On cancellation, return `IntentError::Cancelled` (or abort via `McpError::internal_error("request cancelled", None)` before emitting partial output).
- **Mutating / Journaled operations** (`plan_training`, `modify_training`, `manage_profile(update_thresholds)`, `manage_gear(add|retire)`):
  - Check `cancel.is_cancelled()` **only pre-flight** before reserving the journal key and before dispatching any upstream write.
  - Once journal reservation/dispatch begins, **do NOT drop the future** on `notifications/cancelled`. Let the `OperationJournal` finish recording `completed` or `unknown` so [ADR-0012](../../adr/0012-single-process-sqlite-state.md) idempotency invariants cannot be corrupted.

Only a handler-declared preview may bypass the mutation journal; an arbitrary `dry_run` field MUST NOT make a real write cancellable or replayable without protection. `plan_training`, `manage_gear`, and `manage_profile` do not implement preview writes.

**Progress Emission Points:**
- `analyze_training` (period): emit progress before main fetch (`0.0 / 3.0`), during `get_activity_details` loop (`done / total` or stepped), and before rendering.
- `plan_training` / `modify_training`: emit progress across batch event validation/creation/modification steps when >1 event is processed.
- `assess_recovery` / `compare_periods` / `analyze_race`: emit start/completion milestone progress when `progressToken` is supplied.

### 4.2 Hybrid Error Boundary & Token-Efficient `content` Contract

- **Success outputs (`Ok`):**
  - Preserve `content: Vec::new()` + `structured_content: Some(json)` by default to uphold `2026-03-25-token-efficient-output.md` and existing `intents/types.rs` contracts.
  - Add optional `MCP_INCLUDE_TEXT_FALLBACK` (default `false`): when `true`, populate `content` with a single compact `ContentBlock::text` summary derived from the markdown blocks for legacy clients that ignore `structuredContent`.
- **Tool errors (`Err` vs `isError: true`):**
  - Keep JSON-RPC `Err(ErrorData)` for:
    - `IntentError::UnknownIntent` (`invalid_params` `-32602`, preserving `"Unknown intent '{name}'"`).
    - `IntentError::ValidationError` (`invalid_params` `-32602`, matching `parse_json_object` in `raw_query` and existing `e2e_stdio.rs` assertions).
    - `IntentError::IdempotencyConflict` (`invalid_request`).
    - `IntentError::InternalError` (`internal_error`, preserving journal unknown-outcome messages).
  - Convert `IntentError::ApiClientError(msg)` at `lib.rs::call_tool` into `Ok(CallToolResult::structured_error(json!({ "error": code, "message": safe_msg, "retryable": is_rate_limited })))` (`isError: Some(true)`), matching `query_raw_data` and `rmcp`'s guidance so LLM clients see upstream `429`/API error messages instead of opaque `-32603` errors.
  - `IntentRouter::route_with_base_url` still returns `Err(IntentError::ApiClientError(_))` internally so `intervals_icu_mcp_tool_calls_total` and audit logs record `outcome = "error"`, `error_kind = "upstream"`.

### 4.3 OCP Refactoring in `IntentRouter` & `schemars` DTO Unification

- **OCP on `IntentHandler`:**
  - Add default trait methods `fn requires_idempotency_for(&self, _input: &Value) -> bool { self.requires_idempotency_token() }` and `fn validate_before_write(&self, _input: &Value) -> Result<(), IntentError> { Ok(()) }`.
  - `ManageProfileHandler` overrides `requires_idempotency_for` for `action == "update_thresholds"` and `ManageGearHandler` overrides it for `action == "add" | "retire"`, removing hardcoded `match name` blocks from `IntentRouter::route_with_base_url`.
- **DRY Input Schemas (`schemars` + `parse_json_object`):**
  - Introduce `crate::intents::schema::typed_input_schema::<T>()` helper wrapping `schemars::schema_for!(T)` and normalizing JSON Schema output consistently with `rmcp::model::Tool::with_input_schema::<T>()`.
  - Migrate DTO-compatible handlers (`compare_periods`, `track_progress`, `assess_recovery`, `analyze_race`, `manage_gear`, `manage_profile`, `plan_training`, `modify_training`) to `#[derive(Deserialize, JsonSchema)]` structs decoded via `parse_json_object` or `serde_json::from_value` mapped to `IntentError::ValidationError`, preserving all existing enum values, defaults, bounds, and conditional rules (`if/then` on `manage_profile` / `analyze_training` applied via a clean schema post-processor).
  - Require contract parity tests comparing required keys, property names, enums, and defaults before and after migration.

---

## 5. Phase 3 (P2): Native `Prompts` and `Completions`

### 5.1 `Prompts` (`prompts/list`, `prompts/get`)

- Enable `.enable_prompts()` on `ServerCapabilities` in `IntervalsMcpHandler::get_info()`.
- Define curated coaching prompts in `crates/intervals_icu_mcp/src/intents/prompts.rs` (pure prompt definitions + thin `rmcp` adapter in `lib.rs`):
  1. `weekly_coaching_review`: args `period_end` (optional date, default `"today"`), `include_sessions` (optional `"true"`/`"false"`). Guides `analyze_training(period)` with explicit dates and `include_sessions`; current reviews also use `assess_recovery(period_days: 7)`. Historical reviews use dated wellness evidence when available and state missing readiness evidence.
  2. `race_debrief`: args `date` (optional, default `"last_race"`). Guides `analyze_race` + `analyze_training(single, intervals)` follow-up.
  3. `readiness_check`: args `date` (optional, default `"today"`), `target_activity` (optional `"threshold"`/`"interval"`/`"long_run"`/`"race"`/`"recovery"`). Guides `assess_recovery` for current readiness. Other dates require dated training/wellness evidence; current recovery MUST NOT be presented as historical or future readiness.
  4. `safe_training_plan_block`: args `period_start` (required), `period_end` (required), `focus` (optional). Guides a proposed schedule and athlete confirmation before `plan_training` with a unique `idempotency_token`; this tool does not support `dry_run`.
- Unknown prompt names return `ErrorData::invalid_params(...)`; missing required arguments return `ErrorData::invalid_params(...)`.
- Record `metrics::record_mcp_method_call("prompts/list")` and `metrics::record_mcp_method_call("prompts/get")`.

### 5.2 `Completions` (`completion/complete`)

- Enable `.enable_completions()` on `ServerCapabilities` in `IntervalsMcpHandler::get_info()`.
- Implement `ServerHandler::complete` in `lib.rs`:
  - **`Reference::Prompt`:**
    - `weekly_coaching_review` / `readiness_check` `date` / `period_end`: prefix-filter `["today", "yesterday", "tomorrow"]`.
    - `race_debrief` `date`: prefix-filter `["last_race", "today", "yesterday"]`.
    - `readiness_check` `target_activity`: prefix-filter `["recovery", "endurance", "tempo", "threshold", "interval", "long_run", "race"]`.
    - `safe_training_plan_block` `focus`: prefix-filter `["aerobic_base", "intensity", "specific", "taper", "recovery"]`.
  - **`Reference::Resource` (`activity://{activity_id}/streams/...`):**
    - For argument `name == "activity_id"`: resolve per-tenant `client` via `client_for_extensions(&context.extensions)` (respecting HTTP tenant isolation and returning error if authenticated credentials fail to build a client), call `client.get_recent_activities(Some(30), Some(90))` with a bounded timeout (e.g. 2s), filter `activity.id` by `argument.value` prefix (case-insensitive), cap at 100 values (MCP spec max), and set `has_more` accurately.
  - Record `metrics::record_mcp_method_call("completion/complete")`.

---

## 6. Verification & Compatibility Matrix

| Protocol / Transport | Covered By | Assertions Required |
|---|---|---|
| STDIO (`2025-11-25`) | `e2e_stdio.rs` | `serverInfo` name/version, `ToolAnnotations`, `RESOURCE_NOT_FOUND` `-32002`, cancellation & progress notifications, `prompts/list`, `prompts/get`, `completion/complete`, journal non-corruption on cancel |
| Streamable HTTP legacy (`2025-03-26` / `2025-11-25`) | `http_mode_integration.rs`, `e2e_http.rs` | Origin validation (`403` on disallowed `Origin`, `200` on allowed/absent `Origin`), shutdown cancels active sessions, tenant-isolated `completion/complete`, `ApiClientError` -> `isError: true` |
| Streamable HTTP modern (`2026-07-28`) | New wire tests in `http_mode_integration.rs` | `server/discover`, stateless `tools/call` with `_meta.io.modelcontextprotocol/protocolVersion = "2026-07-28"` + `clientInfo`, `application/json` response (`json_response: true`), `cacheScope: "public"` + `ttlMs`, `-32602` on missing resource |

Quality gates for every phase:
- `cargo modernize --check --format compact`
- `cargo gc fmt --all -- --check`
- `cargo gc clippy --all-targets --all-features -- -D warnings`
- `cargo gc test --all-targets --all-features`
- `cargo gc test --all --all-features --no-fail-fast`

## Contract audit amendment — 2026-12-12

[ADR-0016](../../adr/0016-mcp-contract-fixes-and-jwt-authorization-scope.md)
amends discovery and error compatibility: list only concrete resources; expose
activity streams as templates and preserve expanded URI reads. Serialize profile
JSON as a whole value. All one-page list methods reject any supplied cursor
(including an empty string) with `-32602`; absent cursors still return the full
catalog. Unknown tool names also return `-32602`. JWT authorization remains an
explicit, accepted exception to MCP's HTTP OAuth SHOULD; no OAuth discovery or
automatic OAuth login is advertised.
