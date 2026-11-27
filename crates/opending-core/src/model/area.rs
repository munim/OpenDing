//! Area domain entity.

use serde::{Deserialize, Serialize};

use crate::model::ids::{AreaId, TagId, Timestamp, UserId};

/// An ongoing area of responsibility that groups tasks and projects without a
/// terminal completion state, deadline, or notes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Area {
    /// Unique area identifier.
    pub id: AreaId,
    /// Area display name.
    pub name: String,
    /// Direct tags attached to this area (inherited by descendant projects and tasks).
    pub tag_ids: Vec<TagId>,
    /// Creator user identifier.
    pub created_by: UserId,
    /// Last editor user identifier.
    pub updated_by: UserId,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}
