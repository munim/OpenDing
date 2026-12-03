//! Top-level Axum 0.8 server assembly (`AppState`, `build_app`), middleware layers,
//! auth-to-sharing bridge with `ScopeRevoked` fan-out, and optional SPA static serving.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use axum::body::{Body, to_bytes};
use axum::extract::{FromRef, Request, State};
use axum::http::header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderName};
use axum::http::{HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use tower::ServiceExt;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::request_id::{
    MakeRequestId, PropagateRequestIdLayer, RequestId, SetRequestIdLayer,
};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;
use uuid::Uuid;

use crate::admin_cli::AdminInviteStore;
use crate::api::{
    ApiRateLimitConfig, ApiRateLimiter, ApiState, IDEMPOTENCY_KEY_HEADER, X_RATELIMIT_LIMIT,
    X_RATELIMIT_REMAINING, X_RATELIMIT_RESET, api_rate_limit_middleware, api_router,
};
use crate::auth::extractor::resolve_auth_context;
use crate::auth::passkey::normalize_origin;
use crate::auth::{
    ApiErrorBody, AuthConfig, AuthState, Error as AuthError, Scope, auth_router, tokens_router,
};
use crate::calendar_sync::{CalendarSyncService, calendar_sync_router};
use crate::config::{DatabaseBackend, ServerConfig};
use crate::db::Repository;
use crate::email_ingest::{EmailIngestState, email_ingest_router};
use crate::import_export::import_export_router;
use crate::mcp::mcp_router;
pub use crate::observability::HealthResponse;
use crate::observability::{
    MetricsConfig, ObservabilityState, http_metrics_middleware, probes_router,
    redact_sensitive_text,
};
use crate::realtime::{RealtimeHub, realtime_router};
use crate::reminders::{ReminderService, reminders_router};
use crate::sharing::{
    CreateInviteResult, RemoveMemberResponse, ShareGrantResponse, SharingActor, SharingService,
    sharing_router,
};
use crate::sync::{SyncService, sync_router};
use crate::webhooks::{WebhookConfig, WebhookService, webhooks_router};

/// Canonical `X-Request-Id` header name.
pub const X_REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");

/// Environment variable pointing to an optional prebuilt web UI directory for static/SPA serving.
pub const STATIC_DIR_ENV: &str = "OPENDING_STATIC_DIR";

/// Maximum body size buffered when inspecting `DELETE /api/v1/shares/...` revocation responses.
const MAX_REVOCATION_BODY_BYTES: usize = 1024 * 1024;

/// Unified application state shared across all HTTP, WebSocket, and SSE handlers.
#[derive(Debug, Clone)]
pub struct AppState {
    /// Server runtime configuration.
    pub config: ServerConfig,
    /// Unified SQLite/PostgreSQL storage repository.
    pub repo: Arc<dyn Repository>,
    /// Authentication subsystem state.
    pub auth: AuthState,
    /// Container sharing and RBAC service.
    pub sharing: Arc<SharingService<dyn Repository>>,
    /// Authoritative sync engine service.
    pub sync: Arc<SyncService>,
    /// Scoped WebSocket/SSE pub/sub fan-out hub.
    pub realtime: RealtimeHub,
    /// Email-to-Inbox ingestion subsystem state (crypto, dedup, settings).
    pub email_ingest: EmailIngestState,
    /// Authoritative reminder scheduler and multi-channel push dispatcher.
    pub reminders: Arc<ReminderService>,
    /// Read-only external ICS/CalDAV sync and secret outbound `.ics` feed service.
    pub calendar_sync: Arc<CalendarSyncService>,
    /// Outbound event webhooks engine and persistent retry queue.
    pub webhooks: Arc<WebhookService>,
    /// Public REST API rate limiter, idempotency cache, and docs settings.
    pub api: ApiState,
    /// Observability state (uptime, Prometheus metrics registry, `/metrics` access config).
    pub observability: ObservabilityState,
    /// Optional static frontend asset directory (`OPENDING_STATIC_DIR`).
    pub static_dir: Option<PathBuf>,
}

impl AppState {
    /// Constructs a new [`AppState`] with explicit [`AuthConfig`] and [`RealtimeHub`].
    pub fn new(
        config: ServerConfig,
        repo: Arc<dyn Repository>,
        auth_config: AuthConfig,
        realtime: RealtimeHub,
    ) -> Result<Self, AuthError> {
        let webhook_config = WebhookConfig::from_server_config(&config);
        Self::new_with_webhook_config(config, repo, auth_config, realtime, webhook_config)
    }

    /// Constructs a new [`AppState`] with an explicit [`WebhookConfig`] (useful in tests).
    pub fn new_with_webhook_config(
        config: ServerConfig,
        repo: Arc<dyn Repository>,
        auth_config: AuthConfig,
        realtime: RealtimeHub,
        webhook_config: WebhookConfig,
    ) -> Result<Self, AuthError> {
        let observability = ObservabilityState::default();
        let configured_db_conns = match config.database_backend {
            DatabaseBackend::Sqlite => {
                i64::from(config.sqlite_reader_connections.saturating_add(1))
            }
            DatabaseBackend::Postgres => i64::from(config.postgres_max_connections),
        };
        observability
            .metrics
            .set_db_pool_connections(configured_db_conns);
        let metrics = Arc::new(observability.metrics.clone());

        realtime.attach_metrics(Arc::clone(&metrics));

        let signup_invites = AdminInviteStore::from_server_config(&config);
        let auth =
            AuthState::new(Arc::clone(&repo), auth_config)?.with_signup_invites(signup_invites);
        let sharing = Arc::new(SharingService::new(Arc::clone(&repo)));
        let webhooks = Arc::new(
            WebhookService::new(Arc::clone(&repo), webhook_config)
                .with_metrics(Arc::clone(&metrics)),
        );
        let sync =
            Arc::new(
                SyncService::new(Arc::clone(&repo), Arc::clone(&sharing), realtime.clone())
                    .with_post_commit_hook(
                        Arc::clone(&webhooks) as Arc<dyn crate::sync::PostCommitHook>
                    )
                    .with_metrics(Arc::clone(&metrics)),
            );
        let email_ingest = EmailIngestState::from_server_config(&config);
        let reminders = Arc::new(
            ReminderService::from_server_config(
                &config,
                Arc::clone(&repo),
                Arc::clone(&sync),
                realtime.clone(),
            )
            .with_metrics(Arc::clone(&metrics)),
        );
        let calendar_sync = Arc::new(CalendarSyncService::from_server_config(
            &config,
            Arc::clone(&repo),
        ));
        Ok(Self {
            config,
            repo,
            auth,
            sharing,
            sync,
            realtime,
            email_ingest,
            reminders,
            calendar_sync,
            webhooks,
            api: ApiState::default(),
            observability,
            static_dir: None,
        })
    }

    /// Constructs a new [`AppState`] deriving [`AuthConfig`] from [`ServerConfig`] and using
    /// default [`RealtimeHub`] settings.
    pub fn from_config_and_repo(
        config: ServerConfig,
        repo: Arc<dyn Repository>,
    ) -> Result<Self, AuthError> {
        let auth_config = AuthConfig::from_server_config(&config);
        Self::new(config, repo, auth_config, RealtimeHub::default())
    }

    /// Configures an optional static asset directory for SPA serving.
    #[must_use]
    pub fn with_static_dir(mut self, dir: Option<PathBuf>) -> Self {
        self.static_dir = dir;
        self
    }

    /// Overrides the [`EmailIngestState`] (useful for deterministic encryption/dedup tests).
    #[must_use]
    pub fn with_email_ingest(mut self, email_ingest: EmailIngestState) -> Self {
        self.email_ingest = email_ingest;
        self
    }

    /// Overrides the REST API rate limiter configuration.
    #[must_use]
    pub fn with_api_rate_limit(mut self, rate_limit: ApiRateLimitConfig) -> Self {
        self.api.rate_limiter = ApiRateLimiter::new(rate_limit);
        self
    }

    /// Toggles `GET /api/v1/docs` HTML documentation serving.
    #[must_use]
    pub fn with_api_docs_enabled(mut self, enabled: bool) -> Self {
        self.api.enable_docs = enabled;
        self
    }

    /// Overrides the `/metrics` access-control configuration.
    #[must_use]
    pub fn with_metrics_config(mut self, metrics_config: MetricsConfig) -> Self {
        self.observability.metrics_config = metrics_config;
        self
    }

    /// Overrides the [`ObservabilityState`] (useful in tests and custom server wiring).
    #[must_use]
    pub fn with_observability(mut self, observability: ObservabilityState) -> Self {
        self.observability = observability;
        self
    }

    /// Overrides the durable [`AdminInviteStore`] used by `/api/v1/auth/register`.
    #[must_use]
    pub fn with_signup_invites(mut self, store: AdminInviteStore) -> Self {
        self.auth.signup_invites = Some(store);
        self
    }
}

impl FromRef<AppState> for AuthState {
    fn from_ref(input: &AppState) -> Self {
        input.auth.clone()
    }
}

impl FromRef<AppState> for Arc<SyncService> {
    fn from_ref(input: &AppState) -> Self {
        Arc::clone(&input.sync)
    }
}

impl FromRef<AppState> for RealtimeHub {
    fn from_ref(input: &AppState) -> Self {
        input.realtime.clone()
    }
}

impl FromRef<AppState> for Arc<SharingService<dyn Repository>> {
    fn from_ref(input: &AppState) -> Self {
        Arc::clone(&input.sharing)
    }
}

impl FromRef<AppState> for Arc<ReminderService> {
    fn from_ref(input: &AppState) -> Self {
        Arc::clone(&input.reminders)
    }
}

impl FromRef<AppState> for Arc<CalendarSyncService> {
    fn from_ref(input: &AppState) -> Self {
        Arc::clone(&input.calendar_sync)
    }
}

impl FromRef<AppState> for Arc<WebhookService> {
    fn from_ref(input: &AppState) -> Self {
        Arc::clone(&input.webhooks)
    }
}

impl FromRef<AppState> for ObservabilityState {
    fn from_ref(input: &AppState) -> Self {
        input.observability.clone()
    }
}

impl FromRef<AppState> for Arc<dyn Repository> {
    fn from_ref(input: &AppState) -> Self {
        Arc::clone(&input.repo)
    }
}

/// Generates time-ordered UUIDv7 request IDs for the `X-Request-Id` header.
#[derive(Debug, Clone, Copy, Default)]
struct UuidV7RequestId;

impl MakeRequestId for UuidV7RequestId {
    fn make_request_id<B>(&mut self, _request: &axum::http::Request<B>) -> Option<RequestId> {
        let value = HeaderValue::from_str(&Uuid::now_v7().to_string()).ok()?;
        Some(RequestId::new(value))
    }
}

/// Assembles the complete Axum 0.8 HTTP + WebSocket + SSE [`Router`].
pub fn build_app(state: AppState) -> Router {
    let auth_routes = auth_router()
        .merge(tokens_router())
        .with_state(state.auth.clone());

    let sharing_routes = sharing_router(Arc::clone(&state.sharing)).layer(
        middleware::from_fn_with_state(state.clone(), sharing_auth_and_revocation_middleware),
    );

    let sync_routes = sync_router::<AppState>().with_state(state.clone());
    let realtime_routes = realtime_router::<AppState>().with_state(state.clone());
    let mcp_routes = mcp_router().with_state(state.clone());
    let email_routes = email_ingest_router().with_state(state.clone());
    let reminders_routes = reminders_router::<AppState>().with_state(state.clone());
    let calendar_routes = calendar_sync_router::<AppState>().with_state(state.clone());
    let rest_api_routes =
        api_router()
            .with_state(state.clone())
            .layer(middleware::from_fn_with_state(
                state.clone(),
                api_rate_limit_middleware,
            ));
    let import_export_routes = import_export_router::<AppState>().with_state(state.clone());
    let webhook_routes = webhooks_router::<AppState>().with_state(state.clone());

    let probes_routes = probes_router::<AppState>().with_state(state.clone());

    let mut router = Router::new()
        .merge(probes_routes)
        .merge(auth_routes)
        .merge(sharing_routes)
        .merge(sync_routes)
        .merge(realtime_routes)
        .merge(mcp_routes)
        .merge(email_routes)
        .merge(reminders_routes)
        .merge(calendar_routes)
        .merge(rest_api_routes)
        .merge(import_export_routes)
        .merge(webhook_routes)
        .route_layer(middleware::from_fn_with_state(
            state.observability.clone(),
            http_metrics_middleware,
        ));

    if let Some(static_dir) = state.static_dir.as_ref().filter(|dir| dir.is_dir()) {
        let dir = static_dir.clone();
        let obs = state.observability.clone();
        router = router.fallback(move |req: Request| {
            let dir = dir.clone();
            let obs = obs.clone();
            async move {
                let method = req.method().as_str().to_string();
                let start = Instant::now();
                let resp = serve_static_or_api_404(dir, req).await;
                obs.metrics.record_http_request(
                    &method,
                    "/unmatched",
                    resp.status().as_u16(),
                    start.elapsed(),
                );
                resp
            }
        });
    } else {
        let obs = state.observability.clone();
        router = router.fallback(move |req: Request| {
            let obs = obs.clone();
            async move {
                let method = req.method().as_str().to_string();
                let start = Instant::now();
                let resp = api_not_found_handler().await;
                obs.metrics.record_http_request(
                    &method,
                    "/unmatched",
                    resp.status().as_u16(),
                    start.elapsed(),
                );
                resp
            }
        });
    }

    let cors = build_cors_layer(&state.config);

    router
        .layer(cors)
        .layer(PropagateRequestIdLayer::new(X_REQUEST_ID_HEADER))
        .layer(
            TraceLayer::new_for_http().make_span_with(|request: &Request| {
                let request_id = request
                    .headers()
                    .get(&X_REQUEST_ID_HEADER)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("-");
                let safe_path = redact_sensitive_text(request.uri().path());
                tracing::info_span!(
                    "http_request",
                    method = %request.method(),
                    path = %safe_path,
                    request_id = %request_id,
                )
            }),
        )
        .layer(SetRequestIdLayer::new(X_REQUEST_ID_HEADER, UuidV7RequestId))
}

/// Authenticates `/api/v1/shares/*` requests, injects [`SharingActor`], and publishes
/// [`crate::realtime::LiveDeltaEvent::ScopeRevoked`] + persistent `scope_revoked` sync ops
/// whenever a member is removed or leaves a shared container.
async fn sharing_auth_and_revocation_middleware(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Result<Response, AuthError> {
    let auth = resolve_auth_context(&state.auth, req.method(), req.headers()).await?;
    if req.method() == Method::GET {
        auth.require_any_scope(&[Scope::Read, Scope::Sync, Scope::Admin])?;
    } else {
        auth.require_any_scope(&[Scope::WriteTasks, Scope::Sync, Scope::Admin])?;
    }

    let is_member_delete = req.method() == Method::DELETE;
    let is_invite_accept = req.method() == Method::POST && req.uri().path().ends_with("/accept");
    let is_invite_create = req.method() == Method::POST && req.uri().path().ends_with("/invites");
    req.extensions_mut().insert(SharingActor {
        user_id: auth.user_id,
    });

    // Serialize share changes with writes that authorize against these grants.
    let write_guard = if req.method() == Method::GET {
        None
    } else {
        Some(state.sync.write_guard().await)
    };
    let response = next.run(req).await;
    drop(write_guard);

    if is_member_delete && response.status() == StatusCode::OK {
        let (parts, body) = response.into_parts();
        if let Ok(bytes) = to_bytes(body, MAX_REVOCATION_BODY_BYTES).await {
            if let Ok(parsed) = serde_json::from_slice::<RemoveMemberResponse>(&bytes)
                && !parsed.revoked.is_empty()
                && let Err(err) = state
                    .sync
                    .publish_scope_revocations(auth.user_id, &parsed.revoked)
                    .await
            {
                tracing::warn!(
                    error = %err,
                    actor_id = %auth.user_id,
                    "failed to persist/broadcast scope revocation events"
                );
            }
            return Ok(Response::from_parts(parts, Body::from(bytes)));
        }
        return Ok(Response::from_parts(parts, Body::empty()));
    }

    if is_invite_accept && response.status() == StatusCode::OK {
        let (parts, body) = response.into_parts();
        if let Ok(bytes) = to_bytes(body, MAX_REVOCATION_BODY_BYTES).await {
            if let Ok(parsed) = serde_json::from_slice::<ShareGrantResponse>(&bytes) {
                state.webhooks.notify_share_member_added(
                    auth.user_id,
                    auth.actor_type,
                    parsed.grant,
                );
            }
            return Ok(Response::from_parts(parts, Body::from(bytes)));
        }
        return Ok(Response::from_parts(parts, Body::empty()));
    }

    if is_invite_create && response.status() == StatusCode::CREATED {
        let (parts, body) = response.into_parts();
        if let Ok(bytes) = to_bytes(body, MAX_REVOCATION_BODY_BYTES).await {
            if let Ok(CreateInviteResult::DirectGrant { grant }) =
                serde_json::from_slice::<CreateInviteResult>(&bytes)
            {
                state
                    .webhooks
                    .notify_share_member_added(auth.user_id, auth.actor_type, grant);
            }
            return Ok(Response::from_parts(parts, Body::from(bytes)));
        }
        return Ok(Response::from_parts(parts, Body::empty()));
    }

    Ok(response)
}

async fn api_not_found_handler() -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(ApiErrorBody {
            code: "not_found".to_string(),
            message: "endpoint not found".to_string(),
            details: None,
        }),
    )
        .into_response()
}

async fn serve_static_or_api_404(static_dir: PathBuf, req: Request) -> Response {
    let path = req.uri().path();
    if path == "/api" || path.starts_with("/api/") {
        return api_not_found_handler().await;
    }

    let index_path = static_dir.join("index.html");
    let service = ServeDir::new(&static_dir).fallback(ServeFile::new(index_path));
    match service.oneshot(req).await {
        Ok(resp) => resp.into_response(),
        Err(err) => {
            tracing::error!(error = %err, "static file service error");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

fn build_cors_layer(config: &ServerConfig) -> CorsLayer {
    let mut allowed: Vec<HeaderValue> = config
        .cors_allowed_origins
        .iter()
        .filter_map(|raw| normalize_origin(raw))
        .filter_map(|origin| HeaderValue::from_str(&origin).ok())
        .collect();

    if allowed.is_empty()
        && let Some(origin) = normalize_origin(&config.public_url)
        && let Ok(val) = HeaderValue::from_str(&origin)
    {
        allowed.push(val);
    }

    CorsLayer::new()
        .allow_origin(AllowOrigin::list(allowed))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            AUTHORIZATION,
            CONTENT_TYPE,
            ACCEPT,
            X_REQUEST_ID_HEADER,
            IDEMPOTENCY_KEY_HEADER,
        ])
        .expose_headers([
            X_REQUEST_ID_HEADER,
            X_RATELIMIT_LIMIT,
            X_RATELIMIT_REMAINING,
            X_RATELIMIT_RESET,
        ])
        .allow_credentials(true)
}
