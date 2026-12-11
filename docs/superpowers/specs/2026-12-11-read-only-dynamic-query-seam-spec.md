# Read-Only Dynamic Query Seam and Intent Coverage Specification

**Status:** Approved for implementation ([ADR-0013](../../adr/0013-read-only-dynamic-query-seam.md))  
**Date:** 2026-12-11  
**Scope:** Two-phase expansion of Intervals.icu data accessibility while preserving the curated nine-intent coaching contract and write safety invariants.

---

## 1. Problem Statement & Goals

Agents interacting with `rusty-intervals-mcp` currently miss relevant Intervals.icu data for three reasons:

1. **Unmapped upstream operations:** only 16 of 79 `GET` operations (20.3%) in Intervals.icu's OpenAPI specification are reachable through the nine curated intents and resources; 63 `GET` operations (power/pace/HR curves, weather, routes, workout library, custom items, cross-history search, interval search, tags, chats) are unreachable.
2. **Aggressive projection in existing intents:** even on fetched endpoints, high-value coaching fields (such as activity `description`, `feel`, `icu_rpe`, `tags`, `gap`, `icu_hr_zone_times`, `paired_event_id`, daily wellness breakdown, `soreness`, `injury`, `weight`, `sleepScore`, `comments`) are dropped, and `analyze_training(period)` does not list the sessions in the period.
3. **Hardcoded lookback windows and field bugs:** `analyze_training(single)` only searches the last 30 days / 50 activities and lacks `activity_id`; `analyze_race` only searches 60 days / 50 activities; `analyze_period/power.rs` reads nonexistent `icu_pm_1m/5m/20m/60m` fields; `analyze_single/sections.rs` reads `elevation_gain` instead of `total_elevation_gain`.

### Design Goals

- **Phase 1 (Curated Intent Fixes):** close high-impact blind spots inside `analyze_training`, `analyze_race`, and `assess_recovery` so agents never need raw queries for routine coaching analysis.
- **Phase 2 (Read-Only Query Seam):** expose two strictly `GET`-only JSON tools (`discover_raw_data`, `query_raw_data`) over the existing `dynamic/` OpenAPI runtime, enabled by default with `MCP_READ_ONLY_QUERY_ENABLED=false` opt-out.
- **Hard Invariants:**
  - Zero write capabilities (`POST`, `PUT`, `PATCH`, `DELETE`) in the read-only query seam; all mutations stay exclusively in curated intents with `dry_run`, `idempotency_token`, and the SQLite mutation journal.
  - Zero upstream credential leakage (`icu_api_key`, `icu_friend_invite_token`, `has_password`, etc. redacted on output).
  - Strict multi-tenant isolation in HTTP mode (`athlete_id` always injected from verified credentials, never caller-controlled).
  - Context-window safety via field projection, array pagination, and a hard 48 KB serialized response cap with actionable error guidance.

---

## 2. Phase 1: Curated Intent Coverage Fixes

All Phase 1 changes are strictly backward-compatible with existing input/output contracts.

### 2.1 `analyze_training` (Single Workout)

- **Remove 30-day lookback cap:** in `engines/analyze_training/single.rs`, compute the required `days_back` window dynamically from `target_date` (`(today - target_date).num_days().max(0) + 7`, clamped to a sane maximum such as 1825 days; if older than 5 years, return a validation hint to pass `activity_id` directly), with `limit: None` when looking further back than 30 days instead of hardcoded `get_recent_activities(Some(50), Some(30))`. Guard future dates cleanly (`days_back >= 7`) without integer underflow.
- **Add optional `activity_id` input:**
  - Add `"activity_id": { "type": "string", "description": "Direct Intervals.icu activity ID (bypasses date/description lookup; useful when disambiguating multiple sessions on the same day or analyzing older activities)." }` to `AnalyzeTrainingHandler::input_schema()`.
  - Update `allOf` schema rule so `target_type: "single"` requires `anyOf: [{ required: ["date"] }, { required: ["activity_id"] }]`.
  - When `activity_id` is provided, fetch `get_activity_details(activity_id)` directly (no recent-activities scan needed) and derive `date` from `start_date_local`.
  - Align the multiple-activity retry hint in `intents/handlers/render/presentation/single.rs` to show `activity_id: "<id>"`.
- **Fix terrain elevation field bug:** in `intents/handlers/render/analyze_single/sections.rs`, read `total_elevation_gain` (with fallback to `elevation_gain` for test fixture compatibility).
- **Surface missing high-value fields in `analysis_type: "detailed"` (and above):**
  - Append populated values to the detailed breakdown / workout notes section (omitting absent fields to stay compact):
    - `type` / `sub_type` (and flags `trainer`, `race` when true)
    - `description` (athlete workout notes, capped cleanly if very long)
    - `tags` (comma-separated list)
    - `feel`, `icu_rpe` / `perceived_exertion`, `session_rpe`
    - `max_heartrate`, `icu_weighted_avg_watts` (NP), `icu_intensity` (IF), `icu_variability_index`
    - `gap` (Grade Adjusted Pace)
    - `icu_hr_zone_times` (per-activity HR zone distribution table/summary)
    - `paired_event_id` (indicating linkage to a planned calendar event)

### 2.2 `analyze_training` (Period)

- **Add period session listing:**
  - Add optional `"include_sessions": { "type": "boolean", "default": false, "description": "Include a compact table of activities in the period (date, id, name, type, duration, distance, load, avg HR). Capped at 60 rows; defaults to true when analysis_type is 'detailed'." }` (or auto-include in `detailed` up to 60 rows, overridable via `include_sessions: false` to save tokens).
  - Table columns: `Date | ID | Name | Type | Duration | Distance | Load | Avg HR`. When count exceeds 60, show the 60 most recent sessions and note total count + how to narrow `period_start`/`period_end`.
- **Fix power-curve comparison in `intents/handlers/render/analyze_period/power.rs`:**
  - Replace lookups of nonexistent `icu_pm_1m`/`icu_pm_5m`/`icu_pm_20m`/`icu_pm_60m` on `activity_details` with real upstream curve data fetched via `IntervalsClient::get_power_curves` (`GET /api/v1/athlete/{id}/activity-power-curves`, returning `ActivityPowerCurvePayload` with `secs: Vec<i32>` and `curves: Vec<{ id, start_date_local, weight, watts: Vec<i32> }>`) when cycling/power activities exist in the period.
  - Locate the `secs` indices for `60`, `300`, `1200`, and `3600` seconds and aggregate maximum `watts[idx]` across curves belonging to the current period vs previous period; if unavailable for the athlete/sport, degrade cleanly with an explicit data-availability note rather than silently omitting or misreporting.

### 2.3 `analyze_race`

- **Remove 60-day cap for explicit dates:** in `intents/handlers/analyze_race.rs`:
  - When `date` (or `target_date`) is an explicit `YYYY-MM-DD`, compute `days_back = (today - parsed_date).num_days().max(0) + 7` with `limit: None`.
  - When `date` is omitted or `"last_race"`, expand lookback from 60 days / 50 activities to **365 days** (`limit: None` or `limit: Some(500)`) so seasonal races are found reliably.

### 2.4 `assess_recovery`

- **Add compact daily wellness breakdown (last 7 days):**
  - Render a compact table of daily records (`Date | Sleep | RHR | HRV | Soreness | Fatigue | Mood | Readiness`) using the ordered recent entries already fetched by `fetch_recovery_data`.
- **Surface additional populated wellness fields:**
  - Extend `WellnessMetrics` and `parse_wellness_metrics` to extract optional latest/7-day values for `soreness`, `injury`, `motivation`, `weight`, `sleepScore`, and recent non-empty `comments` (last 7 days, date-prefixed).
  - Render these rows/notes only when populated so athletes who do not log them see zero extra noise.

---

## 3. Phase 2: Read-Only Query Seam (`discover_raw_data` & `query_raw_data`)

### 3.1 Activation & Capability Boundary

- Enabled by default (`MCP_READ_ONLY_QUERY_ENABLED` defaults to `true`).
- Setting `MCP_READ_ONLY_QUERY_ENABLED=false` (or `0`) removes both tools from `tools/list`, returns `tool_count() == 9`, and rejects direct `tools/call` attempts with `UnknownIntent` / invalid tool error, restoring the strict 9-tool boundary.
- In HTTP mode, per-request `DynamicRuntime` resolution for `discover_raw_data` and `query_raw_data` MUST be decoupled from `INTERVALS_ICU_DYNAMIC_DISPATCH_ENABLED` (which only controls strangler-fig intent client dispatch). Both STDIO and HTTP must resolve a `DynamicRuntime` bound to the active `base_url` and `ReqwestIntervalsClient` whenever `MCP_READ_ONLY_QUERY_ENABLED` is true.
- Server instructions (`get_info()`) update dynamically based on this flag:
  - Enabled: states 9 primary coaching intents (for all standard analysis and all writes) plus 2 read-only raw query tools (`discover_raw_data`, `query_raw_data`) for unmapped Intervals.icu JSON reads.
  - Disabled: retains the strict 9-intent description.

### 3.2 Eligibility Filter & Security Policy

An OpenAPI operation from `DynamicRegistry` is **eligible** for the read-only query seam if and only if ALL of the following hold:

1. `operation.method == reqwest::Method::GET` (hard gate; `POST`/`PUT`/`PATCH`/`DELETE` are never indexed or executable).
2. `operation.name` is **not** in the binary/file-download denylist:
   - `downloadActivityFile`
   - `downloadActivityFitFile`
   - `downloadActivityGpxFile`
   - `downloadActivitiesAsCSV`
   - `downloadWorkout_1`
   - `downloadWorkouts`
3. Path does not end with `.csv` or `.zip` or `/file`, `/fit-file`, `/gpx-file`.
4. Path and query format/suffix parameters (`ext` and `format`) are **stripped from caller-facing inspect schemas and locked to JSON** (`""` or `".json"` only): if a caller passes non-JSON suffix values (such as `".csv"`, `".fit"`, `".gpx"`, `".zwo"`, `".mrc"`, `".erg"`, including query param `ext` on `listEvents`), `query_raw_data` rejects the request with a validation error.

#### Multi-Tenant & Credential Safety

- Path parameters matching athlete identity (`athlete_id`, `athleteId`, or `{id}` on `/athlete/{id}...`) are **always auto-injected** from the authenticated context (JWT `DecryptedCredentials` in HTTP mode, configured `INTERVALS_ICU_ATHLETE_ID` in STDIO mode). Caller-supplied values for auto-injected athlete parameters are rejected with a validation error so tenant isolation violations are explicit.
- Every upstream call executes through `ReqwestIntervalsClient::execute_raw` so circuit breaking, timeouts, retry policy, and `intervals_icu_client_upstream_*` metrics apply identically to intents.
- **Mandatory Secret Redaction:** before serializing any response payload (and before size-checking), recursively remove/redact sensitive keys from any JSON object:
  - Exact denylist: `icu_api_key`, `icu_friend_invite_token`, `shareToken`, `share_token`, `has_password`, `api_key`, `access_token`, `refresh_token`, `oauth_token`, `password`, `secret`.
  - Record the deduplicated list of redacted key names in `meta.redacted_fields` (never values) for transparency.

### 3.3 Tool 1 Contract: `discover_raw_data`

- **Name:** `discover_raw_data`
- **MCP ToolAnnotations:** `readOnlyHint: true`, `destructiveHint: false`, `idempotentHint: true`, `openWorldHint: true`
- **Description (selection boundaries per `mcp-design`):**
  > Discover read-only (GET) Intervals.icu upstream operations and inspect their parameter and response field schemas.
  >
  > Use this tool ONLY when the nine curated coaching intents (`analyze_training`, `assess_recovery`, `compare_periods`, `track_progress`, `analyze_race`, `plan_training`, `modify_training`, `manage_profile`, `manage_gear`) do not provide the needed read data, such as power/pace/HR curves, activity weather summaries or forecasts, routes, workout library folders/workouts, custom items/fields, cross-history activity or interval search, tags, chats, or specific unrendered Activity/Wellness fields.
  >
  > Do NOT use for writes (all mutations must use curated intents) or standard coaching analytics (prefer the curated intents for deterministic metrics).
  >
  > Modes: pass `query` and/or `tag` to search operations, or pass `operation_id` to inspect one operation's full parameter schema and available response fields before calling `query_raw_data`.

- **Input Schema:**
```json
{
  "type": "object",
  "additionalProperties": false,
  "properties": {
    "query": {
      "type": "string",
      "description": "Case-insensitive keyword search across operation_id, path, tag, and summary (e.g., 'power curve', 'weather', 'route', 'custom')."
    },
    "tag": {
      "type": "string",
      "description": "Filter by OpenAPI tag (e.g., 'Activities', 'Athletes', 'Chats', 'Custom Items', 'Events', 'Gear', 'Library', 'Routes', 'Sports', 'Weather', 'Wellness')."
    },
    "operation_id": {
      "type": "string",
      "description": "Inspect one exact operation_id to retrieve its full parameter schema and resolved response field names."
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 100,
      "default": 20,
      "description": "Maximum operations returned in search mode."
    }
  }
}
```
- **Output Schema (Search Mode):**
```json
{
  "mode": "search",
  "operations": [
    {
      "operation_id": "listAthletePowerCurves",
      "path": "/api/v1/athlete/{id}/power-curves{ext}",
      "tags": ["Activities"],
      "summary": "List best power curves for the athlete",
      "required_params": ["type", "f1", "f2", "f3"],
      "optional_params": ["newest", "curves", "includeRanks", "subMaxEfforts", "now", "pmType", "filters"]
    }
  ],
  "meta": {
    "returned_count": 1,
    "matched_count": 4,
    "total_eligible_get_ops": 73,
    "available_tags": ["Activities", "Athletes", "Chats", "Custom Items", "Events", "Gear", "Library", "Routes", "Shared Events", "Sports", "Weather", "Wellness"],
    "spec_source": "live"
  }
}
```
- **Output Schema (Inspect Mode):**
```json
{
  "mode": "inspect",
  "operation": {
    "operation_id": "getActivityWeatherSummary",
    "path": "/api/v1/activity/{id}/weather-summary",
    "tags": ["Activities"],
    "summary": "Get activity weather summary information",
    "parameters": {
      "type": "object",
      "properties": {
        "id": { "type": "string", "description": "Activity ID (path parameter)" },
        "start_index": { "type": "integer", "description": "Optional stream start index (query parameter)" },
        "end_index": { "type": "integer", "description": "Optional stream end index (query parameter)" },
        "descr_config": { "type": "string", "description": "Optional weather description configuration (query parameter)" }
      },
      "required": ["id"]
    },
    "response_shape": "object",
    "response_fields": [
      "description",
      "average_temp",
      "min_temp",
      "max_temp",
      "average_feels_like",
      "average_clouds",
      "average_wind_speed",
      "headwind_percent",
      "tailwind_percent",
      "max_rain"
    ]
  },
  "meta": {
    "spec_source": "live"
  }
}
```
  - Note: `response_fields` is computed by resolving `$ref` against `components/schemas` in the OpenAPI document during parsing (handling object properties and array item schemas, capped to e.g. 200 field names, never including redacted secret keys).

### 3.4 Tool 2 Contract: `query_raw_data`

- **Name:** `query_raw_data`
- **MCP ToolAnnotations:** `readOnlyHint: true`, `destructiveHint: false`, `idempotentHint: true`, `openWorldHint: true`
- **Description (selection boundaries per `mcp-design`):**
  > Execute one read-only (GET) Intervals.icu upstream operation discovered via `discover_raw_data` and return compact, redacted JSON data.
  >
  > Use ONLY for data not available through the nine curated coaching intents. Always pass `fields` when querying wide schemas (such as Activity or Wellness) and use `limit`/`offset` for list endpoints to stay within the 48 KB response limit. Never supports writes or binary/file downloads; all mutations must use curated intents.

- **Input Schema:**
```json
{
  "type": "object",
  "additionalProperties": false,
  "required": ["operation_id"],
  "properties": {
    "operation_id": {
      "type": "string",
      "minLength": 1,
      "description": "Exact eligible GET operation_id from discover_raw_data."
    },
    "params": {
      "type": "object",
      "default": {},
      "description": "Path and query parameters for the operation. Athlete ID parameters are auto-injected from authentication and should be omitted."
    },
    "fields": {
      "type": "array",
      "items": { "type": "string", "minLength": 1 },
      "description": "Optional field projection applied to the returned object or each item in a returned array. Supports top-level keys (e.g. 'average_wind_speed') and dot-paths (e.g. 'gear.name')."
    },
    "limit": {
      "type": "integer",
      "minimum": 1,
      "maximum": 200,
      "default": 50,
      "description": "Maximum items to return when the upstream response is a JSON array."
    },
    "offset": {
      "type": "integer",
      "minimum": 0,
      "default": 0,
      "description": "Zero-based starting index when the upstream response is a JSON array."
    }
  }
}
```

- **Field Projection (`compact.rs` extension):**
  - Extend `compact.rs` to support both top-level keys (`"gap"`) and dotted paths (`"gear.name"`, `"sportInfo.eftp"`), preserving nested structure in the projected object.
  - Top-level `query_raw_data.fields` applies server-side projection uniformly across all eligible `GET` operations; if an upstream endpoint also supports a native `fields` query parameter (such as `listActivities` or `listWellnessRecords`), callers may pass it inside `params.fields` independently.
  - When `fields` is specified on an array response, apply projection to each sliced element.
  - When `fields` is omitted, return the full redacted object (or paginated array slice) subject to the 48 KB byte cap.

- **Representative Success Response:**
```json
{
  "operation_id": "listAthleteRoutes",
  "data": [
    {
      "route_id": 1042,
      "name": "River Loop 10K",
      "distance": 10120.0,
      "activity_count": 14,
      "most_recent_start_date_local": "2026-11-20T07:15:00"
    }
  ],
  "meta": {
    "spec_source": "live",
    "total_items": 23,
    "returned_items": 1,
    "offset": 0,
    "limit": 1,
    "has_more": true,
    "next_offset": 1,
    "applied_fields": ["route_id", "name", "distance", "activity_count", "most_recent_start_date_local"],
    "response_bytes": 212
  }
}
```

- **Representative Error Responses (`isError: true`):**
  1. **Response exceeds 48 KB (`MAX_RAW_RESPONSE_BYTES = 49_152`):**
     ```json
     {
       "error": "response_too_large",
       "operation_id": "listActivities",
       "response_bytes": 184320,
       "max_bytes": 49152,
       "shape": { "kind": "array", "total_items": 42, "returned_items": 42 },
       "sample_keys": ["id", "start_date_local", "name", "type", "distance", "moving_time", "icu_training_load", "average_heartrate", "..."],
       "guidance": "Pass `fields` to select only required properties (e.g. [\"id\", \"start_date_local\", \"name\", \"distance\"]), reduce `limit`, or narrow the date range parameters."
     }
     ```
  2. **Disallowed method (write op) or excluded download op:**
     - Returns explicit validation error stating that `query_raw_data` is strictly read-only JSON `GET` and directing mutations to the appropriate curated intent (`plan_training`, `modify_training`, `manage_profile`, `manage_gear`).
  3. **Unknown `operation_id`:**
     - Returns actionable error suggesting `discover_raw_data` with keyword/tag search.
  4. **Missing required path/query parameter or non-JSON `ext`/`format`:**
     - Returns validation error naming the invalid/missing parameter and suggesting `discover_raw_data(operation_id=...)`.
  5. **OpenAPI registry unavailable:**
     - Returns transient error without affecting the 9 core intents.

- **Wire Compatibility & Native `rmcp 3.13` Integration:**
  - **Typed schemas:** define strongly typed `DiscoverRawDataInput` / `QueryRawDataInput` (`#[derive(Debug, Deserialize, JsonSchema)] #[serde(deny_unknown_fields)]`) and `DiscoverRawDataOutput` / `QueryRawDataOutput` (`#[derive(Debug, Serialize, JsonSchema)]`) structs, attaching them natively via `Tool::new(...).with_title(...).with_input_schema::<Input>().with_output_schema::<Output>().annotate(ToolAnnotations::new().read_only(true).destructive(false).idempotent(true).open_world(true))` so runtime deserialization and advertised JSON schemas can never drift.
  - **Typed argument parsing:** parse incoming `JsonObject` arguments via native `rmcp::handler::server::tool::parse_json_object::<Input>(args)` (automatically producing `ErrorData::invalid_params` on unknown or malformed fields).
  - **Structured results & dual-era wire shaping:** return success payloads via native `rmcp::handler::server::wrapper::Json<Output>` (`IntoCallToolResult` -> `CallToolResult::structured`) and actionable domain/size/policy errors via `CallToolResult::structured_error(error_payload)`. `rmcp 3.13` automatically populates both `structuredContent` and compact JSON `content[0]` text and shapes responses cleanly for both MCP `2026-07-28` and legacy peers.
  - **Native server metadata & negotiation:** implement `ServerHandler::get_tool(&self, name)` for all active tools (9 intents + 2 raw query tools when enabled), delegate `ServerHandler::initialize` version selection to `self.negotiate_initialize(&request)`, and tag `ListToolsResult` with `.with_cache_scope(CacheScope::Public)` (auto-stripped for legacy peers by `rmcp 3.13`).

---

## 4. Three-Tier OpenAPI Spec Lifecycle

To prevent stale bundled specs while keeping offline/local Rust builds deterministic:

1. **Tier 1 (Runtime primary):** `DynamicRuntime::load_spec()` fetches live `GET {base_url}/api/v1/docs` (or `INTERVALS_ICU_OPENAPI_SPEC` if explicitly set) and refreshes every `INTERVALS_ICU_SPEC_REFRESH_SECS` (default 300s). Tagged `spec_source: "live"` (or `"configured"`).
2. **Tier 2 (Build-time refresh for Docker/releases):**
   - `crates/intervals_icu_mcp/build.rs` checks `INTERVALS_ICU_FETCH_SPEC_AT_BUILD=1`.
   - When set (enabled in `Dockerfile` and release build workflows), `build.rs` downloads `https://intervals.icu/api/v1/docs` (or `INTERVALS_ICU_BUILD_SPEC_URL`) into `$OUT_DIR/intervals_icu_api.json`, validates it parses as JSON containing `"paths"`, and sets `cargo:rustc-cfg=has_bundled_openapi_spec`.
   - Without `INTERVALS_ICU_FETCH_SPEC_AT_BUILD=1` (standard local `cargo build` / `cargo test` / offline CI), `build.rs` makes zero network calls; no bundled spec is embedded unless explicitly present, keeping local builds fast and reproducible.
3. **Tier 3 (Runtime fallback):** if live `/api/v1/docs` fails on cold start, `DynamicRuntime` tries:
   1. Build-time embedded spec (`include_str!(concat!(env!("OUT_DIR"), "/intervals_icu_api.json"))` when `cfg(has_bundled_openapi_spec)`), tagged `spec_source: "bundled_fallback"`.
   2. Local workspace `docs/intervals_icu_api.json` (dev environments only), tagged `spec_source: "local_fallback"`.
   - Subsequent TTL refresh ticks still attempt to upgrade to live `/api/v1/docs`.

---

## 5. Observability & Phase 3 Decision Gate

- **Prometheus Metrics (`crates/intervals_icu_mcp/src/metrics.rs`):**
  - `intervals_icu_mcp_raw_query_total{tool, outcome}` where `tool` in `{"discover_raw_data", "query_raw_data"}` and `outcome` in `{"ok", "validation_error", "too_large", "denied", "registry_unavailable", "upstream_error"}` (strictly low-cardinality; never put `operation_id` as a Prometheus label).
  - Standard `intervals_icu_mcp_tool_calls_total{tool, status}` and `intervals_icu_mcp_tool_duration_seconds{tool}` continue recording both new tools.
- **Structured Tracing Logs (`info`/`warn` per `docs/HTTP_RELIABILITY.md`):**
  - Log `tool`, `operation_id`, `athlete_id`, `spec_source`, `response_bytes`, `latency_ms`, `outcome`, `redacted_count` (never log secret values or full raw query payloads).
- **Criteria to evaluate a future Phase 3 (Server-side Code Mode or new intents):**
  - Revisit after 2-4 weeks of real logs if either: (a) a single `operation_id` accounts for frequent recurring calls that deserve deterministic Rust analytics inside a curated intent, or (b) thin clients without client-side Code Mode routinely execute 5+ chained `query_raw_data` calls per user turn with high intermediate token volume.

---

## 6. Verification Contract (per `mcp-design/references/verification.md`)

1. **Contract & Schema Verification:**
   - Assert `tools/list` returns 11 tools by default and 9 tools when `MCP_READ_ONLY_QUERY_ENABLED=false`.
   - Assert `discover_raw_data` never lists any `POST`/`PUT`/`PATCH`/`DELETE` or excluded download operation.
   - Assert `query_raw_data` rejects write ops, download ops, non-JSON `ext`/`format`, unknown ops, and caller-attempted `athlete_id` overrides.
   - Assert secret redaction strips `icu_api_key`, `icu_friend_invite_token`, and `has_password` (including inside nested structures) and reports redacted key names in `meta.redacted_fields`.
   - Assert responses > 48 KB return `isError: true` with `error: "response_too_large"`, `sample_keys`, and actionable guidance.
2. **Phase 1 Regression & Gap Tests:**
   - `analyze_training(single)` resolves a 120-day-old activity by `date`, resolves an activity directly by `activity_id`, renders `total_elevation_gain` terrain context, and renders newly exposed `detailed` fields (`description`, `feel`, `icu_rpe`, `tags`, `gap`, `icu_hr_zone_times`, `paired_event_id`).
   - `analyze_training(period)` renders compact session table and uses real `get_power_curves` data without reading `icu_pm_1m`.
   - `analyze_race` finds a 180-day-old race by explicit `date` and by `last_race`.
   - `assess_recovery` renders 7-day daily wellness table and populated optional fields (`soreness`, `injury`, `weight`, `sleepScore`, `comments`).
3. **End-to-End Transport Coverage:**
   - Exercise both STDIO (`e2e_stdio`) and multi-tenant HTTP (`e2e_http`, `http_mode_integration`) with two distinct tenant JWTs verifying that `query_raw_data` isolates `athlete_id` per JWT and respects rate limits and circuit breaker.
4. **Realistic Agent Evaluation Suite (manual/harness check):**
   - Run 8-10 representative coaching prompts (activity >90 days ago, weather on a race, seasonal power/pace curve comparison, similar interval search, route comparison, daily soreness/sleep/weight correlation, custom field inspection, calendar write ensuring curated intent is chosen) and verify tool selection accuracy, call count, and token footprint.
