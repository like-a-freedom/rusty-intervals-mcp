//! Browser session state for the token administration UI: session
//! records, one-shot flash messages, and the [`UiState`] container the
//! axum handlers share.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use axum::http::{HeaderMap, header};
use tokio::sync::RwLock;
use uuid::Uuid;

use crate::auth::AppState;

pub(super) const SESSION_COOKIE_NAME: &str = "mcp_session";
pub(super) const SESSION_COOKIE_MAX_AGE_SECONDS: u64 = 3600;
const MAX_SESSIONS: usize = 1000;

// ── Session types ────────────────────────────────────────────────────────

/// A one-shot message carried across a POST→redirect→GET.
///
/// Stored server-side in the session, so the URL stays clean and the text
/// never lands in browser history, a `Referer` header, or a proxy log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flash {
    pub kind: FlashKind,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlashKind {
    Success,
    Error,
}

#[derive(Clone, Debug)]
pub struct SessionData {
    pub csrf_token: String,
    pub athlete_id: Option<String>,
    /// Last time this session was used. Refreshed on every request so the
    /// server-side lifetime slides in step with the cookie's `Max-Age`.
    created_at: Instant,
    pub flash: Option<Flash>,
}

pub type SessionStore = Arc<RwLock<HashMap<String, SessionData>>>;

fn generate_session_id() -> String {
    Uuid::new_v4().to_string()
}

fn generate_csrf_token() -> String {
    Uuid::new_v4().to_string()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SessionContext {
    pub(super) session_id: String,
    pub(super) csrf_token: String,
    pub(super) athlete_id: Option<String>,
}

// ── App state for auth_ui ────────────────────────────────────────────────

#[derive(Clone)]
pub struct UiState {
    pub app_state: Arc<AppState>,
    pub sessions: SessionStore,
    /// Whether to set the `Secure` flag on session cookies.
    /// `false` when running behind a TLS-terminating reverse proxy or on plain HTTP.
    pub cookie_secure: bool,
    /// Public reverse-proxy path prefix, already normalized via
    /// `crate::normalize_base_path`: `""` (root) or `"/intervals"`.
    /// Used to prefix UI links, redirects, and the session cookie `Path`.
    pub base_path: String,
}

impl UiState {
    pub fn new(app_state: Arc<AppState>, cookie_secure: bool, base_path: String) -> Self {
        // Defense in depth: re-normalize so callers cannot pass a raw env
        // value ("/intervals/", "intervals", "//x") into URL/cookie emission.
        let base_path = crate::normalize_base_path(&base_path);
        Self {
            app_state,
            sessions: Arc::new(RwLock::new(HashMap::new())),
            cookie_secure,
            base_path,
        }
    }

    /// Prefix a logical app path (e.g. `"/ui/tokens"`) with the public base path.
    pub fn ui_url(&self, path: &str) -> String {
        format!("{}{}", self.base_path, path)
    }

    pub(super) async fn session_context(&self, headers: &HeaderMap) -> SessionContext {
        let session_id = self.get_or_create_session_id(headers).await;
        let session = self.session(&session_id).await;

        SessionContext {
            csrf_token: session
                .as_ref()
                .map_or_default(|session| session.csrf_token.clone()),
            athlete_id: session.and_then(|session| session.athlete_id),
            session_id,
        }
    }

    async fn get_or_create_session_id(&self, headers: &HeaderMap) -> String {
        if let Some(session_id) = session_id_from_headers(headers)
            && self.sessions.read().await.contains_key(&session_id)
        {
            // The cookie is re-issued with a fresh Max-Age on every response, so
            // the server must slide the expiry too. Without this the server
            // evicts an actively-used session while the browser still believes
            // it is valid, and the next POST fails its CSRF check.
            if let Some(session) = self.sessions.write().await.get_mut(&session_id) {
                session.created_at = Instant::now();
            }
            return session_id;
        }

        self.evict_stale_sessions().await;

        let session_id = generate_session_id();
        let csrf = generate_csrf_token();
        self.sessions.write().await.insert(
            session_id.clone(),
            SessionData {
                csrf_token: csrf,
                athlete_id: None,
                created_at: Instant::now(),
                flash: None,
            },
        );
        session_id
    }

    /// Remove sessions unused for longer than the cookie lifetime.
    ///
    /// The window is measured from `created_at`, which slides forward on every
    /// request. That matters: the cookie is re-issued with a fresh `Max-Age` on
    /// every response, so a server measuring from creation would silently expire
    /// an actively-used session while the browser still considered it live — and
    /// the operator's next POST would fail its CSRF check for no visible reason.
    async fn evict_stale_sessions(&self) {
        let mut sessions = self.sessions.write().await;
        // Remove sessions older than the cookie max age.
        let cutoff =
            Instant::now() - std::time::Duration::from_secs(SESSION_COOKIE_MAX_AGE_SECONDS);
        sessions.retain(|_, s| s.created_at > cutoff);

        // If still over capacity, remove the oldest entries.
        if sessions.len() > MAX_SESSIONS {
            let mut entries: Vec<(String, Instant)> = sessions
                .iter()
                .map(|(k, v)| (k.clone(), v.created_at))
                .collect();
            entries.sort_by_key(|(_, t)| *t);
            let to_remove: usize = sessions.len() - MAX_SESSIONS;
            for (key, _) in entries.iter().take(to_remove) {
                sessions.remove(key);
            }
        }
    }

    async fn session(&self, session_id: &str) -> Option<SessionData> {
        self.sessions.read().await.get(session_id).cloned()
    }

    /// Queue a message for the next render of this session.
    pub async fn set_flash(&self, session_id: &str, flash: Flash) {
        if let Some(session) = self.sessions.write().await.get_mut(session_id) {
            session.flash = Some(flash);
        }
    }

    /// Read and clear the pending message. One-shot: a refresh must not replay it.
    pub async fn take_flash(&self, session_id: &str) -> Option<Flash> {
        self.sessions
            .write()
            .await
            .get_mut(session_id)
            .and_then(|session| session.flash.take())
    }

    /// Test seam: resolve the session a set of headers implies,
    /// returning `(session_id, csrf_token)`.
    #[doc(hidden)]
    pub async fn session_for_test(&self, headers: &HeaderMap) -> (String, String) {
        let ctx = self.session_context(headers).await;
        (ctx.session_id, ctx.csrf_token)
    }

    /// Test seam: when the session was created.
    #[doc(hidden)]
    pub async fn session_created(&self, session_id: &str) -> Instant {
        self.sessions
            .read()
            .await
            .get(session_id)
            .map(|s| s.created_at)
            .unwrap_or_else(Instant::now)
    }

    pub(super) async fn csrf_matches(&self, session_id: &str, submitted_csrf: &str) -> bool {
        self.session(session_id)
            .await
            .is_some_and(|session| session.csrf_token == submitted_csrf)
    }

    pub(super) async fn remember_athlete(&self, session_id: &str, athlete_id: &str) {
        if let Some(session) = self.sessions.write().await.get_mut(session_id) {
            session.athlete_id = Some(athlete_id.to_string());
        }
    }
}

pub(super) fn session_id_from_headers(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .and_then(|cookie| {
            cookie.split(';').map(str::trim).find_map(|pair| {
                let (name, value) = pair.split_once('=')?;
                (name == SESSION_COOKIE_NAME).then(|| value.to_string())
            })
        })
}
