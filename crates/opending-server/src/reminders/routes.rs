//! Axum 0.8 HTTP and WebSocket routes for `/api/v1/notifications/*`.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRef, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use opending_core::{ReminderId, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::auth::crypto::now_timestamp;
use crate::auth::{ApiErrorBody, AuthContext, AuthState, Scope};
use crate::reminders::channels::ws::ReminderWsSubscription;
use crate::reminders::scheduler::{
    DismissResult, DispatchReport, ReminderError, ReminderService, SnoozeResult,
};
use crate::reminders::store::{NotificationChannelKind, NotificationChannelSummary};
use crate::reminders::tz::SnoozePreset;

/// Response returned by `GET /api/v1/notifications/vapid-public-key`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VapidPublicKeyResponse {
    /// Uncompressed 65-byte P-256 public key encoded as base64url (no padding).
    pub public_key: String,
    /// VAPID subject claim (`mailto:...` or `https://...`).
    pub subject: String,
}

/// Browser `PushSubscription.keys` object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebPushKeysDto {
    /// Subscriber P-256 public key (base64url).
    pub p256dh: String,
    /// Subscriber 16-byte authentication secret (base64url).
    pub auth: String,
}

/// Request payload for `POST /api/v1/notifications/web-push/subscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscribeWebPushRequest {
    /// Push service endpoint URL.
    pub endpoint: String,
    /// Browser encryption keys (`p256dh` & `auth`).
    pub keys: WebPushKeysDto,
    /// Optional client user-agent string.
    #[serde(default)]
    pub user_agent: Option<String>,
}

/// Response returned by `POST /api/v1/notifications/web-push/subscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscribeWebPushResponse {
    /// Persisted subscription identifier.
    pub id: Uuid,
    /// Registered push endpoint URL.
    pub endpoint: String,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
}

/// Optional query parameter for `DELETE /api/v1/notifications/web-push/subscribe`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UnsubscribeQuery {
    /// Endpoint URL to remove (alternative to JSON body).
    #[serde(default)]
    pub endpoint: Option<String>,
}

/// Optional JSON body for `DELETE /api/v1/notifications/web-push/subscribe`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UnsubscribeWebPushRequest {
    /// Endpoint URL to remove.
    #[serde(default)]
    pub endpoint: Option<String>,
}

/// Response returned by `DELETE /api/v1/notifications/web-push/subscribe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnsubscribeWebPushResponse {
    /// `true` if a matching subscription was removed.
    pub removed: bool,
}

/// Response returned by `GET /api/v1/notifications/channels`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListChannelsResponse {
    /// Configured external channels with secrets redacted.
    pub channels: Vec<NotificationChannelSummary>,
}

/// Request payload for `POST /api/v1/notifications/channels`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateChannelRequest {
    /// Channel kind (`ntfy`, `gotify`, or `apprise`).
    pub kind: NotificationChannelKind,
    /// Display name for this channel.
    pub name: String,
    /// Target HTTP(S) URL.
    pub url: String,
    /// Optional bearer token / Gotify key.
    #[serde(default)]
    pub auth_token: Option<String>,
    /// Optional delivery priority.
    #[serde(default)]
    pub priority: Option<i32>,
    /// Whether enabled (defaults to `true`).
    #[serde(default = "default_true")]
    pub enabled: bool,
}

const fn default_true() -> bool {
    true
}

/// Response returned by `DELETE /api/v1/notifications/channels/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeleteChannelResponse {
    /// `true` when deleted.
    pub deleted: bool,
}

/// Optional JSON body for `POST /api/v1/notifications/test`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestNotificationRequest {
    /// Optional single channel ID to test (omitting tests WS + Web Push + all configured channels).
    #[serde(default)]
    pub channel_id: Option<Uuid>,
    /// Optional custom title.
    #[serde(default)]
    pub title: Option<String>,
    /// Optional custom body.
    #[serde(default)]
    pub body: Option<String>,
}

/// Request payload for `POST /api/v1/notifications/reminders/{id}/snooze`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnoozeReminderRequest {
    /// Named snooze preset (`15m`, `1h`, `3h`, `tomorrow_09_00`).
    #[serde(default)]
    pub preset: Option<SnoozePreset>,
    /// Explicit UTC epoch millisecond wake timestamp (overrides `preset`).
    #[serde(default)]
    pub until_utc_ms: Option<Timestamp>,
    /// Optional IANA timezone override for `tomorrow_09_00`.
    #[serde(default)]
    pub timezone: Option<String>,
}

impl IntoResponse for ReminderError {
    fn into_response(self) -> Response {
        let (status, code, message) = match self {
            Self::BadRequest(msg) => (StatusCode::BAD_REQUEST, "bad_request", msg),
            Self::Tz(err) => (StatusCode::BAD_REQUEST, "invalid_timezone", err.to_string()),
            Self::Ssrf(err) => (StatusCode::BAD_REQUEST, "ssrf_blocked", err.to_string()),
            Self::WebPush(WebPushError::InvalidKey(msg)) => {
                (StatusCode::BAD_REQUEST, "invalid_push_subscription", msg)
            }
            Self::WebPush(WebPushError::Ssrf(err)) => {
                (StatusCode::BAD_REQUEST, "ssrf_blocked", err.to_string())
            }
            Self::NotFound(msg) => (StatusCode::NOT_FOUND, "not_found", msg),
            Self::Forbidden(msg) => (StatusCode::FORBIDDEN, "forbidden", msg),
            Self::Sync(sync_err) => return sync_err.into_response(),
            Self::Repo(err) => {
                tracing::error!(error = %err, "reminder repository error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "internal storage error".to_string(),
                )
            }
            Self::Store(err) => {
                tracing::error!(error = %err, "reminder store error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal_error",
                    "reminder store error".to_string(),
                )
            }
            Self::WebPush(err) => {
                tracing::error!(error = %err, "web push internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "web_push_error",
                    err.to_string(),
                )
            }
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

use crate::reminders::channels::web_push::WebPushError;

/// Builds the `/api/v1/notifications/*` sub-router parameterized by any state providing
/// [`AuthState`] and `Arc<ReminderService>`.
pub fn reminders_router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    AuthState: FromRef<S>,
    Arc<ReminderService>: FromRef<S>,
{
    Router::new()
        .route(
            "/api/v1/notifications/vapid-public-key",
            get(vapid_public_key_handler::<S>),
        )
        .route(
            "/api/v1/notifications/web-push/subscribe",
            post(subscribe_web_push_handler::<S>).delete(unsubscribe_web_push_handler::<S>),
        )
        .route(
            "/api/v1/notifications/channels",
            get(list_channels_handler::<S>).post(create_channel_handler::<S>),
        )
        .route(
            "/api/v1/notifications/channels/{id}",
            delete(delete_channel_handler::<S>),
        )
        .route(
            "/api/v1/notifications/test",
            post(test_notification_handler::<S>),
        )
        .route(
            "/api/v1/notifications/reminders/{id}/snooze",
            post(snooze_reminder_handler::<S>),
        )
        .route(
            "/api/v1/notifications/reminders/{id}/dismiss",
            post(dismiss_reminder_handler::<S>),
        )
        .route(
            "/api/v1/notifications/ws",
            get(notifications_ws_handler::<S>),
        )
}

fn require_read_scope(auth: &AuthContext) -> Result<(), ReminderError> {
    auth.require_any_scope(&[Scope::Read, Scope::Sync, Scope::Admin])
        .map_err(|err| ReminderError::Forbidden(err.to_string()))
}

fn require_write_scope(auth: &AuthContext) -> Result<(), ReminderError> {
    auth.require_any_scope(&[Scope::WriteTasks, Scope::Sync, Scope::Admin])
        .map_err(|err| ReminderError::Forbidden(err.to_string()))
}

async fn vapid_public_key_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
) -> Result<Json<VapidPublicKeyResponse>, ReminderError>
where
    S: Clone + Send + Sync + 'static,
    Arc<ReminderService>: FromRef<S>,
{
    require_read_scope(&auth)?;
    let svc = Arc::<ReminderService>::from_ref(&state);
    let keypair = svc.vapid_keypair().await?;
    Ok(Json(VapidPublicKeyResponse {
        public_key: keypair.public_key_b64,
        subject: keypair.subject,
    }))
}

async fn subscribe_web_push_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Json(req): Json<SubscribeWebPushRequest>,
) -> Result<(StatusCode, Json<SubscribeWebPushResponse>), ReminderError>
where
    S: Clone + Send + Sync + 'static,
    Arc<ReminderService>: FromRef<S>,
{
    require_write_scope(&auth)?;
    let svc = Arc::<ReminderService>::from_ref(&state);
    let rec = svc
        .subscribe_web_push(
            auth.user_id,
            &req.endpoint,
            &req.keys.p256dh,
            &req.keys.auth,
            req.user_agent.as_deref(),
        )
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(SubscribeWebPushResponse {
            id: rec.id,
            endpoint: rec.endpoint,
            created_at: rec.created_at_ms,
        }),
    ))
}

async fn unsubscribe_web_push_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Query(query): Query<UnsubscribeQuery>,
    body: Option<Json<UnsubscribeWebPushRequest>>,
) -> Result<Json<UnsubscribeWebPushResponse>, ReminderError>
where
    S: Clone + Send + Sync + 'static,
    Arc<ReminderService>: FromRef<S>,
{
    require_write_scope(&auth)?;
    let endpoint = body
        .and_then(|Json(b)| b.endpoint)
        .or(query.endpoint)
        .unwrap_or_default();
    let svc = Arc::<ReminderService>::from_ref(&state);
    let removed = svc.unsubscribe_web_push(auth.user_id, &endpoint).await?;
    Ok(Json(UnsubscribeWebPushResponse { removed }))
}

async fn list_channels_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
) -> Result<Json<ListChannelsResponse>, ReminderError>
where
    S: Clone + Send + Sync + 'static,
    Arc<ReminderService>: FromRef<S>,
{
    require_read_scope(&auth)?;
    let svc = Arc::<ReminderService>::from_ref(&state);
    let channels = svc
        .list_channels(auth.user_id)
        .await?
        .iter()
        .map(NotificationChannelSummary::from)
        .collect();
    Ok(Json(ListChannelsResponse { channels }))
}

async fn create_channel_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Json(req): Json<CreateChannelRequest>,
) -> Result<(StatusCode, Json<NotificationChannelSummary>), ReminderError>
where
    S: Clone + Send + Sync + 'static,
    Arc<ReminderService>: FromRef<S>,
{
    require_write_scope(&auth)?;
    let svc = Arc::<ReminderService>::from_ref(&state);
    let rec = svc
        .create_channel(
            auth.user_id,
            req.kind,
            &req.name,
            &req.url,
            req.auth_token.as_deref(),
            req.priority,
            req.enabled,
        )
        .await?;
    Ok((
        StatusCode::CREATED,
        Json(NotificationChannelSummary::from(&rec)),
    ))
}

async fn delete_channel_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<Json<DeleteChannelResponse>, ReminderError>
where
    S: Clone + Send + Sync + 'static,
    Arc<ReminderService>: FromRef<S>,
{
    require_write_scope(&auth)?;
    let svc = Arc::<ReminderService>::from_ref(&state);
    let deleted = svc.delete_channel(auth.user_id, id).await?;
    if !deleted {
        return Err(ReminderError::NotFound(format!(
            "notification channel {id} not found"
        )));
    }
    Ok(Json(DeleteChannelResponse { deleted: true }))
}

async fn test_notification_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    body: Option<Json<TestNotificationRequest>>,
) -> Result<Json<DispatchReport>, ReminderError>
where
    S: Clone + Send + Sync + 'static,
    Arc<ReminderService>: FromRef<S>,
{
    require_write_scope(&auth)?;
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let svc = Arc::<ReminderService>::from_ref(&state);
    let report = svc
        .send_test_notification(
            auth.user_id,
            req.channel_id,
            req.title.as_deref(),
            req.body.as_deref(),
        )
        .await?;
    Ok(Json(report))
}

async fn snooze_reminder_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
    body: Option<Json<SnoozeReminderRequest>>,
) -> Result<Json<SnoozeResult>, ReminderError>
where
    S: Clone + Send + Sync + 'static,
    Arc<ReminderService>: FromRef<S>,
{
    require_write_scope(&auth)?;
    let req = body.map(|Json(b)| b).unwrap_or_default();
    let svc = Arc::<ReminderService>::from_ref(&state);
    let result = svc
        .snooze_reminder(
            &auth,
            ReminderId::from_uuid(id),
            req.preset,
            req.until_utc_ms,
            req.timezone.as_deref(),
            now_timestamp(),
        )
        .await?;
    Ok(Json(result))
}

async fn dismiss_reminder_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<Json<DismissResult>, ReminderError>
where
    S: Clone + Send + Sync + 'static,
    Arc<ReminderService>: FromRef<S>,
{
    require_write_scope(&auth)?;
    let svc = Arc::<ReminderService>::from_ref(&state);
    let result = svc
        .dismiss_reminder(&auth, ReminderId::from_uuid(id), now_timestamp())
        .await?;
    Ok(Json(result))
}

async fn notifications_ws_handler<S>(
    ws: WebSocketUpgrade,
    State(state): State<S>,
    auth: AuthContext,
) -> Result<impl IntoResponse, ReminderError>
where
    S: Clone + Send + Sync + 'static,
    Arc<ReminderService>: FromRef<S>,
{
    require_read_scope(&auth)?;
    let svc = Arc::<ReminderService>::from_ref(&state);
    let sub = svc.ws().subscribe(auth.user_id);
    Ok(ws.on_upgrade(move |socket| pump_notification_ws(socket, sub)))
}

async fn pump_notification_ws(mut socket: WebSocket, mut sub: ReminderWsSubscription) {
    loop {
        tokio::select! {
            recv = sub.recv() => {
                match recv {
                    Ok(event) => {
                        if let Ok(text) = serde_json::to_string(&event)
                            && socket.send(Message::Text(text.into())).await.is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Ping(data))) => {
                        if socket.send(Message::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    _ => {}
                }
            }
        }
    }
}
