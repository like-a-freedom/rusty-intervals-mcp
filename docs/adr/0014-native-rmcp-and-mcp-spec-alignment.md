# ADR-0014: Native `rmcp 3.x` and Dual-Era MCP Specification Alignment

| Field | Value |
|---|---|
| **Status** | Accepted and implemented (Amends [ADR-0007](0007-rmcp-3-migration.md)) |
| **Date** | 2026-12-11 |
| **Deciders** | Architecture review |

> **Amendment note:** [ADR-0007](0007-rmcp-3-migration.md) upgraded `rmcp` to `3.x` while deferring all new `rmcp` and MCP `2026-07-28` capabilities (`Non-changes` §4). Because `IntervalsMcpHandler` already advertises `ProtocolVersion::KNOWN_VERSIONS` (including `2026-07-28`) through `rmcp 3.13.0`, partial adoption leaves wire-level, security, and client-ergonomics gaps. This ADR amends [ADR-0007](0007-rmcp-3-migration.md) to establish full native `rmcp 3.x` and dual-era (`2024-11-05` through `2026-07-28`) parity without adding external dependencies or breaking existing contracts.

## Context

An audit of `crates/intervals_icu_mcp` against `rmcp 3.13.0` and the MCP `2025-11-25` / `2026-07-28` specifications identified two mismatched layers:

- The newer `discover_raw_data` and `query_raw_data` seam ([ADR-0013](0013-read-only-dynamic-query-seam.md)) uses idiomatic `rmcp 3.x` builders (`ToolAnnotations`, typed `schemars` schemas, `parse_json_object`, `CallToolResult::structured_error`).
- The core `ServerHandler`, `StreamableHttpServerConfig`, and 9 curated intents still reflect `rmcp 2.x` assumptions:
  1. `ServerConfig::new(...)` omits `.with_server_info(...)`, so `Implementation::from_build_env()` compiled inside `rmcp` reports `name: "rmcp", version: "3.13.0"` instead of `intervals_icu_mcp` and `CARGO_PKG_VERSION`.
  2. The 9 curated intents omit `ToolAnnotations` and human-readable `title`, causing clients to default read-only tools to `readOnlyHint: false, destructiveHint: true`.
  3. `StreamableHttpServerConfig` leaves `allowed_origins` unvalidated, does not link `cancellation_token` to graceful shutdown, leaves `json_response: false` for stateless requests, and leaves `max_request_body_bytes` at its default independently of `MAX_HTTP_BODY_SIZE`.
  4. `request_client()` reads `context.peer.peer_info()` instead of `context.client_info()`, dropping client identity on stateless `2026-07-28` requests; `read_resource` returns `-32603`/`-32602` instead of `ErrorData::resource_not_found` (`-32002`, which `rmcp` auto-maps for `2026-07-28+`); resource list results lack `CacheScope::Public` and `ttl_ms`.
  5. `IntentHandler` has no cooperative cancellation or progress port (`RequestContext.ct` / `Peer::notify_progress`), even though period fetches and batch mutations can exceed 10 seconds.
  6. `IntentError::ApiClientError` is emitted as a JSON-RPC `Err(ErrorData)` (`-32603`) instead of an LLM-visible `CallToolResult::structured_error` (`isError: true`).
  7. `Prompts` and `Completions` remain disabled despite recurring coaching workflows and parameterized resource URIs (`activity://{activity_id}/streams/{power|hr|pace}`).

At the same time, two important constraints emerged during verification against `rmcp 3.13.0` and existing tests:

- **Elicitation / MRTR split:** `Peer::elicit::<T>()` in `rmcp 3.13.0` requires enabling the optional `"elicitation"` feature (pulling `url`) AND explicitly fails on `2026-07-28` (`enforce_outbound_request` forbids server-to-client requests). Modern `2026-07-28` uses MRTR (`InputRequiredResult` + HMAC-signed `requestState`), which requires `"request-state"`.
- **Journal non-interruption:** dropping an in-flight mutating intent mid-dispatch on `notifications/cancelled` would conflict with the durable `OperationJournal` state machine ([ADR-0012](0012-single-process-sqlite-state.md)).
- **Token efficiency & legacy validation contracts:** `intents/types.rs` deliberately keeps `CallToolResult::content` empty on success (`structuredContent`-only per `2026-03-25-token-efficient-output.md`), and `e2e_stdio.rs` asserts JSON-RPC `Err(ErrorData)` on `UnknownIntent`, `ValidationError` (`-32602`), and `IdempotencyConflict` / journal replay blocks.

## Decision

1. **Adopt full `2026-07-28` dual-era parity in `ServerHandler` (`lib.rs`) and `domains/resources.rs`:**
   - Set `Implementation` explicitly from `intervals_icu_mcp` build metadata (`name`, `version`, `title`, `description`, `website_url`).
   - Use `context.client_info()` so both legacy `initialize` sessions and stateless `2026-07-28` `_meta` calls record client identity.
   - Return `ErrorData::resource_not_found` (`-32002`) for missing resources/streams (`rmcp` translates to `-32602` on `2026-07-28+` and preserves `-32002` on older revisions).
   - Set `CacheScope::Public` and `ttl_ms` on `list_tools`, `list_resources`, and `list_resource_templates`, plus `Resource` / `ResourceTemplate` `title` and `Annotations`.

2. **Expose `ToolAnnotations` and human-readable `title` via a pure domain/application metadata type (DDD/DIP):**
   - `IntentHandler` declares `title(&self) -> &'static str` and `annotations(&self) -> ToolAnnotationsSpec` (no `rmcp` dependency inside `intents/handlers/`).
   - `ToolDefinition` carries `title` and `annotations`, and `IntervalsMcpHandler::public_tools()` maps them to `rmcp::model::Tool` in one place.

3. **Harden `StreamableHttpServerConfig` (`http_server.rs`):**
   - Add `MCP_ALLOWED_ORIGINS` (comma-separated). When unset/empty, call `.enforce_origin_validation()` so requests without an `Origin` header (non-browser MCP clients) pass while unexpected browser cross-origin requests are rejected (`403 Forbidden`); when non-empty, allow only the configured origins.
   - Link `mcp_rmcp_config.cancellation_token` to graceful shutdown (cloning `StreamableHttpServerConfig`'s existing `CancellationToken` field without adding `tokio-util` as a direct dependency).
   - Enable `with_json_response(true)` (stateless calls return `application/json` unless notifications/requests require SSE fallback; legacy session requests retain SSE per `rmcp`) and sync `with_max_request_body_bytes(max_body_size)`.
   - Keep `legacy_session_mode: true` and `stateless_protocol_metadata_required: false` to preserve dual-era (`2024-11-05..2026-07-28`) compatibility.

4. **Introduce `ExecutionContext` (DIP port) for cooperative cancellation and progress:**
   - Isolate cancellation and progress behind a pure-Rust `ExecutionContext` (`CancellationSignal` + optional `Arc<dyn ProgressReporter>`) in `content` / `intents`, mapped from `RequestContext<RoleServer>` (`context.ct` and `context.meta.get_progress_token()` + `context.peer.notify_progress`) at the `lib.rs` boundary.
   - **Cancellation boundary:** read-only intents and `raw_query` cancel cooperatively at any await point; journaled mutating intents check cancellation **pre-flight** (before journal reservation and upstream write dispatch) and do not drop an already-dispatched write mid-flight so `OperationJournal` outcomes remain consistent.

5. **Align the error boundary without breaking token budgets or protocol contracts:**
   - Keep `IntentOutput` conversion `structuredContent`-only (`content: []`) on success (preserving `intents/types.rs` and token efficiency), with an opt-in `MCP_INCLUDE_TEXT_FALLBACK=true` compatibility escape hatch if a legacy client requires duplicated `TextContent`.
   - Unknown tools (`-32602`), malformed protocol requests and internal failures including journal unknown-outcome guards use JSON-RPC errors.
   - A missing resource includes the requested URI in `error.data.uri`. rmcp sends `-32602` for MCP `2026-07-28` and `-32002` for legacy sessions. Transport and upstream failures retain their separate error handling.
   - Since v5.2.0, invalid arguments to a known tool and idempotency conflicts return a tool result with `isError: true` and structured codes `invalid_input` or `idempotency_conflict`. Partial annotations and upstream failures also use structured tool errors. The router counts failed intent executions as failures.

6. **Enable `Prompts` and `Completions` capabilities (no new dependencies):**
   - Implement curated coaching workflows via `prompts/list` and `prompts/get` in a dedicated `intents/prompts.rs` module.
   - Implement `completion/complete` for `ref/resource` (`activity://{activity_id}/streams/...`) and `ref/prompt` (`focus`, etc.), scoped per-tenant via `client_for_extensions`.

7. **Dry out intent input schemas incrementally using `schemars`:**
   - Migrate straightforward intent DTOs to `#[derive(Deserialize, JsonSchema)]` + `parse_json_object` (`rmcp`) while preserving exact JSON Schema contracts (`if/then`/`allOf` in `analyze_training` via a shared schema-customizer helper).

8. **Explicitly defer or keep excluded:**
   - **Interactive `Elicitation` / `MRTR`:** deferred to a dedicated follow-up ADR/feature because dual-era support requires enabling `rmcp` features `"elicitation"` + `"request-state"` (adding `url` and HMAC `requestState` management) and diverges between legacy `peer.elicit` and `2026-07-28` `InputRequiredResult`.
   - **`Tasks` (`SEP-2663`):** deferred until multi-minute async operations exist; current requests fit synchronous deadlines and mutations are protected by `OperationJournal`.
   - **`Skills` (`SEP-2640`):** originally deferred; [ADR-0015](0015-skills-over-mcp.md) supersedes this deferral with embedded coaching skills served over MCP.
   - **`resources/subscribe` / `subscriptions/listen`:** not adopted because webhook ingestion was removed ([ADR-0009](0009-delete-unwired-dto-catalogue-and-webhook-path.md)).
   - **`logging/setLevel` / `notifications/message`:** not adopted because deprecated in MCP `2026-07-28` (`SEP-2577`).
   - **External `SessionStore`:** not adopted because server state is single-process SQLite ([ADR-0012](0012-single-process-sqlite-state.md)).

## Consequences

- **Positive:** Clients receive accurate `serverInfo`, safe `ToolAnnotations`, full `2026-07-28` stateless + `server/discover` compatibility, Origin-checked HTTP transport, clean shutdown of active MCP sessions, cooperative cancellation of long reads, progress updates, and native `Prompts`/`Completions`.
- **Positive:** Resource descriptors and templates are built in the protocol adapter (`resource_descriptors.rs`). The legacy `domains::resources` paths re-export the public descriptor factories for Rust callers. Domain data processing and analysis engines do not import `rmcp` directly.
- **Negative / Tradeoff:** Converting `IntentError::ApiClientError` into `CallToolResult::structured_error` changes the wire representation of upstream failures on the 9 curated intents from JSON-RPC `-32603` to `CallToolResult { isError: true }`; any caller matching JSON-RPC `-32603` for upstream failures must inspect `isError`. (No existing integration tests assert `unwrap_err()` on `ApiClientError`.)
- **Release compatibility:** v4.0.0 changed upstream error handling and browser Origin requirements. From v5.2.0 clients must check both JSON-RPC errors and `isError` on tool results, including during validation and replay.
- **Neutral:** `Origin` validation with an empty `MCP_ALLOWED_ORIGINS` rejects requests that supply an `Origin` header while allowing non-browser MCP clients without `Origin`; browser-hosted MCP clients must configure `MCP_ALLOWED_ORIGINS`.
