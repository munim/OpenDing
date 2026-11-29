//! Authenticated WebSocket (`/api/v1/realtime/ws`) and Server-Sent Events
//! (`/api/v1/realtime/sse`) endpoints streaming compact [`LiveDeltaEvent`] frames.

use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRef, Query, State};
use axum::http::header::{AUTHORIZATION, ORIGIN};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::Stream;
use opending_core::{ProjectId, ShareRole, TaskId, TaskParent, UserId};
use serde::Deserialize;
use uuid::Uuid;

use crate::auth::crypto::now_timestamp;
use crate::auth::extractor::{
    SESSION_COOKIE_NAME, extract_cookie_value, resolve_auth_context, validate_csrf_origin,
};
use crate::auth::{AuthContext, AuthState, Error as AuthError, Scope};
use crate::realtime::hub::{
    EditingPresenceRecord, LiveDeltaEvent, PresenceEntityKind, RealtimeHub, UserEventStream,
};
use crate::sharing::{AclService, area_scope_key, project_scope_key, user_scope_key};

const MAX_CLIENT_ID_LEN: usize = 128;
const MAX_FIELD_NAME_LEN: usize = 64;

/// Optional query parameters accepted by `/api/v1/realtime/ws` and `/api/v1/realtime/sse`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RealtimeQuery {
    /// Optional PAT bearer token fallback for browser WebSocket / `EventSource` clients
    /// that cannot attach custom `Authorization` headers.
    #[serde(default)]
    pub token: Option<String>,
}

/// Action requested on the HTTP presence fallback endpoint (`POST /api/v1/realtime/presence`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceHttpAction {
    /// Record or renew an ephemeral editing presence lease.
    Heartbeat,
    /// Immediately clear an existing editing presence lease.
    Clear,
}

/// Request payload for `POST /api/v1/realtime/presence`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PresenceHttpRequest {
    /// Presence mutation action (`heartbeat` or `clear`).
    pub action: PresenceHttpAction,
    /// Entity kind (`task` or `project`).
    pub entity_kind: PresenceEntityKind,
    /// Target entity UUID string.
    pub entity_id: String,
    /// Per-tab / per-device client identifier.
    pub client_id: String,
    /// Optional field name currently being edited (e.g. `"title"` or `"notes"`).
    #[serde(default)]
    pub field: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WsClientMessage {
    PresenceHeartbeat {
        entity_kind: PresenceEntityKind,
        entity_id: String,
        client_id: String,
        #[serde(default)]
        field: Option<String>,
    },
    PresenceClear {
        #[serde(default)]
        entity_kind: Option<PresenceEntityKind>,
        #[serde(default)]
        entity_id: Option<String>,
        #[serde(default)]
        client_id: Option<String>,
    },
}

enum PresenceAuthResult {
    Allowed { scopes: Vec<String> },
    Forbidden,
    NotFound,
}

/// Builds the `/api/v1/realtime/*` sub-router parameterized by any state providing
/// [`AuthState`] and [`RealtimeHub`].
pub fn realtime_router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    AuthState: FromRef<S>,
    RealtimeHub: FromRef<S>,
{
    Router::new()
        .route("/api/v1/realtime/ws", get(ws_handler::<S>))
        .route("/api/v1/realtime/sse", get(sse_handler::<S>))
        .route("/api/v1/realtime/presence", post(presence_handler::<S>))
}

fn presence_sweep_interval(presence_ttl: Duration) -> Duration {
    (presence_ttl / 2)
        .max(Duration::from_millis(25))
        .min(Duration::from_secs(5))
}

fn sanitize_client_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_CLIENT_ID_LEN {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn sanitize_field(raw: Option<&str>) -> Result<Option<String>, AuthError> {
    let Some(value) = raw else {
        return Ok(None);
    };
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.len() > MAX_FIELD_NAME_LEN {
        return Err(AuthError::bad_request(
            "invalid_field",
            "presence field exceeds maximum length",
        ));
    }
    Ok(Some(trimmed.to_string()))
}

async fn resolve_display_name(auth_state: &AuthState, user_id: UserId) -> String {
    match auth_state.repo.get_user_by_id(user_id).await {
        Ok(Some(user)) => {
            let display = user.display_name.trim();
            if !display.is_empty() {
                display.to_string()
            } else {
                let username = user.username.trim();
                if !username.is_empty() {
                    username.to_string()
                } else {
                    "User".to_string()
                }
            }
        }
        _ => "User".to_string(),
    }
}

async fn authorize_presence_target(
    auth_state: &AuthState,
    user_id: UserId,
    entity_kind: PresenceEntityKind,
    entity_uuid: Uuid,
) -> Result<PresenceAuthResult, AuthError> {
    let acl = AclService::new(auth_state.repo.clone());
    match entity_kind {
        PresenceEntityKind::Task => {
            let task_id = TaskId::from_uuid(entity_uuid);
            let role = acl
                .effective_task_role(user_id, task_id)
                .await
                .map_err(|err| {
                    AuthError::Internal(format!("failed to evaluate task ACL for presence: {err}"))
                })?;
            match role {
                None => Ok(PresenceAuthResult::NotFound),
                Some(ShareRole::Viewer) => Ok(PresenceAuthResult::Forbidden),
                Some(ShareRole::Owner | ShareRole::Editor) => {
                    let Some(task) = auth_state.repo.get_task(task_id).await.map_err(|err| {
                        AuthError::Internal(format!("failed to load task for presence: {err}"))
                    })?
                    else {
                        return Ok(PresenceAuthResult::NotFound);
                    };

                    let mut scopes = vec![user_scope_key(user_id)];
                    match task.parent {
                        Some(TaskParent::Project { project_id, .. }) => {
                            scopes.push(project_scope_key(project_id));
                            if let Some(project) = auth_state
                                .repo
                                .get_project(project_id)
                                .await
                                .map_err(|err| {
                                    AuthError::Internal(format!(
                                        "failed to load task parent project for presence: {err}"
                                    ))
                                })?
                                && let Some(area_id) = project.area_id
                            {
                                scopes.push(area_scope_key(area_id));
                            }
                        }
                        Some(TaskParent::Area(area_id)) => {
                            scopes.push(area_scope_key(area_id));
                        }
                        None => {}
                    }
                    Ok(PresenceAuthResult::Allowed { scopes })
                }
            }
        }
        PresenceEntityKind::Project => {
            let project_id = ProjectId::from_uuid(entity_uuid);
            let role = acl
                .effective_project_role(user_id, project_id)
                .await
                .map_err(|err| {
                    AuthError::Internal(format!(
                        "failed to evaluate project ACL for presence: {err}"
                    ))
                })?;
            match role {
                None => Ok(PresenceAuthResult::NotFound),
                Some(ShareRole::Viewer) => Ok(PresenceAuthResult::Forbidden),
                Some(ShareRole::Owner | ShareRole::Editor) => {
                    let Some(project) =
                        auth_state
                            .repo
                            .get_project(project_id)
                            .await
                            .map_err(|err| {
                                AuthError::Internal(format!(
                                    "failed to load project for presence: {err}"
                                ))
                            })?
                    else {
                        return Ok(PresenceAuthResult::NotFound);
                    };

                    let mut scopes = vec![project_scope_key(project_id), user_scope_key(user_id)];
                    if let Some(area_id) = project.area_id {
                        scopes.push(area_scope_key(area_id));
                    }
                    Ok(PresenceAuthResult::Allowed { scopes })
                }
            }
        }
    }
}

async fn presence_handler<S>(
    State(state): State<S>,
    headers: HeaderMap,
    Json(body): Json<PresenceHttpRequest>,
) -> Result<StatusCode, AuthError>
where
    S: Clone + Send + Sync + 'static,
    AuthState: FromRef<S>,
    RealtimeHub: FromRef<S>,
{
    let auth_state = AuthState::from_ref(&state);
    let hub = RealtimeHub::from_ref(&state);
    let auth = resolve_auth_context(&auth_state, &Method::POST, &headers).await?;
    auth.require_scope(Scope::Sync)?;

    let client_id = sanitize_client_id(&body.client_id).ok_or_else(|| {
        AuthError::bad_request(
            "invalid_client_id",
            "client_id must be a non-empty string up to 128 characters",
        )
    })?;
    let field = sanitize_field(body.field.as_deref())?;
    let entity_uuid = Uuid::parse_str(body.entity_id.trim()).map_err(|_| {
        AuthError::bad_request("invalid_entity_id", "entity_id must be a valid UUID")
    })?;

    let scopes =
        match authorize_presence_target(&auth_state, auth.user_id, body.entity_kind, entity_uuid)
            .await?
        {
            PresenceAuthResult::Allowed { scopes } => scopes,
            PresenceAuthResult::Forbidden => {
                return Err(AuthError::forbidden(
                    "forbidden",
                    "write access is required to publish editing presence",
                ));
            }
            PresenceAuthResult::NotFound => {
                return Err(AuthError::not_found("not_found", "entity not found"));
            }
        };

    let canonical_id = entity_uuid.to_string();
    let now_ms = now_timestamp();
    match body.action {
        PresenceHttpAction::Heartbeat => {
            let display_name = resolve_display_name(&auth_state, auth.user_id).await;
            hub.upsert_presence(
                body.entity_kind,
                canonical_id,
                auth.user_id,
                display_name,
                client_id,
                field,
                scopes,
                None,
                now_ms,
            );
        }
        PresenceHttpAction::Clear => {
            hub.clear_presence_entry(
                body.entity_kind,
                &canonical_id,
                auth.user_id,
                &client_id,
                now_ms,
            );
        }
    }

    Ok(StatusCode::NO_CONTENT)
}

async fn authenticate_realtime(
    auth_state: &AuthState,
    headers: &HeaderMap,
    query: &RealtimeQuery,
) -> Result<AuthContext, AuthError> {
    let has_session_cookie = extract_cookie_value(headers, SESSION_COOKIE_NAME).is_some();
    let auth = if headers.contains_key(AUTHORIZATION) || has_session_cookie {
        resolve_auth_context(auth_state, &Method::GET, headers).await?
    } else if let Some(token) = query
        .token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut synthetic = headers.clone();
        let val = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
            AuthError::unauthorized("invalid_token", "invalid token query parameter")
        })?;
        synthetic.insert(AUTHORIZATION, val);
        resolve_auth_context(auth_state, &Method::GET, &synthetic).await?
    } else {
        resolve_auth_context(auth_state, &Method::GET, headers).await?
    };

    if auth.via_cookie && headers.contains_key(ORIGIN) {
        validate_csrf_origin(auth_state, headers)?;
    }

    auth.require_scope(Scope::Sync)?;
    Ok(auth)
}

async fn resolve_user_stream_and_presence(
    auth_state: &AuthState,
    hub: &RealtimeHub,
    auth: &AuthContext,
) -> Result<(UserEventStream, Vec<EditingPresenceRecord>), AuthError> {
    let acl = AclService::new(auth_state.repo.clone());
    let scopes = acl
        .resolve_authorized_scopes(auth.user_id)
        .await
        .map_err(|err| {
            AuthError::Internal(format!("failed to resolve authorized scopes: {err}"))
        })?;
    let stream = hub.subscribe_user_scopes(auth.user_id, scopes.iter().cloned());
    let initial_presence = hub.snapshot_presence_for_scopes(&scopes, now_timestamp());
    Ok((stream, initial_presence))
}

async fn ws_handler<S>(
    ws: WebSocketUpgrade,
    State(state): State<S>,
    headers: HeaderMap,
    Query(query): Query<RealtimeQuery>,
) -> Result<impl IntoResponse, AuthError>
where
    S: Clone + Send + Sync + 'static,
    AuthState: FromRef<S>,
    RealtimeHub: FromRef<S>,
{
    let auth_state = AuthState::from_ref(&state);
    let hub = RealtimeHub::from_ref(&state);
    let auth = authenticate_realtime(&auth_state, &headers, &query).await?;
    let (event_stream, initial_presence) =
        resolve_user_stream_and_presence(&auth_state, &hub, &auth).await?;
    let display_name = resolve_display_name(&auth_state, auth.user_id).await;
    let user_id = auth.user_id;

    Ok(ws.on_upgrade(move |socket| {
        handle_ws_connection(
            socket,
            auth_state,
            hub,
            user_id,
            display_name,
            event_stream,
            initial_presence,
        )
    }))
}

struct ActiveWsConnectionGuard(Option<std::sync::Arc<crate::observability::MetricsRegistry>>);

impl ActiveWsConnectionGuard {
    fn new(metrics: Option<std::sync::Arc<crate::observability::MetricsRegistry>>) -> Self {
        if let Some(m) = &metrics {
            m.inc_active_ws_connections();
        }
        Self(metrics)
    }
}

impl Drop for ActiveWsConnectionGuard {
    fn drop(&mut self) {
        if let Some(m) = &self.0 {
            m.dec_active_ws_connections();
        }
    }
}

struct WsPresenceGuard {
    hub: RealtimeHub,
    conn_id: u64,
}

impl Drop for WsPresenceGuard {
    fn drop(&mut self) {
        self.hub
            .clear_connection_presence(self.conn_id, now_timestamp());
    }
}

async fn handle_ws_client_message(
    auth_state: &AuthState,
    hub: &RealtimeHub,
    user_id: UserId,
    display_name: &str,
    conn_id: u64,
    text: &str,
) {
    let Ok(msg) = serde_json::from_str::<WsClientMessage>(text) else {
        return;
    };

    let now_ms = now_timestamp();
    match msg {
        WsClientMessage::PresenceHeartbeat {
            entity_kind,
            entity_id,
            client_id,
            field,
        } => {
            let Some(client_id) = sanitize_client_id(&client_id) else {
                return;
            };
            let Ok(field) = sanitize_field(field.as_deref()) else {
                return;
            };
            let Ok(entity_uuid) = Uuid::parse_str(entity_id.trim()) else {
                return;
            };
            let Ok(PresenceAuthResult::Allowed { scopes }) =
                authorize_presence_target(auth_state, user_id, entity_kind, entity_uuid).await
            else {
                return;
            };
            hub.upsert_presence(
                entity_kind,
                entity_uuid.to_string(),
                user_id,
                display_name.to_string(),
                client_id,
                field,
                scopes,
                Some(conn_id),
                now_ms,
            );
        }
        WsClientMessage::PresenceClear {
            entity_kind,
            entity_id,
            client_id,
        } => {
            let clean_client_id = client_id.as_deref().and_then(sanitize_client_id);
            if let (Some(kind), Some(raw_id)) = (entity_kind, entity_id) {
                let Ok(entity_uuid) = Uuid::parse_str(raw_id.trim()) else {
                    return;
                };
                let canonical_id = entity_uuid.to_string();
                if let Some(cid) = clean_client_id {
                    hub.clear_presence_entry(kind, &canonical_id, user_id, &cid, now_ms);
                } else {
                    hub.clear_connection_entity_presence(conn_id, kind, &canonical_id, now_ms);
                }
            } else {
                hub.clear_connection_and_client_presence(
                    conn_id,
                    user_id,
                    clean_client_id.as_deref(),
                    now_ms,
                );
            }
        }
    }
}

async fn handle_ws_connection(
    mut socket: WebSocket,
    auth_state: AuthState,
    hub: RealtimeHub,
    user_id: UserId,
    display_name: String,
    mut event_stream: UserEventStream,
    initial_presence: Vec<EditingPresenceRecord>,
) {
    let _ws_guard = ActiveWsConnectionGuard::new(hub.metrics());
    let conn_id = hub.allocate_connection_id();
    let _presence_guard = WsPresenceGuard {
        hub: hub.clone(),
        conn_id,
    };

    if !initial_presence.is_empty() {
        let snapshot = LiveDeltaEvent::PresenceSnapshot {
            entries: initial_presence,
            server_time_ms: now_timestamp(),
        };
        if let Ok(payload) = serde_json::to_string(&snapshot)
            && socket.send(Message::Text(payload.into())).await.is_err()
        {
            return;
        }
    }

    let mut heartbeat = tokio::time::interval(hub.heartbeat_interval());
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Skip the immediate tick at t=0 so the first heartbeat fires after `heartbeat_interval`.
    heartbeat.tick().await;

    let mut presence_sweep = tokio::time::interval(presence_sweep_interval(hub.presence_ttl()));
    presence_sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    presence_sweep.tick().await;

    loop {
        tokio::select! {
            maybe_event = event_stream.next_event() => {
                let Some(event) = maybe_event else {
                    break;
                };
                let Ok(payload) = serde_json::to_string(&event) else {
                    continue;
                };
                if socket.send(Message::Text(payload.into())).await.is_err() {
                    break;
                }
            }
            _ = presence_sweep.tick() => {
                hub.prune_expired_presence(now_timestamp());
            }
            _ = heartbeat.tick() => {
                let now_ms = now_timestamp();
                hub.prune_expired_presence(now_ms);
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
                let hb = LiveDeltaEvent::Heartbeat {
                    server_time_ms: now_ms,
                };
                if let Ok(payload) = serde_json::to_string(&hb)
                    && socket.send(Message::Text(payload.into())).await.is_err()
                {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Ping(data))) => {
                        if socket.send(Message::Pong(data)).await.is_err() {
                            break;
                        }
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    Some(Ok(Message::Text(text))) => {
                        if text.trim().eq_ignore_ascii_case("ping") {
                            let hb = LiveDeltaEvent::Heartbeat {
                                server_time_ms: now_timestamp(),
                            };
                            if let Ok(payload) = serde_json::to_string(&hb)
                                && socket.send(Message::Text(payload.into())).await.is_err()
                            {
                                break;
                            }
                        } else {
                            handle_ws_client_message(
                                &auth_state,
                                &hub,
                                user_id,
                                &display_name,
                                conn_id,
                                &text,
                            )
                            .await;
                        }
                    }
                    Some(Ok(Message::Binary(_))) => {}
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                        break;
                    }
                }
            }
        }
    }
    // `_presence_guard` and `event_stream` drop here, immediately clearing connection presence
    // and pruning empty scopes from `RealtimeHub`.
}

async fn sse_handler<S>(
    State(state): State<S>,
    headers: HeaderMap,
    Query(query): Query<RealtimeQuery>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>> + Send + 'static>, AuthError>
where
    S: Clone + Send + Sync + 'static,
    AuthState: FromRef<S>,
    RealtimeHub: FromRef<S>,
{
    let auth_state = AuthState::from_ref(&state);
    let hub = RealtimeHub::from_ref(&state);
    let auth = authenticate_realtime(&auth_state, &headers, &query).await?;
    let (event_stream, initial_presence) =
        resolve_user_stream_and_presence(&auth_state, &hub, &auth).await?;
    let heartbeat_interval = hub.heartbeat_interval();
    let sweep_interval = presence_sweep_interval(hub.presence_ttl());

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);
    tokio::spawn(async move {
        let mut event_stream = event_stream;
        if !initial_presence.is_empty() {
            let snapshot = LiveDeltaEvent::PresenceSnapshot {
                entries: initial_presence,
                server_time_ms: now_timestamp(),
            };
            if let Ok(sse_event) = Event::default().json_data(&snapshot)
                && tx.send(Ok(sse_event)).await.is_err()
            {
                return;
            }
        }

        let mut presence_sweep = tokio::time::interval(sweep_interval);
        presence_sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        presence_sweep.tick().await;

        let mut heartbeat_prune = tokio::time::interval(heartbeat_interval);
        heartbeat_prune.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        heartbeat_prune.tick().await;

        loop {
            tokio::select! {
                () = tx.closed() => {
                    break;
                }
                _ = presence_sweep.tick() => {
                    hub.prune_expired_presence(now_timestamp());
                }
                _ = heartbeat_prune.tick() => {
                    hub.prune_expired_presence(now_timestamp());
                }
                maybe_event = event_stream.next_event() => {
                    let Some(event) = maybe_event else {
                        break;
                    };
                    let Ok(sse_event) = Event::default().json_data(&event) else {
                        continue;
                    };
                    if tx.send(Ok(sse_event)).await.is_err() {
                        break;
                    }
                }
            }
        }
        // `event_stream` drops here as soon as the SSE client disconnects.
    });

    let stream = MpscSseStream { rx };
    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(heartbeat_interval)
            .text("keepalive"),
    ))
}

struct MpscSseStream {
    rx: tokio::sync::mpsc::Receiver<Result<Event, Infallible>>,
}

impl Stream for MpscSseStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}
