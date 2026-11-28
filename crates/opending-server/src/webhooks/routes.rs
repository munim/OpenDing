//! Axum 0.8 HTTP management routes for `/api/v1/webhooks/**`.

use std::sync::Arc;

use axum::extract::{FromRef, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::{ApiErrorBody, AuthContext, AuthState, Error as AuthError, Scope};
use crate::webhooks::events::WebhookEventType;
use crate::webhooks::worker::{
    CreateWebhookInput, TestPingResult, UpdateWebhookInput, WebhookDeliverySummary, WebhookError,
    WebhookService, WebhookSummary, WebhookWithSecret,
};

/// Response returned by `GET /api/v1/webhooks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListWebhooksResponse {
    /// User's registered webhooks (secrets strictly masked).
    pub webhooks: Vec<WebhookSummary>,
    /// Canonical list of all 8 subscribable webhook event names.
    pub available_events: Vec<String>,
}

/// Response returned by `PATCH /api/v1/webhooks/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateWebhookResponse {
    /// Updated webhook summary.
    pub webhook: WebhookSummary,
}

/// Response returned by `DELETE /api/v1/webhooks/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteWebhookResponse {
    /// `true` once deleted.
    pub deleted: bool,
    /// Deleted webhook identifier.
    pub id: Uuid,
}

/// Optional query parameters for `GET /api/v1/webhooks/{id}/deliveries`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ListDeliveriesQuery {
    /// Maximum number of recent deliveries to return (default 50, max 50).
    #[serde(default)]
    pub limit: Option<u32>,
}

/// Response returned by `GET /api/v1/webhooks/{id}/deliveries`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListDeliveriesResponse {
    /// Recent delivery attempts ordered newest first.
    pub deliveries: Vec<WebhookDeliverySummary>,
}

/// Response returned by `POST /api/v1/webhooks/{id}/redeliver/{delivery_id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedeliverResponse {
    /// Newly queued pending delivery attempt.
    pub delivery: WebhookDeliverySummary,
}

impl IntoResponse for WebhookError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::BadRequest(msg) => (StatusCode::BAD_REQUEST, "invalid_request", msg),
            Self::Ssrf(err) => (StatusCode::BAD_REQUEST, "ssrf_blocked", err.to_string()),
            Self::NotFound(msg) => (StatusCode::NOT_FOUND, "not_found", msg),
            Self::Conflict(msg) => (StatusCode::CONFLICT, "conflict", msg),
            Self::Crypto(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "crypto_error",
                err.to_string(),
            ),
            Self::Repo(err) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                err.to_string(),
            ),
        };
        (
            status,
            Json(ApiErrorBody {
                code: code.to_string(),
                message,
                details: None,
            }),
        )
            .into_response()
    }
}

enum RouteError {
    Auth(Box<AuthError>),
    Webhook(Box<WebhookError>),
}

impl From<AuthError> for RouteError {
    fn from(err: AuthError) -> Self {
        Self::Auth(Box::new(err))
    }
}

impl From<WebhookError> for RouteError {
    fn from(err: WebhookError) -> Self {
        Self::Webhook(Box::new(err))
    }
}

impl IntoResponse for RouteError {
    fn into_response(self) -> Response {
        match self {
            Self::Auth(err) => (*err).into_response(),
            Self::Webhook(err) => (*err).into_response(),
        }
    }
}

/// Builds the Axum 0.8 router exposing all outbound webhook management endpoints
/// under `/api/v1/webhooks/**`.
pub fn webhooks_router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    AuthState: FromRef<S>,
    Arc<WebhookService>: FromRef<S>,
{
    Router::new()
        .route(
            "/api/v1/webhooks",
            get(list_webhooks_handler::<S>).post(create_webhook_handler::<S>),
        )
        .route(
            "/api/v1/webhooks/{id}",
            patch(update_webhook_handler::<S>).delete(delete_webhook_handler::<S>),
        )
        .route(
            "/api/v1/webhooks/{id}/rotate-secret",
            post(rotate_secret_handler::<S>),
        )
        .route("/api/v1/webhooks/{id}/test", post(test_ping_handler::<S>))
        .route(
            "/api/v1/webhooks/{id}/deliveries",
            get(list_deliveries_handler::<S>),
        )
        .route(
            "/api/v1/webhooks/{id}/redeliver/{delivery_id}",
            post(redeliver_handler::<S>),
        )
}

fn require_webhooks_access(auth: &AuthContext) -> Result<(), RouteError> {
    auth.require_any_scope(&[Scope::Webhooks, Scope::Admin])?;
    Ok(())
}

fn parse_uuid(raw: &str, field: &str) -> Result<Uuid, WebhookError> {
    Uuid::parse_str(raw)
        .map_err(|err| WebhookError::BadRequest(format!("invalid {field} '{raw}': {err}")))
}

async fn list_webhooks_handler<S>(
    auth: AuthContext,
    State(state): State<S>,
) -> Result<Json<ListWebhooksResponse>, RouteError>
where
    S: Clone + Send + Sync + 'static,
    Arc<WebhookService>: FromRef<S>,
{
    require_webhooks_access(&auth)?;
    let service = Arc::<WebhookService>::from_ref(&state);
    let webhooks = service.list_webhooks(auth.user_id).await?;
    Ok(Json(ListWebhooksResponse {
        webhooks,
        available_events: WebhookEventType::all_names()
            .into_iter()
            .map(ToString::to_string)
            .collect(),
    }))
}

async fn create_webhook_handler<S>(
    auth: AuthContext,
    State(state): State<S>,
    Json(input): Json<CreateWebhookInput>,
) -> Result<(StatusCode, Json<WebhookWithSecret>), RouteError>
where
    S: Clone + Send + Sync + 'static,
    Arc<WebhookService>: FromRef<S>,
{
    require_webhooks_access(&auth)?;
    let service = Arc::<WebhookService>::from_ref(&state);
    let created = service.create_webhook(auth.user_id, input).await?;
    Ok((StatusCode::CREATED, Json(created)))
}

async fn update_webhook_handler<S>(
    auth: AuthContext,
    State(state): State<S>,
    Path(raw_id): Path<String>,
    Json(input): Json<UpdateWebhookInput>,
) -> Result<Json<UpdateWebhookResponse>, RouteError>
where
    S: Clone + Send + Sync + 'static,
    Arc<WebhookService>: FromRef<S>,
{
    require_webhooks_access(&auth)?;
    let id = parse_uuid(&raw_id, "webhook id")?;
    let service = Arc::<WebhookService>::from_ref(&state);
    let webhook = service.update_webhook(auth.user_id, id, input).await?;
    Ok(Json(UpdateWebhookResponse { webhook }))
}

async fn rotate_secret_handler<S>(
    auth: AuthContext,
    State(state): State<S>,
    Path(raw_id): Path<String>,
) -> Result<Json<WebhookWithSecret>, RouteError>
where
    S: Clone + Send + Sync + 'static,
    Arc<WebhookService>: FromRef<S>,
{
    require_webhooks_access(&auth)?;
    let id = parse_uuid(&raw_id, "webhook id")?;
    let service = Arc::<WebhookService>::from_ref(&state);
    let rotated = service.rotate_secret(auth.user_id, id).await?;
    Ok(Json(rotated))
}

async fn delete_webhook_handler<S>(
    auth: AuthContext,
    State(state): State<S>,
    Path(raw_id): Path<String>,
) -> Result<Json<DeleteWebhookResponse>, RouteError>
where
    S: Clone + Send + Sync + 'static,
    Arc<WebhookService>: FromRef<S>,
{
    require_webhooks_access(&auth)?;
    let id = parse_uuid(&raw_id, "webhook id")?;
    let service = Arc::<WebhookService>::from_ref(&state);
    service.delete_webhook(auth.user_id, id).await?;
    Ok(Json(DeleteWebhookResponse { deleted: true, id }))
}

async fn test_ping_handler<S>(
    auth: AuthContext,
    State(state): State<S>,
    Path(raw_id): Path<String>,
) -> Result<Json<TestPingResult>, RouteError>
where
    S: Clone + Send + Sync + 'static,
    Arc<WebhookService>: FromRef<S>,
{
    require_webhooks_access(&auth)?;
    let id = parse_uuid(&raw_id, "webhook id")?;
    let service = Arc::<WebhookService>::from_ref(&state);
    let result = service
        .send_test_ping(auth.user_id, auth.actor_type, id)
        .await?;
    Ok(Json(result))
}

async fn list_deliveries_handler<S>(
    auth: AuthContext,
    State(state): State<S>,
    Path(raw_id): Path<String>,
    Query(query): Query<ListDeliveriesQuery>,
) -> Result<Json<ListDeliveriesResponse>, RouteError>
where
    S: Clone + Send + Sync + 'static,
    Arc<WebhookService>: FromRef<S>,
{
    require_webhooks_access(&auth)?;
    let id = parse_uuid(&raw_id, "webhook id")?;
    let service = Arc::<WebhookService>::from_ref(&state);
    let deliveries = service
        .list_deliveries(auth.user_id, id, query.limit.unwrap_or(50))
        .await?;
    Ok(Json(ListDeliveriesResponse { deliveries }))
}

async fn redeliver_handler<S>(
    auth: AuthContext,
    State(state): State<S>,
    Path((raw_id, raw_delivery_id)): Path<(String, String)>,
) -> Result<(StatusCode, Json<RedeliverResponse>), RouteError>
where
    S: Clone + Send + Sync + 'static,
    Arc<WebhookService>: FromRef<S>,
{
    require_webhooks_access(&auth)?;
    let id = parse_uuid(&raw_id, "webhook id")?;
    let delivery_id = parse_uuid(&raw_delivery_id, "delivery id")?;
    let service = Arc::<WebhookService>::from_ref(&state);
    let delivery = service.redeliver(auth.user_id, id, delivery_id).await?;
    Ok((StatusCode::ACCEPTED, Json(RedeliverResponse { delivery })))
}
