//! Domain commands (`DomainAction`), operation metadata, op-log entries, and
//! safety/capability guards.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::calendar::{CalendarDate, IanaTz, LocalWallTime};
use crate::error::DomainError;
use crate::model::{
    ActorId, ActorType, AreaId, ChecklistItemId, ExternalRefId, ExternalSyncMode, HeadingId,
    MonthlyDayRule, OpId, OrderContext, OrderKey, PlanningBucket, ProcessingState, ProjectId,
    ReminderId, RepeatCadence, RepeatMode, RepeatTargetKind, RepeatTemplateId, TagId, TaskId,
    TaskParent, Timestamp, UserId,
};

/// Explicit three-state patch for nullable fields in update actions.
///
/// Avoids the ambiguous `Option<Option<T>>` JSON roundtrip pitfall.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldPatch<T> {
    /// Leave the field unchanged.
    #[default]
    Unchanged,
    /// Set the field to a concrete value.
    Set(T),
    /// Clear the nullable field to `None`.
    Clear,
}

/// Target entity for [`DomainAction::SetItemTags`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TagTarget {
    /// Direct tags on a task.
    Task(TaskId),
    /// Direct tags on a project.
    Project(ProjectId),
    /// Direct tags on an area.
    Area(AreaId),
}

/// Target entity for [`DomainAction::PurgeTrashed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PurgeTarget {
    /// Permanently purge a trashed task.
    Task(TaskId),
    /// Permanently purge a trashed project.
    Project(ProjectId),
    /// Permanently purge a trashed heading.
    Heading(HeadingId),
}

/// Operation metadata attached to every domain command in the op-log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ActionMetadata {
    /// Globally unique idempotent operation ID (UUIDv7).
    pub op_id: OpId,
    /// Identifier of the actor initiating the operation.
    pub actor_id: ActorId,
    /// Classification of the actor (`Human`, `Agent`, or `Integration`).
    pub actor_type: ActorType,
    /// Wall-clock/HLC timestamp in UTC epoch milliseconds.
    pub timestamp_ms: Timestamp,
}

/// Local operation-log queue entry stored by [`crate::ports::StoragePort`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpLogEntry {
    /// Operation metadata.
    pub meta: ActionMetadata,
    /// Command payload.
    pub action: DomainAction,
    /// Whether this entry has been acknowledged by the sync server.
    pub synced: bool,
}

/// Capability flags evaluated when validating privileged actions.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActorCapabilities {
    /// Explicit grant permitting permanent purge of already-trashed items.
    ///
    /// Agents (`ActorType::Agent`) are Trash-only by default (ADR 0006) and must
    /// have `allow_permanent_purge = true` to execute [`DomainAction::PurgeTrashed`].
    pub allow_permanent_purge: bool,
}

/// Exhaustive set of 38 domain mutations supported by `opending-core`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DomainAction {
    /// Create a new task (in Inbox or directly processed under a parent).
    CreateTask {
        /// New task identifier.
        task_id: TaskId,
        /// Initial title.
        title: String,
        /// Initial Markdown notes.
        notes: String,
        /// Initial processing state (`Inbox` or `Processed`).
        processing: ProcessingState,
        /// Optional structural parent.
        parent: Option<TaskParent>,
        /// Optional deadline.
        deadline: Option<CalendarDate>,
        /// Optional effort estimate in minutes.
        effort_minutes: Option<u16>,
        /// Optional assignee user ID.
        assignee_id: Option<UserId>,
        /// Optional source URL.
        source_url: Option<String>,
        /// Initial direct tags.
        tag_ids: Vec<TagId>,
    },

    /// Update a task's title, notes, assignee, or source URL.
    UpdateTaskContent {
        /// Target task identifier.
        task_id: TaskId,
        /// Optional new title.
        title: Option<String>,
        /// Optional new Markdown notes.
        notes: Option<String>,
        /// Patch for assignee.
        assignee_id: FieldPatch<UserId>,
        /// Patch for source URL.
        source_url: FieldPatch<String>,
    },

    /// Update a user's Personal Today Overlay (`UserTaskPlan`) for a task.
    AssignPersonalPlan {
        /// Owning user identifier.
        user_id: UserId,
        /// Target task identifier.
        task_id: TaskId,
        /// Personal planning bucket (`Active`, `Scheduled(date)`, or `Someday`).
        planning: PlanningBucket,
        /// "This Evening" intent (valid only when scheduled on today's date).
        evening_intent: bool,
        /// Patch for manual Today ordering key.
        today_order: FieldPatch<OrderKey>,
    },

    /// Set or clear a task's hard calendar deadline.
    AssignDeadline {
        /// Target task identifier.
        task_id: TaskId,
        /// New deadline (`None` clears the deadline).
        deadline: Option<CalendarDate>,
    },

    /// Set or clear a task's effort estimate in minutes.
    SetEffort {
        /// Target task identifier.
        task_id: TaskId,
        /// Effort estimate in minutes (`None` clears).
        effort_minutes: Option<u16>,
    },

    /// Move a task to a structural parent (or out to no parent) and update processing state.
    MoveTask {
        /// Target task identifier.
        task_id: TaskId,
        /// New structural parent (`None` removes parent).
        parent: Option<TaskParent>,
        /// Updated processing state (`Inbox` or `Processed`).
        processing: ProcessingState,
    },

    /// Mark a task as completed.
    CompleteTask {
        /// Target task identifier.
        task_id: TaskId,
        /// Collaborator who completed the task.
        completed_by: UserId,
    },

    /// Mark a task as intentionally canceled.
    CancelTask {
        /// Target task identifier.
        task_id: TaskId,
    },

    /// Reopen a completed or canceled task back to `Open`.
    ReopenTask {
        /// Target task identifier.
        task_id: TaskId,
    },

    /// Archive completed/canceled tasks and/or projects into the Logbook.
    LogCompleted {
        /// Completed or canceled task IDs to log.
        task_ids: Vec<TaskId>,
        /// Completed or canceled project IDs to log.
        project_ids: Vec<ProjectId>,
    },

    /// Soft-delete a task into recoverable Trash.
    TrashTask {
        /// Target task identifier.
        task_id: TaskId,
    },

    /// Restore a soft-deleted task from Trash.
    RestoreTask {
        /// Target task identifier.
        task_id: TaskId,
    },

    /// Permanently erase an already-trashed task or project.
    PurgeTrashed {
        /// Trashed entity target.
        target: PurgeTarget,
    },

    /// Convert an existing task (and its checklist items) into a new Project.
    ConvertTaskToProject {
        /// Source task identifier.
        task_id: TaskId,
        /// Newly assigned project identifier.
        new_project_id: ProjectId,
        /// Optional Area to place the resulting project into.
        area_id: Option<AreaId>,
    },

    /// Create a new project.
    CreateProject {
        /// New project identifier.
        project_id: ProjectId,
        /// Project title.
        title: String,
        /// Project Markdown notes.
        notes: String,
        /// Optional parent Area.
        area_id: Option<AreaId>,
        /// Initial planning bucket.
        planning: PlanningBucket,
        /// Optional hard deadline.
        deadline: Option<CalendarDate>,
        /// Initial direct tags.
        tag_ids: Vec<TagId>,
    },

    /// Update a project's metadata, parent area, planning bucket, or deadline.
    UpdateProject {
        /// Target project identifier.
        project_id: ProjectId,
        /// Optional new title.
        title: Option<String>,
        /// Optional new Markdown notes.
        notes: Option<String>,
        /// Patch for parent Area.
        area_id: FieldPatch<AreaId>,
        /// Optional new planning bucket.
        planning: Option<PlanningBucket>,
        /// Patch for deadline.
        deadline: FieldPatch<CalendarDate>,
        /// Optional update to evening intent flag.
        evening_intent: Option<bool>,
    },

    /// Mark a project as completed.
    CompleteProject {
        /// Target project identifier.
        project_id: ProjectId,
    },

    /// Create a new Area of responsibility.
    CreateArea {
        /// New area identifier.
        area_id: AreaId,
        /// Area display name.
        name: String,
        /// Initial direct tags.
        tag_ids: Vec<TagId>,
    },

    /// Rename an existing Area.
    UpdateArea {
        /// Target area identifier.
        area_id: AreaId,
        /// New area display name.
        name: String,
    },

    /// Create a new section Heading inside a Project.
    CreateHeading {
        /// New heading identifier.
        heading_id: HeadingId,
        /// Owning project identifier.
        project_id: ProjectId,
        /// Heading title.
        title: String,
    },

    /// Rename an existing Heading.
    RenameHeading {
        /// Target heading identifier.
        heading_id: HeadingId,
        /// Updated heading title.
        title: String,
    },

    /// Archive a Heading within its Project.
    ArchiveHeading {
        /// Target heading identifier.
        heading_id: HeadingId,
    },

    /// Restore an archived Heading within its Project.
    UnarchiveHeading {
        /// Target heading identifier.
        heading_id: HeadingId,
    },

    /// Soft-delete an archived Heading into recoverable Trash.
    TrashHeading {
        /// Target heading identifier.
        heading_id: HeadingId,
        /// When `true`, cascade Trash to open child tasks; when `false`, detach them to project root.
        trash_open_tasks: bool,
    },

    /// Restore a soft-deleted Heading from Trash back to Archived state.
    RestoreHeading {
        /// Target heading identifier.
        heading_id: HeadingId,
    },

    /// Create or update a checklist item owned by a task.
    UpsertChecklistItem {
        /// Checklist item identifier.
        item_id: ChecklistItemId,
        /// Owning task identifier.
        task_id: TaskId,
        /// Step text.
        text: String,
        /// Completion state.
        completed: bool,
    },

    /// Toggle or explicitly set a checklist item's completion flag.
    ToggleChecklistItem {
        /// Target checklist item identifier.
        item_id: ChecklistItemId,
        /// New completion state.
        completed: bool,
    },

    /// Delete a checklist item from its owning task.
    DeleteChecklistItem {
        /// Target checklist item identifier.
        item_id: ChecklistItemId,
    },

    /// Create or update a Tag definition.
    UpsertTag {
        /// Tag identifier.
        tag_id: TagId,
        /// Tag display name.
        name: String,
        /// Optional parent tag identifier.
        parent_id: Option<TagId>,
        /// Optional keyboard shortcut slot (`1..=9`).
        shortcut_slot: Option<u8>,
    },

    /// Delete a Tag, detach its direct associations, and promote its child tags.
    DeleteTag {
        /// Tag identifier.
        tag_id: TagId,
    },

    /// Replace the direct tag set attached to a Task, Project, or Area.
    SetItemTags {
        /// Target entity (`Task`, `Project`, or `Area`).
        target: TagTarget,
        /// Complete list of direct tag IDs.
        tag_ids: Vec<TagId>,
    },

    /// Update the fractional-index position of an item in an ordering context.
    ReorderItem {
        /// Ordering context.
        context: OrderContext,
        /// Identifier of the ordered item.
        item_id: Uuid,
        /// New lexorank position key.
        position: OrderKey,
    },

    /// Create or update a reminder attached to a task.
    UpsertReminder {
        /// Reminder identifier.
        reminder_id: ReminderId,
        /// Associated task identifier.
        task_id: TaskId,
        /// Local wall-clock time (`HH:MM`).
        time: LocalWallTime,
        /// IANA timezone.
        timezone: IanaTz,
    },

    /// Dismiss a reminder.
    DismissReminder {
        /// Target reminder identifier.
        reminder_id: ReminderId,
    },

    /// Snooze a reminder until a future UTC timestamp.
    SnoozeReminder {
        /// Target reminder identifier.
        reminder_id: ReminderId,
        /// Target snooze wake timestamp (UTC epoch ms).
        until: Timestamp,
    },

    /// Create or update a Repeat Template.
    UpsertRepeatTemplate {
        /// Repeat template identifier.
        template_id: RepeatTemplateId,
        /// Entity kind materialized by this template.
        target_kind: RepeatTargetKind,
        /// Prototype title.
        title: String,
        /// Prototype notes.
        notes: String,
        /// Optional structural parent.
        parent: Option<TaskParent>,
        /// Recurrence scheduling mode.
        mode: RepeatMode,
        /// Recurrence cadence.
        cadence: RepeatCadence,
        /// Optional deadline offset in days after occurrence start date.
        deadline_offset_days: Option<u16>,
        /// Optional local wall-clock reminder time.
        reminder_time: Option<LocalWallTime>,
        /// Optional inclusive end date.
        end_date: Option<CalendarDate>,
    },

    /// Pause or resume occurrence generation for a Repeat Template.
    PauseRepeatTemplate {
        /// Target repeat template identifier.
        template_id: RepeatTemplateId,
        /// `true` to pause, `false` to resume.
        paused: bool,
    },

    /// Permanently stop a Repeat Template from generating future occurrences.
    StopRepeatTemplate {
        /// Target repeat template identifier.
        template_id: RepeatTemplateId,
    },

    /// Create or update an external integration link for a task.
    UpsertExternalRef {
        /// External reference identifier.
        external_ref_id: ExternalRefId,
        /// Linked OpenDing task identifier.
        task_id: TaskId,
        /// External provider key (e.g., `"github"`, `"jira"`).
        provider: String,
        /// Provider-specific external entity identifier.
        external_id: String,
        /// Canonical web URL.
        external_url: String,
        /// Optional last observed remote status.
        remote_status: Option<String>,
        /// Sync mode (`LinkOnly` or `TwoWayComplete`).
        sync_mode: ExternalSyncMode,
    },
}

impl DomainAction {
    /// Validates action-level invariants and actor capability requirements.
    ///
    /// For [`DomainAction::PurgeTrashed`], callers must additionally verify that
    /// the target entity is already trashed via [`Self::validate_purge_trashed`].
    pub fn validate(
        &self,
        meta: &ActionMetadata,
        capabilities: ActorCapabilities,
    ) -> Result<(), DomainError> {
        match self {
            Self::PurgeTrashed { .. } => {
                if meta.actor_type == ActorType::Agent && !capabilities.allow_permanent_purge {
                    return Err(DomainError::PermissionDenied(
                        "agent actors require explicit purge capability to permanently purge trashed items"
                            .to_string(),
                    ));
                }
                Ok(())
            }
            Self::AssignPersonalPlan {
                planning,
                evening_intent,
                ..
            } => {
                if *evening_intent && !matches!(planning, PlanningBucket::Scheduled(_)) {
                    return Err(DomainError::InvalidTransition(
                        "evening_intent requires a scheduled planning bucket".to_string(),
                    ));
                }
                Ok(())
            }
            Self::CreateArea { name, .. } | Self::UpdateArea { name, .. } => {
                if name.trim().is_empty() {
                    return Err(DomainError::InvalidInput(
                        "area name must not be empty".to_string(),
                    ));
                }
                Ok(())
            }
            Self::UpsertTag {
                name,
                shortcut_slot,
                ..
            } => {
                if name.trim().is_empty() {
                    return Err(DomainError::InvalidInput(
                        "tag name must not be empty".to_string(),
                    ));
                }
                if let Some(slot) = shortcut_slot
                    && !(1..=9).contains(slot)
                {
                    return Err(DomainError::InvalidInput(format!(
                        "tag shortcut_slot must be in 1..=9, got {slot}"
                    )));
                }
                Ok(())
            }
            Self::SnoozeReminder { until, .. } => {
                if *until <= meta.timestamp_ms {
                    return Err(DomainError::InvalidTransition(
                        "snooze target timestamp must be in the future".to_string(),
                    ));
                }
                Ok(())
            }
            Self::UpsertRepeatTemplate { cadence, .. } => validate_repeat_cadence(cadence),
            _ => Ok(()),
        }
    }

    /// Guard helper for [`DomainAction::PurgeTrashed`]: verifies both that the
    /// actor has purge permission and that the target entity is already in Trash.
    pub fn validate_purge_trashed(
        meta: &ActionMetadata,
        capabilities: ActorCapabilities,
        trashed_at: Option<Timestamp>,
    ) -> Result<(), DomainError> {
        if meta.actor_type == ActorType::Agent && !capabilities.allow_permanent_purge {
            return Err(DomainError::PermissionDenied(
                "agent actors cannot permanently purge items without explicit purge capability"
                    .to_string(),
            ));
        }
        if trashed_at.is_none() {
            return Err(DomainError::InvalidTransition(
                "item must be in Trash before it can be permanently purged".to_string(),
            ));
        }
        Ok(())
    }
}

fn validate_monthly_day_rule(day_rule: MonthlyDayRule) -> Result<(), DomainError> {
    match day_rule {
        MonthlyDayRule::DayOfMonth { day } => {
            if !(1..=31).contains(&day) {
                return Err(DomainError::InvalidInput(format!(
                    "repeat day_of_month must be in 1..=31, got {day}"
                )));
            }
            Ok(())
        }
        MonthlyDayRule::NthWeekday { nth, .. } => {
            if !(1..=5).contains(&nth) {
                return Err(DomainError::InvalidInput(format!(
                    "repeat nth_weekday must be in 1..=5, got {nth}"
                )));
            }
            Ok(())
        }
        MonthlyDayRule::LastWeekday { .. } => Ok(()),
    }
}

fn validate_repeat_cadence(cadence: &RepeatCadence) -> Result<(), DomainError> {
    match cadence {
        RepeatCadence::Daily { interval } => {
            if *interval == 0 {
                return Err(DomainError::InvalidInput(
                    "repeat interval must be at least 1".to_string(),
                ));
            }
            Ok(())
        }
        RepeatCadence::Weekly { interval, weekdays } => {
            if *interval == 0 {
                return Err(DomainError::InvalidInput(
                    "repeat interval must be at least 1".to_string(),
                ));
            }
            if weekdays.is_empty() {
                return Err(DomainError::InvalidInput(
                    "weekly repeat cadence requires at least one weekday".to_string(),
                ));
            }
            Ok(())
        }
        RepeatCadence::Monthly { interval, day_rule } => {
            if *interval == 0 {
                return Err(DomainError::InvalidInput(
                    "repeat interval must be at least 1".to_string(),
                ));
            }
            validate_monthly_day_rule(*day_rule)
        }
        RepeatCadence::Yearly {
            interval,
            month,
            day_rule,
        } => {
            if *interval == 0 {
                return Err(DomainError::InvalidInput(
                    "repeat interval must be at least 1".to_string(),
                ));
            }
            if !(1..=12).contains(month) {
                return Err(DomainError::InvalidInput(format!(
                    "yearly repeat month must be in 1..=12, got {month}"
                )));
            }
            validate_monthly_day_rule(*day_rule)
        }
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use super::*;
    use crate::calendar::Weekday;
    use crate::model::MonthlyDayRule;

    fn sample_meta(actor_type: ActorType) -> ActionMetadata {
        ActionMetadata {
            op_id: OpId::new(),
            actor_id: ActorId::new(),
            actor_type,
            timestamp_ms: Timestamp::from_millis(1_764_201_600_000),
        }
    }

    #[test]
    fn all_domain_action_variants_serde_roundtrip() {
        let task_id = TaskId::new();
        let project_id = ProjectId::new();
        let area_id = AreaId::new();
        let heading_id = HeadingId::new();
        let checklist_id = ChecklistItemId::new();
        let tag_id = TagId::new();
        let reminder_id = ReminderId::new();
        let template_id = RepeatTemplateId::new();
        let external_ref_id = ExternalRefId::new();
        let user_id = UserId::new();
        let date = CalendarDate::new(2026, 11, 27).unwrap();
        let time = LocalWallTime::new(9, 0).unwrap();
        let tz = IanaTz::new("UTC").unwrap();
        let order_key = OrderKey::new("a0").unwrap();

        let actions = vec![
            DomainAction::CreateTask {
                task_id,
                title: "Write specs".to_string(),
                notes: "Markdown notes".to_string(),
                processing: ProcessingState::Inbox,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: Some(heading_id),
                }),
                deadline: Some(date),
                effort_minutes: Some(30),
                assignee_id: Some(user_id),
                source_url: Some("https://example.com".to_string()),
                tag_ids: vec![tag_id],
            },
            DomainAction::UpdateTaskContent {
                task_id,
                title: Some("Updated title".to_string()),
                notes: None,
                assignee_id: FieldPatch::Clear,
                source_url: FieldPatch::Set("https://opending.dev".to_string()),
            },
            DomainAction::AssignPersonalPlan {
                user_id,
                task_id,
                planning: PlanningBucket::Scheduled(date),
                evening_intent: true,
                today_order: FieldPatch::Set(order_key.clone()),
            },
            DomainAction::AssignDeadline {
                task_id,
                deadline: Some(date),
            },
            DomainAction::SetEffort {
                task_id,
                effort_minutes: Some(45),
            },
            DomainAction::MoveTask {
                task_id,
                parent: Some(TaskParent::Area(area_id)),
                processing: ProcessingState::Processed,
            },
            DomainAction::CompleteTask {
                task_id,
                completed_by: user_id,
            },
            DomainAction::CancelTask { task_id },
            DomainAction::ReopenTask { task_id },
            DomainAction::LogCompleted {
                task_ids: vec![task_id],
                project_ids: vec![project_id],
            },
            DomainAction::TrashTask { task_id },
            DomainAction::RestoreTask { task_id },
            DomainAction::PurgeTrashed {
                target: PurgeTarget::Task(task_id),
            },
            DomainAction::ConvertTaskToProject {
                task_id,
                new_project_id: project_id,
                area_id: Some(area_id),
            },
            DomainAction::CreateProject {
                project_id,
                title: "Launch v1".to_string(),
                notes: String::new(),
                area_id: Some(area_id),
                planning: PlanningBucket::Active,
                deadline: Some(date),
                tag_ids: vec![tag_id],
            },
            DomainAction::UpdateProject {
                project_id,
                title: Some("Launch v1.0".to_string()),
                notes: Some("Updated notes".to_string()),
                area_id: FieldPatch::Unchanged,
                planning: Some(PlanningBucket::Someday),
                deadline: FieldPatch::Clear,
                evening_intent: Some(false),
            },
            DomainAction::CompleteProject { project_id },
            DomainAction::CreateArea {
                area_id,
                name: "Engineering".to_string(),
                tag_ids: vec![tag_id],
            },
            DomainAction::UpdateArea {
                area_id,
                name: "Core Engineering".to_string(),
            },
            DomainAction::CreateHeading {
                heading_id,
                project_id,
                title: "Milestone 0".to_string(),
            },
            DomainAction::RenameHeading {
                heading_id,
                title: "M0 Foundation".to_string(),
            },
            DomainAction::ArchiveHeading { heading_id },
            DomainAction::UnarchiveHeading { heading_id },
            DomainAction::TrashHeading {
                heading_id,
                trash_open_tasks: true,
            },
            DomainAction::RestoreHeading { heading_id },
            DomainAction::UpsertChecklistItem {
                item_id: checklist_id,
                task_id,
                text: "Verify wasm target".to_string(),
                completed: false,
            },
            DomainAction::ToggleChecklistItem {
                item_id: checklist_id,
                completed: true,
            },
            DomainAction::DeleteChecklistItem {
                item_id: checklist_id,
            },
            DomainAction::UpsertTag {
                tag_id,
                name: "Priority".to_string(),
                parent_id: None,
                shortcut_slot: Some(1),
            },
            DomainAction::DeleteTag { tag_id },
            DomainAction::SetItemTags {
                target: TagTarget::Task(task_id),
                tag_ids: vec![tag_id],
            },
            DomainAction::ReorderItem {
                context: OrderContext::PersonalToday(user_id),
                item_id: Uuid::from(task_id),
                position: order_key,
            },
            DomainAction::UpsertReminder {
                reminder_id,
                task_id,
                time,
                timezone: tz,
            },
            DomainAction::DismissReminder { reminder_id },
            DomainAction::SnoozeReminder {
                reminder_id,
                until: Timestamp::from_millis(1_764_205_200_000),
            },
            DomainAction::UpsertRepeatTemplate {
                template_id,
                target_kind: RepeatTargetKind::Task,
                title: "Weekly Review".to_string(),
                notes: "Clean inbox".to_string(),
                parent: Some(TaskParent::Area(area_id)),
                mode: RepeatMode::FixedSchedule,
                cadence: RepeatCadence::Weekly {
                    interval: 1,
                    weekdays: vec![Weekday::Fri],
                },
                deadline_offset_days: Some(2),
                reminder_time: Some(time),
                end_date: Some(date),
            },
            DomainAction::PauseRepeatTemplate {
                template_id,
                paused: true,
            },
            DomainAction::StopRepeatTemplate { template_id },
            DomainAction::UpsertExternalRef {
                external_ref_id,
                task_id,
                provider: "github".to_string(),
                external_id: "munim/OpenDing#2".to_string(),
                external_url: "https://github.com/munim/OpenDing/issues/2".to_string(),
                remote_status: Some("open".to_string()),
                sync_mode: ExternalSyncMode::LinkOnly,
            },
        ];

        assert_eq!(actions.len(), 39);

        let mut seen_tags = std::collections::HashSet::new();
        for action in actions {
            let entry = OpLogEntry {
                meta: sample_meta(ActorType::Human),
                action: action.clone(),
                synced: false,
            };
            let value = serde_json::to_value(&entry.action).unwrap();
            let tag = value["type"]
                .as_str()
                .expect("DomainAction must serialize with snake_case `type` tag");
            assert!(
                seen_tags.insert(tag.to_string()),
                "duplicate DomainAction tag: {tag}"
            );

            let json = serde_json::to_string(&entry).unwrap();
            let decoded: OpLogEntry = serde_json::from_str(&json).unwrap();
            assert_eq!(decoded, entry);
        }
        assert_eq!(seen_tags.len(), 39);
        assert_eq!(
            serde_json::to_value(DomainAction::DeleteTag { tag_id }).unwrap(),
            serde_json::json!({"type": "delete_tag", "tag_id": tag_id})
        );

        // Cover PurgeTarget::Heading serde roundtrip.
        let purge_heading = DomainAction::PurgeTrashed {
            target: PurgeTarget::Heading(heading_id),
        };
        let encoded_purge = serde_json::to_string(&purge_heading).unwrap();
        assert_eq!(
            serde_json::from_str::<DomainAction>(&encoded_purge).unwrap(),
            purge_heading
        );

        // Also cover Monthly and Yearly cadence variants roundtrip.
        let yearly = RepeatCadence::Yearly {
            interval: 1,
            month: 11,
            day_rule: MonthlyDayRule::NthWeekday {
                weekday: Weekday::Thu,
                nth: 4,
            },
        };
        let encoded = serde_json::to_string(&yearly).unwrap();
        assert_eq!(
            serde_json::from_str::<RepeatCadence>(&encoded).unwrap(),
            yearly
        );
    }

    #[test]
    fn purge_trashed_guards_enforce_trash_state_and_agent_capability() {
        let task_id = TaskId::new();
        let purge = DomainAction::PurgeTrashed {
            target: PurgeTarget::Task(task_id),
        };
        let trashed_at = Some(Timestamp::from_millis(1_764_200_000_000));

        // Agent without purge capability is rejected both by action.validate and validate_purge_trashed.
        let agent_meta = sample_meta(ActorType::Agent);
        let default_caps = ActorCapabilities::default();
        assert!(matches!(
            purge.validate(&agent_meta, default_caps),
            Err(DomainError::PermissionDenied(_))
        ));
        assert!(matches!(
            DomainAction::validate_purge_trashed(&agent_meta, default_caps, trashed_at),
            Err(DomainError::PermissionDenied(_))
        ));

        // Agent with explicit purge capability can purge only if already trashed.
        let elevated_caps = ActorCapabilities {
            allow_permanent_purge: true,
        };
        assert!(purge.validate(&agent_meta, elevated_caps).is_ok());
        assert!(
            DomainAction::validate_purge_trashed(&agent_meta, elevated_caps, trashed_at).is_ok()
        );
        assert!(matches!(
            DomainAction::validate_purge_trashed(&agent_meta, elevated_caps, None),
            Err(DomainError::InvalidTransition(_))
        ));

        // Human actor still cannot purge an item that is not in Trash.
        let human_meta = sample_meta(ActorType::Human);
        assert!(purge.validate(&human_meta, default_caps).is_ok());
        assert!(matches!(
            DomainAction::validate_purge_trashed(&human_meta, default_caps, None),
            Err(DomainError::InvalidTransition(_))
        ));
        assert!(
            DomainAction::validate_purge_trashed(&human_meta, default_caps, trashed_at).is_ok()
        );
    }

    #[test]
    fn action_validation_guards() {
        let meta = sample_meta(ActorType::Human);
        let caps = ActorCapabilities::default();

        // Evening intent on non-scheduled bucket is invalid.
        let bad_plan = DomainAction::AssignPersonalPlan {
            user_id: UserId::new(),
            task_id: TaskId::new(),
            planning: PlanningBucket::Someday,
            evening_intent: true,
            today_order: FieldPatch::Unchanged,
        };
        assert!(matches!(
            bad_plan.validate(&meta, caps),
            Err(DomainError::InvalidTransition(_))
        ));

        // Out-of-range tag shortcut slot is invalid.
        let bad_tag = DomainAction::UpsertTag {
            tag_id: TagId::new(),
            name: "Focus".to_string(),
            parent_id: None,
            shortcut_slot: Some(10),
        };
        assert!(matches!(
            bad_tag.validate(&meta, caps),
            Err(DomainError::InvalidInput(_))
        ));

        // Snooze in the past is invalid.
        let bad_snooze = DomainAction::SnoozeReminder {
            reminder_id: ReminderId::new(),
            until: meta.timestamp_ms,
        };
        assert!(matches!(
            bad_snooze.validate(&meta, caps),
            Err(DomainError::InvalidTransition(_))
        ));
    }

    #[test]
    fn upsert_repeat_template_validates_cadence_invariants() {
        let meta = sample_meta(ActorType::Human);
        let caps = ActorCapabilities::default();
        let make_action = |cadence: RepeatCadence| DomainAction::UpsertRepeatTemplate {
            template_id: RepeatTemplateId::new(),
            target_kind: RepeatTargetKind::Task,
            title: "Recurring".to_string(),
            notes: String::new(),
            parent: None,
            mode: RepeatMode::FixedSchedule,
            cadence,
            deadline_offset_days: None,
            reminder_time: None,
            end_date: None,
        };

        let invalid_cadences = [
            RepeatCadence::Daily { interval: 0 },
            RepeatCadence::Weekly {
                interval: 0,
                weekdays: vec![Weekday::Mon],
            },
            RepeatCadence::Weekly {
                interval: 1,
                weekdays: vec![],
            },
            RepeatCadence::Monthly {
                interval: 0,
                day_rule: MonthlyDayRule::DayOfMonth { day: 1 },
            },
            RepeatCadence::Monthly {
                interval: 1,
                day_rule: MonthlyDayRule::DayOfMonth { day: 0 },
            },
            RepeatCadence::Monthly {
                interval: 1,
                day_rule: MonthlyDayRule::DayOfMonth { day: 32 },
            },
            RepeatCadence::Monthly {
                interval: 1,
                day_rule: MonthlyDayRule::NthWeekday {
                    weekday: Weekday::Tue,
                    nth: 0,
                },
            },
            RepeatCadence::Monthly {
                interval: 1,
                day_rule: MonthlyDayRule::NthWeekday {
                    weekday: Weekday::Tue,
                    nth: 6,
                },
            },
            RepeatCadence::Yearly {
                interval: 0,
                month: 6,
                day_rule: MonthlyDayRule::LastWeekday {
                    weekday: Weekday::Fri,
                },
            },
            RepeatCadence::Yearly {
                interval: 1,
                month: 0,
                day_rule: MonthlyDayRule::DayOfMonth { day: 1 },
            },
            RepeatCadence::Yearly {
                interval: 1,
                month: 13,
                day_rule: MonthlyDayRule::DayOfMonth { day: 1 },
            },
        ];

        for cadence in invalid_cadences {
            assert!(
                matches!(
                    make_action(cadence.clone()).validate(&meta, caps),
                    Err(DomainError::InvalidInput(_))
                ),
                "expected invalid cadence to fail validation: {cadence:?}"
            );
        }

        let valid_cadences = [
            RepeatCadence::Daily { interval: 1 },
            RepeatCadence::Weekly {
                interval: 2,
                weekdays: vec![Weekday::Mon, Weekday::Fri],
            },
            RepeatCadence::Monthly {
                interval: 1,
                day_rule: MonthlyDayRule::DayOfMonth { day: 31 },
            },
            RepeatCadence::Yearly {
                interval: 1,
                month: 11,
                day_rule: MonthlyDayRule::NthWeekday {
                    weekday: Weekday::Thu,
                    nth: 4,
                },
            },
        ];

        for cadence in valid_cadences {
            assert!(make_action(cadence).validate(&meta, caps).is_ok());
        }
    }
}
