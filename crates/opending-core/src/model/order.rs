//! Manual display ordering entries per view/container context.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::ids::{AreaId, HeadingId, OrderKey, ProjectId, TaskId, Timestamp, UserId};

/// Ordering scope for manual fractional-index (lexorank) sorting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OrderContext {
    /// Global Inbox capture list.
    Inbox,
    /// Direct items inside an Area.
    Area(AreaId),
    /// Direct items/headings inside a Project.
    Project(ProjectId),
    /// Tasks inside a Project Heading.
    Heading(HeadingId),
    /// Checklist items inside a Task.
    Checklist(TaskId),
    /// Tag hierarchy order.
    Tags,
    /// Per-user Personal Today Overlay manual ordering.
    PersonalToday(UserId),
}

/// Fractional-index position of an item within a specific [`OrderContext`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderEntry {
    /// Ordering context.
    pub context: OrderContext,
    /// Identifier of the ordered item within `context`.
    pub item_id: Uuid,
    /// Lexorank position key.
    pub position: OrderKey,
    /// Last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}
