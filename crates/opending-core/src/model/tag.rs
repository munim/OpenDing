//! Tag domain entity.

use serde::{Deserialize, Serialize};

use crate::model::ids::{TagId, Timestamp};

/// A hierarchical label that can be directly attached to Areas, Projects, or Tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    /// Unique tag identifier.
    pub id: TagId,
    /// Tag display name.
    pub name: String,
    /// Optional parent tag for hierarchical tag trees.
    pub parent_id: Option<TagId>,
    /// Optional keyboard shortcut slot (`1..=9`).
    pub shortcut_slot: Option<u8>,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}
