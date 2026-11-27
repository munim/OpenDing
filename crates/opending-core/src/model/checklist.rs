//! Checklist item domain entity.

use serde::{Deserialize, Serialize};

use crate::model::ids::{ChecklistItemId, TaskId, Timestamp};

/// A lightweight step owned by a single [`crate::model::Task`].
///
/// Has text and completion state, with display ordering tracked via
/// [`crate::model::OrderContext::Checklist`], and no independent start date,
/// deadline, reminder, parent, or tags.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChecklistItem {
    /// Unique checklist item identifier.
    pub id: ChecklistItemId,
    /// Owning task identifier.
    pub task_id: TaskId,
    /// Step text.
    pub text: String,
    /// Completion flag.
    pub completed: bool,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}
