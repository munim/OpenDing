//! Authenticated WebSocket (`/api/v1/realtime/ws`) and Server-Sent Events
//! (`/api/v1/realtime/sse`) endpoints streaming compact [`LiveDeltaEvent`] frames.

use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::Router;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRef, Query, State};
use axum::http::header::{AUTHORIZATION, ORIGIN};
use axum::http::{HeaderMap, HeaderValue, Method};
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::get;
use futures_util::Stream;
use serde::Deserialize;

use crate::auth::crypto::now_timestamp;
use crate::auth::extractor::{
    SESSION_COOKIE_NAME, extract_cookie_value, resolve_auth_context, validate_csrf_origin,
};
use crate::auth::{AuthContext, AuthState, Error as AuthError, Scope};
use crate::realtime::hub::{LiveDeltaEvent, RealtimeHub, UserEventStream};
use crate::sharing::AclService;

/// Optional query parameters accepted by `/api/v1/realtime/ws` and `/api/v1/realtime/sse`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct RealtimeQuery {
    /// Optional PAT bearer token fallback for browser WebSocket / `EventSource` clients
    /// that cannot attach custom `Authorization` headers.
    #[serde(default)]
    pub token: Option<String>,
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

async fn resolve_user_stream(
    auth_state: &AuthState,
    hub: &RealtimeHub,
    auth: &AuthContext,
) -> Result<UserEventStream, AuthError> {
    let acl = AclService::new(auth_state.repo.clone());
    let scopes = acl
        .resolve_authorized_scopes(auth.user_id)
        .await
        .map_err(|err| {
            AuthError::Internal(format!("failed to resolve authorized scopes: {err}"))
        })?;
    Ok(hub.subscribe_user_scopes(auth.user_id, scopes))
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
    let event_stream = resolve_user_stream(&auth_state, &hub, &auth).await?;
    let heartbeat_interval = hub.heartbeat_interval();
    let metrics = hub.metrics();

    Ok(ws.on_upgrade(move |socket| {
        handle_ws_connection(socket, event_stream, heartbeat_interval, metrics)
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

async fn handle_ws_connection(
    mut socket: WebSocket,
    mut event_stream: UserEventStream,
    heartbeat_interval: std::time::Duration,
    metrics: Option<std::sync::Arc<crate::observability::MetricsRegistry>>,
) {
    let _ws_guard = ActiveWsConnectionGuard::new(metrics);
    let mut heartbeat = tokio::time::interval(heartbeat_interval);
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Skip the immediate tick at t=0 so the first heartbeat fires after `heartbeat_interval`.
    heartbeat.tick().await;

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
            _ = heartbeat.tick() => {
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
                let hb = LiveDeltaEvent::Heartbeat {
                    server_time_ms: now_timestamp(),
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
    // `event_stream` drops here, automatically pruning empty scopes from `RealtimeHub`.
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
    let event_stream = resolve_user_stream(&auth_state, &hub, &auth).await?;
    let heartbeat_interval = hub.heartbeat_interval();

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);
    tokio::spawn(async move {
        let mut event_stream = event_stream;
        loop {
            tokio::select! {
                () = tx.closed() => {
                    break;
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
