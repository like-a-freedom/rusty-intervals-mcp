use axum::{
    Form,
    extract::{Query, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Redirect, Response},
};
use intervals_icu_client::IntervalsClient;
use serde::Deserialize;
use std::collections::HashMap;

use crate::token_registry::TokenRecord;

mod render;
mod session;

pub use render::{inline_style_for_test, render_token_success_for_test};
pub use session::{Flash, FlashKind, SessionData, SessionStore, UiState};

use render::{
    format_datetime, page_shell, render_home_body, render_token_list, render_token_success,
};
use session::{SESSION_COOKIE_MAX_AGE_SECONDS, SESSION_COOKIE_NAME};

const MAUD_UI_CSS: &str = include_str!("../static/maud-ui.css");

const DEFAULT_TOKEN_TTL_DAYS: u64 = 30;
const MAX_TOKEN_TTL_DAYS: u64 = 3650;
const SECONDS_PER_DAY: u64 = 86_400;

// ── Token registry ───────────────────────────────────────────────────────

// The registry ([`crate::token_registry`]) is the single source of truth for
// issued tokens; it is held by [`AppState`] and shared with the auth middleware.

#[derive(Clone, Debug, PartialEq, Eq)]
struct TokenRequestData {
    athlete_id: String,
    api_key: String,
    ttl_days: u64,
}

impl TokenRequestData {
    fn from_form(form: TokenForm) -> Option<Self> {
        let athlete_id = form.athlete_id.or(form.email).unwrap_or_default();
        let api_key = form.api_key.or(form.password).unwrap_or_default();

        if athlete_id.is_empty() || api_key.is_empty() {
            return None;
        }

        Some(Self {
            athlete_id,
            api_key,
            ttl_days: normalize_ttl_days(form.ttl_days),
        })
    }

    fn ttl_seconds(&self) -> u64 {
        self.ttl_days * SECONDS_PER_DAY
    }

    fn ttl_label(&self) -> String {
        format!(
            "{} day{}",
            self.ttl_days,
            if self.ttl_days == 1 { "" } else { "s" }
        )
    }
}

fn normalize_ttl_days(ttl_days: Option<u64>) -> u64 {
    ttl_days
        .unwrap_or(DEFAULT_TOKEN_TTL_DAYS)
        .clamp(1, MAX_TOKEN_TTL_DAYS)
}

// ── CSS route ────────────────────────────────────────────────────────────

/// The served stylesheet.
///
/// Exposed so tests can assert on it without re-reading the file.
pub fn served_css() -> &'static str {
    MAUD_UI_CSS
}

pub async fn serve_css() -> impl IntoResponse {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        "text/css; charset=utf-8".parse().unwrap(),
    );
    headers.insert(
        header::CACHE_CONTROL,
        "public, max-age=3600".parse().unwrap(),
    );
    (headers, MAUD_UI_CSS)
}

// ── Landing page (GET /ui) ───────────────────────────────────────────────

/// The home page takes no query parameters any more.
///
/// Flash messages live in the session and are consumed once by `page_shell`,
/// so a reload renders a clean page instead of replaying the old message.
#[derive(Deserialize, Default)]
pub struct UiQuery {}

pub async fn ui_home(
    State(ui): State<UiState>,
    Query(query): Query<UiQuery>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let session = ui.session_context(&headers).await;
    let _ = &query; // reserved for future non-flash query params
    let html = page_shell(
        "Token Setup",
        "/ui",
        render_home_body(&session.csrf_token, &ui.base_path),
        ui.take_flash(&session.session_id).await,
        &ui.base_path,
    );
    let mut resp = html.into_response();
    set_session_cookie(
        &mut resp,
        &session.session_id,
        ui.cookie_secure,
        &ui.base_path,
    );
    resp
}

fn set_session_cookie(
    resp: &mut axum::response::Response,
    session_id: &str,
    cookie_secure: bool,
    base_path: &str,
) {
    use axum::http::header::SET_COOKIE;
    let secure = if cookie_secure { "; Secure" } else { "" };
    let cookie = format!(
        "{}={}; HttpOnly; SameSite=Strict; Path={}/ui; Max-Age={}{secure}",
        SESSION_COOKIE_NAME, session_id, base_path, SESSION_COOKIE_MAX_AGE_SECONDS
    );
    resp.headers_mut()
        .insert(SET_COOKIE, cookie.parse().unwrap());
}

// ── Token creation (POST /ui/token) ──────────────────────────────────────

#[derive(Deserialize)]
pub struct TokenForm {
    pub _csrf: Option<String>,
    pub athlete_id: Option<String>,
    pub api_key: Option<String>,
    pub email: Option<String>,
    pub password: Option<String>,
    pub ttl_days: Option<u64>,
}

/// Redirect to `path` carrying a one-shot message in the session.
///
/// The message never appears in the URL: no copy-pasteable error text, nothing
/// in browser history, and nothing leaked into an outbound `Referer` header.
async fn redirect_with_flash(ui: &UiState, session_id: &str, path: &str, flash: Flash) -> Response {
    ui.set_flash(session_id, flash).await;
    redirect_with_session(
        &ui.ui_url(path),
        session_id,
        ui.cookie_secure,
        &ui.base_path,
    )
}

fn redirect_with_session(
    url: &str,
    session_id: &str,
    cookie_secure: bool,
    base_path: &str,
) -> Response {
    let mut resp = Redirect::to(url).into_response();
    set_session_cookie(&mut resp, session_id, cookie_secure, base_path);
    resp
}

pub async fn ui_create_token(
    State(ui): State<UiState>,
    headers: HeaderMap,
    Form(form): Form<TokenForm>,
) -> Response {
    let session = ui.session_context(&headers).await;
    let scope = crate::request_scope::RequestScope::current();
    let submitted_csrf = form._csrf.clone().unwrap_or_default();
    if !ui.csrf_matches(&session.session_id, &submitted_csrf).await {
        return redirect_with_flash(
            &ui,
            &session.session_id,
            "/ui",
            Flash {
                kind: FlashKind::Error,
                message: "Your session has expired. Reload the page and try again.".into(),
            },
        )
        .await;
    }

    let Some(token_request) = TokenRequestData::from_form(form) else {
        return redirect_with_flash(
            &ui,
            &session.session_id,
            "/ui",
            Flash {
                kind: FlashKind::Error,
                message: "Enter both your athlete ID and API key.".into(),
            },
        )
        .await;
    };
    if let Some(scope) = &scope {
        scope.annotate_athlete(&token_request.athlete_id);
    }

    let client = match intervals_icu_client::http_client::ReqwestIntervalsClient::new(
        &ui.app_state.base_url,
        token_request.athlete_id.clone(),
        secrecy::SecretString::new(token_request.api_key.clone().into()),
    ) {
        Ok(c) => c,
        Err(_e) => {
            return redirect_with_flash(
                &ui,
                &session.session_id,
                "/ui",
                Flash {
                    kind: FlashKind::Error,
                    message: "Could not reach Intervals.icu. Check your connection and try again."
                        .into(),
                },
            )
            .await;
        }
    };

    let ttl_seconds = token_request.ttl_seconds();

    match client.get_athlete_profile().await {
        Ok(_) => {
            let issued = match ui
                .app_state
                .issue_recorded_token(
                    &token_request.athlete_id,
                    &token_request.api_key,
                    ttl_seconds,
                )
                .await
            {
                Ok(issued) => issued,
                Err(e) => {
                    // Keep the internal error out of the URL: it becomes page
                    // text, browser history, and an outbound Referer header.
                    crate::boundary_events::ui_token_generation_failed(&e);
                    return redirect_with_flash(
                        &ui,
                        &session.session_id,
                        "/ui",
                        Flash {
                            kind: FlashKind::Error,
                            message: "Could not create the token. Please try again.".into(),
                        },
                    )
                    .await;
                }
            };

            ui.remember_athlete(&session.session_id, &token_request.athlete_id)
                .await;

            crate::metrics::record_token_issued_with_source("ui");
            crate::metrics::record_ui_action("token_created");
            crate::boundary_events::ui_token_created(&token_request.athlete_id, &issued.jti);

            let body = render_token_success(
                &issued.token,
                &token_request.athlete_id,
                &format_datetime(&issued.expires_at),
                &token_request.ttl_label(),
                &ui.base_path,
            );
            let html = page_shell("Token Generated", "/ui", body, None, &ui.base_path);
            let mut resp = html.into_response();
            set_session_cookie(
                &mut resp,
                &session.session_id,
                ui.cookie_secure,
                &ui.base_path,
            );
            resp
        }
        Err(_) => redirect_with_flash(
            &ui,
            &session.session_id,
            "/ui",
            Flash {
                kind: FlashKind::Error,
                message:
                    "Intervals.icu rejected your athlete ID or API key. Check both and try again."
                        .into(),
            },
        )
        .await,
    }
}

// ── Token listing (GET /ui/tokens) ───────────────────────────────────────

#[derive(Deserialize, Default)]
pub struct TokenListQuery {
    pub sort: Option<String>,
    pub order: Option<String>,
    /// Optional athlete filter. When absent the session's athlete supplies the
    /// default; when neither is present the whole registry is shown.
    pub athlete: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SortField {
    IssuedAt,
    ExpiresAt,
    AthleteId,
    Status,
}

fn parse_sort_field(s: &str) -> SortField {
    match s {
        "issued" => SortField::IssuedAt,
        "expires" => SortField::ExpiresAt,
        "athlete" => SortField::AthleteId,
        "status" => SortField::Status,
        _ => SortField::IssuedAt,
    }
}

fn sort_tokens(mut tokens: Vec<TokenRecord>, sort: SortField, ascending: bool) -> Vec<TokenRecord> {
    tokens.sort_by(|a, b| {
        let cmp = match sort {
            SortField::IssuedAt => a.issued_at.cmp(&b.issued_at),
            SortField::ExpiresAt => a.expires_at.cmp(&b.expires_at),
            SortField::AthleteId => a.athlete_id.cmp(&b.athlete_id),
            SortField::Status => a.revoked.cmp(&b.revoked),
        };
        if ascending { cmp } else { cmp.reverse() }
    });
    tokens
}

pub async fn ui_list_tokens(
    State(ui): State<UiState>,
    headers: HeaderMap,
    Query(query): Query<TokenListQuery>,
) -> Response {
    let session = ui.session_context(&headers).await;
    let scope = crate::request_scope::RequestScope::current();

    // The registry is the inventory; the browser session only supplies a
    // default filter. An explicit `?athlete=` always wins, and with neither we
    // show the whole registry rather than dead-ending on an expired session.
    let requested_athlete = query
        .athlete
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| session.athlete_id.clone());
    if let (Some(scope), Some(athlete)) = (&scope, requested_athlete.as_deref()) {
        scope.annotate_athlete(athlete);
    }
    let filtered = match match requested_athlete.as_deref() {
        Some(athlete) => ui.app_state.tokens.list_for_athlete(athlete).await,
        None => ui.app_state.tokens.all().await,
    } {
        Ok(records) => records,
        Err(error) => {
            tracing::error!(%error, "failed to list tokens from registry");
            return (
                axum::http::StatusCode::INTERNAL_SERVER_ERROR,
                "Token registry unavailable",
            )
                .into_response();
        }
    };

    let sort = parse_sort_field(query.sort.as_deref().unwrap_or("issued"));
    let ascending = query.order.as_deref() != Some("desc");
    let sorted = sort_tokens(filtered, sort, ascending);

    // The handler already defaults to issued/asc. Surface that default in the
    // header, otherwise the rendered order contradicts the visible affordance.
    let effective_sort = query.sort.clone().unwrap_or_else(|| "issued".to_string());
    let effective_order = query.order.clone().unwrap_or_else(|| "asc".to_string());

    let body = render_token_list(
        &sorted,
        &session.csrf_token,
        &Some(effective_sort),
        &Some(effective_order),
        &ui.base_path,
        requested_athlete.as_deref(),
    );
    let html = page_shell(
        "Token Management",
        "/ui/tokens",
        body,
        ui.take_flash(&session.session_id).await,
        &ui.base_path,
    );
    let mut resp = html.into_response();
    set_session_cookie(
        &mut resp,
        &session.session_id,
        ui.cookie_secure,
        &ui.base_path,
    );
    resp
}

// ── Token revocation (POST /ui/revoke/:jti) ──────────────────────────────

pub async fn ui_revoke_token(
    State(ui): State<UiState>,
    headers: HeaderMap,
    axum::extract::Path(jti): axum::extract::Path<String>,
    Form(form): Form<HashMap<String, String>>,
) -> Response {
    let session = ui.session_context(&headers).await;
    // The browser cookie is secret. The default athlete filter does not
    // identify the owner of the token being revoked.
    let submitted_csrf = form.get("_csrf").map(|value| value.as_str()).unwrap_or("");
    if !ui.csrf_matches(&session.session_id, submitted_csrf).await {
        return redirect_with_flash(
            &ui,
            &session.session_id,
            "/ui/tokens",
            Flash {
                kind: FlashKind::Error,
                message: "Your session has expired. Reload the page and try again.".into(),
            },
        )
        .await;
    }

    match ui.app_state.tokens.revoke(&jti).await {
        Ok(true) => {}
        Ok(false) => {
            return redirect_with_flash(
                &ui,
                &session.session_id,
                "/ui/tokens",
                Flash {
                    kind: FlashKind::Error,
                    message: "Token not found. Refresh the list and try again.".into(),
                },
            )
            .await;
        }
        Err(error) => {
            tracing::error!(%error, "failed to revoke token in registry");
            return redirect_with_flash(
                &ui,
                &session.session_id,
                "/ui/tokens",
                Flash {
                    kind: FlashKind::Error,
                    message: "Could not revoke the token. Please try again.".into(),
                },
            )
            .await;
        }
    }

    crate::metrics::record_ui_action("token_revoked");
    tracing::info!(
        jti = %jti,
        ui_action = "token_revoked",
        "Token revoked via web UI"
    );

    redirect_with_flash(
        &ui,
        &session.session_id,
        "/ui/tokens",
        Flash {
            kind: FlashKind::Success,
            message: "Token revoked. Clients using it will stop working.".into(),
        },
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::AppState;
    use crate::token_registry::TokenRegistry;
    use axum::http::HeaderValue;
    use session::session_id_from_headers;
    use std::sync::Arc;

    fn test_ui_state() -> UiState {
        test_ui_state_with_base("")
    }

    fn test_ui_state_with_base(base: &str) -> UiState {
        let secret = b"test_secret_key_for_jwt_signing_12345678901234567890123456789012";
        let jwt_manager = Arc::new(crate::auth::JwtManager::new(secret, [0u8; 32]));
        let app_state = Arc::new(AppState {
            jwt_manager,
            jwt_ttl_seconds: 3600,
            base_url: "https://intervals.icu".to_string(),
            tokens: TokenRegistry::in_memory(),
        });

        UiState::new(app_state, false, base.to_string())
    }

    #[tokio::test]
    async fn ui_token_insert_failure_is_logged_and_redirect_stays_generic() {
        let upstream = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"athlete":{"id":"i42"}})),
            )
            .expect(1)
            .mount(&upstream)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let store =
            crate::state_store::StateStore::open(dir.path().join("ui.sqlite3"), [8; 32]).unwrap();
        store
            .run(|db| {
                db.execute_batch(
                    "CREATE TRIGGER reject_token_insert BEFORE INSERT ON token_registry
                BEGIN SELECT RAISE(ABORT, 'injected insert failure'); END;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let mut ui = test_ui_state();
        let state = Arc::get_mut(&mut ui.app_state).unwrap();
        state.tokens = TokenRegistry::from_store(store);
        state.base_url = upstream.uri();
        let mut headers = HeaderMap::new();
        let session = ui.session_context(&headers).await;
        headers.insert(
            header::COOKIE,
            format!("{SESSION_COOKIE_NAME}={}", session.session_id)
                .parse()
                .unwrap(),
        );
        let form = TokenForm {
            _csrf: Some(session.csrf_token),
            athlete_id: Some("i42".into()),
            api_key: Some("test-ui-key".into()),
            email: None,
            password: None,
            ttl_days: None,
        };
        let logs = crate::test_support::logging::LogCapture::new();
        let _guard = logs.install();
        let response = ui_create_token(State(ui.clone()), headers, Form(form)).await;
        assert_eq!(response.headers()[header::LOCATION], "/ui");
        assert_eq!(
            ui.take_flash(&session.session_id).await.unwrap().message,
            "Could not create the token. Please try again."
        );
        let event = logs
            .find_by_message("token generation failed in UI")
            .unwrap();
        assert_eq!(event["level"], "WARN");
        assert!(event["error"].is_string());
        assert!(!event.to_string().contains("test-ui-key"));
        assert!(ui.app_state.tokens.all().await.unwrap().is_empty());
    }

    #[test]
    fn auth_ui_ui_url_prefixes_paths() {
        let ui = test_ui_state_with_base("/intervals");
        assert_eq!(ui.ui_url("/ui"), "/intervals/ui");
        assert_eq!(
            ui.ui_url("/ui/tokens?sort=issued&order=asc"),
            "/intervals/ui/tokens?sort=issued&order=asc"
        );
    }

    #[test]
    fn auth_ui_ui_url_root_is_identity() {
        let ui = test_ui_state();
        assert_eq!(ui.ui_url("/ui"), "/ui");
    }

    #[test]
    fn auth_ui_session_cookie_path_scoped_under_base() {
        let mut resp = axum::response::Response::new(axum::body::Body::empty());
        set_session_cookie(&mut resp, "sid", false, "/intervals");
        let cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(cookie.contains("Path=/intervals/ui"), "cookie={cookie}");
    }

    #[test]
    fn auth_ui_session_cookie_path_root_unchanged() {
        let mut resp = axum::response::Response::new(axum::body::Body::empty());
        set_session_cookie(&mut resp, "sid", false, "");
        let cookie = resp
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap();
        // Trailing ';' matters: a bare `contains("Path=/ui")` would also match
        // a wrongly-scoped `Path=/intervals/ui`.
        assert!(cookie.contains("Path=/ui;"), "cookie={cookie}");
    }

    #[test]
    fn auth_ui_new_normalizes_base_path() {
        let ui = test_ui_state_with_base("/intervals/");
        assert_eq!(ui.base_path, "/intervals");
        assert_eq!(ui.ui_url("/ui"), "/intervals/ui");
    }

    fn headers_with_cookie(cookie: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, HeaderValue::from_str(cookie).unwrap());
        headers
    }

    #[test]
    fn auth_ui_token_request_uses_primary_fields() {
        let request = TokenRequestData::from_form(TokenForm {
            _csrf: None,
            athlete_id: Some("i123456".to_string()),
            api_key: Some("secret".to_string()),
            email: Some("ignored@example.com".to_string()),
            password: Some("ignored".to_string()),
            ttl_days: Some(7),
        })
        .expect("request should be normalized");

        assert_eq!(request.athlete_id, "i123456");
        assert_eq!(request.api_key, "secret");
        assert_eq!(request.ttl_days, 7);
    }

    #[test]
    fn auth_ui_token_request_uses_fallback_fields() {
        let request = TokenRequestData::from_form(TokenForm {
            _csrf: None,
            athlete_id: None,
            api_key: None,
            email: Some("i654321".to_string()),
            password: Some("fallback-secret".to_string()),
            ttl_days: Some(1),
        })
        .expect("fallback fields should work");

        assert_eq!(request.athlete_id, "i654321");
        assert_eq!(request.api_key, "fallback-secret");
        assert_eq!(request.ttl_seconds(), SECONDS_PER_DAY);
        assert_eq!(request.ttl_label(), "1 day");
    }

    #[test]
    fn auth_ui_token_request_rejects_missing_credentials() {
        let request = TokenRequestData::from_form(TokenForm {
            _csrf: None,
            athlete_id: Some(String::new()),
            api_key: Some(String::new()),
            email: None,
            password: None,
            ttl_days: None,
        });

        assert!(request.is_none());
    }

    #[test]
    fn auth_ui_normalize_ttl_days_applies_defaults_and_limits() {
        assert_eq!(normalize_ttl_days(None), DEFAULT_TOKEN_TTL_DAYS);
        assert_eq!(normalize_ttl_days(Some(0)), 1);
        assert_eq!(normalize_ttl_days(Some(9_999)), MAX_TOKEN_TTL_DAYS);
    }

    #[test]
    fn auth_ui_session_id_from_headers_handles_multiple_cookies() {
        let headers = headers_with_cookie("theme=dark; mcp_session=session-123; mode=compact");

        assert_eq!(
            session_id_from_headers(&headers),
            Some("session-123".to_string())
        );
    }

    #[tokio::test]
    async fn auth_ui_session_context_reuses_existing_session() {
        let ui = test_ui_state();
        let first_session = ui.session_context(&HeaderMap::new()).await;
        let headers = headers_with_cookie(&format!(
            "theme=dark; {}={}",
            SESSION_COOKIE_NAME, first_session.session_id
        ));

        let reused_session = ui.session_context(&headers).await;

        assert_eq!(reused_session.session_id, first_session.session_id);
        assert_eq!(reused_session.csrf_token, first_session.csrf_token);
    }

    #[tokio::test]
    async fn auth_ui_session_helpers_track_athlete_and_csrf() {
        let ui = test_ui_state();
        let session = ui.session_context(&HeaderMap::new()).await;

        assert!(
            ui.csrf_matches(&session.session_id, &session.csrf_token)
                .await
        );
        assert!(!ui.csrf_matches(&session.session_id, "invalid").await);

        ui.remember_athlete(&session.session_id, "i123456").await;

        let headers =
            headers_with_cookie(&format!("{}={}", SESSION_COOKIE_NAME, session.session_id));
        let updated_session = ui.session_context(&headers).await;

        assert_eq!(updated_session.athlete_id.as_deref(), Some("i123456"));
    }

    #[tokio::test]
    async fn auth_ui_token_registry_filters_and_revokes() {
        let ui = test_ui_state();

        ui.app_state
            .tokens
            .record(TokenRecord {
                jti: "jti-1".to_string(),
                athlete_id: "athlete-a".to_string(),
                issued_at: "2026-05-26T10:00:00Z".to_string(),
                expires_at: "2026-05-27T10:00:00Z".to_string(),
                revoked: false,
                encrypted_api_key: Some("enc-a".to_string()),
            })
            .await
            .expect("record first token");
        ui.app_state
            .tokens
            .record(TokenRecord {
                jti: "jti-2".to_string(),
                athlete_id: "athlete-b".to_string(),
                issued_at: "2026-05-26T11:00:00Z".to_string(),
                expires_at: "2026-05-27T11:00:00Z".to_string(),
                revoked: false,
                encrypted_api_key: Some("enc-b".to_string()),
            })
            .await
            .expect("record second token");

        let athlete_tokens = ui
            .app_state
            .tokens
            .list_for_athlete("athlete-a")
            .await
            .expect("list athlete tokens");
        assert_eq!(athlete_tokens.len(), 1);
        assert_eq!(athlete_tokens[0].jti, "jti-1");
        assert!(!athlete_tokens[0].revoked);

        assert!(
            ui.app_state
                .tokens
                .revoke("jti-1")
                .await
                .expect("revoke known token")
        );
        assert!(
            !ui.app_state
                .tokens
                .revoke("missing-jti")
                .await
                .expect("revoke missing token")
        );

        let athlete_tokens = ui
            .app_state
            .tokens
            .list_for_athlete("athlete-a")
            .await
            .expect("list athlete tokens after revocation");
        assert!(athlete_tokens[0].revoked);
    }

    #[test]
    fn auth_ui_sort_tokens_orders_by_requested_field() {
        let tokens = vec![
            TokenRecord {
                jti: "jti-1".to_string(),
                athlete_id: "b-athlete".to_string(),
                issued_at: "2026-05-26T11:00:00Z".to_string(),
                expires_at: "2026-05-28T11:00:00Z".to_string(),
                revoked: false,
                encrypted_api_key: None,
            },
            TokenRecord {
                jti: "jti-2".to_string(),
                athlete_id: "a-athlete".to_string(),
                issued_at: "2026-05-26T10:00:00Z".to_string(),
                expires_at: "2026-05-27T10:00:00Z".to_string(),
                revoked: true,
                encrypted_api_key: None,
            },
        ];

        let sorted = sort_tokens(tokens, SortField::AthleteId, true);
        assert_eq!(sorted[0].athlete_id, "a-athlete");

        let sorted = sort_tokens(sorted, SortField::Status, true);
        assert!(!sorted[0].revoked);
    }
}
