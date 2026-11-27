//! Axum 0.8 HTTP routes for container sharing, invites, and membership management.

use std::str::FromStr;
use std::sync::Arc;

use axum::extract::{FromRequestParts, Path, State};
use axum::http::StatusCode;
use axum::http::request::Parts;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use opending_core::{ShareGrant, ShareRole, UserId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::Repository;
use crate::sharing::error::{ShareError, ShareResult};
use crate::sharing::service::{
    CreateInviteInput, CreateInviteResult, MemberInfo, ResourceType, ScopeRevokedEvent,
    SharingService,
};

/// Authenticated actor identity injected via Axum request extensions by auth middleware.
///
/// Decouples sharing HTTP handlers from authentication implementation details.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SharingActor {
    /// Authenticated user identifier.
    pub user_id: UserId,
}

impl<S> FromRequestParts<S> for SharingActor
where
    S: Send + Sync,
{
    type Rejection = ShareError;

    async fn from_request_parts(parts: &mut Parts, _state: &S) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<Self>()
            .copied()
            .ok_or(ShareError::Unauthenticated)
    }
}

/// Response body for `GET /api/v1/shares/{resource_type}/{resource_id}/members`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListMembersResponse {
    /// Effective members of the resource.
    pub members: Vec<MemberInfo>,
}

/// Request body for `PATCH /api/v1/shares/{resource_type}/{resource_id}/members/{user_id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeRoleRequest {
    /// New RBAC role (`owner`, `editor`, or `viewer`).
    pub role: ShareRole,
}

/// Response body for `POST /api/v1/shares/invites/{token}/accept` and role changes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareGrantResponse {
    /// Resulting share grant.
    pub grant: ShareGrant,
}

/// Response body for `DELETE /api/v1/shares/{resource_type}/{resource_id}/members/{user_id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveMemberResponse {
    /// Revocation events emitted strictly for scopes the user lost effective access to.
    pub revoked: Vec<ScopeRevokedEvent>,
}

/// Builds the Axum 0.8 router exposing all sharing endpoints under `/api/v1/shares/...`.
pub fn sharing_router<R: Repository + ?Sized + 'static>(service: Arc<SharingService<R>>) -> Router {
    Router::new()
        .route(
            "/api/v1/shares/{resource_type}/{resource_id}/members",
            get(list_members_handler::<R>),
        )
        .route(
            "/api/v1/shares/{resource_type}/{resource_id}/invites",
            post(create_invite_handler::<R>),
        )
        .route(
            "/api/v1/shares/invites/{token}/accept",
            post(accept_invite_handler::<R>),
        )
        .route(
            "/api/v1/shares/{resource_type}/{resource_id}/members/{user_id}",
            patch(change_member_role_handler::<R>).delete(remove_member_handler::<R>),
        )
        .with_state(service)
}

fn parse_resource_path(raw_type: &str, raw_id: &str) -> ShareResult<(ResourceType, Uuid)> {
    let resource_type = ResourceType::from_str(raw_type)?;
    let resource_id = Uuid::parse_str(raw_id)
        .map_err(|err| ShareError::BadRequest(format!("invalid resource_id '{raw_id}': {err}")))?;
    Ok((resource_type, resource_id))
}

fn parse_user_id(raw_id: &str) -> ShareResult<UserId> {
    UserId::from_str(raw_id)
        .map_err(|err| ShareError::BadRequest(format!("invalid user_id '{raw_id}': {err}")))
}

async fn list_members_handler<R: Repository + ?Sized + 'static>(
    actor: SharingActor,
    State(service): State<Arc<SharingService<R>>>,
    Path((raw_type, raw_id)): Path<(String, String)>,
) -> ShareResult<Json<ListMembersResponse>> {
    let (resource_type, resource_id) = parse_resource_path(&raw_type, &raw_id)?;
    let members = service
        .list_members(actor.user_id, resource_type, resource_id)
        .await?;
    Ok(Json(ListMembersResponse { members }))
}

async fn create_invite_handler<R: Repository + ?Sized + 'static>(
    actor: SharingActor,
    State(service): State<Arc<SharingService<R>>>,
    Path((raw_type, raw_id)): Path<(String, String)>,
    Json(input): Json<CreateInviteInput>,
) -> ShareResult<(StatusCode, Json<CreateInviteResult>)> {
    let (resource_type, resource_id) = parse_resource_path(&raw_type, &raw_id)?;
    let result = service
        .create_invite(actor.user_id, resource_type, resource_id, input)
        .await?;
    Ok((StatusCode::CREATED, Json(result)))
}

async fn accept_invite_handler<R: Repository + ?Sized + 'static>(
    actor: SharingActor,
    State(service): State<Arc<SharingService<R>>>,
    Path(token): Path<String>,
) -> ShareResult<Json<ShareGrantResponse>> {
    let grant = service.accept_invite(actor.user_id, &token).await?;
    Ok(Json(ShareGrantResponse { grant }))
}

async fn change_member_role_handler<R: Repository + ?Sized + 'static>(
    actor: SharingActor,
    State(service): State<Arc<SharingService<R>>>,
    Path((raw_type, raw_id, raw_user_id)): Path<(String, String, String)>,
    Json(body): Json<ChangeRoleRequest>,
) -> ShareResult<Json<ShareGrantResponse>> {
    let (resource_type, resource_id) = parse_resource_path(&raw_type, &raw_id)?;
    let target_user_id = parse_user_id(&raw_user_id)?;
    let grant = service
        .change_member_role(
            actor.user_id,
            resource_type,
            resource_id,
            target_user_id,
            body.role,
        )
        .await?;
    Ok(Json(ShareGrantResponse { grant }))
}

async fn remove_member_handler<R: Repository + ?Sized + 'static>(
    actor: SharingActor,
    State(service): State<Arc<SharingService<R>>>,
    Path((raw_type, raw_id, raw_user_id)): Path<(String, String, String)>,
) -> ShareResult<Json<RemoveMemberResponse>> {
    let (resource_type, resource_id) = parse_resource_path(&raw_type, &raw_id)?;
    let target_user_id = parse_user_id(&raw_user_id)?;
    let revoked = service
        .remove_member_or_leave(actor.user_id, resource_type, resource_id, target_user_id)
        .await?;
    Ok(Json(RemoveMemberResponse { revoked }))
}
