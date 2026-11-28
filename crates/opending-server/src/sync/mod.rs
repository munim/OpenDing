//! Authoritative HTTP sync service (`/api/v1/sync/snapshot`, `/push`, `/pull`).

pub mod error;
pub mod routes;
pub mod service;

#[cfg(test)]
mod tests;

pub use error::SyncError;
pub use routes::{PullQuery, sync_router};
pub use service::{
    DEFAULT_PULL_LIMIT, GLOBAL_WATERMARK_SCOPE, MAX_PULL_LIMIT, MAX_PUSH_BATCH_SIZE,
    PostCommitHook, PullResponse, PushRequest, PushResponse, RejectedOp, RevokedScopeNotice,
    SCOPE_REVOKED_ENTITY_TYPE, SnapshotEntities, SyncService, SyncSnapshotResponse,
};
