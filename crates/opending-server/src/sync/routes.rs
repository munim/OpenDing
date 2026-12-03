//! Axum 0.8 HTTP routes for `/api/v1/sync/snapshot`, `/api/v1/sync/push`, and `/api/v1/sync/pull`.

use std::sync::Arc;

use axum::extract::{FromRef, Query, State};
use axum::routing::{get, post};
use axum::{Json, Router};
use opending_core::wire::{PROTOCOL_VERSION, SyncPullRequest};
use serde::Deserialize;

use crate::auth::{AuthContext, AuthState};
use crate::sync::error::SyncError;
use crate::sync::service::{
    DEFAULT_PULL_LIMIT, PullResponse, PushRequest, PushResponse, SyncService, SyncSnapshotResponse,
};

/// Query parameters for `GET /api/v1/sync/pull`.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PullQuery {
    /// Exclusive lower-bound monotonic `server_seq` cursor (defaults to `0`).
    #[serde(default, alias = "cursor")]
    pub since: Option<i64>,
    /// Maximum number of operations to return (defaults to `500`, max `500`).
    #[serde(default)]
    pub limit: Option<u32>,
}

/// Builds the `/api/v1/sync/*` sub-router parameterized by any state providing
/// [`AuthState`] and `Arc<SyncService>`.
pub fn sync_router<S>() -> Router<S>
where
    S: Clone + Send + Sync + 'static,
    AuthState: FromRef<S>,
    Arc<SyncService>: FromRef<S>,
{
    Router::new()
        .route("/api/v1/sync/snapshot", get(snapshot_handler::<S>))
        .route("/api/v1/sync/push", post(push_handler::<S>))
        .route(
            "/api/v1/sync/pull",
            get(pull_get_handler::<S>).post(pull_post_handler::<S>),
        )
}

async fn snapshot_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
) -> Result<Json<SyncSnapshotResponse>, SyncError>
where
    S: Clone + Send + Sync + 'static,
    Arc<SyncService>: FromRef<S>,
{
    let sync = Arc::<SyncService>::from_ref(&state);
    let snapshot = sync.wire_snapshot(&auth).await?;
    Ok(Json(snapshot))
}

async fn push_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Json(req): Json<PushRequest>,
) -> Result<Json<PushResponse>, SyncError>
where
    S: Clone + Send + Sync + 'static,
    Arc<SyncService>: FromRef<S>,
{
    let sync = Arc::<SyncService>::from_ref(&state);
    let resp = sync.push(&auth, req).await?;
    Ok(Json(resp))
}

async fn pull_get_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Query(query): Query<PullQuery>,
) -> Result<Json<PullResponse>, SyncError>
where
    S: Clone + Send + Sync + 'static,
    Arc<SyncService>: FromRef<S>,
{
    let sync = Arc::<SyncService>::from_ref(&state);
    let since = query.since.unwrap_or(0);
    let limit = query.limit.unwrap_or(DEFAULT_PULL_LIMIT);
    let resp = sync.pull(&auth, since, limit).await?;
    Ok(Json(resp))
}

async fn pull_post_handler<S>(
    State(state): State<S>,
    auth: AuthContext,
    Json(req): Json<SyncPullRequest>,
) -> Result<Json<PullResponse>, SyncError>
where
    S: Clone + Send + Sync + 'static,
    Arc<SyncService>: FromRef<S>,
{
    if req.protocol_version != PROTOCOL_VERSION {
        return Err(SyncError::bad_request(
            "invalid_protocol_version",
            format!(
                "unsupported protocol_version {}, expected {PROTOCOL_VERSION}",
                req.protocol_version
            ),
        ));
    }
    let sync = Arc::<SyncService>::from_ref(&state);
    let since = i64::try_from(req.cursor).unwrap_or(i64::MAX);
    let resp = sync.pull(&auth, since, req.limit).await?;
    Ok(Json(resp))
}
