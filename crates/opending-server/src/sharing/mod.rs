//! Multi-user container sharing, RBAC authorization policy, invite lifecycle,
//! Personal Today Overlay isolation, and Axum HTTP routes.

pub mod acl;
pub mod error;
pub mod routes;
pub mod service;

#[cfg(test)]
mod tests;

pub use acl::{
    AclService, AssigneeResource, EntityRef, area_scope_key, max_role, project_scope_key,
    role_rank, share_scope_key, user_scope_key,
};
pub use error::{ShareError, ShareResult};
pub use routes::{
    ChangeRoleRequest, ListMembersResponse, RemoveMemberResponse, ShareGrantResponse, SharingActor,
    sharing_router,
};
pub use service::{
    AttributionAction, CreateInviteInput, CreateInviteResult, DEFAULT_INVITE_MAX_USES,
    DEFAULT_INVITE_TTL_SECS, MemberInfo, ResourceType, ScopeRevokedEvent,
    SharedResourceTrashedEvent, SharingService, generate_invite_token, hash_invite_token,
    stamp_area_attribution, stamp_attribution, stamp_project_attribution,
};
