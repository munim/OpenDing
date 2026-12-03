//! Pure, deterministic state reducers for `opending-core`.
//!
//! All domain mutations flow through [`apply_action`] (or [`apply_action_with_context`]),
//! mutating [`WorkspaceState`] atomically and emitting a forward [`OpPatch`] together with a
//! compact inverse [`UndoPatch`] executable via [`apply_undo`].

pub mod area;
pub mod checklist;
pub mod heading;
pub mod misc;
pub mod project;
pub mod tag;
pub mod task;

use std::collections::{BTreeMap, HashSet};
use std::hash::Hash;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::action::{ActionMetadata, ActorCapabilities, DomainAction, FieldPatch};
use crate::calendar::CalendarDate;
use crate::error::DomainError;
use crate::model::{
    Area, AreaId, ChecklistItem, ChecklistItemId, ExternalRef, ExternalRefId, Heading, HeadingId,
    OpId, OrderContext, OrderEntry, Project, ProjectId, Reminder, ReminderId, RepeatTemplate,
    RepeatTemplateId, ShareGrant, ShareScope, Snapshot, Tag, TagId, Task, TaskId, TaskParent,
    UserId, UserTaskPlan,
};

/// User preference controlling whether completing or canceling items automatically
/// archives them into the Logbook (`logged_at`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LoggingPolicy {
    /// Completed/canceled items keep `logged_at = None` until explicitly logged via
    /// [`DomainAction::LogCompleted`].
    #[default]
    Manual,
    /// Completing or canceling an item immediately stamps `logged_at`.
    Immediate,
}

/// Optional execution context evaluated alongside [`ActionMetadata`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionContext {
    /// Capability flags for privileged operations (e.g., agent permanent purge).
    pub capabilities: ActorCapabilities,
    /// Optional local calendar "today" date for strict `evening_intent` validation.
    pub today: Option<CalendarDate>,
}

/// Indexed in-memory domain state operated on by pure reducers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceState {
    /// All tasks keyed by [`TaskId`].
    pub tasks: BTreeMap<TaskId, Task>,
    /// Per-user Personal Today Overlay records keyed by `(UserId, TaskId)`.
    pub user_task_plans: BTreeMap<(UserId, TaskId), UserTaskPlan>,
    /// All projects keyed by [`ProjectId`].
    pub projects: BTreeMap<ProjectId, Project>,
    /// All areas of responsibility keyed by [`AreaId`].
    pub areas: BTreeMap<AreaId, Area>,
    /// All project section headings keyed by [`HeadingId`].
    pub headings: BTreeMap<HeadingId, Heading>,
    /// All task checklist items keyed by [`ChecklistItemId`].
    pub checklist_items: BTreeMap<ChecklistItemId, ChecklistItem>,
    /// All hierarchical tags keyed by [`TagId`].
    pub tags: BTreeMap<TagId, Tag>,
    /// All task reminders keyed by [`ReminderId`].
    pub reminders: BTreeMap<ReminderId, Reminder>,
    /// All repeat templates keyed by [`RepeatTemplateId`].
    pub repeat_templates: BTreeMap<RepeatTemplateId, RepeatTemplate>,
    /// Manual ordering keys keyed by `(OrderContext, item_id)`.
    pub order_entries: BTreeMap<(OrderContext, Uuid), OrderEntry>,
    /// External integration links keyed by [`ExternalRefId`].
    pub external_refs: BTreeMap<ExternalRefId, ExternalRef>,
    /// Container sharing grants keyed by `(ShareScope, UserId)`.
    pub share_grants: BTreeMap<(ShareScope, UserId), ShareGrant>,
    /// Policy controlling automatic vs manual Logbook archival on completion/cancellation.
    #[serde(default)]
    pub logging_policy: LoggingPolicy,
    /// Cascading recovery links recording which child tasks were trashed alongside a project.
    #[serde(default)]
    pub project_trash_links: BTreeMap<ProjectId, Vec<TaskId>>,
    /// Cascading recovery links recording which child tasks were trashed alongside a heading.
    #[serde(default)]
    pub heading_trash_links: BTreeMap<HeadingId, Vec<TaskId>>,
}

impl WorkspaceState {
    /// Creates an empty [`WorkspaceState`] with default [`LoggingPolicy::Manual`].
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Hydrates a [`WorkspaceState`] from a serialized [`Snapshot`].
    #[must_use]
    pub fn from_snapshot(snapshot: Snapshot) -> Self {
        Self {
            tasks: snapshot.tasks.into_iter().map(|t| (t.id, t)).collect(),
            user_task_plans: snapshot
                .user_task_plans
                .into_iter()
                .map(|p| (p.key(), p))
                .collect(),
            projects: snapshot.projects.into_iter().map(|p| (p.id, p)).collect(),
            areas: snapshot.areas.into_iter().map(|a| (a.id, a)).collect(),
            headings: snapshot.headings.into_iter().map(|h| (h.id, h)).collect(),
            checklist_items: snapshot
                .checklist_items
                .into_iter()
                .map(|c| (c.id, c))
                .collect(),
            tags: snapshot.tags.into_iter().map(|t| (t.id, t)).collect(),
            reminders: snapshot.reminders.into_iter().map(|r| (r.id, r)).collect(),
            repeat_templates: snapshot
                .repeat_templates
                .into_iter()
                .map(|r| (r.id, r))
                .collect(),
            order_entries: snapshot
                .order_entries
                .into_iter()
                .map(|e| ((e.context, e.item_id), e))
                .collect(),
            external_refs: snapshot
                .external_refs
                .into_iter()
                .map(|e| (e.id, e))
                .collect(),
            share_grants: snapshot
                .share_grants
                .into_iter()
                .map(|g| ((g.scope, g.user_id), g))
                .collect(),
            logging_policy: LoggingPolicy::Manual,
            project_trash_links: BTreeMap::new(),
            heading_trash_links: BTreeMap::new(),
        }
    }

    /// Exports the current entity tables as a deterministic [`Snapshot`].
    #[must_use]
    pub fn to_snapshot(&self) -> Snapshot {
        Snapshot {
            tasks: self.tasks.values().cloned().collect(),
            user_task_plans: self.user_task_plans.values().cloned().collect(),
            projects: self.projects.values().cloned().collect(),
            areas: self.areas.values().cloned().collect(),
            headings: self.headings.values().cloned().collect(),
            checklist_items: self.checklist_items.values().cloned().collect(),
            tags: self.tags.values().cloned().collect(),
            reminders: self.reminders.values().cloned().collect(),
            repeat_templates: self.repeat_templates.values().cloned().collect(),
            order_entries: self.order_entries.values().cloned().collect(),
            external_refs: self.external_refs.values().cloned().collect(),
            share_grants: self.share_grants.values().cloned().collect(),
        }
    }
}

/// Atomic entity-level mutation applied to [`WorkspaceState`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StateMutation {
    /// Insert or replace a [`Task`].
    UpsertTask(Task),
    /// Delete a [`Task`] by ID.
    DeleteTask(TaskId),
    /// Insert or replace a [`UserTaskPlan`].
    UpsertUserTaskPlan(UserTaskPlan),
    /// Delete a [`UserTaskPlan`] by composite key.
    DeleteUserTaskPlan {
        /// Owning user identifier.
        user_id: UserId,
        /// Target task identifier.
        task_id: TaskId,
    },
    /// Insert or replace a [`Project`].
    UpsertProject(Project),
    /// Delete a [`Project`] by ID.
    DeleteProject(ProjectId),
    /// Insert or replace an [`Area`].
    UpsertArea(Area),
    /// Delete an [`Area`] by ID.
    DeleteArea(AreaId),
    /// Insert or replace a [`Heading`].
    UpsertHeading(Heading),
    /// Delete a [`Heading`] by ID.
    DeleteHeading(HeadingId),
    /// Insert or replace a [`ChecklistItem`].
    UpsertChecklistItem(ChecklistItem),
    /// Delete a [`ChecklistItem`] by ID.
    DeleteChecklistItem(ChecklistItemId),
    /// Insert or replace a [`Tag`].
    UpsertTag(Tag),
    /// Delete a [`Tag`] by ID.
    DeleteTag(TagId),
    /// Insert or replace a [`Reminder`].
    UpsertReminder(Reminder),
    /// Delete a [`Reminder`] by ID.
    DeleteReminder(ReminderId),
    /// Insert or replace a [`RepeatTemplate`].
    UpsertRepeatTemplate(RepeatTemplate),
    /// Delete a [`RepeatTemplate`] by ID.
    DeleteRepeatTemplate(RepeatTemplateId),
    /// Insert or replace an [`OrderEntry`].
    UpsertOrderEntry(OrderEntry),
    /// Delete an [`OrderEntry`] by composite key.
    DeleteOrderEntry {
        /// Ordering context.
        context: OrderContext,
        /// Ordered item UUID.
        item_id: Uuid,
    },
    /// Insert or replace an [`ExternalRef`].
    UpsertExternalRef(ExternalRef),
    /// Delete an [`ExternalRef`] by ID.
    DeleteExternalRef(ExternalRefId),
    /// Record cascading project-trash recovery links.
    SetProjectTrashLinks {
        /// Trashed project identifier.
        project_id: ProjectId,
        /// Child task identifiers cascaded into Trash with the project.
        task_ids: Vec<TaskId>,
    },
    /// Remove cascading project-trash recovery links for a project.
    ClearProjectTrashLinks {
        /// Project identifier.
        project_id: ProjectId,
    },
    /// Record cascading heading-trash recovery links.
    SetHeadingTrashLinks {
        /// Trashed heading identifier.
        heading_id: HeadingId,
        /// Child task identifiers cascaded into Trash with the heading.
        task_ids: Vec<TaskId>,
    },
    /// Remove cascading heading-trash recovery links for a heading.
    ClearHeadingTrashLinks {
        /// Heading identifier.
        heading_id: HeadingId,
    },
}

impl StateMutation {
    /// Applies this single mutation to `state`.
    pub fn apply(&self, state: &mut WorkspaceState) {
        match self {
            Self::UpsertTask(task) => {
                state.tasks.insert(task.id, task.clone());
            }
            Self::DeleteTask(task_id) => {
                state.tasks.remove(task_id);
            }
            Self::UpsertUserTaskPlan(plan) => {
                state.user_task_plans.insert(plan.key(), plan.clone());
            }
            Self::DeleteUserTaskPlan { user_id, task_id } => {
                state.user_task_plans.remove(&(*user_id, *task_id));
            }
            Self::UpsertProject(project) => {
                state.projects.insert(project.id, project.clone());
            }
            Self::DeleteProject(project_id) => {
                state.projects.remove(project_id);
            }
            Self::UpsertArea(area) => {
                state.areas.insert(area.id, area.clone());
            }
            Self::DeleteArea(area_id) => {
                state.areas.remove(area_id);
            }
            Self::UpsertHeading(heading) => {
                state.headings.insert(heading.id, heading.clone());
            }
            Self::DeleteHeading(heading_id) => {
                state.headings.remove(heading_id);
            }
            Self::UpsertChecklistItem(item) => {
                state.checklist_items.insert(item.id, item.clone());
            }
            Self::DeleteChecklistItem(item_id) => {
                state.checklist_items.remove(item_id);
            }
            Self::UpsertTag(tag) => {
                state.tags.insert(tag.id, tag.clone());
            }
            Self::DeleteTag(tag_id) => {
                state.tags.remove(tag_id);
            }
            Self::UpsertReminder(reminder) => {
                state.reminders.insert(reminder.id, reminder.clone());
            }
            Self::DeleteReminder(reminder_id) => {
                state.reminders.remove(reminder_id);
            }
            Self::UpsertRepeatTemplate(template) => {
                state.repeat_templates.insert(template.id, template.clone());
            }
            Self::DeleteRepeatTemplate(template_id) => {
                state.repeat_templates.remove(template_id);
            }
            Self::UpsertOrderEntry(entry) => {
                state
                    .order_entries
                    .insert((entry.context, entry.item_id), entry.clone());
            }
            Self::DeleteOrderEntry { context, item_id } => {
                state.order_entries.remove(&(*context, *item_id));
            }
            Self::UpsertExternalRef(ext) => {
                state.external_refs.insert(ext.id, ext.clone());
            }
            Self::DeleteExternalRef(ext_id) => {
                state.external_refs.remove(ext_id);
            }
            Self::SetProjectTrashLinks {
                project_id,
                task_ids,
            } => {
                state
                    .project_trash_links
                    .insert(*project_id, task_ids.clone());
            }
            Self::ClearProjectTrashLinks { project_id } => {
                state.project_trash_links.remove(project_id);
            }
            Self::SetHeadingTrashLinks {
                heading_id,
                task_ids,
            } => {
                state
                    .heading_trash_links
                    .insert(*heading_id, task_ids.clone());
            }
            Self::ClearHeadingTrashLinks { heading_id } => {
                state.heading_trash_links.remove(heading_id);
            }
        }
    }
}

/// Forward entity-level patch emitted by a reducer execution.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpPatch {
    /// Operation identifier that produced this patch.
    pub op_id: OpId,
    /// Ordered forward state mutations.
    pub mutations: Vec<StateMutation>,
}

/// Compact inverse patch capable of reverting an [`OpPatch`] via [`apply_undo`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoPatch {
    /// Operation identifier inverted by this patch.
    pub op_id: OpId,
    /// Ordered inverse mutations to restore prior state.
    pub mutations: Vec<StateMutation>,
}

/// Output of a reducer operation containing both forward [`OpPatch`] and inverse [`UndoPatch`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionEffect {
    /// Forward patch emitted for persistence, sync, and UI delta updates.
    pub op_patch: OpPatch,
    /// Compact inverse patch for deterministic undo.
    pub undo_patch: UndoPatch,
}

/// Internal recorder that mutates [`WorkspaceState`] while tracking exact forward and inverse
/// mutations and supporting O(k) rollback on failure.
#[derive(Debug)]
pub(crate) struct PatchBuilder {
    op_id: OpId,
    forward: Vec<StateMutation>,
    inverse: Vec<StateMutation>,
}

impl PatchBuilder {
    pub(crate) fn new(op_id: OpId) -> Self {
        Self {
            op_id,
            forward: Vec::new(),
            inverse: Vec::new(),
        }
    }

    pub(crate) fn finish(mut self) -> ActionEffect {
        self.inverse.reverse();
        ActionEffect {
            op_patch: OpPatch {
                op_id: self.op_id,
                mutations: self.forward,
            },
            undo_patch: UndoPatch {
                op_id: self.op_id,
                mutations: self.inverse,
            },
        }
    }

    pub(crate) fn rollback(self, state: &mut WorkspaceState) {
        for mutation in self.inverse.into_iter().rev() {
            mutation.apply(state);
        }
    }

    pub(crate) fn upsert_task(&mut self, state: &mut WorkspaceState, task: Task) {
        let id = task.id;
        let prev = state.tasks.insert(id, task.clone());
        self.forward.push(StateMutation::UpsertTask(task));
        match prev {
            Some(old) => self.inverse.push(StateMutation::UpsertTask(old)),
            None => self.inverse.push(StateMutation::DeleteTask(id)),
        }
    }

    pub(crate) fn delete_task(&mut self, state: &mut WorkspaceState, task_id: TaskId) {
        if let Some(old) = state.tasks.remove(&task_id) {
            self.forward.push(StateMutation::DeleteTask(task_id));
            self.inverse.push(StateMutation::UpsertTask(old));
        }
    }

    pub(crate) fn upsert_user_task_plan(&mut self, state: &mut WorkspaceState, plan: UserTaskPlan) {
        let key = plan.key();
        let prev = state.user_task_plans.insert(key, plan.clone());
        self.forward.push(StateMutation::UpsertUserTaskPlan(plan));
        match prev {
            Some(old) => self.inverse.push(StateMutation::UpsertUserTaskPlan(old)),
            None => self.inverse.push(StateMutation::DeleteUserTaskPlan {
                user_id: key.0,
                task_id: key.1,
            }),
        }
    }

    pub(crate) fn delete_user_task_plan(
        &mut self,
        state: &mut WorkspaceState,
        user_id: UserId,
        task_id: TaskId,
    ) {
        if let Some(old) = state.user_task_plans.remove(&(user_id, task_id)) {
            self.forward
                .push(StateMutation::DeleteUserTaskPlan { user_id, task_id });
            self.inverse.push(StateMutation::UpsertUserTaskPlan(old));
        }
    }

    pub(crate) fn upsert_project(&mut self, state: &mut WorkspaceState, project: Project) {
        let id = project.id;
        let prev = state.projects.insert(id, project.clone());
        self.forward.push(StateMutation::UpsertProject(project));
        match prev {
            Some(old) => self.inverse.push(StateMutation::UpsertProject(old)),
            None => self.inverse.push(StateMutation::DeleteProject(id)),
        }
    }

    pub(crate) fn delete_project(&mut self, state: &mut WorkspaceState, project_id: ProjectId) {
        if let Some(old) = state.projects.remove(&project_id) {
            self.forward.push(StateMutation::DeleteProject(project_id));
            self.inverse.push(StateMutation::UpsertProject(old));
        }
    }

    pub(crate) fn upsert_area(&mut self, state: &mut WorkspaceState, area: Area) {
        let id = area.id;
        let prev = state.areas.insert(id, area.clone());
        self.forward.push(StateMutation::UpsertArea(area));
        match prev {
            Some(old) => self.inverse.push(StateMutation::UpsertArea(old)),
            None => self.inverse.push(StateMutation::DeleteArea(id)),
        }
    }

    pub(crate) fn delete_area(&mut self, state: &mut WorkspaceState, area_id: AreaId) {
        if let Some(old) = state.areas.remove(&area_id) {
            self.forward.push(StateMutation::DeleteArea(area_id));
            self.inverse.push(StateMutation::UpsertArea(old));
        }
    }

    pub(crate) fn upsert_heading(&mut self, state: &mut WorkspaceState, heading: Heading) {
        let id = heading.id;
        let prev = state.headings.insert(id, heading.clone());
        self.forward.push(StateMutation::UpsertHeading(heading));
        match prev {
            Some(old) => self.inverse.push(StateMutation::UpsertHeading(old)),
            None => self.inverse.push(StateMutation::DeleteHeading(id)),
        }
    }

    pub(crate) fn delete_heading(&mut self, state: &mut WorkspaceState, heading_id: HeadingId) {
        if let Some(old) = state.headings.remove(&heading_id) {
            self.forward.push(StateMutation::DeleteHeading(heading_id));
            self.inverse.push(StateMutation::UpsertHeading(old));
        }
    }

    pub(crate) fn upsert_checklist_item(
        &mut self,
        state: &mut WorkspaceState,
        item: ChecklistItem,
    ) {
        let id = item.id;
        let prev = state.checklist_items.insert(id, item.clone());
        self.forward.push(StateMutation::UpsertChecklistItem(item));
        match prev {
            Some(old) => self.inverse.push(StateMutation::UpsertChecklistItem(old)),
            None => self.inverse.push(StateMutation::DeleteChecklistItem(id)),
        }
    }

    pub(crate) fn delete_checklist_item(
        &mut self,
        state: &mut WorkspaceState,
        item_id: ChecklistItemId,
    ) {
        if let Some(old) = state.checklist_items.remove(&item_id) {
            self.forward
                .push(StateMutation::DeleteChecklistItem(item_id));
            self.inverse.push(StateMutation::UpsertChecklistItem(old));
        }
    }

    pub(crate) fn upsert_tag(&mut self, state: &mut WorkspaceState, tag: Tag) {
        let id = tag.id;
        let prev = state.tags.insert(id, tag.clone());
        self.forward.push(StateMutation::UpsertTag(tag));
        match prev {
            Some(old) => self.inverse.push(StateMutation::UpsertTag(old)),
            None => self.inverse.push(StateMutation::DeleteTag(id)),
        }
    }

    pub(crate) fn delete_tag(&mut self, state: &mut WorkspaceState, tag_id: TagId) {
        if let Some(old) = state.tags.remove(&tag_id) {
            self.forward.push(StateMutation::DeleteTag(tag_id));
            self.inverse.push(StateMutation::UpsertTag(old));
        }
    }

    pub(crate) fn upsert_reminder(&mut self, state: &mut WorkspaceState, reminder: Reminder) {
        let id = reminder.id;
        let prev = state.reminders.insert(id, reminder.clone());
        self.forward.push(StateMutation::UpsertReminder(reminder));
        match prev {
            Some(old) => self.inverse.push(StateMutation::UpsertReminder(old)),
            None => self.inverse.push(StateMutation::DeleteReminder(id)),
        }
    }

    pub(crate) fn delete_reminder(&mut self, state: &mut WorkspaceState, reminder_id: ReminderId) {
        if let Some(old) = state.reminders.remove(&reminder_id) {
            self.forward
                .push(StateMutation::DeleteReminder(reminder_id));
            self.inverse.push(StateMutation::UpsertReminder(old));
        }
    }

    pub(crate) fn upsert_repeat_template(
        &mut self,
        state: &mut WorkspaceState,
        template: RepeatTemplate,
    ) {
        let id = template.id;
        let prev = state.repeat_templates.insert(id, template.clone());
        self.forward
            .push(StateMutation::UpsertRepeatTemplate(template));
        match prev {
            Some(old) => self.inverse.push(StateMutation::UpsertRepeatTemplate(old)),
            None => self.inverse.push(StateMutation::DeleteRepeatTemplate(id)),
        }
    }

    pub(crate) fn upsert_order_entry(&mut self, state: &mut WorkspaceState, entry: OrderEntry) {
        let key = (entry.context, entry.item_id);
        let prev = state.order_entries.insert(key, entry.clone());
        self.forward.push(StateMutation::UpsertOrderEntry(entry));
        match prev {
            Some(old) => self.inverse.push(StateMutation::UpsertOrderEntry(old)),
            None => self.inverse.push(StateMutation::DeleteOrderEntry {
                context: key.0,
                item_id: key.1,
            }),
        }
    }

    pub(crate) fn delete_order_entry(
        &mut self,
        state: &mut WorkspaceState,
        context: OrderContext,
        item_id: Uuid,
    ) {
        if let Some(old) = state.order_entries.remove(&(context, item_id)) {
            self.forward
                .push(StateMutation::DeleteOrderEntry { context, item_id });
            self.inverse.push(StateMutation::UpsertOrderEntry(old));
        }
    }

    pub(crate) fn upsert_external_ref(&mut self, state: &mut WorkspaceState, ext_ref: ExternalRef) {
        let id = ext_ref.id;
        let prev = state.external_refs.insert(id, ext_ref.clone());
        self.forward.push(StateMutation::UpsertExternalRef(ext_ref));
        match prev {
            Some(old) => self.inverse.push(StateMutation::UpsertExternalRef(old)),
            None => self.inverse.push(StateMutation::DeleteExternalRef(id)),
        }
    }

    pub(crate) fn delete_external_ref(
        &mut self,
        state: &mut WorkspaceState,
        ext_ref_id: ExternalRefId,
    ) {
        if let Some(old) = state.external_refs.remove(&ext_ref_id) {
            self.forward
                .push(StateMutation::DeleteExternalRef(ext_ref_id));
            self.inverse.push(StateMutation::UpsertExternalRef(old));
        }
    }

    pub(crate) fn set_project_trash_links(
        &mut self,
        state: &mut WorkspaceState,
        project_id: ProjectId,
        task_ids: Vec<TaskId>,
    ) {
        let prev = state
            .project_trash_links
            .insert(project_id, task_ids.clone());
        self.forward.push(StateMutation::SetProjectTrashLinks {
            project_id,
            task_ids,
        });
        match prev {
            Some(old) => self.inverse.push(StateMutation::SetProjectTrashLinks {
                project_id,
                task_ids: old,
            }),
            None => self
                .inverse
                .push(StateMutation::ClearProjectTrashLinks { project_id }),
        }
    }

    pub(crate) fn clear_project_trash_links(
        &mut self,
        state: &mut WorkspaceState,
        project_id: ProjectId,
    ) {
        if let Some(old) = state.project_trash_links.remove(&project_id) {
            self.forward
                .push(StateMutation::ClearProjectTrashLinks { project_id });
            self.inverse.push(StateMutation::SetProjectTrashLinks {
                project_id,
                task_ids: old,
            });
        }
    }

    pub(crate) fn set_heading_trash_links(
        &mut self,
        state: &mut WorkspaceState,
        heading_id: HeadingId,
        task_ids: Vec<TaskId>,
    ) {
        let prev = state
            .heading_trash_links
            .insert(heading_id, task_ids.clone());
        self.forward.push(StateMutation::SetHeadingTrashLinks {
            heading_id,
            task_ids,
        });
        match prev {
            Some(old) => self.inverse.push(StateMutation::SetHeadingTrashLinks {
                heading_id,
                task_ids: old,
            }),
            None => self
                .inverse
                .push(StateMutation::ClearHeadingTrashLinks { heading_id }),
        }
    }

    pub(crate) fn clear_heading_trash_links(
        &mut self,
        state: &mut WorkspaceState,
        heading_id: HeadingId,
    ) {
        if let Some(old) = state.heading_trash_links.remove(&heading_id) {
            self.forward
                .push(StateMutation::ClearHeadingTrashLinks { heading_id });
            self.inverse.push(StateMutation::SetHeadingTrashLinks {
                heading_id,
                task_ids: old,
            });
        }
    }
}

pub(crate) fn run_atomic<F>(
    state: &mut WorkspaceState,
    op_id: OpId,
    f: F,
) -> Result<ActionEffect, DomainError>
where
    F: FnOnce(&mut WorkspaceState, &mut PatchBuilder) -> Result<(), DomainError>,
{
    let mut patch = PatchBuilder::new(op_id);
    match f(state, &mut patch) {
        Ok(()) => Ok(patch.finish()),
        Err(err) => {
            patch.rollback(state);
            Err(err)
        }
    }
}

pub(crate) fn actor_user_id(meta: &ActionMetadata) -> UserId {
    UserId::from_uuid(meta.actor_id.as_uuid())
}

pub(crate) fn apply_field_patch<T>(target: &mut Option<T>, patch: FieldPatch<T>) {
    match patch {
        FieldPatch::Unchanged => {}
        FieldPatch::Set(value) => *target = Some(value),
        FieldPatch::Clear => *target = None,
    }
}

pub(crate) fn dedup_preserve_order<T: Copy + Eq + Hash>(items: Vec<T>) -> Vec<T> {
    let mut seen = HashSet::with_capacity(items.len());
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if seen.insert(item) {
            out.push(item);
        }
    }
    out
}

pub(crate) fn validate_parent(
    state: &WorkspaceState,
    parent: Option<TaskParent>,
) -> Result<(), DomainError> {
    match parent {
        None => Ok(()),
        Some(TaskParent::Area(area_id)) => {
            if !state.areas.contains_key(&area_id) {
                return Err(DomainError::NotFound {
                    entity: "area",
                    id: area_id.to_string(),
                });
            }
            Ok(())
        }
        Some(TaskParent::Project {
            project_id,
            heading_id,
        }) => {
            let project = state
                .projects
                .get(&project_id)
                .ok_or_else(|| DomainError::NotFound {
                    entity: "project",
                    id: project_id.to_string(),
                })?;
            if project.trashed_at.is_some() {
                return Err(DomainError::InvalidTransition(format!(
                    "cannot assign task to trashed project: {project_id}"
                )));
            }
            if let Some(hid) = heading_id {
                let heading = state
                    .headings
                    .get(&hid)
                    .ok_or_else(|| DomainError::NotFound {
                        entity: "heading",
                        id: hid.to_string(),
                    })?;
                if heading.project_id != project_id {
                    return Err(DomainError::InvalidTransition(format!(
                        "heading {hid} belongs to project {}, not {project_id}",
                        heading.project_id
                    )));
                }
                if heading.is_trashed() {
                    return Err(DomainError::InvalidTransition(format!(
                        "cannot assign task to trashed heading: {hid}"
                    )));
                }
            }
            Ok(())
        }
    }
}

/// Pure reducer entrypoint applying a [`DomainAction`] to [`WorkspaceState`] with default
/// [`ActionContext`] (default capabilities, no `today` override).
pub fn apply_action(
    state: &mut WorkspaceState,
    action: DomainAction,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    apply_action_with_context(state, action, meta, ActionContext::default())
}

/// Pure reducer entrypoint applying a [`DomainAction`] with explicit [`ActionContext`].
///
/// Guarantees atomicity: if validation or state-transition checks fail, `state` is left
/// completely unmodified.
pub fn apply_action_with_context(
    state: &mut WorkspaceState,
    action: DomainAction,
    meta: ActionMetadata,
    ctx: ActionContext,
) -> Result<ActionEffect, DomainError> {
    action.validate(&meta, ctx.capabilities)?;

    run_atomic(state, meta.op_id, |state, patch| match action {
        DomainAction::CreateTask {
            task_id,
            title,
            notes,
            processing,
            parent,
            deadline,
            effort_minutes,
            assignee_id,
            source_url,
            tag_ids,
        } => task::reduce_create_task(
            state,
            patch,
            meta,
            task::CreateTaskInput {
                task_id,
                title,
                notes,
                processing,
                parent,
                deadline,
                effort_minutes,
                assignee_id,
                source_url,
                tag_ids,
            },
        ),
        DomainAction::UpdateTaskContent {
            task_id,
            title,
            notes,
            assignee_id,
            source_url,
        } => task::reduce_update_task_content(
            state,
            patch,
            meta,
            task_id,
            title,
            notes,
            assignee_id,
            source_url,
        ),
        DomainAction::AssignPersonalPlan {
            user_id,
            task_id,
            planning,
            evening_intent,
            today_order,
        } => task::reduce_assign_personal_plan(
            state,
            patch,
            meta,
            ctx.today,
            user_id,
            task_id,
            planning,
            evening_intent,
            today_order,
        ),
        DomainAction::AssignDeadline { task_id, deadline } => {
            task::reduce_assign_deadline(state, patch, meta, task_id, deadline)
        }
        DomainAction::SetEffort {
            task_id,
            effort_minutes,
        } => task::reduce_set_effort(state, patch, meta, task_id, effort_minutes),
        DomainAction::MoveTask {
            task_id,
            parent,
            processing,
        } => task::reduce_move_task(state, patch, meta, task_id, parent, processing),
        DomainAction::CompleteTask {
            task_id,
            completed_by,
        } => task::reduce_complete_task(state, patch, meta, task_id, completed_by),
        DomainAction::CancelTask { task_id } => {
            task::reduce_cancel_task(state, patch, meta, task_id)
        }
        DomainAction::ReopenTask { task_id } => {
            task::reduce_reopen_task(state, patch, meta, task_id)
        }
        DomainAction::LogCompleted {
            task_ids,
            project_ids,
        } => task::reduce_log_completed(state, patch, meta, task_ids, project_ids),
        DomainAction::TrashTask { task_id } => task::reduce_trash_task(state, patch, meta, task_id),
        DomainAction::RestoreTask { task_id } => {
            task::reduce_restore_task(state, patch, meta, task_id)
        }
        DomainAction::PurgeTrashed { target } => {
            task::reduce_purge_trashed(state, patch, meta, ctx.capabilities, target)
        }
        DomainAction::ConvertTaskToProject {
            task_id,
            new_project_id,
            area_id,
        } => task::reduce_convert_task_to_project(
            state,
            patch,
            meta,
            task_id,
            new_project_id,
            area_id,
        ),
        DomainAction::CreateProject {
            project_id,
            title,
            notes,
            area_id,
            planning,
            deadline,
            tag_ids,
        } => project::reduce_create_project(
            state,
            patch,
            meta,
            project::CreateProjectInput {
                project_id,
                title,
                notes,
                area_id,
                planning,
                deadline,
                tag_ids,
            },
        ),
        DomainAction::UpdateProject {
            project_id,
            title,
            notes,
            area_id,
            planning,
            deadline,
            evening_intent,
        } => project::reduce_update_project(
            state,
            patch,
            meta,
            ctx.today,
            project::UpdateProjectInput {
                project_id,
                title,
                notes,
                area_id,
                planning,
                deadline,
                evening_intent,
            },
        ),
        DomainAction::CompleteProject { project_id } => {
            project::reduce_complete_project(state, patch, meta, project_id)
        }
        DomainAction::CreateArea {
            area_id,
            name,
            tag_ids,
        } => area::reduce_create_area(state, patch, meta, area_id, name, tag_ids),
        DomainAction::UpdateArea { area_id, name } => {
            area::reduce_update_area(state, patch, meta, area_id, name)
        }
        DomainAction::CreateHeading {
            heading_id,
            project_id,
            title,
        } => heading::reduce_create_heading(state, patch, meta, heading_id, project_id, title),
        DomainAction::RenameHeading { heading_id, title } => {
            heading::reduce_rename_heading(state, patch, meta, heading_id, title)
        }
        DomainAction::ArchiveHeading { heading_id } => {
            heading::reduce_archive_heading(state, patch, meta, heading_id)
        }
        DomainAction::UnarchiveHeading { heading_id } => {
            heading::reduce_unarchive_heading(state, patch, meta, heading_id)
        }
        DomainAction::TrashHeading {
            heading_id,
            trash_open_tasks,
        } => heading::reduce_trash_heading(state, patch, meta, heading_id, trash_open_tasks),
        DomainAction::RestoreHeading { heading_id } => {
            heading::reduce_restore_heading(state, patch, meta, heading_id)
        }
        DomainAction::UpsertChecklistItem {
            item_id,
            task_id,
            text,
            completed,
        } => checklist::reduce_upsert_checklist_item(
            state, patch, meta, item_id, task_id, text, completed,
        ),
        DomainAction::ToggleChecklistItem { item_id, completed } => {
            checklist::reduce_toggle_checklist_item(state, patch, meta, item_id, completed)
        }
        DomainAction::DeleteChecklistItem { item_id } => {
            checklist::reduce_delete_checklist_item(state, patch, item_id)
        }
        DomainAction::UpsertTag {
            tag_id,
            name,
            parent_id,
            shortcut_slot,
        } => tag::reduce_upsert_tag(state, patch, meta, tag_id, name, parent_id, shortcut_slot),
        DomainAction::DeleteTag { tag_id } => tag::reduce_delete_tag(state, patch, tag_id),
        DomainAction::SetItemTags { target, tag_ids } => {
            tag::reduce_set_item_tags(state, patch, meta, target, tag_ids)
        }
        DomainAction::ReorderItem {
            context,
            item_id,
            position,
        } => misc::reduce_reorder_item(state, patch, meta, context, item_id, position),
        DomainAction::UpsertReminder {
            reminder_id,
            task_id,
            time,
            timezone,
        } => misc::reduce_upsert_reminder(state, patch, meta, reminder_id, task_id, time, timezone),
        DomainAction::DismissReminder { reminder_id } => {
            misc::reduce_dismiss_reminder(state, patch, meta, reminder_id)
        }
        DomainAction::SnoozeReminder { reminder_id, until } => {
            misc::reduce_snooze_reminder(state, patch, meta, reminder_id, until)
        }
        DomainAction::UpsertRepeatTemplate {
            template_id,
            target_kind,
            title,
            notes,
            parent,
            mode,
            cadence,
            deadline_offset_days,
            reminder_time,
            end_date,
        } => misc::reduce_upsert_repeat_template(
            state,
            patch,
            meta,
            misc::UpsertRepeatTemplateInput {
                template_id,
                target_kind,
                title,
                notes,
                parent,
                mode,
                cadence,
                deadline_offset_days,
                reminder_time,
                end_date,
            },
        ),
        DomainAction::PauseRepeatTemplate {
            template_id,
            paused,
        } => misc::reduce_pause_repeat_template(state, patch, meta, template_id, paused),
        DomainAction::StopRepeatTemplate { template_id } => {
            misc::reduce_stop_repeat_template(state, patch, meta, template_id)
        }
        DomainAction::UpsertExternalRef {
            external_ref_id,
            task_id,
            provider,
            external_id,
            external_url,
            remote_status,
            sync_mode,
        } => misc::reduce_upsert_external_ref(
            state,
            patch,
            meta,
            misc::UpsertExternalRefInput {
                external_ref_id,
                task_id,
                provider,
                external_id,
                external_url,
                remote_status,
                sync_mode,
            },
        ),
    })
}

/// Applies a previously emitted [`UndoPatch`] to restore `state` to its pre-action snapshot.
pub fn apply_undo(state: &mut WorkspaceState, undo: &UndoPatch) -> Result<(), DomainError> {
    for mutation in &undo.mutations {
        mutation.apply(state);
    }
    Ok(())
}

/// Replays a forward [`OpPatch`] onto `state`.
pub fn apply_op_patch(state: &mut WorkspaceState, patch: &OpPatch) -> Result<(), DomainError> {
    for mutation in &patch.mutations {
        mutation.apply(state);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
