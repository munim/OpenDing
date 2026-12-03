//! Authenticated WebSocket (`/api/v1/realtime/ws`) and Server-Sent Events
//! (`/api/v1/realtime/sse`) endpoints streaming compact [`LiveDeltaEvent`] frames.

use std::collections::HashMap;
use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{FromRef, Query, State};
use axum::http::header::{AUTHORIZATION, ORIGIN};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::IntoResponse;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::Stream;
use opending_core::{
    AreaId, Project, ProjectId, ShareRole, ShareScope, TaskId, TaskParent, UserId,
};
use serde::Deserialize;
use uuid::Uuid;

use crate::auth::crypto::{now_timestamp, sha256_hex};
use crate::auth::extractor::{
    SESSION_COOKIE_NAME, extract_cookie_value, resolve_auth_context, validate_csrf_origin,
};
use crate::auth::{AuthContext, AuthState, Error as AuthError, Scope};
use crate::realtime::hub::{
    EditingPresenceRecord, LiveDeltaEvent, MAX_PRESENCE_CLIENT_ID_LEN, MAX_PRESENCE_FIELD_LEN,
    PresenceEntityKind, PresenceUpsertOutcome, RealtimeHub, UserEventStream,
};
use crate::sharing::{
    AclService, EntityRef, area_scope_key, max_role, project_scope_key, user_scope_key,
};
use crate::sync::service::effective_compaction_watermark;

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
    /// Optional monotonic client sequence number for ordering WS and HTTP mutations.
    #[serde(default)]
    pub client_seq: Option<u64>,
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
        #[serde(default)]
        client_seq: Option<u64>,
    },
    PresenceClear {
        #[serde(default)]
        entity_kind: Option<PresenceEntityKind>,
        #[serde(default)]
        entity_id: Option<String>,
        #[serde(default)]
        client_id: Option<String>,
        #[serde(default)]
        client_seq: Option<u64>,
    },
}

enum PresenceAuthResult {
    Allowed { scopes: Vec<String> },
    Forbidden,
    NotFound,
}

#[derive(Debug, Clone)]
enum WsCredential {
    Pat { token_hash: String },
    Session { token_hash: String },
}

enum WsMessageOutcome {
    Continue,
    CloseAuthInvalid,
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

fn sanitize_client_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_PRESENCE_CLIENT_ID_LEN {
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
    if trimmed.len() > MAX_PRESENCE_FIELD_LEN {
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

fn push_unique_scope(scopes: &mut Vec<String>, scope: String) {
    if !scopes.contains(&scope) {
        scopes.push(scope);
    }
}

async fn append_area_presence_scopes(
    auth_state: &AuthState,
    area_id: AreaId,
    scopes: &mut Vec<String>,
) -> Result<(), AuthError> {
    push_unique_scope(scopes, area_scope_key(area_id));
    if let Some(area) = auth_state.repo.get_area(area_id).await.map_err(|err| {
        AuthError::Internal(format!("failed to load area for presence scopes: {err}"))
    })? {
        push_unique_scope(scopes, user_scope_key(area.created_by));
    }
    let grants = auth_state
        .repo
        .list_resource_shares(ShareScope::Area(area_id))
        .await
        .map_err(|err| {
            AuthError::Internal(format!(
                "failed to load area share grants for presence scopes: {err}"
            ))
        })?;
    for grant in grants {
        push_unique_scope(scopes, user_scope_key(grant.user_id));
    }
    Ok(())
}

async fn collect_project_presence_scopes(
    auth_state: &AuthState,
    project: &Project,
    extra_user_id: Option<UserId>,
) -> Result<Vec<String>, AuthError> {
    let mut scopes = Vec::new();
    push_unique_scope(&mut scopes, project_scope_key(project.id));
    push_unique_scope(&mut scopes, user_scope_key(project.created_by));
    if let Some(uid) = extra_user_id {
        push_unique_scope(&mut scopes, user_scope_key(uid));
    }
    let grants = auth_state
        .repo
        .list_resource_shares(ShareScope::Project(project.id))
        .await
        .map_err(|err| {
            AuthError::Internal(format!(
                "failed to load project share grants for presence scopes: {err}"
            ))
        })?;
    for grant in grants {
        push_unique_scope(&mut scopes, user_scope_key(grant.user_id));
    }
    if let Some(area_id) = project.area_id {
        append_area_presence_scopes(auth_state, area_id, &mut scopes).await?;
    }
    Ok(scopes)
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
            // Load task ONCE and derive both write role and broadcast scopes from the
            // same consistent hierarchy snapshot.
            let Some(task) = auth_state.repo.get_task(task_id).await.map_err(|err| {
                AuthError::Internal(format!("failed to load task for presence: {err}"))
            })?
            else {
                return Ok(PresenceAuthResult::NotFound);
            };

            let (role, scopes) = match task.parent {
                Some(TaskParent::Project { project_id, .. }) => {
                    let Some(project) =
                        auth_state
                            .repo
                            .get_project(project_id)
                            .await
                            .map_err(|err| {
                                AuthError::Internal(format!(
                                    "failed to load task parent project for presence: {err}"
                                ))
                            })?
                    else {
                        return Ok(PresenceAuthResult::NotFound);
                    };
                    let direct =
                        acl.direct_project_role(&project, user_id)
                            .await
                            .map_err(|err| {
                                AuthError::Internal(format!(
                                    "failed to evaluate direct project ACL for presence: {err}"
                                ))
                            })?;
                    let inherited = match project.area_id {
                        Some(area_id) => {
                            acl.effective_area_role(user_id, area_id)
                                .await
                                .map_err(|err| {
                                    AuthError::Internal(format!(
                                        "failed to evaluate area ACL for presence: {err}"
                                    ))
                                })?
                        }
                        None => None,
                    };
                    let role = max_role(direct, inherited);
                    let scopes = if matches!(role, Some(ShareRole::Owner | ShareRole::Editor)) {
                        collect_project_presence_scopes(auth_state, &project, Some(task.created_by))
                            .await?
                    } else {
                        Vec::new()
                    };
                    (role, scopes)
                }
                Some(TaskParent::Area(area_id)) => {
                    let role = acl
                        .effective_area_role(user_id, area_id)
                        .await
                        .map_err(|err| {
                            AuthError::Internal(format!(
                                "failed to evaluate area ACL for presence: {err}"
                            ))
                        })?;
                    let mut scopes = Vec::new();
                    if matches!(role, Some(ShareRole::Owner | ShareRole::Editor)) {
                        append_area_presence_scopes(auth_state, area_id, &mut scopes).await?;
                        push_unique_scope(&mut scopes, user_scope_key(task.created_by));
                    }
                    (role, scopes)
                }
                None => {
                    let role = if task.created_by == user_id {
                        Some(ShareRole::Owner)
                    } else {
                        None
                    };
                    (role, vec![user_scope_key(task.created_by)])
                }
            };

            match role {
                None => Ok(PresenceAuthResult::NotFound),
                Some(ShareRole::Viewer) => Ok(PresenceAuthResult::Forbidden),
                Some(ShareRole::Owner | ShareRole::Editor) => {
                    Ok(PresenceAuthResult::Allowed { scopes })
                }
            }
        }
        PresenceEntityKind::Project => {
            let project_id = ProjectId::from_uuid(entity_uuid);
            // Load project ONCE and derive both write role and broadcast scopes from the
            // same consistent hierarchy snapshot.
            let Some(project) = auth_state
                .repo
                .get_project(project_id)
                .await
                .map_err(|err| {
                    AuthError::Internal(format!("failed to load project for presence: {err}"))
                })?
            else {
                return Ok(PresenceAuthResult::NotFound);
            };

            let direct = acl
                .direct_project_role(&project, user_id)
                .await
                .map_err(|err| {
                    AuthError::Internal(format!(
                        "failed to evaluate direct project ACL for presence: {err}"
                    ))
                })?;
            let inherited = match project.area_id {
                Some(area_id) => {
                    acl.effective_area_role(user_id, area_id)
                        .await
                        .map_err(|err| {
                            AuthError::Internal(format!(
                                "failed to evaluate area ACL for presence: {err}"
                            ))
                        })?
                }
                None => None,
            };

            match max_role(direct, inherited) {
                None => Ok(PresenceAuthResult::NotFound),
                Some(ShareRole::Viewer) => Ok(PresenceAuthResult::Forbidden),
                Some(ShareRole::Owner | ShareRole::Editor) => {
                    let scopes =
                        collect_project_presence_scopes(auth_state, &project, None).await?;
                    Ok(PresenceAuthResult::Allowed { scopes })
                }
            }
        }
    }
}

async fn filter_outgoing_event_for_user(
    auth_state: &AuthState,
    user_id: UserId,
    snapshot_revision: u64,
    shown_entities: &mut HashMap<(PresenceEntityKind, String), (u64, bool)>,
    event: LiveDeltaEvent,
) -> Option<LiveDeltaEvent> {
    match event {
        LiveDeltaEvent::PresenceUpdate {
            entity_kind,
            entity_id,
            editors,
            revision,
            server_time_ms,
        } => {
            let entity_key = (entity_kind, entity_id.clone());
            // Enforce both snapshot revision floor and per-entity max seen revision BEFORE
            // mutating visibility state so out-of-order stale clears never erase newer visibility.
            let min_rev = shown_entities
                .get(&entity_key)
                .map_or(snapshot_revision, |&(max_seen, _)| {
                    max_seen.max(snapshot_revision)
                });
            if revision <= min_rev {
                return None;
            }

            if editors.is_empty() {
                let was_shown = shown_entities
                    .get(&entity_key)
                    .is_some_and(|&(_, shown)| shown);
                shown_entities.insert(entity_key, (revision, false));
                // Only emit an empty clear update if this connection previously displayed an active
                // editor for this entity; otherwise drop silently so unseen UUIDs/timing never leak.
                if was_shown {
                    return Some(LiveDeltaEvent::PresenceUpdate {
                        entity_kind,
                        entity_id,
                        editors,
                        revision,
                        server_time_ms,
                    });
                }
                return None;
            }
            let can_read = match Uuid::parse_str(&entity_id) {
                Ok(uuid) => {
                    let entity_ref = match entity_kind {
                        PresenceEntityKind::Task => EntityRef::Task(TaskId::from_uuid(uuid)),
                        PresenceEntityKind::Project => {
                            EntityRef::Project(ProjectId::from_uuid(uuid))
                        }
                    };
                    AclService::new(auth_state.repo.clone())
                        .can_read(user_id, entity_ref)
                        .await
                        .unwrap_or(false)
                }
                Err(_) => false,
            };
            if can_read {
                shown_entities.insert(entity_key, (revision, true));
                Some(LiveDeltaEvent::PresenceUpdate {
                    entity_kind,
                    entity_id,
                    editors,
                    revision,
                    server_time_ms,
                })
            } else {
                let was_shown = shown_entities
                    .get(&entity_key)
                    .is_some_and(|&(_, shown)| shown);
                shown_entities.insert(entity_key, (revision, false));
                if was_shown {
                    // Clear a previously displayed indicator without disclosing live editors.
                    Some(LiveDeltaEvent::PresenceUpdate {
                        entity_kind,
                        entity_id,
                        editors: Vec::new(),
                        revision,
                        server_time_ms,
                    })
                } else {
                    // Subscriber never saw this entity on this connection and lacks read access -> drop silently.
                    None
                }
            }
        }
        event @ LiveDeltaEvent::OpsAvailable { .. } => {
            // V1 realtime has no client cursor, so a live delta could skip a snapshot
            // barrier. Use the same scopes as pull, resolving them again after any rejoin.
            let acl = AclService::new(auth_state.repo.clone());
            if let Ok(scopes) = acl.resolve_authorized_scopes(user_id).await
                && matches!(
                    effective_compaction_watermark(auth_state.repo.as_ref(), &scopes).await,
                    Ok(0)
                )
            {
                Some(event)
            } else {
                Some(LiveDeltaEvent::ResyncRequired {
                    reason: "pull_required".into(),
                })
            }
        }
        other => Some(other),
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

    let now_ms = now_timestamp();
    if hub.is_user_presence_rate_limited(auth.user_id, now_ms) {
        return Err(AuthError::rate_limited(
            1,
            "presence mutation rate limit exceeded",
        ));
    }

    let canonical_id = entity_uuid.to_string();
    match body.action {
        PresenceHttpAction::Heartbeat => {
            let display_name = resolve_display_name(&auth_state, auth.user_id).await;
            for attempt in 0..2 {
                let epoch = hub.invalidation_epoch();
                let scopes = match authorize_presence_target(
                    &auth_state,
                    auth.user_id,
                    body.entity_kind,
                    entity_uuid,
                )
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

                match hub.upsert_presence_with_epoch(
                    body.entity_kind,
                    canonical_id.clone(),
                    auth.user_id,
                    display_name.clone(),
                    client_id.clone(),
                    field.clone(),
                    scopes,
                    None,
                    body.client_seq,
                    Some(epoch),
                    now_timestamp(),
                ) {
                    PresenceUpsertOutcome::Accepted(_)
                    | PresenceUpsertOutcome::Throttled(_)
                    | PresenceUpsertOutcome::StaleSequence => break,
                    PresenceUpsertOutcome::StaleEpoch => {
                        if attempt == 0 {
                            continue;
                        }
                        break;
                    }
                    PresenceUpsertOutcome::RateLimited => {
                        return Err(AuthError::rate_limited(
                            1,
                            "presence mutation rate limit exceeded",
                        ));
                    }
                    PresenceUpsertOutcome::LimitExceeded => {
                        return Err(AuthError::rate_limited(
                            5,
                            "active editing presence lease limit exceeded",
                        ));
                    }
                    PresenceUpsertOutcome::Invalid => {
                        return Err(AuthError::bad_request(
                            "invalid_presence",
                            "invalid presence payload",
                        ));
                    }
                }
            }
        }
        PresenceHttpAction::Clear => {
            match authorize_presence_target(
                &auth_state,
                auth.user_id,
                body.entity_kind,
                entity_uuid,
            )
            .await?
            {
                PresenceAuthResult::Allowed { .. } => {}
                PresenceAuthResult::Forbidden => {
                    return Err(AuthError::forbidden(
                        "forbidden",
                        "write access is required to publish editing presence",
                    ));
                }
                PresenceAuthResult::NotFound => {
                    return Err(AuthError::not_found("not_found", "entity not found"));
                }
            }
            hub.clear_presence_entry(
                body.entity_kind,
                &canonical_id,
                auth.user_id,
                &client_id,
                body.client_seq,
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
) -> Result<(AuthContext, WsCredential), AuthError> {
    let session_cookie = extract_cookie_value(headers, SESSION_COOKIE_NAME);
    let (auth, credential) = if let Some(auth_header) = headers.get(AUTHORIZATION) {
        let auth = resolve_auth_context(auth_state, &Method::GET, headers).await?;
        let token = auth_header
            .to_str()
            .ok()
            .and_then(|s| s.trim().split_once(' '))
            .map(|(_, tok)| tok.trim())
            .unwrap_or_default();
        (
            auth,
            WsCredential::Pat {
                token_hash: sha256_hex(token.as_bytes()),
            },
        )
    } else if let Some(cookie_token) = session_cookie {
        let auth = resolve_auth_context(auth_state, &Method::GET, headers).await?;
        (
            auth,
            WsCredential::Session {
                token_hash: sha256_hex(cookie_token.as_bytes()),
            },
        )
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
        let auth = resolve_auth_context(auth_state, &Method::GET, &synthetic).await?;
        (
            auth,
            WsCredential::Pat {
                token_hash: sha256_hex(token.as_bytes()),
            },
        )
    } else {
        let auth = resolve_auth_context(auth_state, &Method::GET, headers).await?;
        (
            auth,
            WsCredential::Pat {
                token_hash: String::new(),
            },
        )
    };

    if auth.via_cookie && headers.contains_key(ORIGIN) {
        validate_csrf_origin(auth_state, headers)?;
    }

    auth.require_scope(Scope::Sync)?;
    Ok((auth, credential))
}

async fn revalidate_ws_credential(
    auth_state: &AuthState,
    user_id: UserId,
    credential: &WsCredential,
) -> bool {
    let now = now_timestamp();
    let Ok(Some(user)) = auth_state.repo.get_user_by_id(user_id).await else {
        return false;
    };
    if user.disabled_at.is_some() {
        return false;
    }

    match credential {
        WsCredential::Pat { token_hash } => {
            let Ok(Some(pat)) = auth_state.repo.get_pat_by_token_hash(token_hash).await else {
                return false;
            };
            pat.user_id == user_id
                && pat.revoked_at.is_none()
                && pat.expires_at.is_none_or(|exp| exp > now)
        }
        WsCredential::Session { token_hash } => {
            let Ok(Some(session)) = auth_state.repo.get_session_by_token_hash(token_hash).await
            else {
                return false;
            };
            session.user_id == user_id && session.revoked_at.is_none() && session.expires_at > now
        }
    }
}

async fn resolve_user_stream_and_presence(
    auth_state: &AuthState,
    hub: &RealtimeHub,
    auth: &AuthContext,
) -> Result<(UserEventStream, Vec<EditingPresenceRecord>, u64), AuthError> {
    let acl = AclService::new(auth_state.repo.clone());
    let scopes = acl
        .resolve_authorized_scopes(auth.user_id)
        .await
        .map_err(|err| {
            AuthError::Internal(format!("failed to resolve authorized scopes: {err}"))
        })?;
    let stream = hub.subscribe_user_scopes(auth.user_id, scopes.iter().cloned());
    let (candidates, revision) = hub.snapshot_presence_for_scopes(&scopes, now_timestamp());

    // Re-check live ACL visibility per candidate entity so moved/deleted/revoked entities
    // never leak through cached scopes in `PresenceSnapshot`.
    let mut entity_allowed: HashMap<(PresenceEntityKind, String), bool> = HashMap::new();
    let mut verified = Vec::with_capacity(candidates.len());
    for record in candidates {
        let cache_key = (record.entity_kind, record.entity_id.clone());
        let allowed = if let Some(&cached) = entity_allowed.get(&cache_key) {
            cached
        } else {
            let can_read = match Uuid::parse_str(&record.entity_id) {
                Ok(uuid) => {
                    let entity_ref = match record.entity_kind {
                        PresenceEntityKind::Task => EntityRef::Task(TaskId::from_uuid(uuid)),
                        PresenceEntityKind::Project => {
                            EntityRef::Project(ProjectId::from_uuid(uuid))
                        }
                    };
                    acl.can_read(auth.user_id, entity_ref)
                        .await
                        .unwrap_or(false)
                }
                Err(_) => false,
            };
            entity_allowed.insert(cache_key, can_read);
            can_read
        };
        if allowed {
            verified.push(record);
        }
    }

    Ok((stream, verified, revision))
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
    let (auth, credential) = authenticate_realtime(&auth_state, &headers, &query).await?;
    let (event_stream, initial_presence, snapshot_revision) =
        resolve_user_stream_and_presence(&auth_state, &hub, &auth).await?;
    let display_name = resolve_display_name(&auth_state, auth.user_id).await;
    let user_id = auth.user_id;

    Ok(ws.on_upgrade(move |socket| {
        handle_ws_connection(
            socket,
            auth_state,
            hub,
            user_id,
            credential,
            display_name,
            event_stream,
            initial_presence,
            snapshot_revision,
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
    credential: &WsCredential,
    display_name: &str,
    conn_id: u64,
    text: &str,
) -> WsMessageOutcome {
    let Ok(msg) = serde_json::from_str::<WsClientMessage>(text) else {
        return WsMessageOutcome::Continue;
    };

    if !revalidate_ws_credential(auth_state, user_id, credential).await {
        return WsMessageOutcome::CloseAuthInvalid;
    }

    let now_ms = now_timestamp();
    if hub.is_user_presence_rate_limited(user_id, now_ms) {
        return WsMessageOutcome::Continue;
    }

    match msg {
        WsClientMessage::PresenceHeartbeat {
            entity_kind,
            entity_id,
            client_id,
            field,
            client_seq,
        } => {
            let Some(client_id) = sanitize_client_id(&client_id) else {
                return WsMessageOutcome::Continue;
            };
            let Ok(field) = sanitize_field(field.as_deref()) else {
                return WsMessageOutcome::Continue;
            };
            let Ok(entity_uuid) = Uuid::parse_str(entity_id.trim()) else {
                return WsMessageOutcome::Continue;
            };
            let canonical_id = entity_uuid.to_string();
            for attempt in 0..2 {
                let epoch = hub.invalidation_epoch();
                let Ok(PresenceAuthResult::Allowed { scopes }) =
                    authorize_presence_target(auth_state, user_id, entity_kind, entity_uuid).await
                else {
                    return WsMessageOutcome::Continue;
                };
                match hub.upsert_presence_with_epoch(
                    entity_kind,
                    canonical_id.clone(),
                    user_id,
                    display_name.to_string(),
                    client_id.clone(),
                    field.clone(),
                    scopes,
                    Some(conn_id),
                    client_seq,
                    Some(epoch),
                    now_timestamp(),
                ) {
                    PresenceUpsertOutcome::StaleEpoch if attempt == 0 => continue,
                    _ => break,
                }
            }
        }
        WsClientMessage::PresenceClear {
            entity_kind,
            entity_id,
            client_id,
            client_seq,
        } => {
            let clean_client_id = client_id.as_deref().and_then(sanitize_client_id);
            if let (Some(kind), Some(raw_id)) = (entity_kind, entity_id) {
                let Ok(entity_uuid) = Uuid::parse_str(raw_id.trim()) else {
                    return WsMessageOutcome::Continue;
                };
                let canonical_id = entity_uuid.to_string();
                if let Some(cid) = clean_client_id {
                    hub.clear_presence_entry(
                        kind,
                        &canonical_id,
                        user_id,
                        &cid,
                        client_seq,
                        now_ms,
                    );
                } else if hub.check_mutation_rate_limit(user_id, now_ms) {
                    hub.clear_connection_entity_presence(conn_id, kind, &canonical_id, now_ms);
                }
            } else {
                hub.clear_connection_and_client_presence(
                    conn_id,
                    user_id,
                    clean_client_id.as_deref(),
                    client_seq,
                    now_ms,
                );
            }
        }
    }

    WsMessageOutcome::Continue
}

#[allow(clippy::too_many_arguments)]
async fn handle_ws_connection(
    mut socket: WebSocket,
    auth_state: AuthState,
    hub: RealtimeHub,
    user_id: UserId,
    credential: WsCredential,
    display_name: String,
    mut event_stream: UserEventStream,
    initial_presence: Vec<EditingPresenceRecord>,
    snapshot_revision: u64,
) {
    let _ws_guard = ActiveWsConnectionGuard::new(hub.metrics());
    let conn_id = hub.allocate_connection_id();
    let _presence_guard = WsPresenceGuard {
        hub: hub.clone(),
        conn_id,
    };

    let mut shown_entities: HashMap<(PresenceEntityKind, String), (u64, bool)> = initial_presence
        .iter()
        .map(|rec| {
            (
                (rec.entity_kind, rec.entity_id.clone()),
                (snapshot_revision, true),
            )
        })
        .collect();

    if !initial_presence.is_empty() {
        if !revalidate_ws_credential(&auth_state, user_id, &credential).await {
            let _ = socket.send(Message::Close(None)).await;
            return;
        }
        let snapshot = LiveDeltaEvent::PresenceSnapshot {
            entries: initial_presence,
            revision: snapshot_revision,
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

    loop {
        tokio::select! {
            maybe_event = event_stream.next_event() => {
                let Some(event) = maybe_event else {
                    break;
                };
                if matches!(&event, LiveDeltaEvent::PresenceUpdate { .. })
                    && !revalidate_ws_credential(&auth_state, user_id, &credential).await
                {
                    let _ = socket.send(Message::Close(None)).await;
                    break;
                }
                let Some(filtered) = filter_outgoing_event_for_user(
                    &auth_state,
                    user_id,
                    snapshot_revision,
                    &mut shown_entities,
                    event,
                )
                .await
                else {
                    continue;
                };
                let Ok(payload) = serde_json::to_string(&filtered) else {
                    continue;
                };
                if socket.send(Message::Text(payload.into())).await.is_err() {
                    break;
                }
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
                            let outcome = handle_ws_client_message(
                                &auth_state,
                                &hub,
                                user_id,
                                &credential,
                                &display_name,
                                conn_id,
                                &text,
                            )
                            .await;
                            if matches!(outcome, WsMessageOutcome::CloseAuthInvalid) {
                                let _ = socket.send(Message::Close(None)).await;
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
    let (auth, credential) = authenticate_realtime(&auth_state, &headers, &query).await?;
    let (event_stream, initial_presence, snapshot_revision) =
        resolve_user_stream_and_presence(&auth_state, &hub, &auth).await?;
    let heartbeat_interval = hub.heartbeat_interval();

    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Event, Infallible>>(64);
    let user_id = auth.user_id;
    tokio::spawn(async move {
        let mut event_stream = event_stream;
        let credential = credential;
        let mut shown_entities: HashMap<(PresenceEntityKind, String), (u64, bool)> =
            initial_presence
                .iter()
                .map(|rec| {
                    (
                        (rec.entity_kind, rec.entity_id.clone()),
                        (snapshot_revision, true),
                    )
                })
                .collect();
        if !initial_presence.is_empty() {
            if !revalidate_ws_credential(&auth_state, user_id, &credential).await {
                return;
            }
            let snapshot = LiveDeltaEvent::PresenceSnapshot {
                entries: initial_presence,
                revision: snapshot_revision,
                server_time_ms: now_timestamp(),
            };
            if let Ok(sse_event) = Event::default().json_data(&snapshot)
                && tx.send(Ok(sse_event)).await.is_err()
            {
                return;
            }
        }

        let mut heartbeat_prune = tokio::time::interval(heartbeat_interval);
        heartbeat_prune.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        heartbeat_prune.tick().await;

        loop {
            tokio::select! {
                () = tx.closed() => {
                    break;
                }
                _ = heartbeat_prune.tick() => {
                    hub.prune_expired_presence(now_timestamp());
                }
                maybe_event = event_stream.next_event() => {
                    let Some(event) = maybe_event else {
                        break;
                    };
                    if matches!(&event, LiveDeltaEvent::PresenceUpdate { .. })
                        && !revalidate_ws_credential(&auth_state, user_id, &credential).await
                    {
                        break;
                    }
                    let Some(filtered) = filter_outgoing_event_for_user(
                        &auth_state,
                        user_id,
                        snapshot_revision,
                        &mut shown_entities,
                        event,
                    )
                    .await
                    else {
                        continue;
                    };
                    let Ok(sse_event) = Event::default().json_data(&filtered) else {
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
