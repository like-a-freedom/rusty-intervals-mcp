# intervals_icu_mcp

The Intervals.icu MCP server uses `rmcp` and exposes ten curated intents:

| Intent | Purpose |
|---|---|
| `plan_training` | Preview, approve and verify a dated training block |
| `analyze_training` | Analyze a workout or training period |
| `modify_training` | Create, adjust, or delete planned workouts and events |
| `annotate_activity` | Log reported ratings, blood lactate and notes or confirm an unrecorded workout |
| `compare_periods` | Compare two training periods |
| `assess_recovery` | Assess readiness and recovery |
| `manage_profile` | Inspect profile, constraints and operation status or update thresholds and wellness |
| `manage_gear` | Manage bikes and gear |
| `analyze_race` | Analyze race performance |
| `track_progress` | Track long-term progress and trends |

OpenAPI operations stay internal. When `MCP_READ_ONLY_QUERY_ENABLED` is enabled (the default), `tools/list` also exposes `discover_raw_data` and `query_raw_data` as a `GET`-only, JSON-only, credential-redacted, 48 KB-capped fallback for unrendered endpoints or fields. The five writing intents use durable replay for actual mutations. Follow the [preview and confirmation sequence](../../README.md#5-safer-mutation-flows). Set `MCP_READ_ONLY=true` to allow only reads and supported previews. Coaching skills load through MCP resources, including the raw-data workflow only when available.

## Run the server

Both transports require [persistent local state](../../README.md#configure-persistent-local-state): `MCP_STATE_DB_PATH` points to a writable SQLite file and `MCP_STATE_ENCRYPTION_KEY` is a stable 32-byte key encoded as 64 hex characters. Use one process per database. The server does not import legacy JSON token or mutation history. [Review the cutover guidance](../../docs/ARCHITECTURE.md#durable-local-state) before replacing a file-backed installation.

From the repository root, run the binary with `cargo run -p intervals_icu_mcp --bin intervals_icu_mcp`, or install it with `cargo install --locked --path crates/intervals_icu_mcp` and run `intervals_icu_mcp`.

- **STDIO** (default): run as an MCP client's child process with `INTERVALS_ICU_API_KEY` and `INTERVALS_ICU_ATHLETE_ID` in the process environment. See the [root setup guide](../../README.md#stdio-mode-default) or the [STDIO integration tests](tests/e2e_stdio.rs).
- **Streamable HTTP**: set `MCP_TRANSPORT=http` and a stable `JWT_MASTER_KEY` (64 bytes encoded as 128 hex characters). The binary listens on `127.0.0.1:3000` unless `MCP_HTTP_ADDRESS` overrides it. It does not read an athlete ID or API key at startup: clients exchange their credentials at [`POST /auth`](../../README.md#authenticating-with-auth) and send the returned bearer JWT to `/mcp`.

HTTP also serves `/health`, `/metrics` (optionally protected by `PROMETHEUS_METRICS_TOKEN`), and the operator token UI at `/ui`. Restrict UI access at the proxy or on a private network. If you set `MCP_PUBLIC_BASE_PATH`, forward the prefix unchanged and include it in client and probe URLs. Set `MCP_ALLOWED_HOSTS` for the `Host` header rmcp receives.

See the [Docker guide](../../README.md#docker-and-remote-deployment) for container setup and [HTTP reliability notes](../../docs/HTTP_RELIABILITY.md) for limits, timeouts, and proxy behavior. The [standalone HTTP example](examples/servers_http.rs) only demonstrates `/health` and `/metrics`; it is not the MCP binary and does not exercise JWTs, SQLite, or Streamable HTTP.

## Tests

```sh
cargo test -p intervals_icu_mcp --lib
cargo test -p intervals_icu_mcp --test e2e_http --test e2e_stdio
```
