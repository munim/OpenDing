//! Project domain entity.

use serde::{Deserialize, Serialize};

use crate::calendar::CalendarDate;
use crate::model::ids::{AreaId, ProjectId, TagId, Timestamp, UserId};
use crate::model::plan::PlanningBucket;
use crate::model::task::LifecycleState;

/// A finite goal that groups tasks (optionally under headings) and can reach
/// completion or cancellation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    /// Unique project identifier.
    pub id: ProjectId,
    /// Project title.
    pub title: String,
    /// Optional Markdown notes.
    pub notes: String,
    /// Optional parent Area.
    pub area_id: Option<AreaId>,
    /// Planning bucket (`Active`, `Scheduled(CalendarDate)`, or `Someday`).
    pub planning: PlanningBucket,
    /// Hard calendar deadline, independent of start date.
    pub deadline: Option<CalendarDate>,
    /// Whether this project is flagged for "This Evening".
    pub evening_intent: bool,
    /// Lifecycle state (`Open`, `Completed`, or `Canceled`).
    pub lifecycle: LifecycleState,
    /// Logbook archival timestamp (strictly separate from `lifecycle`).
    pub logged_at: Option<Timestamp>,
    /// Recoverable soft-delete timestamp (strictly separate from `logged_at`).
    pub trashed_at: Option<Timestamp>,
    /// Direct tags attached to this project.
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
