//! Personal Today Overlay (`UserTaskPlan`) and planning bucket types.

use serde::{Deserialize, Serialize};

use crate::calendar::CalendarDate;
use crate::error::DomainError;
use crate::model::ids::{OrderKey, TaskId, Timestamp, UserId};

/// Planning dimension orthogonal to structural parent and lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanningBucket {
    /// Active (Anytime) with no scheduled start date.
    #[default]
    Active,
    /// Scheduled to start on a specific calendar date (Today or Upcoming).
    Scheduled(CalendarDate),
    /// Deferred out of active views until intentionally revisited.
    Someday,
}

/// Per-user daily planning overlay keyed by `(user_id, task_id)`.
///
/// Allows collaborators in shared Areas and Projects to maintain independent
/// Today inclusion, This Evening flags, and manual Today ordering.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserTaskPlan {
    /// Collaborator owning this personal planning overlay.
    pub user_id: UserId,
    /// Target task identifier.
    pub task_id: TaskId,
    /// Personal planning bucket (`Active`, `Scheduled(CalendarDate)`, or `Someday`).
    pub planning: PlanningBucket,
    /// "This Evening" section flag; valid only when scheduled on today's date.
    pub evening_intent: bool,
    /// Optional personal manual sort rank within Today.
    pub today_order: Option<OrderKey>,
    /// Last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}

impl UserTaskPlan {
    /// Returns the composite key `(user_id, task_id)`.
    #[must_use]
    pub const fn key(&self) -> (UserId, TaskId) {
        (self.user_id, self.task_id)
    }

    /// Validates invariants for a given `today` calendar date.
    pub fn validate(&self, today: CalendarDate) -> Result<(), DomainError> {
        if self.evening_intent && self.planning != PlanningBucket::Scheduled(today) {
            return Err(DomainError::InvalidTransition(
                "evening_intent is only valid when scheduled on today's date".to_string(),
            ));
        }
        Ok(())
    }
}
