//! HTTP transport bootstrap: server assembly, rate limiting,
//! reverse-proxy base-path mounting, TCP keepalive, and graceful shutdown.

use std::sync::Arc;

use crate::IntervalsMcpHandler;
use crate::auth;
use crate::auth_ui;
use crate::http_middleware::request_id_middleware;
use crate::intents::journal::OperationJournal;
use crate::metrics;
use crate::reject_legacy_token_registry_path;
use crate::state_store;
use crate::token_registry;

/// Resolve once a shutdown signal arrives, recording the signal time so the
/// caller can measure how long draining in-flight requests took.
async fn shutdown_signal(signal_at: Arc<std::sync::OnceLock<std::time::Instant>>) {
    #[cfg(unix)]
    let reason = match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(mut sigterm) => tokio::select! {
            _ = tokio::signal::ctrl_c() => "ctrl_c",
            _ = sigterm.recv() => "sigterm",
        },
        Err(_) => {
            let _ = tokio::signal::ctrl_c().await;
            "ctrl_c"
        }
    };
    #[cfg(not(unix))]
    let reason = {
        let _ = tokio::signal::ctrl_c().await;
        "ctrl_c"
    };
    let _ = signal_at.set(std::time::Instant::now());
    tracing::info!(
        signal = reason,
        "shutdown signal received, draining in-flight requests"
    );
}

/// HTTP mode: multi-tenant with JWT authentication.
pub async fn run_http_server(
    address: std::net::SocketAddr,
    max_body_size: usize,
) -> Result<(), Box<dyn std::error::Error>> {
    reject_legacy_token_registry_path()?;
    let _ = metrics::init_prometheus_recorder();

    let jwt_master_key_hex = std::env::var("JWT_MASTER_KEY")
        .map_err(|_| "JWT_MASTER_KEY environment variable is required for HTTP mode")?;

    let master_key_config = auth::MasterKeyConfig::from_hex(&jwt_master_key_hex)
        .map_err(|e| format!("Invalid JWT_MASTER_KEY: {e}"))?;

    let jwt_manager = std::sync::Arc::new(auth::JwtManager::from_master_key(&master_key_config));

    let jwt_ttl_seconds = std::env::var("JWT_TTL_SECONDS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(7_776_000);

    let request_timeout_secs = std::env::var("REQUEST_TIMEOUT_SECONDS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(30);
    let request_timeout = std::time::Duration::from_secs(request_timeout_secs);

    let idle_timeout_secs = std::env::var("IDLE_TIMEOUT_SECONDS")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(60);
    let idle_timeout = std::time::Duration::from_secs(idle_timeout_secs);

    let (mcp_rate_per_second, mcp_burst_size) = parse_rate_limit_values(
        std::env::var("MCP_RATE_LIMIT_PER_SECOND").ok().as_deref(),
        std::env::var("MCP_RATE_LIMIT_BURST").ok().as_deref(),
    );

    let base_url = std::env::var("INTERVALS_ICU_BASE_URL")
        .unwrap_or_else(|_| "https://intervals.icu".to_string());

    let state_store = state_store::StateStore::from_env()?;
    let operation_journal = OperationJournal::new(state_store.clone());
    operation_journal.refresh_unknown_metrics().await;
    let token_registry = token_registry::TokenRegistry::from_store(state_store.clone());

    let app_state = std::sync::Arc::new(auth::AppState {
        jwt_manager: jwt_manager.clone(),
        jwt_ttl_seconds,
        base_url: base_url.clone(),
        tokens: token_registry.clone(),
    });

    let handler = IntervalsMcpHandler::new_multi_tenant_with_journal(operation_journal)?;

    // cargo-modernize: keep option-is-none-or — std::env::var returns Result, which has no is_none_or
    let cookie_secure =
        std::env::var("MCP_COOKIE_SECURE").map_or(true, |v| v != "false" && v != "0");
    let base_path = normalize_base_path(&std::env::var("MCP_PUBLIC_BASE_PATH").unwrap_or_default());
    if !base_path.is_empty() {
        tracing::info!(
            %base_path,
            "serving under public base path (reverse proxy must pass the prefix through, no rewrite)"
        );
    }
    let ui_state = auth_ui::UiState::new(app_state.clone(), cookie_secure, base_path.clone());

    let ui_config = tower_governor::governor::GovernorConfigBuilder::default()
        .per_second(2)
        .burst_size(5)
        .finish()
        .unwrap();

    let ui_route = axum::Router::new()
        .route("/ui", axum::routing::get(auth_ui::ui_home))
        .route("/ui/token", axum::routing::post(auth_ui::ui_create_token))
        .route("/ui/tokens", axum::routing::get(auth_ui::ui_list_tokens))
        .route(
            "/ui/revoke/{jti}",
            axum::routing::post(auth_ui::ui_revoke_token),
        )
        .route("/ui/static/css", axum::routing::get(auth_ui::serve_css))
        .layer(tower_governor::GovernorLayer::new(ui_config))
        .with_state(ui_state);

    let auth_config = tower_governor::governor::GovernorConfigBuilder::default()
        .per_second(1)
        .burst_size(3)
        .finish()
        .unwrap();
    let auth_route = axum::Router::new()
        .route("/auth", axum::routing::post(auth::auth_endpoint))
        .layer(tower_governor::GovernorLayer::new(auth_config))
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(
            axum::http::StatusCode::REQUEST_TIMEOUT,
            request_timeout,
        ))
        .with_state(app_state.clone());

    let session = std::sync::Arc::new(crate::session::LoggingSessionManager::new(
        rmcp::transport::streamable_http_server::session::local::LocalSessionManager::default(),
    ));

    // Build rmcp server config — read allowed hosts from env for reverse-proxy deployments.
    let allowed_hosts_env = std::env::var("MCP_ALLOWED_HOSTS").unwrap_or_default();
    let mcp_rmcp_config = build_mcp_rmcp_config(&allowed_hosts_env);
    let mcp_service = rmcp::transport::streamable_http_server::tower::StreamableHttpService::new(
        move || Ok(handler.clone()),
        session,
        mcp_rmcp_config,
    );

    let mcp_config = tower_governor::governor::GovernorConfigBuilder::default()
        .per_second(mcp_rate_per_second)
        .burst_size(mcp_burst_size)
        .key_extractor(AthleteKeyExtractor)
        .finish()
        .unwrap();
    let mcp_governor = tower_governor::GovernorLayer::new(mcp_config).error_handler(|err| {
        if let tower_governor::errors::GovernorError::TooManyRequests { wait_time, .. } = &err {
            metrics::record_rate_limited("mcp");
            tracing::warn!(wait_time, "MCP rate limit exceeded");
        }
        err.into_response().map(axum::body::Body::from)
    });
    let mcp_route = axum::Router::new()
        .nest_service("/mcp", mcp_service)
        .layer(axum::Extension(auth::HttpBaseUrl(base_url.clone())))
        .layer(mcp_governor)
        .layer(axum::middleware::from_fn_with_state(
            app_state.clone(),
            auth::auth_middleware,
        ))
        .layer(axum::extract::DefaultBodyLimit::max(max_body_size))
        .layer(tower_http::timeout::TimeoutLayer::with_status_code(
            axum::http::StatusCode::REQUEST_TIMEOUT,
            request_timeout,
        ));

    let health_route = axum::Router::new().route("/health", axum::routing::get(|| async { "ok" }));

    let metrics_route = metrics::create_metrics_router();

    let root_redirect_target = format!("{base_path}/ui");
    let app = axum::Router::new()
        .route(
            "/",
            axum::routing::get(move || {
                let target = root_redirect_target.clone();
                async move { axum::response::Redirect::to(target.as_str()) }
            }),
        )
        .merge(auth_route)
        .merge(ui_route)
        .merge(mcp_route)
        .merge(health_route)
        .merge(metrics_route)
        .layer(axum::middleware::from_fn(metrics::metrics_middleware))
        .layer(axum::middleware::from_fn(request_id_middleware));

    let app = apply_public_base_path(app, &base_path);

    // Configuration summary as one auditable event (values only, never secrets).
    tracing::info!(
        %address,
        %base_url,
        request_timeout_secs = request_timeout.as_secs(),
        idle_timeout_secs,
        jwt_ttl_seconds,
        mcp_rate_per_second,
        mcp_burst_size,
        max_body_size,
        cookie_secure,
        "starting HTTP server with JWT authentication"
    );

    // Create TCP socket with keepalive to prevent idle connection drops
    let socket = socket2::Socket::new(
        socket2::Domain::for_address(address),
        socket2::Type::STREAM,
        Some(socket2::Protocol::TCP),
    )?;
    configure_tcp_keepalive(&socket, idle_timeout)?;
    socket.set_nonblocking(true)?;
    let sock_addr = socket2::SockAddr::from(address);
    socket.bind(&sock_addr)?;
    socket.listen(128)?;
    // Convert socket2::Socket → std::net::TcpListener → tokio::net::TcpListener
    let std_listener: std::net::TcpListener = socket.into();
    let listener = tokio::net::TcpListener::from_std(std_listener)?;

    let signal_at: Arc<std::sync::OnceLock<std::time::Instant>> =
        Arc::new(std::sync::OnceLock::new());
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal(Arc::clone(&signal_at)))
    .await?;

    let drain_ms = signal_at
        .get()
        .map_or_default(|signal_time| signal_time.elapsed().as_millis());
    tracing::info!(drain_ms, "HTTP server stopped");

    Ok(())
}

/// Build the rmcp `StreamableHttpServerConfig`, applying allowed hosts from env.
///
/// When `allowed_hosts_input` is empty, uses the rmcp default (localhost, 127.0.0.1, ::1)
/// for DNS-rebinding protection. When non-empty, parses comma-separated hostnames
/// (with whitespace trimming) and sets them as the only allowed `Host` header values.
///
/// This function is separate so it can be unit-tested without env mocks.
pub fn build_mcp_rmcp_config(
    allowed_hosts_input: &str,
) -> rmcp::transport::streamable_http_server::tower::StreamableHttpServerConfig {
    if allowed_hosts_input.is_empty() {
        rmcp::transport::streamable_http_server::tower::StreamableHttpServerConfig::default()
    } else {
        rmcp::transport::streamable_http_server::tower::StreamableHttpServerConfig::default()
            .with_allowed_hosts(allowed_hosts_input.split(',').map(|s| s.trim().to_string()))
    }
}

/// Normalize a public base path from configuration.
///
/// Returns an empty string for root deployment (no prefix). Otherwise returns
/// a canonical path starting with `/` and without a trailing `/`.
/// Examples: `"intervals"` → `"/intervals"`, `"/intervals/"` → `"/intervals"`,
/// `"/"` → `""`, `""` → `""`.
pub fn normalize_base_path(raw: &str) -> String {
    // Collapse duplicate slashes so axum `nest` never sees a `//…` path
    // (nest panics on those), then trim leading/trailing slashes.
    let trimmed: Vec<&str> = raw
        .trim()
        .split('/')
        .filter(|seg| !seg.is_empty())
        .collect();
    if trimmed.is_empty() {
        return String::new();
    }
    format!("/{}", trimmed.join("/"))
}

/// Mount `app` under `base_path` for reverse-proxy prefix pass-through.
///
/// The proxy forwards the full public path (e.g. `/intervals/mcp`) without
/// rewriting; this nests every route under `{base_path}/…`. The argument is
/// re-normalized via [`normalize_base_path`] so any raw input is safe.
///
/// - `base_path == ""` returns `app` unchanged (root deployment).
/// - `GET {base_path}` is matched by the app's inner `/` route (axum `nest`
///   matches the bare prefix); the inner `/` handler must redirect to
///   `{base_path}/ui`.
/// - `GET {base_path}/` is NOT matched by `nest` (axum matches `/x` but not
///   `/x/`), so this outer fallback redirects it to `{base_path}/ui`.
/// - Every other unmatched path — including root-level paths outside the
///   prefix — returns 404, freeing the domain root for other services.
pub fn apply_public_base_path(app: axum::Router, base_path: &str) -> axum::Router {
    use axum::response::IntoResponse as _;

    let base_path = normalize_base_path(base_path);
    if base_path.is_empty() {
        return app;
    }
    let ui_index = format!("{base_path}/ui");
    let trailing_slash = format!("{base_path}/");
    axum::Router::new()
        .nest(&base_path, app)
        .fallback(move |uri: axum::http::Uri| {
            let ui_index = ui_index.clone();
            let trailing_slash = trailing_slash.clone();
            async move {
                if uri.path() == trailing_slash.as_str() {
                    return axum::response::Redirect::to(ui_index.as_str()).into_response();
                }
                (axum::http::StatusCode::NOT_FOUND, axum::body::Body::empty()).into_response()
            }
        })
}

/// Rate limit key extractor that uses `athlete_id` from JWT credentials
/// as the rate-limiting key. Falls back to client IP for unauthenticated requests.
#[derive(Debug, Clone)]
struct AthleteKeyExtractor;

impl tower_governor::key_extractor::KeyExtractor for AthleteKeyExtractor {
    type Key = String;

    fn extract<T>(
        &self,
        req: &axum::http::Request<T>,
    ) -> Result<String, tower_governor::errors::GovernorError> {
        // Prefer athlete_id from JWT credentials (set by auth_middleware)
        if let Some(creds) = req.extensions().get::<auth::DecryptedCredentials>() {
            return Ok(creds.athlete_id.clone());
        }
        // Fallback to client IP for unauthenticated endpoints
        if let Some(addr) = req
            .extensions()
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        {
            return Ok(format!("ip:{}", addr.0.ip()));
        }
        Err(tower_governor::errors::GovernorError::UnableToExtractKey)
    }
}

/// Parse rate limit config from optional string values.
/// Returns `(per_second, burst_size)` with defaults of 5 and 15.
fn parse_rate_limit_values(per_second: Option<&str>, burst_size: Option<&str>) -> (u64, u32) {
    let rate = match per_second
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|&v| v > 0)
    {
        Some(v) => v,
        None => {
            if per_second.is_some() {
                tracing::warn!(
                    value = ?per_second,
                    "MCP_RATE_LIMIT_PER_SECOND is invalid or zero, using default 5"
                );
            }
            5
        }
    };
    let burst = match burst_size
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&v| v > 0)
    {
        Some(v) => v,
        None => {
            if burst_size.is_some() {
                tracing::warn!(
                    value = ?burst_size,
                    "MCP_RATE_LIMIT_BURST is invalid or zero, using default 15"
                );
            }
            15
        }
    };
    (rate, burst)
}

/// Configure TCP keepalive on a socket2::Socket.
///
/// Sets idle time before sending keepalive probes and interval between probes.
/// OS defaults are used for retry count.
fn configure_tcp_keepalive(
    socket: &socket2::Socket,
    idle: std::time::Duration,
) -> Result<(), std::io::Error> {
    socket.set_keepalive(true)?;
    // The OS rejects zero values for keepalive time; clamp to at least 1 second.
    let idle = if idle.is_zero() {
        std::time::Duration::from_secs(1)
    } else {
        idle
    };
    let ka = socket2::TcpKeepalive::new()
        .with_time(idle)
        .with_interval(std::time::Duration::from_secs(10));
    socket.set_tcp_keepalive(&ka)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::DecryptedCredentials;
    use secrecy::SecretString;

    // ── AthleteKeyExtractor tests ──────────────────────────────────────

    #[test]
    fn athlete_key_extractor_extracts_athlete_id_from_credentials() {
        use tower_governor::key_extractor::KeyExtractor;

        let mut req = axum::http::Request::builder()
            .uri("http://localhost/mcp")
            .body(())
            .unwrap();
        req.extensions_mut().insert(DecryptedCredentials {
            athlete_id: "athlete-42".to_string(),
            api_key: SecretString::new("secret-key".to_string().into()),
        });

        let key = AthleteKeyExtractor.extract(&req).unwrap();
        assert_eq!(key, "athlete-42");
    }

    #[test]
    fn athlete_key_extractor_falls_back_to_ip_when_no_credentials() {
        use tower_governor::key_extractor::KeyExtractor;

        let addr: std::net::SocketAddr = "10.0.0.1:54321".parse().unwrap();
        let mut req = axum::http::Request::builder()
            .uri("http://localhost/mcp")
            .body(())
            .unwrap();
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(addr));

        let key = AthleteKeyExtractor.extract(&req).unwrap();
        assert_eq!(key, "ip:10.0.0.1");
    }

    #[test]
    fn athlete_key_extractor_returns_error_when_no_key_available() {
        use tower_governor::key_extractor::KeyExtractor;

        let req = axum::http::Request::builder()
            .uri("http://localhost/mcp")
            .body(())
            .unwrap();

        let result = AthleteKeyExtractor.extract(&req);
        assert!(result.is_err());
    }

    #[test]
    fn athlete_key_extractor_prefers_credentials_over_ip() {
        use tower_governor::key_extractor::KeyExtractor;

        let addr: std::net::SocketAddr = "10.0.0.1:54321".parse().unwrap();
        let mut req = axum::http::Request::builder()
            .uri("http://localhost/mcp")
            .body(())
            .unwrap();
        req.extensions_mut().insert(DecryptedCredentials {
            athlete_id: "athlete-99".to_string(),
            api_key: SecretString::new("key".to_string().into()),
        });
        req.extensions_mut()
            .insert(axum::extract::ConnectInfo(addr));

        let key = AthleteKeyExtractor.extract(&req).unwrap();
        assert_eq!(key, "athlete-99");
    }

    // ── Rate limit config parsing tests ─────────────────────────────────

    #[test]
    fn parse_rate_limit_both_none_returns_defaults() {
        let (rate, burst) = parse_rate_limit_values(None, None);
        assert_eq!(rate, 5);
        assert_eq!(burst, 15);
    }

    #[test]
    fn parse_rate_limit_valid_values() {
        let (rate, burst) = parse_rate_limit_values(Some("10"), Some("30"));
        assert_eq!(rate, 10);
        assert_eq!(burst, 30);
    }

    #[test]
    fn parse_rate_limit_invalid_rate_returns_default() {
        let (rate, _) = parse_rate_limit_values(Some("not-a-number"), Some("30"));
        assert_eq!(rate, 5);
    }

    #[test]
    fn parse_rate_limit_invalid_burst_returns_default() {
        let (_, burst) = parse_rate_limit_values(Some("10"), Some("also-not"));
        assert_eq!(burst, 15);
    }

    #[test]
    fn parse_rate_limit_zero_rate_returns_default() {
        let (rate, _) = parse_rate_limit_values(Some("0"), Some("30"));
        assert_eq!(rate, 5);
    }

    #[test]
    fn parse_rate_limit_zero_burst_returns_default() {
        let (_, burst) = parse_rate_limit_values(Some("10"), Some("0"));
        assert_eq!(burst, 15);
    }

    #[test]
    fn parse_rate_limit_mixed_valid_invalid() {
        let (rate, burst) = parse_rate_limit_values(Some("8"), None);
        assert_eq!(rate, 8);
        assert_eq!(burst, 15);
    }

    // ── TCP keepalive tests ────────────────────────────────────────────

    #[test]
    fn configure_tcp_keepalive_sets_keepalive_on_socket() {
        let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let socket = socket2::Socket::new(
            socket2::Domain::for_address(addr),
            socket2::Type::STREAM,
            Some(socket2::Protocol::TCP),
        )
        .unwrap();

        let idle = std::time::Duration::from_mins(1);
        configure_tcp_keepalive(&socket, idle).unwrap();

        // Verify keepalive is enabled by checking the socket option
        assert!(
            socket.keepalive().unwrap(),
            "TCP keepalive should be enabled on the socket"
        );
    }

    #[test]
    fn configure_tcp_keepalive_with_zero_duration_still_sets_keepalive() {
        let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let socket = socket2::Socket::new(
            socket2::Domain::for_address(addr),
            socket2::Type::STREAM,
            Some(socket2::Protocol::TCP),
        )
        .unwrap();

        let idle = std::time::Duration::from_secs(0);
        configure_tcp_keepalive(&socket, idle).unwrap();

        // Even with 0 duration, keepalive should be set (OS will use minimum)
        assert!(socket.keepalive().unwrap());
    }

    // ── build_mcp_rmcp_config tests ───────────────────────────────────

    #[test]
    fn build_mcp_rmcp_config_empty_uses_default() {
        let config = super::build_mcp_rmcp_config("");
        // Default config should work without panicking
        let _ = config;
    }

    // ── normalize_base_path tests ─────────────────────────────────────

    #[test]
    fn normalize_base_path_cases() {
        assert_eq!(super::normalize_base_path(""), "");
        assert_eq!(super::normalize_base_path("/"), "");
        assert_eq!(super::normalize_base_path("//"), "");
        assert_eq!(super::normalize_base_path("intervals"), "/intervals");
        assert_eq!(super::normalize_base_path("/intervals"), "/intervals");
        assert_eq!(super::normalize_base_path("/intervals/"), "/intervals");
        assert_eq!(super::normalize_base_path("  /intervals/  "), "/intervals");
        assert_eq!(super::normalize_base_path("intervals/"), "/intervals");
        // Multi-segment prefixes are supported (nest accepts them).
        assert_eq!(
            super::normalize_base_path("/mcp/intervals/"),
            "/mcp/intervals"
        );
        // Duplicate slashes are collapsed anywhere in the path —
        // axum::nest panics on "//…" paths.
        assert_eq!(super::normalize_base_path("//intervals//"), "/intervals");
        assert_eq!(super::normalize_base_path("///"), "");
        assert_eq!(super::normalize_base_path("/a//b"), "/a/b");
        assert_eq!(
            super::normalize_base_path("intervals//mcp"),
            "/intervals/mcp"
        );
        // Raw/unnormalized input is safe for apply_public_base_path.
        assert_eq!(super::normalize_base_path("  //a/b/  "), "/a/b");
    }

    #[test]
    fn build_mcp_rmcp_config_with_hosts() {
        let config = super::build_mcp_rmcp_config("example.com, api.example.com");
        let _ = config;
    }
}
