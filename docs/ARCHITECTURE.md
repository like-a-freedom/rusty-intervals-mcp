# Architecture

## Crate layout

| Crate | Purpose |
|-------|---------|
| `intervals_icu_client` | HTTP client, retries, observability, API compatibility helpers |
| `intervals_icu_mcp` | MCP server, intent layer, dynamic OpenAPI runtime, resources, and tests |

## Startup and transports

The binary defaults to `MCP_TRANSPORT=stdio`. rmcp uses stdin/stdout and the handler uses the configured athlete ID and API key. Streamable HTTP authenticates each request with a JWT and needs no athlete or API key at startup. Both entry paths open the [SQLite state store](#durable-local-state) before serving requests.

## Layering (HTTP mode)

```text
TCP listener (socket2 keepalive)
  → request-ID / access-log middleware (full path via OriginalUri, client IP, sanitized User-Agent on 4xx/5xx)
    → optional MCP_PUBLIC_BASE_PATH mount (proxy passes path unchanged)
      → HTTP metrics middleware
        ├─ GET /              — redirect to the UI
        ├─ GET /health        — unauthenticated liveness
        ├─ GET /metrics       — Prometheus; optional separate bearer secret
        ├─ POST /auth         — 408 timeout → peer-IP governor → validate and issue JWT
        ├─ /ui routes         — peer-IP governor → token create/list/revoke and CSS
        └─ /mcp               — authenticated rmcp Streamable HTTP (see below)
```

With a prefix, `request_id_middleware` runs outside `apply_public_base_path`, so out-of-prefix 404s and the trailing-slash prefix redirect still receive `X-Request-ID` and structured access logs, while the HTTP metrics middleware remains inside the mounted app. See [ADR-0010](adr/0010-public-base-path-prefix.md) and [HTTP reliability](HTTP_RELIABILITY.md) for proxy handling.

MCP `2026-07-28` requests are stateless and can start with `server/discover` without initialization or a session ID. Legacy clients initialize an HTTP session. For these clients rmcp manages the `Mcp-Session-Id` lifecycle and `LoggingSessionManager` in `session.rs` logs session open and close, client identity and lifetime.

### `/mcp` sub-layers (inside the router)

```text
TimeoutLayer            — 408 if the route has not produced a response in time
DefaultBodyLimit        — MAX_HTTP_BODY_SIZE for Axum extractors (also wired to rmcp's max_request_body_bytes)
Auth middleware         — verifies bearer JWT; inserts credentials and replay owner
GovernorLayer           — bucket keyed by the authenticated athlete
Extension(HttpBaseUrl)  — configured upstream base URL
rmcp StreamableHttpService — Host + Origin checks, MAX_HTTP_BODY_SIZE POST guard, JSON-RPC (2024-11-05..=2026-07-28), json_response, cancellation-linked legacy sessions
    ↓
Intent router           — shared handler registry reused per request with per-tenant client + RouteScope, polymorphic OCP validation/idempotency hooks, ExecutionContext (cancellation + progress), orchestration; journal for supported writes
Internal execution      — typed Intervals.icu client (per-athlete pacing, 429 cooldown/retry, circuit breaker) and optional dynamic dispatch
```

The MCP capability boundary is intentionally smaller than the internal execution layer:
`tools/list` returns the ten curated intent tools (with MCP `title` and `ToolAnnotations`) plus (when `MCP_READ_ONLY_QUERY_ENABLED`
is enabled, the default) `discover_raw_data` and `query_raw_data` as a strictly `GET`-only,
JSON-only, credential-redacted, 48 KB-capped read fallback. Alongside tools and resources,
the server exposes curated coaching `prompts` (`prompts/list`, `prompts/get`) and tenant-isolated
`completions` (`completion/complete`), advertises public discovery cache hints (`cacheScope: "public"`,
`ttlMs: 300000`) on `server/discover` and list endpoints under MCP `2026-07-28+`, and propagates
protocol-agnostic `ExecutionContext` cancellation and progress signals through read-only multi-call
orchestration. Once reserved, the journal tracks the outcome of an upstream mutation even if the caller disconnects. The optional raw-query tools expose eligible OpenAPI operation IDs as data. These IDs cannot be used as `tools/call` names. See [ADR-0013](adr/0013-read-only-dynamic-query-seam.md),
[ADR-0014](adr/0014-native-rmcp-and-mcp-spec-alignment.md),
[ADR-0017](adr/0017-activity-annotations-and-blood-lactate.md), and
[ADR-0018](adr/0018-upstream-pacing-and-rate-limiting.md).

Native `skills/list` and `skills/get` publish one embedded workflow per intent
and the raw-query workflow only while its tools are enabled. `skills.rs` maps an explicit compile-time
file allowlist to rmcp manifests and `resources/read`, with SHA-256 digests,
byte sizes and public cache hints. Only entrypoints appear in `resources/list`;
references load on demand. No filesystem reads or upstream athlete calls occur.
See [ADR-0015](adr/0015-skills-over-mcp.md).

Authentication runs **before** the `/mcp` governor, so missing or rejected JWTs do not reach its rate limiter. `/auth` and `/ui` have separate peer-IP buckets; `/health` and `/metrics` use neither the MCP JWT middleware nor a governor. See [rate limiting](HTTP_RELIABILITY.md#rate-limiting) for actual refill intervals.

## Durable local state

Both transports require `MCP_STATE_DB_PATH` on writable local storage and a stable `MCP_STATE_ENCRYPTION_KEY` (32 bytes, 64 hex characters). HTTP also requires a stable `JWT_MASTER_KEY` (64 bytes, 128 hex characters). Use one server process per database, not a shared file across processes or hosts. Keep the database, WAL/SHM files, keys, and backups private: credentials and saved results are encrypted, but not all metadata is.

### Token registry

`POST /auth` and the token UI validate credentials against Intervals.icu before issuing a recorded JWT. The JWT carries `athlete_id` and `jti` plus standard claims, not the upstream key. The SQLite registry keyed by `jti` stores lifetime, revocation state, and the upstream key encrypted with a key derived from `JWT_MASTER_KEY`. Registry read errors fail authentication closed. Legacy JWTs carrying an encrypted credential may still verify with the same master key until they expire; this claims fallback does not import a registry or restore its revocation records. See [ADR-0011](adr/0011-server-side-token-registry.md) for the token model and [ADR-0012](adr/0012-single-process-sqlite-state.md) for persistence.

The browser session is in-memory and provides CSRF protection and a default athlete filter, not operator authentication or athlete isolation. Protect `/ui` and its subpaths at the proxy or restrict them to a private network. The API-key exchange is not an OAuth flow.

### Coaching changes

The intent router checks `MCP_READ_ONLY` before journal reservation. Each handler declares whether the requested action can write and whether the request is a supported preview. All mutations stay in the curated intents. The raw tools support GET only, independently of consultation mode.

An expiring, process-local HMAC binds an approved request to the intent, caller, upstream, athlete, arguments, idempotency key and relevant live snapshot. The handler reloads its evidence before dispatch. A mismatch returns `stale_preview` with zero writes. A restart invalidates pending previews. The host obtains human consent. This check cannot exclude concurrent upstream edits after validation or provide atomic rollback.

Period summaries use projected lists and dated calendar evidence. Detailed workout requests can fetch individual records or streams. User-confirmed context lives in dated Intervals.icu notes. No local athlete profile or calendar replica is required.

### Mutation journal

Durable replay covers non-dry-run writes with an `idempotency_token` in `plan_training`, `modify_training`, `annotate_activity`, `manage_gear` and `manage_profile` threshold and wellness updates. After local validation, the journal reserves the scoped key (normalized upstream URL, athlete, and token) before calling upstream. Completed results can replay for 24 hours to the original owner. HTTP ownership follows the JWT identity. Active operations left behind at restart become unknown. Unknown records block resubmission indefinitely. The original owner can inspect the status with `manage_profile` and the original token. This action never replays a response or clears a reservation. The SQLite v1-to-v2 schema upgrade preserves older unscoped rows. They block matching keys without replay while retained.

If preparation fails and the handler can prove no write was sent, the journal releases the reservation. When a multi-event edit fails during a PUT, `operation_status` can report accepted, uncertain and unsent event IDs in `metadata.steps`. A process crash can leave an unknown outcome without step details. Reconcile affected IDs before making further changes.

There is no JSON import for either the token registry or the operation history. Unset the obsolete registry environment variable and use a separate SQLite file. Reissue registry-backed JWTs. Preserve legacy journals and reconcile outstanding writes upstream before enabling retries. An existing non-SQLite file at the state path fails startup without importing or overwriting it.

## TCP keepalive

Configured via `socket2::TcpKeepalive` on the listening socket before binding:

| Parameter | Value |
|-----------|-------|
| Idle time | `IDLE_TIMEOUT_SECONDS` (default 60s) |
| Interval | 10 s (hard-coded) |
| Retries | OS default |

Detects dead connections early so clients don't silently stall.

## Graceful shutdown

`shutdown_signal` listens for SIGTERM / Ctrl-C, cancels `StreamableHttpServerConfig`'s shared cancellation token so active SSE streams and MCP sessions drain promptly, and feeds `axum::serve(...).with_graceful_shutdown(...)`: the socket stops accepting new connections, in-flight requests finish, and the stop is logged with `drain_ms`. `/health` keeps returning `ok` for the whole process lifetime — there is no readiness flip.

## Observability

The standard HTTP server publishes Prometheus metrics at `GET /metrics`; STDIO does not serve a metrics endpoint. Representative series:

| Layer | Metric (prefix `intervals_icu_`) |
|-------|--------------------------------|
| HTTP requests | `mcp_http_requests_total{method,path,status}`, `mcp_http_request_duration_seconds{method,path}`, `mcp_active_requests` |
| Rate limit | `mcp_rate_limited_total{scope}` |
| Athletes | `mcp_active_athletes` (distinct athletes active in the last 300 seconds), `mcp_athlete_activity_bucket` (active count sampled on athlete activity) |
| Auth | `mcp_tokens_issued_total{source}` (`jwt` or `ui`), `mcp_token_verifications_total{status}`, `mcp_auth_failures_total{reason}` |
| Tool calls | `mcp_tool_calls_total{tool,status}` (`success`, `error` or `cancelled`), `mcp_tool_duration_seconds{tool}` |
| MCP sessions and methods | `mcp_mcp_sessions_total{status}` (`started` or `ended`), `mcp_mcp_method_calls_total{method}` |
| Upstream intervals.icu | `client_upstream_requests_total{status}`, `client_upstream_errors_total{error_type}` (incl. `decode`), `client_upstream_request_duration_seconds`, `client_circuit_state`, `client_circuit_breaker_transitions_total{from,to}`, `client_circuit_breaker_rejections_total`, `client_circuit_breakers{state}`, `client_upstream_retries_total`, `client_upstream_429_total`, `client_upstream_429_retry_delay_seconds`, `client_upstream_acquire_wait_seconds` |
| Idempotency | `mcp_idempotency_total{result}` |
| Mutation journal | `mcp_operation_journal_errors_total`, `mcp_operation_journal_quota_rejections_total{quota}`, `mcp_operation_journal_unknown_operations`, `mcp_operation_journal_oldest_unknown_age_seconds` |
| Dynamic dispatch | `mcp_dynamic_dispatch_total{method, outcome}` |
| Read-only query seam | `mcp_raw_query_total{tool, outcome}` |

Each MCP tool call records one duration and one final status after response preparation. Dropped calls count as cancelled. Unknown tool names share the `unknown` label. The raw query counter also distinguishes `runtime_error` and `cancelled`.

`client_upstream_requests_total` counts send attempts, including `transport_error` when no response arrives. Use HTTP status codes alone for the 5xx share. Body and decode errors can follow a successful HTTP status. Admission wait includes pacing and cooldown. Retry delay measures completed backoff sleeps. Only actual retry attempts increment `client_upstream_retries_total`.

Use `client_circuit_breakers{state}` to count live breakers. The legacy `client_circuit_state` reports the last state recorded by any breaker. Rejections include attempts blocked during a half-open probe.

Each scrape refreshes the active athlete count and expires old entries without adding activity samples. HTTP metrics use the matched route template or `unknown`. The active request gauge and latency histogram track requests until a response is produced. UI actions also use `mcp_ui_action_total{action}` (without the `intervals_icu_` prefix).

## Testing strategy

- Unit tests near implementation (governor error handler, keepalive construction, rate-limit parsing)
- Integration tests via `cargo test -p intervals_icu_mcp --test metrics_tests`
- E2E HTTP test via `cargo test -p intervals_icu_mcp --test e2e_http`
- E2E STDIO, durable replay, and raw query seam tests via `cargo test -p intervals_icu_mcp --test e2e_stdio --test http_mode_integration --test e2e_mcp_tools_call --test read_only_query_seam_verification`

## Evidence-Qualified Coaching Metrics

### Load Provenance Pipeline

All load extraction flows through `extract_activity_load` in `engines/analysis_fetch/load.rs`:

1. **Alias priority:** `icu_training_load` → `training_load`/`icuTrainingLoad` → `tss`
2. **Activity summary fallback:** `training_load` field on `ActivitySummary` (lower priority)
3. **No duration fallback:** `moving_time` is never used as a load proxy
4. **Coverage disclosure:** `ComparableLoadSeries` tracks `activities_with_load` / `activities_total` and source counts

### HRV/RHR Personal Baselines

Computed in `domains/baseline.rs`:

- **Window:** 60-day reference baseline, 7-day recent window
- **Transform:** HRV is ln-transformed (lnRMSSD) before comparison
- **SWC formula:** `SWC = mean × CV × 0.5`
- **Positions:** Below / Within / Above (neutral; no medical claims)
- **Data quality:** Requires ≥3 recent observations, ≥14 baseline observations spanning ≥28 days

### Critical Power Diagnostics

Computed in `engines/cp_regression.rs`:

- **Model:** 2-parameter CP model: P(t) = CP + W'/t
- **Valid:** Mathematically identifiable, finite, positive CP/W' (no R² threshold)
- **Diagnostics:** sample count, duration range, R², RMSE, max residual, CP/W' standard errors
- **No validation:** Reports fit quality, not physiological accuracy

### Endurance Evidence Pipeline

Cycling-only evidence-gated endurance metrics. The pipeline lives inside `analyze_training` period detail:

```
bounded historical ride details/streams (≤ 12 recent + ≤ 12 reference, 90-day lookback)
  → strict MetricStreams parser (engines/metric_streams.rs)
  → two-pointer sliding-window collector (CONTROL_WINDOW_S=600s, stride=60s)
  → pure endurance_evidence engine (engines/endurance_evidence.rs)
  → CoachContext.endurance_evidence (Option<EnduranceEvidenceMetrics>)
  → analyze_training detailed-period renderer
```

The fetch layer (`analysis_fetch::collect_endurance_evidence`) is bounded, best-effort, and never fails the period analysis — degraded runs surface explicit `InsufficientCandidateSessions` and a partial-data warning. Summary mode skips both the fetch and the renderer to guarantee zero extra HTTP traffic and zero output surface.

### Rendered Sections

- `Training Load Data Quality`: source counts, coverage percentage, excluded activities
- `Personal Baseline`: HRV/RHR with neutral position labels and model version
- `CP Model Diagnostics`: sample count, coverage, R², RMSE, standard errors
- `Endurance Performance Evidence — Cycling Power Protocol`: raw 10-minute HR–power windows and matched early/late prolonged-ride windows, with explanatory context (no readiness/durability scoring)
