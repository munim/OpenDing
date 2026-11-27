//! Core OpenDing domain model entities and full workspace [`Snapshot`].

pub mod area;
pub mod checklist;
pub mod external_ref;
pub mod heading;
pub mod ids;
pub mod order;
pub mod plan;
pub mod project;
pub mod reminder;
pub mod repeat;
pub mod sharing;
pub mod tag;
pub mod task;

use serde::{Deserialize, Serialize};

pub use area::Area;
pub use checklist::ChecklistItem;
pub use external_ref::{ExternalRef, ExternalSyncMode};
pub use heading::Heading;
pub use ids::{
    ActorId, AreaId, ChecklistItemId, ExternalRefId, HeadingId, OpId, OrderKey, ProjectId,
    ReminderId, RepeatTemplateId, TagId, TaskId, Timestamp, UserId,
};
pub use order::{OrderContext, OrderEntry};
pub use plan::{PlanningBucket, UserTaskPlan};
pub use project::Project;
pub use reminder::{Reminder, ReminderState};
pub use repeat::{MonthlyDayRule, RepeatCadence, RepeatMode, RepeatTargetKind, RepeatTemplate};
pub use sharing::{ActorType, ShareGrant, ShareRole, ShareScope};
pub use tag::Tag;
pub use task::{LifecycleState, OccurrenceMeta, ProcessingState, Task, TaskParent};

/// Complete serializable workspace snapshot for hydration and export across [`crate::ports::StoragePort`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    /// All tasks in the workspace (active, completed, logged, and trashed).
    pub tasks: Vec<Task>,
    /// Per-user Personal Today Overlay records.
    pub user_task_plans: Vec<UserTaskPlan>,
    /// All projects in the workspace.
    pub projects: Vec<Project>,
    /// All areas of responsibility.
    pub areas: Vec<Area>,
    /// All project section headings.
    pub headings: Vec<Heading>,
    /// All task checklist items.
    pub checklist_items: Vec<ChecklistItem>,
    /// All hierarchical tags.
    pub tags: Vec<Tag>,
    /// All task reminders.
    pub reminders: Vec<Reminder>,
    /// All repeat templates.
    pub repeat_templates: Vec<RepeatTemplate>,
    /// Manual ordering keys across contexts.
    pub order_entries: Vec<OrderEntry>,
    /// External system links.
    pub external_refs: Vec<ExternalRef>,
    /// Container sharing grants.
    pub share_grants: Vec<ShareGrant>,
}
