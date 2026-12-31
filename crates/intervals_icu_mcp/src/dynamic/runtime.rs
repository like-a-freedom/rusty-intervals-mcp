//! Runtime for dynamic OpenAPI tool registry with caching and refresh.

use crate::dynamic::parser::parse_openapi_spec;
use crate::dynamic::types::{DynamicRegistry, SpecSource};
use rmcp::ErrorData;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, RwLock};

const OPENAPI_DEFAULT_PATH: &str = "/api/v1/docs";
const OPENAPI_FETCH_TIMEOUT_SECS: u64 = 10;
const COLD_LOAD_FAILURE_BACKOFF: Duration = Duration::from_secs(1);

/// Configuration for the dynamic runtime.
#[derive(Clone, Debug)]
pub struct DynamicRuntimeConfig {
    pub base_url: String,
    pub athlete_id: String,
    pub api_key: String,
    pub spec_source: Option<String>,
    pub refresh_interval: Duration,
}

impl DynamicRuntimeConfig {
    /// Create configuration from environment variables.
    pub fn from_env() -> Self {
        let base_url = std::env::var("INTERVALS_ICU_BASE_URL")
            .unwrap_or_else(|_| "https://intervals.icu".to_string());
        let athlete_id = std::env::var("INTERVALS_ICU_ATHLETE_ID").unwrap_or_default();
        let api_key = std::env::var("INTERVALS_ICU_API_KEY").unwrap_or_default();
        let spec_source = std::env::var("INTERVALS_ICU_OPENAPI_SPEC").ok();
        let refresh_secs = std::env::var("INTERVALS_ICU_SPEC_REFRESH_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(300);

        Self {
            base_url,
            athlete_id,
            api_key,
            spec_source,
            refresh_interval: Duration::from_secs(refresh_secs),
        }
    }

    /// Create a new configuration builder.
    pub fn builder() -> DynamicRuntimeConfigBuilder {
        DynamicRuntimeConfigBuilder::default()
    }
}

/// Builder for DynamicRuntimeConfig.
#[derive(Default)]
pub struct DynamicRuntimeConfigBuilder {
    base_url: Option<String>,
    athlete_id: Option<String>,
    api_key: Option<String>,
    spec_source: Option<String>,
    refresh_interval: Option<Duration>,
}

impl DynamicRuntimeConfigBuilder {
    pub fn base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = Some(url.into());
        self
    }

    pub fn athlete_id(mut self, id: impl Into<String>) -> Self {
        self.athlete_id = Some(id.into());
        self
    }

    pub fn api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    pub fn spec_source(mut self, source: impl Into<String>) -> Self {
        self.spec_source = Some(source.into());
        self
    }

    pub fn refresh_interval(mut self, interval: Duration) -> Self {
        self.refresh_interval = Some(interval);
        self
    }

    pub fn build(self) -> DynamicRuntimeConfig {
        DynamicRuntimeConfig {
            base_url: self
                .base_url
                .unwrap_or_else(|| "https://intervals.icu".to_string()),
            athlete_id: self.athlete_id.unwrap_or_default(),
            api_key: self.api_key.unwrap_or_default(),
            spec_source: self.spec_source,
            refresh_interval: self.refresh_interval.unwrap_or(Duration::from_mins(5)),
        }
    }
}

#[derive(Clone)]
struct CachedRegistry {
    registry: Arc<DynamicRegistry>,
    spec_source: SpecSource,
}

/// Runtime state for dynamic OpenAPI tool generation.
#[derive(Clone)]
pub struct DynamicRuntime {
    http_client: reqwest::Client,
    typed_client: Option<intervals_icu_client::http_client::ReqwestIntervalsClient>,
    config: DynamicRuntimeConfig,
    last_refresh_attempt: Arc<Mutex<Option<Instant>>>,
    cold_load: Arc<Mutex<Option<Instant>>>,
    registry: Arc<RwLock<Option<CachedRegistry>>>,
    cached_tool_count: Arc<AtomicUsize>,
}

impl DynamicRuntime {
    /// Create a new dynamic runtime with the given configuration.
    pub fn new(config: DynamicRuntimeConfig) -> Self {
        Self {
            http_client: reqwest::Client::new(),
            typed_client: None,
            config,
            last_refresh_attempt: Arc::new(Mutex::new(None)),
            cold_load: Arc::new(Mutex::new(None)),
            registry: Arc::new(RwLock::new(None)),
            cached_tool_count: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Create a new dynamic runtime from environment variables.
    pub fn from_env() -> Self {
        Self::new(DynamicRuntimeConfig::from_env())
    }

    pub(crate) fn for_request(&self, base_url: &str) -> Self {
        let mut scoped = self.clone();
        if self.config.base_url.trim_end_matches('/') != base_url.trim_end_matches('/') {
            scoped.last_refresh_attempt = Arc::new(Mutex::new(None));
            scoped.cold_load = Arc::new(Mutex::new(None));
            scoped.registry = Arc::new(RwLock::new(None));
            scoped.cached_tool_count = Arc::new(AtomicUsize::new(0));
        }
        scoped.config.base_url = base_url.to_string();
        scoped.typed_client = None;
        scoped.config.athlete_id.clear();
        scoped.config.api_key.clear();
        scoped
    }

    pub(crate) fn with_typed_client(
        &self,
        client: intervals_icu_client::http_client::ReqwestIntervalsClient,
    ) -> Self {
        let mut scoped = self.clone();
        scoped.typed_client = Some(client);
        scoped
    }

    /// Get the cached tool count.
    pub fn cached_tool_count(&self) -> usize {
        self.cached_tool_count.load(Ordering::Relaxed)
    }

    /// Get the base URL.
    pub fn base_url(&self) -> &str {
        &self.config.base_url
    }

    /// Get the athlete ID.
    pub fn athlete_id(&self) -> &str {
        &self.config.athlete_id
    }

    /// Get the API key.
    pub fn api_key(&self) -> &str {
        &self.config.api_key
    }

    /// Dispatch a dynamic operation.
    pub async fn dispatch_openapi(
        &self,
        operation: &crate::dynamic::types::DynamicOperation,
        arguments: Option<&rmcp::model::JsonObject>,
    ) -> Result<rmcp::model::CallToolResult, ErrorData> {
        self.dispatch_decoded(None, operation, arguments)
            .await
            .map(|(result, _)| result)
    }

    pub(crate) async fn dispatch_for_request(
        &self,
        credentials: &crate::auth::DecryptedCredentials,
        operation: &crate::dynamic::types::DynamicOperation,
        arguments: Option<&rmcp::model::JsonObject>,
    ) -> Result<rmcp::model::CallToolResult, ErrorData> {
        self.dispatch_decoded(Some(credentials), operation, arguments)
            .await
            .map(|(result, _)| result)
    }

    pub(super) async fn dispatch_decoded(
        &self,
        credentials: Option<&crate::auth::DecryptedCredentials>,
        operation: &crate::dynamic::types::DynamicOperation,
        arguments: Option<&rmcp::model::JsonObject>,
    ) -> Result<(rmcp::model::CallToolResult, super::dispatch::BodyKind), ErrorData> {
        use secrecy::ExposeSecret;
        let (athlete, key) = match credentials {
            Some(creds) => (creds.athlete_id.as_str(), creds.api_key.expose_secret()),
            None => (self.athlete_id(), self.api_key()),
        };
        crate::dynamic::dispatch::dispatch_with_client(
            &self.http_client,
            self.typed_client.as_ref(),
            &self.config.base_url,
            athlete,
            key,
            operation,
            arguments,
        )
        .await
    }

    /// Get the origin of the currently cached OpenAPI specification, if loaded.
    pub async fn spec_source(&self) -> Option<SpecSource> {
        self.registry
            .read()
            .await
            .as_ref()
            .map(|cached| cached.spec_source)
    }

    /// Ensure the registry is loaded, returning both the registry and its spec origin.
    pub async fn ensure_registry_with_source(
        &self,
    ) -> Result<(Arc<DynamicRegistry>, SpecSource), ErrorData> {
        // Clone the registry outside the if-let to drop the read lock before
        // attempting a write lock in the refresh path below.
        let maybe_cached = self.registry.read().await.clone();
        if let Some(existing) = maybe_cached {
            if !self.should_attempt_refresh().await {
                tracing::debug!(
                    refresh_interval_secs = self.config.refresh_interval.as_secs(),
                    "OpenAPI registry cache hit; refresh skipped"
                );
                return Ok((existing.registry, existing.spec_source));
            }

            tracing::debug!("OpenAPI registry cache hit; attempting refresh");
            match self.try_build_registry_with_source().await {
                Ok((parsed, spec_source)) => {
                    self.cached_tool_count
                        .store(parsed.len(), Ordering::Relaxed);
                    let mut write = self.registry.write().await;
                    *write = Some(CachedRegistry {
                        registry: parsed.clone(),
                        spec_source,
                    });
                    tracing::debug!(
                        tool_count = parsed.len(),
                        spec_source = spec_source.as_str(),
                        "OpenAPI registry refresh succeeded"
                    );
                    return Ok((parsed, spec_source));
                }
                Err(err) => {
                    tracing::debug!(
                        error = %err,
                        "OpenAPI registry refresh failed; using cached registry"
                    );
                    return Ok((existing.registry, existing.spec_source));
                }
            }
        }

        let mut cold_load = self.cold_load.lock().await;
        if let Some(existing) = self.registry.read().await.clone() {
            return Ok((existing.registry, existing.spec_source));
        }
        if cold_load.is_some_and(|failed_at| failed_at.elapsed() < COLD_LOAD_FAILURE_BACKOFF) {
            return Err(ErrorData::internal_error(
                "OpenAPI registry temporarily unavailable; retry after backoff",
                None,
            ));
        }
        tracing::debug!("OpenAPI registry cache miss; loading spec");
        let (parsed, spec_source) = match self.try_build_registry_with_source().await {
            Ok(loaded) => {
                *cold_load = None;
                loaded
            }
            Err(error) => {
                *cold_load = Some(Instant::now());
                return Err(ErrorData::internal_error(
                    format!("failed to build OpenAPI registry: {error}"),
                    None,
                ));
            }
        };
        self.cached_tool_count
            .store(parsed.len(), Ordering::Relaxed);

        let mut write = self.registry.write().await;
        *write = Some(CachedRegistry {
            registry: parsed.clone(),
            spec_source,
        });

        let mut last_refresh = self.last_refresh_attempt.lock().await;
        *last_refresh = Some(Instant::now());

        Ok((parsed, spec_source))
    }

    /// Ensure the registry is loaded, refreshing if necessary.
    pub async fn ensure_registry(&self) -> Result<Arc<DynamicRegistry>, ErrorData> {
        self.ensure_registry_with_source()
            .await
            .map(|(registry, _)| registry)
    }

    async fn should_attempt_refresh(&self) -> bool {
        if self.config.refresh_interval.is_zero() {
            return true;
        }

        let mut guard = self.last_refresh_attempt.lock().await;
        let now = Instant::now();

        match *guard {
            Some(last) if now.duration_since(last) < self.config.refresh_interval => false,
            _ => {
                *guard = Some(now);
                true
            }
        }
    }

    async fn try_build_registry_with_source(
        &self,
    ) -> Result<(Arc<DynamicRegistry>, SpecSource), String> {
        let (spec, spec_source) = self.load_spec().await?;
        let parsed = parse_openapi_spec(&spec, &HashSet::new(), &HashSet::new())?;
        Ok((Arc::new(parsed), spec_source))
    }

    #[cfg(test)]
    async fn try_build_registry(&self) -> Result<Arc<DynamicRegistry>, String> {
        self.try_build_registry_with_source()
            .await
            .map(|(registry, _)| registry)
    }

    async fn load_spec(&self) -> Result<(serde_json::Value, SpecSource), String> {
        if let Some(source) = &self.config.spec_source {
            let spec = load_spec_from_source(&self.http_client, source).await?;
            return Ok((spec, SpecSource::Configured));
        }

        let remote = format!(
            "{}{}",
            self.config.base_url.trim_end_matches('/'),
            OPENAPI_DEFAULT_PATH
        );
        match load_spec_from_source(&self.http_client, &remote).await {
            Ok(v) => Ok((v, SpecSource::Live)),
            Err(remote_err) => {
                let fallback = default_local_spec_path();
                load_fallback_spec(bundled_spec_str(), &fallback, &remote_err).await
            }
        }
    }
}

#[cfg(has_bundled_openapi_spec)]
fn bundled_spec_str() -> Option<&'static str> {
    Some(include_str!(concat!(
        env!("OUT_DIR"),
        "/intervals_icu_api.json"
    )))
}

#[cfg(not(has_bundled_openapi_spec))]
fn bundled_spec_str() -> Option<&'static str> {
    None
}

async fn load_fallback_spec(
    bundled: Option<&str>,
    local_path: &std::path::Path,
    remote_err: &str,
) -> Result<(serde_json::Value, SpecSource), String> {
    if let Some(raw) = bundled {
        match serde_json::from_str(raw) {
            Ok(spec) => return Ok((spec, SpecSource::BundledFallback)),
            Err(err) => {
                tracing::warn!(error = %err, "bundled OpenAPI fallback failed to parse; trying local fallback");
            }
        }
    }

    match tokio::fs::read_to_string(local_path).await {
        Ok(content) => serde_json::from_str(&content)
            .map(|spec| (spec, SpecSource::LocalFallback))
            .map_err(|e| format!("remote error: {remote_err}; fallback parse error: {e}")),
        Err(local_err) => Err(format!(
            "remote error: {remote_err}; local fallback error ({}): {local_err}",
            local_path.display()
        )),
    }
}

fn default_local_spec_path() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest
        .parent()
        .and_then(|p| p.parent())
        .map(ToOwned::to_owned)
        .unwrap_or(manifest);
    workspace_root.join("docs").join("intervals_icu_api.json")
}

async fn load_spec_from_source(
    http: &reqwest::Client,
    source: &str,
) -> Result<serde_json::Value, String> {
    if source.starts_with("http://") || source.starts_with("https://") {
        let resp = http
            .get(source)
            .timeout(Duration::from_secs(OPENAPI_FETCH_TIMEOUT_SECS))
            .send()
            .await
            .map_err(|e| format!("request error: {e}"))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("unexpected status {status} from {source}"));
        }
        let value = resp
            .json::<serde_json::Value>()
            .await
            .map_err(|e| format!("json decode error: {e}"))?;
        return Ok(value);
    }

    let content = tokio::fs::read_to_string(source)
        .await
        .map_err(|e| format!("read error: {e}"))?;
    serde_json::from_str(&content).map_err(|e| format!("json parse error: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{DYNAMIC_RUNTIME_ENV_VARS, EnvVarGuard};
    use std::sync::atomic::Ordering;
    use uuid::Uuid;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn minimal_openapi_spec() -> serde_json::Value {
        serde_json::json!({
            "openapi": "3.0.0",
            "info": {
                "title": "Test API",
                "version": "1.0.0"
            },
            "paths": {
                "/api/v1/athlete/{id}/activities": {
                    "get": {
                        "operationId": "getActivities",
                        "summary": "List athlete activities",
                        "parameters": [
                            {
                                "name": "id",
                                "in": "path",
                                "required": true,
                                "schema": { "type": "string" }
                            }
                        ],
                        "responses": {
                            "200": {
                                "description": "Success"
                            }
                        }
                    }
                }
            }
        })
    }

    async fn write_temp_openapi_spec() -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("dynamic_runtime_spec_{}.json", Uuid::new_v4()));
        let body = serde_json::to_vec(&minimal_openapi_spec()).expect("test spec should serialize");
        tokio::fs::write(&path, body)
            .await
            .expect("test spec should be written");
        path
    }

    #[tokio::test]
    async fn dynamic_and_typed_5xx_share_circuit_breaker() {
        use intervals_icu_client::{
            IntervalsClient,
            http_client::{IntervalsTransport, ReqwestIntervalsClient},
        };
        use secrecy::SecretString;

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let transport = IntervalsTransport::new().unwrap();
        let typed = ReqwestIntervalsClient::with_transport(
            &server.uri(),
            "i1",
            SecretString::new("key".into()),
            &transport,
        );
        let runtime = DynamicRuntime::new(
            DynamicRuntimeConfig::builder()
                .base_url(server.uri())
                .build(),
        )
        .with_typed_client(typed.clone());
        let credentials = crate::auth::DecryptedCredentials {
            athlete_id: "i1".into(),
            api_key: SecretString::new("key".into()),
        };
        let registry =
            parse_openapi_spec(&minimal_openapi_spec(), &HashSet::new(), &HashSet::new()).unwrap();
        let operation = registry.operation("getActivities").unwrap();
        for _ in 0..4 {
            let response = runtime
                .dispatch_for_request(&credentials, operation, None)
                .await
                .unwrap();
            assert_eq!(response.is_error, Some(true));
        }
        assert!(
            !typed
                .get_athlete_profile()
                .await
                .unwrap_err()
                .to_string()
                .contains("circuit breaker open")
        );
        let error = runtime
            .dispatch_for_request(&credentials, operation, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("circuit breaker open"), "{error}");
        assert_eq!(server.received_requests().await.unwrap().len(), 5);
    }

    #[tokio::test]
    async fn dynamic_failures_open_typed_transport_breaker() {
        use intervals_icu_client::{
            IntervalsClient,
            http_client::{IntervalsTransport, ReqwestIntervalsClient},
        };
        use secrecy::SecretString;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                drop(socket);
            }
        });
        let transport = IntervalsTransport::new().unwrap();
        let typed = ReqwestIntervalsClient::with_transport(
            &base,
            "i1",
            SecretString::new("key".into()),
            &transport,
        );
        let runtime = DynamicRuntime::new(DynamicRuntimeConfig::builder().base_url(&base).build())
            .with_typed_client(typed.clone());
        let credentials = crate::auth::DecryptedCredentials {
            athlete_id: "i1".into(),
            api_key: SecretString::new("key".into()),
        };
        let registry =
            parse_openapi_spec(&minimal_openapi_spec(), &HashSet::new(), &HashSet::new()).unwrap();
        let operation = registry.operation("getActivities").unwrap();
        for _ in 0..5 {
            assert!(
                runtime
                    .dispatch_for_request(&credentials, operation, None)
                    .await
                    .is_err()
            );
        }
        let error = typed.get_athlete_profile().await.unwrap_err().to_string();
        assert!(error.contains("circuit breaker open"), "{error}");

        let other_transport = IntervalsTransport::new().unwrap();
        let other = ReqwestIntervalsClient::with_transport(
            &base,
            "i2",
            SecretString::new("other".into()),
            &other_transport,
        );
        for _ in 0..5 {
            assert!(
                !other
                    .get_athlete_profile()
                    .await
                    .unwrap_err()
                    .to_string()
                    .contains("circuit breaker open")
            );
        }
        let other_runtime = runtime.with_typed_client(other);
        let other_credentials = crate::auth::DecryptedCredentials {
            athlete_id: "i2".into(),
            api_key: SecretString::new("other".into()),
        };
        let error = other_runtime
            .dispatch_for_request(&other_credentials, operation, None)
            .await
            .unwrap_err()
            .to_string();
        assert!(error.contains("circuit breaker open"), "{error}");
        server.abort();
    }

    #[tokio::test]
    async fn failed_cold_load_is_shared_for_fallback_and_retried_after_backoff() {
        use crate::dynamic::DynamicClientAdapter;
        use crate::test_support::mock::MockIntervalsClient;
        use intervals_icu_client::IntervalsClient;

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/spec"))
            .respond_with(ResponseTemplate::new(503).set_delay(Duration::from_millis(100)))
            .mount(&server)
            .await;
        let runtime = Arc::new(DynamicRuntime::new(
            DynamicRuntimeConfig::builder()
                .spec_source(format!("{}/spec", server.uri()))
                .build(),
        ));
        let adapter = Arc::new(DynamicClientAdapter::new(
            runtime.clone(),
            Arc::new(MockIntervalsClient::default()),
        ));
        let barrier = Arc::new(tokio::sync::Barrier::new(8));
        let mut tasks = Vec::new();
        for _ in 0..8 {
            let adapter = adapter.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                adapter.get_athlete_profile().await.unwrap()
            }));
        }
        tokio::time::timeout(Duration::from_millis(600), async {
            for task in tasks {
                assert_eq!(task.await.unwrap().name.as_deref(), Some("Test Athlete"));
            }
        })
        .await
        .expect("all requests should fall back after one upstream failure");
        assert_eq!(server.received_requests().await.unwrap().len(), 1);

        server.reset().await;
        Mock::given(method("GET"))
            .and(path("/spec"))
            .respond_with(ResponseTemplate::new(200).set_body_json(minimal_openapi_spec()))
            .mount(&server)
            .await;
        assert!(
            runtime.ensure_registry().await.is_err(),
            "failure must remain cached briefly"
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 0);
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert!(
            runtime.ensure_registry().await.is_ok(),
            "registry must retry after backoff"
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn failed_cold_load_backoff_is_isolated_by_base_url() {
        let first = MockServer::start().await;
        let second = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/docs"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({})))
            .expect(1)
            .mount(&first)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/docs"))
            .respond_with(ResponseTemplate::new(200).set_body_json(minimal_openapi_spec()))
            .expect(1)
            .mount(&second)
            .await;
        let root = DynamicRuntime::new(
            DynamicRuntimeConfig::builder()
                .base_url(first.uri())
                .build(),
        );
        let first_runtime = root.for_request(&first.uri());
        let second_runtime = root.for_request(&second.uri());
        assert!(first_runtime.ensure_registry().await.is_err());
        assert!(second_runtime.ensure_registry().await.is_ok());
        assert!(first_runtime.ensure_registry().await.is_err());
    }

    #[tokio::test]
    async fn concurrent_cold_registry_load_is_single_flight() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v1/docs"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_delay(Duration::from_millis(100))
                    .set_body_json(minimal_openapi_spec()),
            )
            .mount(&server)
            .await;
        let runtime = DynamicRuntime::new(
            DynamicRuntimeConfig::builder()
                .base_url(server.uri())
                .build(),
        );
        let barrier = Arc::new(tokio::sync::Barrier::new(12));
        let mut tasks = Vec::new();
        for _ in 0..12 {
            let runtime = runtime.clone();
            let barrier = barrier.clone();
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                runtime.ensure_registry().await.unwrap()
            }));
        }
        let mut registries = Vec::new();
        for task in tasks {
            registries.push(task.await.unwrap());
        }
        assert_eq!(
            server.received_requests().await.unwrap().len(),
            1,
            "cold registry load must be shared"
        );
        assert!(
            registries
                .iter()
                .all(|registry| Arc::ptr_eq(registry, &registries[0]))
        );
    }

    #[tokio::test]
    async fn request_runtimes_isolate_registries_for_two_base_urls() {
        let first = MockServer::start().await;
        let second = MockServer::start().await;
        let first_spec = minimal_openapi_spec();
        let mut second_spec = minimal_openapi_spec();
        second_spec["paths"]["/api/v1/athlete/{id}/activities"]["get"]["operationId"] =
            serde_json::json!("otherOperation");
        Mock::given(method("GET"))
            .and(path("/api/v1/docs"))
            .respond_with(ResponseTemplate::new(200).set_body_json(first_spec))
            .expect(1)
            .mount(&first)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v1/docs"))
            .respond_with(ResponseTemplate::new(200).set_body_json(second_spec))
            .expect(1)
            .mount(&second)
            .await;
        let root = DynamicRuntime::new(
            DynamicRuntimeConfig::builder()
                .base_url(first.uri())
                .build(),
        );
        let first_runtime = root.for_request(&first.uri());
        let second_runtime = root.for_request(&second.uri());
        let (first_registry, second_registry) = tokio::join!(
            first_runtime.ensure_registry(),
            second_runtime.ensure_registry()
        );
        let first_registry = first_registry.unwrap();
        let second_registry = second_registry.unwrap();
        assert!(first_registry.operation("getActivities").is_some());
        assert!(first_registry.operation("otherOperation").is_none());
        assert!(second_registry.operation("otherOperation").is_some());
        assert!(second_registry.operation("getActivities").is_none());
        first_runtime.ensure_registry().await.unwrap();
        second_runtime.ensure_registry().await.unwrap();
    }

    async fn start_mock_openapi_server() -> MockServer {
        let server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/api/v1/docs"))
            .respond_with(ResponseTemplate::new(200).set_body_json(minimal_openapi_spec()))
            .mount(&server)
            .await;

        server
    }

    // ========================================================================
    // DynamicRuntimeConfig Tests
    // ========================================================================

    #[test]
    fn test_config_from_env_defaults() {
        let _env_guard = EnvVarGuard::acquire_blocking(DYNAMIC_RUNTIME_ENV_VARS);

        // Clear env vars to get defaults
        unsafe {
            std::env::remove_var("INTERVALS_ICU_BASE_URL");
            std::env::remove_var("INTERVALS_ICU_ATHLETE_ID");
            std::env::remove_var("INTERVALS_ICU_API_KEY");
            std::env::remove_var("INTERVALS_ICU_OPENAPI_SPEC");
            std::env::remove_var("INTERVALS_ICU_SPEC_REFRESH_SECS");
        }

        let config = DynamicRuntimeConfig::from_env();
        assert_eq!(config.base_url, "https://intervals.icu");
        assert_eq!(config.athlete_id, "");
        assert_eq!(config.api_key, "");
        assert_eq!(config.refresh_interval, Duration::from_mins(5));
    }

    #[test]
    fn test_config_builder() {
        let config = DynamicRuntimeConfig::builder()
            .base_url("https://test.example.com")
            .athlete_id("12345")
            .api_key("test-key")
            .refresh_interval(Duration::from_mins(10))
            .build();

        assert_eq!(config.base_url, "https://test.example.com");
        assert_eq!(config.athlete_id, "12345");
        assert_eq!(config.api_key, "test-key");
        assert_eq!(config.refresh_interval, Duration::from_mins(10));
    }

    #[test]
    fn test_config_builder_defaults() {
        let config = DynamicRuntimeConfig::builder().build();
        assert_eq!(config.base_url, "https://intervals.icu");
    }

    #[test]
    fn test_config_builder_fluent() {
        let config = DynamicRuntimeConfig::builder()
            .base_url("https://a.com")
            .athlete_id("1")
            .api_key("key")
            .spec_source("https://spec.com")
            .refresh_interval(Duration::from_secs(100))
            .build();

        assert_eq!(config.base_url, "https://a.com");
        assert_eq!(config.athlete_id, "1");
        assert_eq!(config.api_key, "key");
        assert_eq!(config.spec_source, Some("https://spec.com".to_string()));
        assert_eq!(config.refresh_interval, Duration::from_secs(100));
    }

    // ========================================================================
    // DynamicRuntime Tests
    // ========================================================================

    #[test]
    fn test_runtime_new() {
        let config = DynamicRuntimeConfig::builder()
            .base_url("https://test.com")
            .athlete_id("123")
            .api_key("key")
            .build();

        let runtime = DynamicRuntime::new(config);
        assert_eq!(runtime.base_url(), "https://test.com");
        assert_eq!(runtime.athlete_id(), "123");
        assert_eq!(runtime.api_key(), "key");
        assert_eq!(runtime.cached_tool_count(), 0);
    }

    #[test]
    fn test_runtime_from_env() {
        let _env_guard = EnvVarGuard::acquire_blocking(DYNAMIC_RUNTIME_ENV_VARS);

        // Clear env vars first
        unsafe {
            std::env::remove_var("INTERVALS_ICU_BASE_URL");
            std::env::remove_var("INTERVALS_ICU_ATHLETE_ID");
            std::env::remove_var("INTERVALS_ICU_API_KEY");
        }

        let runtime = DynamicRuntime::from_env();
        assert_eq!(runtime.base_url(), "https://intervals.icu");
    }

    #[test]
    fn test_runtime_cached_tool_count() {
        let config = DynamicRuntimeConfig::builder().build();
        let runtime = DynamicRuntime::new(config);

        assert_eq!(runtime.cached_tool_count(), 0);

        // Manually update count for testing
        runtime.cached_tool_count.store(5, Ordering::Relaxed);
        assert_eq!(runtime.cached_tool_count(), 5);
    }

    #[tokio::test]
    async fn test_runtime_ensure_registry_empty() {
        // A missing explicit spec source should fail without using remote fallback logic.
        let config = DynamicRuntimeConfig::builder()
            .spec_source("/nonexistent/path/spec.json")
            .build();

        let runtime = DynamicRuntime::new(config);

        let result = runtime.ensure_registry().await;
        let error = result.expect_err("missing explicit spec source should fail");
        assert!(
            error.message.contains("failed to build OpenAPI registry"),
            "unexpected error message: {}",
            error.message
        );
        assert!(
            error.message.contains("read error"),
            "unexpected error message: {}",
            error.message
        );
    }

    #[tokio::test]
    async fn test_runtime_try_build_registry_from_remote_spec_source() {
        let mock_server = start_mock_openapi_server().await;
        let config = DynamicRuntimeConfig::builder()
            .spec_source(format!("{}/api/v1/docs", mock_server.uri()))
            .build();

        let runtime = DynamicRuntime::new(config);

        let result = runtime.try_build_registry().await;
        let registry = result.expect("mock remote spec should build a registry");
        assert!(
            !registry.is_empty(),
            "registry should contain dynamic operations"
        );
    }

    // ========================================================================
    // Helper Function Tests
    // ========================================================================

    #[test]
    fn test_default_local_spec_path() {
        let path = default_local_spec_path();

        // Should end with docs/intervals_icu_api.json
        assert!(path.ends_with("docs/intervals_icu_api.json"));
    }

    #[test]
    fn test_default_local_spec_path_structure() {
        let path = default_local_spec_path();

        // Should contain the workspace structure
        let path_str = path.to_string_lossy();
        assert!(path_str.contains("intervals_icu_api.json"));
    }

    #[tokio::test]
    async fn test_load_spec_from_source_invalid_url() {
        let http = reqwest::Client::new();

        // Invalid URL should fail
        let result = load_spec_from_source(&http, "https://invalid.nonexistent.domain.test").await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_load_spec_from_source_file_not_found() {
        let http = reqwest::Client::new();

        // File that doesn't exist
        let result = load_spec_from_source(&http, "/nonexistent/path/spec.json").await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("read error"));
    }

    #[tokio::test]
    async fn test_load_spec_from_source_local_file() {
        let http = reqwest::Client::new();
        let spec_source = write_temp_openapi_spec().await;

        let result = load_spec_from_source(&http, &spec_source.to_string_lossy()).await;
        let spec = result.expect("temporary local OpenAPI spec should load");

        let openapi_version = spec
            .get("openapi")
            .and_then(serde_json::Value::as_str)
            .expect("spec should declare an OpenAPI version");
        assert!(
            openapi_version.starts_with("3.0."),
            "unexpected OpenAPI version: {openapi_version}"
        );
        assert!(
            spec.get("paths")
                .and_then(serde_json::Value::as_object)
                .is_some_and(|paths| !paths.is_empty()),
            "spec should contain at least one path"
        );

        let _ = tokio::fs::remove_file(&spec_source).await;
    }

    #[tokio::test]
    async fn test_load_spec_from_source_remote_url() {
        let http = reqwest::Client::new();
        let mock_server = start_mock_openapi_server().await;

        let result =
            load_spec_from_source(&http, &format!("{}/api/v1/docs", mock_server.uri())).await;
        let spec = result.expect("mock remote OpenAPI spec should load");

        let openapi_version = spec
            .get("openapi")
            .and_then(serde_json::Value::as_str)
            .expect("spec should declare an OpenAPI version");
        assert!(
            openapi_version.starts_with("3.0."),
            "unexpected OpenAPI version: {openapi_version}"
        );
        assert!(
            spec.get("paths")
                .and_then(serde_json::Value::as_object)
                .is_some_and(|paths| !paths.is_empty()),
            "spec should contain at least one path"
        );
    }

    #[test]
    fn test_config_refresh_interval_zero() {
        let config = DynamicRuntimeConfig::builder()
            .refresh_interval(Duration::from_secs(0))
            .build();

        assert_eq!(config.refresh_interval, Duration::from_secs(0));
    }

    #[test]
    fn test_config_with_spec_source() {
        let config = DynamicRuntimeConfig::builder()
            .spec_source("https://example.com/spec.json")
            .build();

        assert_eq!(
            config.spec_source,
            Some("https://example.com/spec.json".to_string())
        );
    }

    #[test]
    fn test_config_clone() {
        let config = DynamicRuntimeConfig::builder()
            .base_url("https://test.com")
            .athlete_id("123")
            .api_key("key")
            .build();

        let cloned = config.clone();
        assert_eq!(cloned.base_url, config.base_url);
        assert_eq!(cloned.athlete_id, config.athlete_id);
        assert_eq!(cloned.api_key, config.api_key);
    }

    #[test]
    fn test_runtime_clone() {
        let config = DynamicRuntimeConfig::builder()
            .base_url("https://test.com")
            .build();

        let runtime = DynamicRuntime::new(config);
        let cloned = runtime.clone();

        assert_eq!(cloned.base_url(), runtime.base_url());
        assert_eq!(cloned.athlete_id(), runtime.athlete_id());
    }

    #[tokio::test]
    async fn test_runtime_registry_initial_state() {
        let config = DynamicRuntimeConfig::builder().build();
        let runtime = DynamicRuntime::new(config);

        // Initial state should have no registry
        let registry_guard = runtime.registry.read().await;
        assert!(registry_guard.is_none());
    }

    #[tokio::test]
    async fn test_runtime_last_refresh_initial_state() {
        let config = DynamicRuntimeConfig::builder().build();
        let runtime = DynamicRuntime::new(config);

        // Initial state should have no last refresh
        let refresh_guard = runtime.last_refresh_attempt.lock().await;
        assert!(refresh_guard.is_none());
    }

    #[test]
    fn test_constants() {
        assert_eq!(OPENAPI_DEFAULT_PATH, "/api/v1/docs");
        assert_eq!(OPENAPI_FETCH_TIMEOUT_SECS, 10);
    }

    // ========================================================================
    // from_env with all env vars
    // ========================================================================

    #[test]
    fn test_config_from_env_all_vars() {
        let _guard = EnvVarGuard::acquire_blocking(DYNAMIC_RUNTIME_ENV_VARS);

        unsafe {
            std::env::set_var("INTERVALS_ICU_BASE_URL", "https://custom.example.com");
            std::env::set_var("INTERVALS_ICU_ATHLETE_ID", "athlete-42");
            std::env::set_var("INTERVALS_ICU_API_KEY", "secret-key");
            std::env::set_var(
                "INTERVALS_ICU_OPENAPI_SPEC",
                "https://spec.example.com/openapi.json",
            );
            std::env::set_var("INTERVALS_ICU_SPEC_REFRESH_SECS", "120");
        }

        let config = DynamicRuntimeConfig::from_env();
        assert_eq!(config.base_url, "https://custom.example.com");
        assert_eq!(config.athlete_id, "athlete-42");
        assert_eq!(config.api_key, "secret-key");
        assert_eq!(
            config.spec_source,
            Some("https://spec.example.com/openapi.json".to_string())
        );
        assert_eq!(config.refresh_interval, Duration::from_mins(2));
    }

    #[test]
    fn test_config_from_env_invalid_refresh_secs() {
        let _guard = EnvVarGuard::acquire_blocking(DYNAMIC_RUNTIME_ENV_VARS);

        unsafe {
            std::env::set_var("INTERVALS_ICU_SPEC_REFRESH_SECS", "not-a-number");
        }

        let config = DynamicRuntimeConfig::from_env();
        assert_eq!(config.refresh_interval, Duration::from_mins(5));
    }

    // ========================================================================
    // ensure_registry — cache miss, default remote path (no spec_source)
    // ========================================================================

    #[tokio::test]
    async fn test_ensure_registry_cache_miss_remote_success() {
        let mock_server = start_mock_openapi_server().await;
        let config = DynamicRuntimeConfig::builder()
            .base_url(mock_server.uri().trim_end_matches('/').to_string())
            .build();

        let runtime = DynamicRuntime::new(config);

        let registry = runtime
            .ensure_registry()
            .await
            .expect("remote spec through base_url should succeed");
        assert!(!registry.is_empty());
    }

    // ========================================================================
    // ensure_registry — cache hit, no refresh needed
    // ========================================================================

    #[tokio::test]
    async fn test_ensure_registry_cache_hit_no_refresh() {
        let mock_server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/api/v1/docs"))
            .respond_with(ResponseTemplate::new(200).set_body_json(minimal_openapi_spec()))
            .expect(1)
            .mount(&mock_server)
            .await;

        let config = DynamicRuntimeConfig::builder()
            .spec_source(format!("{}/api/v1/docs", mock_server.uri()))
            .refresh_interval(Duration::from_hours(1))
            .build();
        let runtime = DynamicRuntime::new(config);

        let first = runtime
            .ensure_registry()
            .await
            .expect("first call should succeed");

        let second = runtime
            .ensure_registry()
            .await
            .expect("second call should succeed");
        assert!(!second.is_empty());
        assert!(Arc::ptr_eq(&first, &second));
    }

    // ========================================================================
    // ensure_registry — cache hit + refresh succeeds (file-based)
    // ========================================================================

    #[tokio::test]
    async fn test_ensure_registry_cache_hit_refresh_success() {
        // Use zero refresh interval to force refresh without manually aging timestamp
        let spec_path = write_temp_openapi_spec().await;
        let config = DynamicRuntimeConfig::builder()
            .spec_source(spec_path.to_string_lossy())
            .refresh_interval(Duration::from_secs(0))
            .build();
        let runtime = DynamicRuntime::new(config);

        let first = runtime
            .ensure_registry()
            .await
            .expect("first call should succeed");

        let second = runtime
            .ensure_registry()
            .await
            .expect("second call should succeed");
        assert!(!second.is_empty());
        assert!(
            !Arc::ptr_eq(&first, &second),
            "refresh should allocate a new Arc"
        );

        tokio::fs::remove_file(&spec_path)
            .await
            .expect("should clean up temp spec file");
    }

    // ========================================================================
    // ensure_registry — cache hit + refresh fails, falls back to cached
    // ========================================================================

    #[tokio::test]
    async fn test_ensure_registry_cache_hit_refresh_fails_fallback() {
        let spec_path = write_temp_openapi_spec().await;
        let config = DynamicRuntimeConfig::builder()
            .spec_source(spec_path.to_string_lossy())
            .refresh_interval(Duration::from_secs(1))
            .build();
        let runtime = DynamicRuntime::new(config);

        let first = runtime
            .ensure_registry()
            .await
            .expect("first call should succeed");
        assert!(!first.is_empty());

        tokio::fs::remove_file(&spec_path)
            .await
            .expect("should remove temp spec file");

        {
            let mut guard = runtime.last_refresh_attempt.lock().await;
            *guard = Some(Instant::now() - Duration::from_hours(1));
        }

        let second = runtime
            .ensure_registry()
            .await
            .expect("should fall back to cached registry");
        assert!(!second.is_empty());
        assert!(Arc::ptr_eq(&first, &second));
    }

    // ========================================================================
    // load_spec_from_source — HTTP error status
    // ========================================================================

    #[tokio::test]
    async fn test_load_spec_from_source_http_error_status() {
        let mock_server = MockServer::start().await;

        Mock::given(method("GET"))
            .and(path("/api/v1/docs"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&mock_server)
            .await;

        let http = reqwest::Client::new();
        let result =
            load_spec_from_source(&http, &format!("{}/api/v1/docs", mock_server.uri())).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("unexpected status"));
    }

    // ========================================================================
    // load_spec_from_source — local file parse error
    // ========================================================================

    #[tokio::test]
    async fn test_load_spec_from_source_file_parse_error() {
        let http = reqwest::Client::new();
        let path = std::env::temp_dir().join(format!("invalid_spec_{}.json", Uuid::new_v4()));
        tokio::fs::write(&path, b"not valid json")
            .await
            .expect("should write invalid json");

        let result = load_spec_from_source(&http, &path.to_string_lossy()).await;
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("json parse error"));

        let _ = tokio::fs::remove_file(&path).await;
    }

    // ========================================================================
    // should_attempt_refresh — direct tests
    // ========================================================================

    #[tokio::test]
    async fn test_should_attempt_refresh_zero_interval() {
        let config = DynamicRuntimeConfig::builder()
            .refresh_interval(Duration::from_secs(0))
            .build();
        let runtime = DynamicRuntime::new(config);

        assert!(runtime.should_attempt_refresh().await);
        assert!(runtime.should_attempt_refresh().await);
    }

    #[tokio::test]
    async fn test_should_attempt_refresh_recent_refresh() {
        let config = DynamicRuntimeConfig::builder()
            .refresh_interval(Duration::from_mins(5))
            .build();
        let runtime = DynamicRuntime::new(config);

        {
            let mut guard = runtime.last_refresh_attempt.lock().await;
            *guard = Some(Instant::now());
        }

        assert!(!runtime.should_attempt_refresh().await);
    }

    #[tokio::test]
    async fn test_should_attempt_refresh_no_prior() {
        let config = DynamicRuntimeConfig::builder()
            .refresh_interval(Duration::from_mins(5))
            .build();
        let runtime = DynamicRuntime::new(config);

        assert!(runtime.should_attempt_refresh().await);
    }

    #[tokio::test]
    async fn test_should_attempt_refresh_update_on_old_timestamp() {
        let config = DynamicRuntimeConfig::builder()
            .refresh_interval(Duration::from_secs(1))
            .build();
        let runtime = DynamicRuntime::new(config);

        {
            let mut guard = runtime.last_refresh_attempt.lock().await;
            *guard = Some(Instant::now() - Duration::from_hours(1));
        }

        assert!(runtime.should_attempt_refresh().await);

        let guard = runtime.last_refresh_attempt.lock().await;
        assert!(guard.is_some());
    }

    // ========================================================================
    // ensure_registry — cached tool count updated on refresh
    // ========================================================================

    #[tokio::test]
    async fn test_ensure_registry_cached_tool_count_updated() {
        let mock_server = start_mock_openapi_server().await;
        let config = DynamicRuntimeConfig::builder()
            .spec_source(format!("{}/api/v1/docs", mock_server.uri()))
            .build();
        let runtime = DynamicRuntime::new(config);

        assert_eq!(runtime.cached_tool_count(), 0);

        let _registry = runtime.ensure_registry().await.unwrap();
        assert!(runtime.cached_tool_count() > 0);
        assert!(runtime.cached_tool_count.load(Ordering::Relaxed) > 0);
    }

    #[tokio::test]
    async fn test_runtime_tracks_spec_source_configured_and_live() {
        use crate::dynamic::SpecSource;

        let spec_path = write_temp_openapi_spec().await;
        let configured_runtime = DynamicRuntime::new(
            DynamicRuntimeConfig::builder()
                .spec_source(spec_path.to_string_lossy())
                .build(),
        );
        let (_, configured_source) = configured_runtime
            .ensure_registry_with_source()
            .await
            .unwrap();
        assert_eq!(configured_source, SpecSource::Configured);
        assert_eq!(
            configured_runtime.spec_source().await,
            Some(SpecSource::Configured)
        );
        let _ = tokio::fs::remove_file(&spec_path).await;

        let mock_server = start_mock_openapi_server().await;
        let live_runtime = DynamicRuntime::new(
            DynamicRuntimeConfig::builder()
                .base_url(mock_server.uri())
                .build(),
        );
        let (_, live_source) = live_runtime.ensure_registry_with_source().await.unwrap();
        assert_eq!(live_source, SpecSource::Live);
        assert_eq!(live_runtime.spec_source().await, Some(SpecSource::Live));
    }

    #[tokio::test]
    async fn test_fallback_spec_prefers_bundled_before_local_and_reports_source() {
        use crate::dynamic::SpecSource;

        let local_path = write_temp_openapi_spec().await;
        let bundled_json = serde_json::to_string(&minimal_openapi_spec()).unwrap();

        let (bundled_spec, bundled_src) =
            load_fallback_spec(Some(&bundled_json), &local_path, "timeout")
                .await
                .unwrap();
        assert_eq!(bundled_src, SpecSource::BundledFallback);
        assert!(bundled_spec.get("paths").is_some());

        let (local_spec, local_src) = load_fallback_spec(None, &local_path, "timeout")
            .await
            .unwrap();
        assert_eq!(local_src, SpecSource::LocalFallback);
        assert!(local_spec.get("paths").is_some());

        let _ = tokio::fs::remove_file(&local_path).await;

        let missing_err = load_fallback_spec(None, &local_path, "timeout")
            .await
            .unwrap_err();
        assert!(missing_err.contains("remote error: timeout"));
        assert!(missing_err.contains("local fallback error"));
    }
}
