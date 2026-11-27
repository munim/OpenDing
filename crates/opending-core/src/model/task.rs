//! Task domain entity and separated structural/lifecycle dimensions.

use serde::{Deserialize, Serialize};

use crate::calendar::CalendarDate;
use crate::model::ids::{
    AreaId, HeadingId, ProjectId, RepeatTemplateId, TagId, TaskId, Timestamp, UserId,
};

/// Whether a task is still in the capture Inbox or has been processed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessingState {
    /// Unprocessed capture item in Inbox.
    #[default]
    Inbox,
    /// Processed out of Inbox.
    Processed,
}

/// Organizational container (Parent) giving a task its structural home.
///
/// Orthogonal to schedule, planning bucket, and views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskParent {
    /// Task belongs directly to an Area.
    Area(AreaId),
    /// Task belongs to a Project, optionally grouped under a Heading.
    Project {
        /// Owning project identifier.
        project_id: ProjectId,
        /// Optional section heading within the project.
        heading_id: Option<HeadingId>,
    },
}

/// Completion / cancellation lifecycle state for tasks and projects.
///
/// Strictly distinct from Logging (`logged_at`) and Trash (`trashed_at`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum LifecycleState {
    /// Active, not completed or canceled.
    #[default]
    Open,
    /// Finished at the recorded timestamp.
    Completed {
        /// Timestamp when completed.
        at: Timestamp,
    },
    /// Intentionally abandoned at the recorded timestamp.
    Canceled {
        /// Timestamp when canceled.
        at: Timestamp,
    },
}

impl LifecycleState {
    /// Returns `true` if the lifecycle state is [`LifecycleState::Open`].
    #[must_use]
    pub const fn is_open(&self) -> bool {
        matches!(self, Self::Open)
    }

    /// Returns `true` if completed or canceled.
    #[must_use]
    pub const fn is_terminal(&self) -> bool {
        !self.is_open()
    }
}

/// Provenance linking a materialized task occurrence to its [`crate::model::RepeatTemplate`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OccurrenceMeta {
    /// Source repeat template identifier.
    pub template_id: RepeatTemplateId,
    /// Calendar date of this occurrence.
    pub occurrence_date: CalendarDate,
}

/// Actionable unit of work with strictly separated processing, structural parent,
/// deadline, lifecycle, logbook, and trash dimensions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    /// Unique task identifier.
    pub id: TaskId,
    /// Short task title.
    pub title: String,
    /// Optional Markdown notes.
    pub notes: String,
    /// Capture processing state (`Inbox` vs `Processed`).
    pub processing: ProcessingState,
    /// Optional structural parent (`Area` or `Project` + optional `Heading`).
    pub parent: Option<TaskParent>,
    /// Hard calendar deadline, independent of start date.
    pub deadline: Option<CalendarDate>,
    /// Optional effort estimate in minutes.
    pub effort_minutes: Option<u16>,
    /// Lifecycle state (`Open`, `Completed`, or `Canceled`).
    pub lifecycle: LifecycleState,
    /// Logbook archival timestamp (strictly separate from `lifecycle`).
    pub logged_at: Option<Timestamp>,
    /// Recoverable soft-delete timestamp (strictly separate from `logged_at`).
    pub trashed_at: Option<Timestamp>,
    /// Optional collaborator assignee.
    pub assignee_id: Option<UserId>,
    /// Creator user identifier.
    pub created_by: UserId,
    /// Last editor user identifier.
    pub updated_by: UserId,
    /// Collaborator who completed the task, if completed.
    pub completed_by: Option<UserId>,
    /// Occurrence metadata if materialized from a repeat template.
    pub repeat_occurrence: Option<OccurrenceMeta>,
    /// Optional external source URL captured with the task.
    pub source_url: Option<String>,
    /// Direct tags attached explicitly to this task (inherited tags are computed separately).
    pub tag_ids: Vec<TagId>,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}

impl Task {
    /// Returns `true` when the task is in Trash.
    #[must_use]
    pub const fn is_trashed(&self) -> bool {
        self.trashed_at.is_some()
    }

    /// Returns `true` when the task has been archived into the Logbook.
    #[must_use]
    pub const fn is_logged(&self) -> bool {
        self.logged_at.is_some()
    }
}
