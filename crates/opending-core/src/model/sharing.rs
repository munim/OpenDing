//! Container-level sharing, RBAC roles, and actor types.

use serde::{Deserialize, Serialize};

use crate::model::ids::{AreaId, ProjectId, Timestamp, UserId};

/// Container-level collaboration role per ADR 0003.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareRole {
    /// Full control, membership management, and container lifecycle.
    Owner,
    /// Create, edit, organize, complete, cancel, and trash items within the container.
    Editor,
    /// Read-only access to shared items; may maintain own personal Today overlay.
    Viewer,
}

/// Classification of the actor emitting a [`crate::action::DomainAction`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActorType {
    /// Interactive human user.
    #[default]
    Human,
    /// Automated AI / MCP agent (subject to Trash-only safety guards by default).
    Agent,
    /// External webhook / connector integration.
    Integration,
}

/// Organizational container boundary at which sharing grants attach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShareScope {
    /// Shared Area boundary.
    Area(AreaId),
    /// Shared Project boundary.
    Project(ProjectId),
}

/// Membership grant assigning a [`ShareRole`] to a user on a [`ShareScope`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShareGrant {
    /// Shared container boundary (`Area` or `Project`).
    pub scope: ShareScope,
    /// Grantee user identifier.
    pub user_id: UserId,
    /// Granted RBAC role.
    pub role: ShareRole,
    /// User who granted or last updated this share grant.
    pub granted_by: UserId,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}
