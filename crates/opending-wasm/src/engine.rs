//! Pure-Rust stateful engine core for `opending-wasm`.
//!
//! Separated from `wasm_bindgen` wrappers so all domain transitions, view queries,
//! delta generation, and snapshot roundtrips run under native `cargo test`.

use std::collections::HashSet;

use opending_core::{
    ActionMetadata, ActorCapabilities, ActorId, ActorType, Area, CalendarDate, DomainAction,
    DomainError, FieldPatch, LifecycleState, OpId, OpLogEntry, OrderContext, OrderEntry,
    PlanningBucket, ProcessingState, Project, PurgeTarget, Snapshot, Tag, TagTarget, Task, TaskId,
    Timestamp, UserId, UserTaskPlan,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Flexible input payload accepted by `apply_action`.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum ActionInput {
    /// Envelope carrying explicit metadata, capabilities, and reference date.
    Envelope(ActionEnvelope),
    /// Bare `DomainAction` (engine fills default metadata).
    Bare(DomainAction),
}

/// Optional metadata fields supplied by JS callers; omitted fields are defaulted.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PartialActionMetadata {
    /// Optional idempotent operation ID.
    pub op_id: Option<OpId>,
    /// Optional actor ID.
    pub actor_id: Option<ActorId>,
    /// Optional actor classification.
    pub actor_type: Option<ActorType>,
    /// Optional UTC epoch millisecond timestamp.
    pub timestamp_ms: Option<Timestamp>,
}

/// Full action dispatch envelope passed from JS/WASM callers.
#[derive(Debug, Clone, Deserialize)]
pub struct ActionEnvelope {
    /// Domain command to validate and apply.
    pub action: DomainAction,
    /// Optional action metadata.
    #[serde(default)]
    pub meta: PartialActionMetadata,
    /// Optional capability flags.
    #[serde(default)]
    pub capabilities: ActorCapabilities,
    /// Optional reference local calendar date (`YYYY-MM-DD`) for `evening_intent` checks.
    #[serde(default)]
    pub today: Option<CalendarDate>,
}

/// Record format matching the IndexedDB `entities` store (`keyPath: ["kind", "id"]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityRecord {
    /// Entity kind discriminator (`"task"`, `"project"`, `"area"`, `"tag"`, ...).
    pub kind: String,
    /// Stringified entity ID.
    pub id: String,
    /// Serialized entity JSON payload.
    pub data: Value,
}

/// Composite key matching IndexedDB `entities` deletions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityKey {
    /// Entity kind discriminator.
    pub kind: String,
    /// Stringified entity ID.
    pub id: String,
}

/// Composite key matching IndexedDB `user_plans` deletions (`["user_id", "task_id"]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPlanKey {
    /// User identifier.
    pub user_id: UserId,
    /// Task identifier.
    pub task_id: TaskId,
}

/// Record format matching the IndexedDB `orders` store (`keyPath: "context_key"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderContextRecord {
    /// Stable string key for [`OrderContext`].
    pub context_key: String,
    /// Structured ordering context.
    pub context: OrderContext,
    /// Entries currently present in this ordering context.
    pub entries: Vec<OrderEntry>,
}

/// Exact entity, plan, and ordering deltas produced by a single mutation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityDeltas {
    /// Entities inserted or updated in IndexedDB `entities`.
    pub upserted_entities: Vec<EntityRecord>,
    /// Entities deleted from IndexedDB `entities`.
    pub deleted_entities: Vec<EntityKey>,
    /// Personal plans inserted or updated in IndexedDB `user_plans`.
    pub upserted_user_plans: Vec<UserTaskPlan>,
    /// Personal plans deleted from IndexedDB `user_plans`.
    pub deleted_user_plans: Vec<UserPlanKey>,
    /// Ordering context records inserted or updated in IndexedDB `orders`.
    pub upserted_orders: Vec<OrderContextRecord>,
    /// Ordering context keys deleted from IndexedDB `orders`.
    pub deleted_order_keys: Vec<String>,
}

/// Structured result returned after a successful `apply_action`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchResult {
    /// Appended local op-log entry (ready for `op_outbox`).
    pub op: OpLogEntry,
    /// Stringified identifiers of entities touched by this mutation.
    pub affected_ids: Vec<String>,
    /// Serialized post-mutation workspace [`Snapshot`].
    pub snapshot_json: String,
    /// Targeted IndexedDB deltas to commit in a single `readwrite` transaction.
    pub entity_deltas: EntityDeltas,
}

/// Smart-list and workspace views supported by `query_view`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewKind {
    /// Unprocessed Inbox capture list.
    Inbox,
    /// Tasks scheduled for today or overdue.
    Today,
    /// Tasks scheduled strictly after today.
    Upcoming,
    /// Processed active tasks not deferred to Someday or future dates.
    Anytime,
    /// Tasks deferred to Someday.
    Someday,
    /// Completed/canceled tasks archived into Logbook.
    Logbook,
    /// Soft-deleted recoverable Trash items.
    Trash,
    /// All non-trashed items (or full active workspace).
    All,
}

/// Query payload for `query_view`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewQuery {
    /// Target view to project.
    pub view: ViewKind,
    /// Optional local calendar date (`YYYY-MM-DD`) used for Today/Upcoming comparisons.
    #[serde(default)]
    pub today: Option<CalendarDate>,
    /// Optional user ID for Personal Today Overlay lookup.
    #[serde(default)]
    pub user_id: Option<UserId>,
}

/// Summary badge counts across all smart views.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewCounts {
    /// Active Inbox count.
    pub inbox: usize,
    /// Active Today count.
    pub today: usize,
    /// Active Upcoming count.
    pub upcoming: usize,
    /// Active Anytime count.
    pub anytime: usize,
    /// Active Someday count.
    pub someday: usize,
    /// Logged task count.
    pub logbook: usize,
    /// Trashed task count.
    pub trash: usize,
}

/// Projected view returned by `query_view`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewSnapshot {
    /// Queried view kind.
    pub view: ViewKind,
    /// Matching tasks for this view.
    pub tasks: Vec<Task>,
    /// Relevant personal overlays for the returned tasks.
    pub user_task_plans: Vec<UserTaskPlan>,
    /// Matching projects.
    pub projects: Vec<Project>,
    /// Workspace areas.
    pub areas: Vec<Area>,
    /// View badge counts across smart lists.
    pub counts: ViewCounts,
}

/// Summary counts returned by `import_snapshot_json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSummary {
    /// Imported tasks.
    pub tasks: usize,
    /// Imported personal plans.
    pub user_task_plans: usize,
    /// Imported projects.
    pub projects: usize,
    /// Imported areas.
    pub areas: usize,
    /// Imported headings.
    pub headings: usize,
    /// Imported checklist items.
    pub checklist_items: usize,
    /// Imported tags.
    pub tags: usize,
    /// Imported reminders.
    pub reminders: usize,
    /// Imported repeat templates.
    pub repeat_templates: usize,
    /// Imported order entries.
    pub order_entries: usize,
    /// Imported external refs.
    pub external_refs: usize,
    /// Imported share grants.
    pub share_grants: usize,
}

impl ImportSummary {
    /// Computes entity counts from a [`Snapshot`].
    #[must_use]
    pub fn from_snapshot(snapshot: &Snapshot) -> Self {
        Self {
            tasks: snapshot.tasks.len(),
            user_task_plans: snapshot.user_task_plans.len(),
            projects: snapshot.projects.len(),
            areas: snapshot.areas.len(),
            headings: snapshot.headings.len(),
            checklist_items: snapshot.checklist_items.len(),
            tags: snapshot.tags.len(),
            reminders: snapshot.reminders.len(),
            repeat_templates: snapshot.repeat_templates.len(),
            order_entries: snapshot.order_entries.len(),
            external_refs: snapshot.external_refs.len(),
            share_grants: snapshot.share_grants.len(),
        }
    }
}

/// Pure-Rust in-memory state machine wrapped by [`crate::WasmEngine`].
#[derive(Debug, Clone)]
pub struct EngineCore {
    snapshot: Snapshot,
    default_actor_id: ActorId,
}

impl EngineCore {
    /// Creates a new engine hydrated from an optional JSON [`Snapshot`].
    pub fn from_snapshot_json(snapshot_json: Option<&str>) -> Result<Self, DomainError> {
        let snapshot = match snapshot_json {
            Some(raw) if !raw.trim().is_empty() => serde_json::from_str::<Snapshot>(raw)?,
            _ => Snapshot::default(),
        };
        Ok(Self {
            snapshot,
            default_actor_id: ActorId::new(),
        })
    }

    /// Returns an immutable reference to the current workspace [`Snapshot`].
    #[must_use]
    pub const fn snapshot(&self) -> &Snapshot {
        &self.snapshot
    }

    /// Exports the current workspace [`Snapshot`] as JSON.
    pub fn export_snapshot_json(&self) -> Result<String, DomainError> {
        Ok(serde_json::to_string(&self.snapshot)?)
    }

    /// Replaces the current workspace [`Snapshot`] from a JSON payload.
    pub fn import_snapshot_json(&mut self, payload: &str) -> Result<ImportSummary, DomainError> {
        let snapshot: Snapshot = serde_json::from_str(payload)?;
        let summary = ImportSummary::from_snapshot(&snapshot);
        self.snapshot = snapshot;
        Ok(summary)
    }

    /// Parses, validates, and applies a domain command (either bare or enveloped).
    pub fn apply_action_json(&mut self, action_json: &str) -> Result<DispatchResult, DomainError> {
        let input: ActionInput = serde_json::from_str(action_json)?;
        let (action, partial_meta, capabilities, today) = match input {
            ActionInput::Envelope(env) => (env.action, env.meta, env.capabilities, env.today),
            ActionInput::Bare(action) => (
                action,
                PartialActionMetadata::default(),
                ActorCapabilities::default(),
                None,
            ),
        };

        let meta = ActionMetadata {
            op_id: partial_meta.op_id.unwrap_or_else(OpId::new),
            actor_id: partial_meta.actor_id.unwrap_or(self.default_actor_id),
            actor_type: partial_meta.actor_type.unwrap_or(ActorType::Human),
            timestamp_ms: partial_meta
                .timestamp_ms
                .unwrap_or_else(|| Timestamp::from_millis(0)),
        };

        self.apply_action(action, meta, capabilities, today)
    }

    /// Validates and applies a [`DomainAction`], mutating `self.snapshot` atomically on success.
    pub fn apply_action(
        &mut self,
        action: DomainAction,
        meta: ActionMetadata,
        capabilities: ActorCapabilities,
        today: Option<CalendarDate>,
    ) -> Result<DispatchResult, DomainError> {
        action.validate(&meta, capabilities)?;

        let actor_user_id = UserId::from_uuid(meta.actor_id.as_uuid());
        let mut next = self.snapshot.clone();
        let mut deltas = EntityDeltas::default();
        let mut affected_ids: Vec<String> = Vec::new();

        match &action {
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
            } => {
                if title.trim().is_empty() {
                    return Err(DomainError::InvalidInput(
                        "task title must not be empty".to_string(),
                    ));
                }
                if next.tasks.iter().any(|t| t.id == *task_id) {
                    return Err(DomainError::InvalidTransition(format!(
                        "task already exists: {task_id}"
                    )));
                }
                let task = Task {
                    id: *task_id,
                    title: title.trim().to_string(),
                    notes: notes.clone(),
                    processing: *processing,
                    parent: *parent,
                    deadline: *deadline,
                    effort_minutes: *effort_minutes,
                    lifecycle: LifecycleState::Open,
                    logged_at: None,
                    trashed_at: None,
                    assignee_id: *assignee_id,
                    created_by: actor_user_id,
                    updated_by: actor_user_id,
                    completed_by: None,
                    repeat_occurrence: None,
                    source_url: source_url.clone(),
                    tag_ids: tag_ids.clone(),
                    created_at: meta.timestamp_ms,
                    updated_at: meta.timestamp_ms,
                };
                deltas
                    .upserted_entities
                    .push(entity_record("task", &task.id.to_string(), &task)?);
                affected_ids.push(task.id.to_string());
                next.tasks.push(task);
            }

            DomainAction::UpdateTaskContent {
                task_id,
                title,
                notes,
                assignee_id,
                source_url,
            } => {
                let task = find_task_mut(&mut next.tasks, *task_id)?;
                if let Some(new_title) = title {
                    if new_title.trim().is_empty() {
                        return Err(DomainError::InvalidInput(
                            "task title must not be empty".to_string(),
                        ));
                    }
                    task.title = new_title.trim().to_string();
                }
                if let Some(new_notes) = notes {
                    task.notes = new_notes.clone();
                }
                apply_field_patch(&mut task.assignee_id, assignee_id.clone());
                apply_field_patch(&mut task.source_url, source_url.clone());
                task.updated_by = actor_user_id;
                task.updated_at = meta.timestamp_ms;

                let updated = task.clone();
                deltas.upserted_entities.push(entity_record(
                    "task",
                    &updated.id.to_string(),
                    &updated,
                )?);
                affected_ids.push(updated.id.to_string());
            }

            DomainAction::AssignPersonalPlan {
                user_id,
                task_id,
                planning,
                evening_intent,
                today_order,
            } => {
                if !next.tasks.iter().any(|t| t.id == *task_id) {
                    return Err(DomainError::NotFound {
                        entity: "task",
                        id: task_id.to_string(),
                    });
                }

                let mut existing_order = None;
                if let Some(existing) = next
                    .user_task_plans
                    .iter()
                    .find(|p| p.user_id == *user_id && p.task_id == *task_id)
                {
                    existing_order = existing.today_order.clone();
                }
                apply_field_patch(&mut existing_order, today_order.clone());

                let plan = UserTaskPlan {
                    user_id: *user_id,
                    task_id: *task_id,
                    planning: *planning,
                    evening_intent: *evening_intent,
                    today_order: existing_order,
                    updated_at: meta.timestamp_ms,
                };
                if let Some(today_date) = today {
                    plan.validate(today_date)?;
                }

                if let Some(slot) = next
                    .user_task_plans
                    .iter_mut()
                    .find(|p| p.user_id == *user_id && p.task_id == *task_id)
                {
                    *slot = plan.clone();
                } else {
                    next.user_task_plans.push(plan.clone());
                }

                deltas.upserted_user_plans.push(plan);
                affected_ids.push(task_id.to_string());
            }

            DomainAction::AssignDeadline { task_id, deadline } => {
                let task = find_task_mut(&mut next.tasks, *task_id)?;
                task.deadline = *deadline;
                task.updated_by = actor_user_id;
                task.updated_at = meta.timestamp_ms;
                let updated = task.clone();
                deltas.upserted_entities.push(entity_record(
                    "task",
                    &updated.id.to_string(),
                    &updated,
                )?);
                affected_ids.push(updated.id.to_string());
            }

            DomainAction::SetEffort {
                task_id,
                effort_minutes,
            } => {
                let task = find_task_mut(&mut next.tasks, *task_id)?;
                task.effort_minutes = *effort_minutes;
                task.updated_by = actor_user_id;
                task.updated_at = meta.timestamp_ms;
                let updated = task.clone();
                deltas.upserted_entities.push(entity_record(
                    "task",
                    &updated.id.to_string(),
                    &updated,
                )?);
                affected_ids.push(updated.id.to_string());
            }

            DomainAction::MoveTask {
                task_id,
                parent,
                processing,
            } => {
                let task = find_task_mut(&mut next.tasks, *task_id)?;
                task.parent = *parent;
                task.processing = *processing;
                task.updated_by = actor_user_id;
                task.updated_at = meta.timestamp_ms;
                let updated = task.clone();
                deltas.upserted_entities.push(entity_record(
                    "task",
                    &updated.id.to_string(),
                    &updated,
                )?);
                affected_ids.push(updated.id.to_string());
            }

            DomainAction::CompleteTask {
                task_id,
                completed_by,
            } => {
                let task = find_task_mut(&mut next.tasks, *task_id)?;
                task.lifecycle = LifecycleState::Completed {
                    at: meta.timestamp_ms,
                };
                task.completed_by = Some(*completed_by);
                task.updated_by = actor_user_id;
                task.updated_at = meta.timestamp_ms;
                let updated = task.clone();
                deltas.upserted_entities.push(entity_record(
                    "task",
                    &updated.id.to_string(),
                    &updated,
                )?);
                affected_ids.push(updated.id.to_string());
            }

            DomainAction::CancelTask { task_id } => {
                let task = find_task_mut(&mut next.tasks, *task_id)?;
                task.lifecycle = LifecycleState::Canceled {
                    at: meta.timestamp_ms,
                };
                task.completed_by = None;
                task.updated_by = actor_user_id;
                task.updated_at = meta.timestamp_ms;
                let updated = task.clone();
                deltas.upserted_entities.push(entity_record(
                    "task",
                    &updated.id.to_string(),
                    &updated,
                )?);
                affected_ids.push(updated.id.to_string());
            }

            DomainAction::ReopenTask { task_id } => {
                let task = find_task_mut(&mut next.tasks, *task_id)?;
                task.lifecycle = LifecycleState::Open;
                task.completed_by = None;
                task.logged_at = None;
                task.updated_by = actor_user_id;
                task.updated_at = meta.timestamp_ms;
                let updated = task.clone();
                deltas.upserted_entities.push(entity_record(
                    "task",
                    &updated.id.to_string(),
                    &updated,
                )?);
                affected_ids.push(updated.id.to_string());
            }

            DomainAction::LogCompleted {
                task_ids,
                project_ids,
            } => {
                for task_id in task_ids {
                    let task = find_task_mut(&mut next.tasks, *task_id)?;
                    if !task.lifecycle.is_terminal() {
                        return Err(DomainError::InvalidTransition(format!(
                            "cannot log open task: {task_id}"
                        )));
                    }
                    task.logged_at = Some(meta.timestamp_ms);
                    task.updated_by = actor_user_id;
                    task.updated_at = meta.timestamp_ms;
                    let updated = task.clone();
                    deltas.upserted_entities.push(entity_record(
                        "task",
                        &updated.id.to_string(),
                        &updated,
                    )?);
                    affected_ids.push(updated.id.to_string());
                }
                for project_id in project_ids {
                    let project = next
                        .projects
                        .iter_mut()
                        .find(|p| p.id == *project_id)
                        .ok_or_else(|| DomainError::NotFound {
                            entity: "project",
                            id: project_id.to_string(),
                        })?;
                    if !project.lifecycle.is_terminal() {
                        return Err(DomainError::InvalidTransition(format!(
                            "cannot log open project: {project_id}"
                        )));
                    }
                    project.logged_at = Some(meta.timestamp_ms);
                    project.updated_by = actor_user_id;
                    project.updated_at = meta.timestamp_ms;
                    let updated = project.clone();
                    deltas.upserted_entities.push(entity_record(
                        "project",
                        &updated.id.to_string(),
                        &updated,
                    )?);
                    affected_ids.push(updated.id.to_string());
                }
            }

            DomainAction::TrashTask { task_id } => {
                let task = find_task_mut(&mut next.tasks, *task_id)?;
                task.trashed_at = Some(meta.timestamp_ms);
                task.updated_by = actor_user_id;
                task.updated_at = meta.timestamp_ms;
                let updated = task.clone();
                deltas.upserted_entities.push(entity_record(
                    "task",
                    &updated.id.to_string(),
                    &updated,
                )?);
                affected_ids.push(updated.id.to_string());
            }

            DomainAction::RestoreTask { task_id } => {
                let task = find_task_mut(&mut next.tasks, *task_id)?;
                task.trashed_at = None;
                task.updated_by = actor_user_id;
                task.updated_at = meta.timestamp_ms;
                let updated = task.clone();
                deltas.upserted_entities.push(entity_record(
                    "task",
                    &updated.id.to_string(),
                    &updated,
                )?);
                affected_ids.push(updated.id.to_string());
            }

            DomainAction::PurgeTrashed { target } => match target {
                PurgeTarget::Task(task_id) => {
                    let idx = next
                        .tasks
                        .iter()
                        .position(|t| t.id == *task_id)
                        .ok_or_else(|| DomainError::NotFound {
                            entity: "task",
                            id: task_id.to_string(),
                        })?;
                    DomainAction::validate_purge_trashed(
                        &meta,
                        capabilities,
                        next.tasks[idx].trashed_at,
                    )?;
                    next.tasks.remove(idx);
                    deltas.deleted_entities.push(EntityKey {
                        kind: "task".to_string(),
                        id: task_id.to_string(),
                    });
                    next.user_task_plans.retain(|p| {
                        if p.task_id == *task_id {
                            deltas.deleted_user_plans.push(UserPlanKey {
                                user_id: p.user_id,
                                task_id: p.task_id,
                            });
                            false
                        } else {
                            true
                        }
                    });
                    affected_ids.push(task_id.to_string());
                }
                PurgeTarget::Project(project_id) => {
                    let idx = next
                        .projects
                        .iter()
                        .position(|p| p.id == *project_id)
                        .ok_or_else(|| DomainError::NotFound {
                            entity: "project",
                            id: project_id.to_string(),
                        })?;
                    DomainAction::validate_purge_trashed(
                        &meta,
                        capabilities,
                        next.projects[idx].trashed_at,
                    )?;
                    next.projects.remove(idx);
                    deltas.deleted_entities.push(EntityKey {
                        kind: "project".to_string(),
                        id: project_id.to_string(),
                    });
                    affected_ids.push(project_id.to_string());
                }
            },

            DomainAction::CreateProject {
                project_id,
                title,
                notes,
                area_id,
                planning,
                deadline,
                tag_ids,
            } => {
                if title.trim().is_empty() {
                    return Err(DomainError::InvalidInput(
                        "project title must not be empty".to_string(),
                    ));
                }
                if next.projects.iter().any(|p| p.id == *project_id) {
                    return Err(DomainError::InvalidTransition(format!(
                        "project already exists: {project_id}"
                    )));
                }
                let project = Project {
                    id: *project_id,
                    title: title.trim().to_string(),
                    notes: notes.clone(),
                    area_id: *area_id,
                    planning: *planning,
                    deadline: *deadline,
                    evening_intent: false,
                    lifecycle: LifecycleState::Open,
                    logged_at: None,
                    trashed_at: None,
                    tag_ids: tag_ids.clone(),
                    created_by: actor_user_id,
                    updated_by: actor_user_id,
                    created_at: meta.timestamp_ms,
                    updated_at: meta.timestamp_ms,
                };
                deltas.upserted_entities.push(entity_record(
                    "project",
                    &project.id.to_string(),
                    &project,
                )?);
                affected_ids.push(project.id.to_string());
                next.projects.push(project);
            }

            DomainAction::UpdateProject {
                project_id,
                title,
                notes,
                area_id,
                planning,
                deadline,
                evening_intent,
            } => {
                let project = next
                    .projects
                    .iter_mut()
                    .find(|p| p.id == *project_id)
                    .ok_or_else(|| DomainError::NotFound {
                        entity: "project",
                        id: project_id.to_string(),
                    })?;
                if let Some(new_title) = title {
                    if new_title.trim().is_empty() {
                        return Err(DomainError::InvalidInput(
                            "project title must not be empty".to_string(),
                        ));
                    }
                    project.title = new_title.trim().to_string();
                }
                if let Some(new_notes) = notes {
                    project.notes = new_notes.clone();
                }
                apply_field_patch(&mut project.area_id, area_id.clone());
                if let Some(new_planning) = planning {
                    project.planning = *new_planning;
                }
                apply_field_patch(&mut project.deadline, deadline.clone());
                if let Some(new_evening) = evening_intent {
                    project.evening_intent = *new_evening;
                }
                project.updated_by = actor_user_id;
                project.updated_at = meta.timestamp_ms;
                let updated = project.clone();
                deltas.upserted_entities.push(entity_record(
                    "project",
                    &updated.id.to_string(),
                    &updated,
                )?);
                affected_ids.push(updated.id.to_string());
            }

            DomainAction::CompleteProject { project_id } => {
                let project = next
                    .projects
                    .iter_mut()
                    .find(|p| p.id == *project_id)
                    .ok_or_else(|| DomainError::NotFound {
                        entity: "project",
                        id: project_id.to_string(),
                    })?;
                project.lifecycle = LifecycleState::Completed {
                    at: meta.timestamp_ms,
                };
                project.updated_by = actor_user_id;
                project.updated_at = meta.timestamp_ms;
                let updated = project.clone();
                deltas.upserted_entities.push(entity_record(
                    "project",
                    &updated.id.to_string(),
                    &updated,
                )?);
                affected_ids.push(updated.id.to_string());
            }

            DomainAction::CreateArea {
                area_id,
                name,
                tag_ids,
            } => {
                if next.areas.iter().any(|a| a.id == *area_id) {
                    return Err(DomainError::InvalidTransition(format!(
                        "area already exists: {area_id}"
                    )));
                }
                let area = Area {
                    id: *area_id,
                    name: name.trim().to_string(),
                    tag_ids: tag_ids.clone(),
                    created_by: actor_user_id,
                    updated_by: actor_user_id,
                    created_at: meta.timestamp_ms,
                    updated_at: meta.timestamp_ms,
                };
                deltas
                    .upserted_entities
                    .push(entity_record("area", &area.id.to_string(), &area)?);
                affected_ids.push(area.id.to_string());
                next.areas.push(area);
            }

            DomainAction::UpdateArea { area_id, name } => {
                let area = next
                    .areas
                    .iter_mut()
                    .find(|a| a.id == *area_id)
                    .ok_or_else(|| DomainError::NotFound {
                        entity: "area",
                        id: area_id.to_string(),
                    })?;
                area.name = name.trim().to_string();
                area.updated_by = actor_user_id;
                area.updated_at = meta.timestamp_ms;
                let updated = area.clone();
                deltas.upserted_entities.push(entity_record(
                    "area",
                    &updated.id.to_string(),
                    &updated,
                )?);
                affected_ids.push(updated.id.to_string());
            }

            DomainAction::UpsertTag {
                tag_id,
                name,
                parent_id,
                shortcut_slot,
            } => {
                let tag = if let Some(existing) = next.tags.iter_mut().find(|t| t.id == *tag_id) {
                    existing.name = name.trim().to_string();
                    existing.parent_id = *parent_id;
                    existing.shortcut_slot = *shortcut_slot;
                    existing.updated_at = meta.timestamp_ms;
                    existing.clone()
                } else {
                    let created = Tag {
                        id: *tag_id,
                        name: name.trim().to_string(),
                        parent_id: *parent_id,
                        shortcut_slot: *shortcut_slot,
                        created_at: meta.timestamp_ms,
                        updated_at: meta.timestamp_ms,
                    };
                    next.tags.push(created.clone());
                    created
                };
                deltas
                    .upserted_entities
                    .push(entity_record("tag", &tag.id.to_string(), &tag)?);
                affected_ids.push(tag.id.to_string());
            }

            DomainAction::SetItemTags { target, tag_ids } => match target {
                TagTarget::Task(task_id) => {
                    let task = find_task_mut(&mut next.tasks, *task_id)?;
                    task.tag_ids = tag_ids.clone();
                    task.updated_by = actor_user_id;
                    task.updated_at = meta.timestamp_ms;
                    let updated = task.clone();
                    deltas.upserted_entities.push(entity_record(
                        "task",
                        &updated.id.to_string(),
                        &updated,
                    )?);
                    affected_ids.push(updated.id.to_string());
                }
                TagTarget::Project(project_id) => {
                    let project = next
                        .projects
                        .iter_mut()
                        .find(|p| p.id == *project_id)
                        .ok_or_else(|| DomainError::NotFound {
                            entity: "project",
                            id: project_id.to_string(),
                        })?;
                    project.tag_ids = tag_ids.clone();
                    project.updated_by = actor_user_id;
                    project.updated_at = meta.timestamp_ms;
                    let updated = project.clone();
                    deltas.upserted_entities.push(entity_record(
                        "project",
                        &updated.id.to_string(),
                        &updated,
                    )?);
                    affected_ids.push(updated.id.to_string());
                }
                TagTarget::Area(area_id) => {
                    let area = next
                        .areas
                        .iter_mut()
                        .find(|a| a.id == *area_id)
                        .ok_or_else(|| DomainError::NotFound {
                            entity: "area",
                            id: area_id.to_string(),
                        })?;
                    area.tag_ids = tag_ids.clone();
                    area.updated_by = actor_user_id;
                    area.updated_at = meta.timestamp_ms;
                    let updated = area.clone();
                    deltas.upserted_entities.push(entity_record(
                        "area",
                        &updated.id.to_string(),
                        &updated,
                    )?);
                    affected_ids.push(updated.id.to_string());
                }
            },

            DomainAction::ReorderItem {
                context,
                item_id,
                position,
            } => {
                let entry = OrderEntry {
                    context: *context,
                    item_id: *item_id,
                    position: position.clone(),
                    updated_at: meta.timestamp_ms,
                };
                if let Some(existing) = next
                    .order_entries
                    .iter_mut()
                    .find(|e| e.context == *context && e.item_id == *item_id)
                {
                    *existing = entry;
                } else {
                    next.order_entries.push(entry);
                }
                let context_entries: Vec<OrderEntry> = next
                    .order_entries
                    .iter()
                    .filter(|e| e.context == *context)
                    .cloned()
                    .collect();
                deltas.upserted_orders.push(OrderContextRecord {
                    context_key: order_context_key(*context),
                    context: *context,
                    entries: context_entries,
                });
                affected_ids.push(item_id.to_string());
            }

            other => {
                return Err(DomainError::InvalidTransition(format!(
                    "action not implemented in M0 spike: {other:?}"
                )));
            }
        }

        let snapshot_json = serde_json::to_string(&next)?;
        self.snapshot = next;

        Ok(DispatchResult {
            op: OpLogEntry {
                meta,
                action,
                synced: false,
            },
            affected_ids,
            snapshot_json,
            entity_deltas: deltas,
        })
    }

    /// Evaluates a smart-list [`ViewQuery`] against the current [`Snapshot`].
    pub fn query_view_json(&self, query_json: &str) -> Result<ViewSnapshot, DomainError> {
        let query: ViewQuery = serde_json::from_str(query_json)?;
        Ok(self.query_view(&query))
    }

    /// Projects tasks, plans, projects, areas, and badge counts for `query`.
    #[must_use]
    pub fn query_view(&self, query: &ViewQuery) -> ViewSnapshot {
        let counts = self.compute_counts(query.today, query.user_id);

        let tasks: Vec<Task> = self
            .snapshot
            .tasks
            .iter()
            .filter(|task| self.task_matches_view(task, query.view, query.today, query.user_id))
            .cloned()
            .collect();

        let task_ids: HashSet<TaskId> = tasks.iter().map(|t| t.id).collect();
        let user_task_plans: Vec<UserTaskPlan> = self
            .snapshot
            .user_task_plans
            .iter()
            .filter(|plan| {
                task_ids.contains(&plan.task_id)
                    && query.user_id.is_none_or(|uid| plan.user_id == uid)
            })
            .cloned()
            .collect();

        let projects: Vec<Project> = self
            .snapshot
            .projects
            .iter()
            .filter(|project| match query.view {
                ViewKind::Trash => project.trashed_at.is_some(),
                ViewKind::Logbook => project.trashed_at.is_none() && project.logged_at.is_some(),
                _ => project.trashed_at.is_none() && project.logged_at.is_none(),
            })
            .cloned()
            .collect();

        ViewSnapshot {
            view: query.view,
            tasks,
            user_task_plans,
            projects,
            areas: self.snapshot.areas.clone(),
            counts,
        }
    }

    fn plan_for_task(&self, task_id: TaskId, user_id: Option<UserId>) -> Option<&UserTaskPlan> {
        match user_id {
            Some(uid) => self
                .snapshot
                .user_task_plans
                .iter()
                .find(|p| p.task_id == task_id && p.user_id == uid),
            None => self
                .snapshot
                .user_task_plans
                .iter()
                .find(|p| p.task_id == task_id),
        }
    }

    fn task_matches_view(
        &self,
        task: &Task,
        view: ViewKind,
        today: Option<CalendarDate>,
        user_id: Option<UserId>,
    ) -> bool {
        let plan = self.plan_for_task(task.id, user_id);
        match view {
            ViewKind::Trash => task.is_trashed(),
            ViewKind::Logbook => !task.is_trashed() && task.is_logged(),
            ViewKind::Inbox => {
                !task.is_trashed() && !task.is_logged() && task.processing == ProcessingState::Inbox
            }
            ViewKind::Today => {
                if task.is_trashed() || task.is_logged() {
                    return false;
                }
                match plan.map(|p| p.planning) {
                    Some(PlanningBucket::Scheduled(date)) => today.is_none_or(|t| date <= t),
                    _ => false,
                }
            }
            ViewKind::Upcoming => {
                if task.is_trashed() || task.is_logged() {
                    return false;
                }
                match (plan.map(|p| p.planning), today) {
                    (Some(PlanningBucket::Scheduled(date)), Some(t)) => date > t,
                    _ => false,
                }
            }
            ViewKind::Someday => {
                !task.is_trashed()
                    && !task.is_logged()
                    && matches!(plan.map(|p| p.planning), Some(PlanningBucket::Someday))
            }
            ViewKind::Anytime => {
                if task.is_trashed()
                    || task.is_logged()
                    || task.processing != ProcessingState::Processed
                {
                    return false;
                }
                match plan.map(|p| p.planning) {
                    None | Some(PlanningBucket::Active) => true,
                    Some(PlanningBucket::Scheduled(date)) => today.is_some_and(|t| date <= t),
                    Some(PlanningBucket::Someday) => false,
                }
            }
            ViewKind::All => !task.is_trashed(),
        }
    }

    fn compute_counts(&self, today: Option<CalendarDate>, user_id: Option<UserId>) -> ViewCounts {
        let mut counts = ViewCounts::default();
        for task in &self.snapshot.tasks {
            if self.task_matches_view(task, ViewKind::Inbox, today, user_id) {
                counts.inbox += 1;
            }
            if self.task_matches_view(task, ViewKind::Today, today, user_id) {
                counts.today += 1;
            }
            if self.task_matches_view(task, ViewKind::Upcoming, today, user_id) {
                counts.upcoming += 1;
            }
            if self.task_matches_view(task, ViewKind::Anytime, today, user_id) {
                counts.anytime += 1;
            }
            if self.task_matches_view(task, ViewKind::Someday, today, user_id) {
                counts.someday += 1;
            }
            if self.task_matches_view(task, ViewKind::Logbook, today, user_id) {
                counts.logbook += 1;
            }
            if self.task_matches_view(task, ViewKind::Trash, today, user_id) {
                counts.trash += 1;
            }
        }
        counts
    }
}

/// Computes a deterministic string key for [`OrderContext`] matching IndexedDB's `orders` store.
#[must_use]
pub fn order_context_key(context: OrderContext) -> String {
    match context {
        OrderContext::Inbox => "inbox".to_string(),
        OrderContext::Area(id) => format!("area:{id}"),
        OrderContext::Project(id) => format!("project:{id}"),
        OrderContext::Heading(id) => format!("heading:{id}"),
        OrderContext::Checklist(id) => format!("checklist:{id}"),
        OrderContext::Tags => "tags".to_string(),
        OrderContext::PersonalToday(id) => format!("personal_today:{id}"),
    }
}

fn find_task_mut(tasks: &mut [Task], task_id: TaskId) -> Result<&mut Task, DomainError> {
    tasks
        .iter_mut()
        .find(|t| t.id == task_id)
        .ok_or_else(|| DomainError::NotFound {
            entity: "task",
            id: task_id.to_string(),
        })
}

fn apply_field_patch<T>(target: &mut Option<T>, patch: FieldPatch<T>) {
    match patch {
        FieldPatch::Unchanged => {}
        FieldPatch::Set(val) => *target = Some(val),
        FieldPatch::Clear => *target = None,
    }
}

fn entity_record<T: Serialize>(
    kind: &str,
    id: &str,
    value: &T,
) -> Result<EntityRecord, DomainError> {
    Ok(EntityRecord {
        kind: kind.to_string(),
        id: id.to_string(),
        data: serde_json::to_value(value)?,
    })
}

#[cfg(test)]
mod tests {
    use opending_core::{AreaId, OrderKey, ProjectId};

    use super::*;

    fn meta(ts: i64) -> ActionMetadata {
        ActionMetadata {
            op_id: OpId::new(),
            actor_id: ActorId::new(),
            actor_type: ActorType::Human,
            timestamp_ms: Timestamp::from_millis(ts),
        }
    }

    #[test]
    fn task_lifecycle_planning_and_views_work_end_to_end() {
        let mut engine = EngineCore::from_snapshot_json(None).unwrap();
        let user_id = UserId::new();
        let task_id = TaskId::new();
        let today = CalendarDate::new(2026, 11, 27).unwrap();
        let tomorrow = today.add_days(1).unwrap();

        // CreateTask in Inbox
        let created = engine
            .apply_action(
                DomainAction::CreateTask {
                    task_id,
                    title: "Draft persistence spike".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: None,
                    effort_minutes: Some(25),
                    assignee_id: None,
                    source_url: None,
                    tag_ids: vec![],
                },
                meta(1000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert_eq!(created.affected_ids, vec![task_id.to_string()]);
        assert_eq!(created.entity_deltas.upserted_entities.len(), 1);
        assert_eq!(created.entity_deltas.upserted_entities[0].kind, "task");

        let inbox = engine.query_view(&ViewQuery {
            view: ViewKind::Inbox,
            today: Some(today),
            user_id: Some(user_id),
        });
        assert_eq!(inbox.tasks.len(), 1);
        assert_eq!(inbox.counts.inbox, 1);

        // UpdateTaskContent
        engine
            .apply_action(
                DomainAction::UpdateTaskContent {
                    task_id,
                    title: Some("Finish persistence spike".to_string()),
                    notes: Some("IndexedDB + WASM".to_string()),
                    assignee_id: FieldPatch::Set(user_id),
                    source_url: FieldPatch::Unchanged,
                },
                meta(2000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert_eq!(engine.snapshot().tasks[0].title, "Finish persistence spike");
        assert_eq!(engine.snapshot().tasks[0].assignee_id, Some(user_id));

        // AssignPersonalPlan -> Today + This Evening
        let plan_res = engine
            .apply_action(
                DomainAction::AssignPersonalPlan {
                    user_id,
                    task_id,
                    planning: PlanningBucket::Scheduled(today),
                    evening_intent: true,
                    today_order: FieldPatch::Set(OrderKey::new("a0").unwrap()),
                },
                meta(3000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert_eq!(plan_res.entity_deltas.upserted_user_plans.len(), 1);

        let today_view = engine.query_view(&ViewQuery {
            view: ViewKind::Today,
            today: Some(today),
            user_id: Some(user_id),
        });
        assert_eq!(today_view.tasks.len(), 1);
        assert_eq!(today_view.user_task_plans.len(), 1);
        assert!(today_view.user_task_plans[0].evening_intent);

        // Reschedule to tomorrow -> moves to Upcoming
        engine
            .apply_action(
                DomainAction::AssignPersonalPlan {
                    user_id,
                    task_id,
                    planning: PlanningBucket::Scheduled(tomorrow),
                    evening_intent: false,
                    today_order: FieldPatch::Clear,
                },
                meta(3500),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        let upcoming = engine.query_view(&ViewQuery {
            view: ViewKind::Upcoming,
            today: Some(today),
            user_id: Some(user_id),
        });
        assert_eq!(upcoming.tasks.len(), 1);
        assert_eq!(upcoming.counts.today, 0);
        assert_eq!(upcoming.counts.upcoming, 1);

        // Complete, Cancel, Reopen, Trash, Restore
        engine
            .apply_action(
                DomainAction::CompleteTask {
                    task_id,
                    completed_by: user_id,
                },
                meta(4000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert!(matches!(
            engine.snapshot().tasks[0].lifecycle,
            LifecycleState::Completed { .. }
        ));

        engine
            .apply_action(
                DomainAction::ReopenTask { task_id },
                meta(5000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert_eq!(engine.snapshot().tasks[0].lifecycle, LifecycleState::Open);

        engine
            .apply_action(
                DomainAction::CancelTask { task_id },
                meta(6000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert!(matches!(
            engine.snapshot().tasks[0].lifecycle,
            LifecycleState::Canceled { .. }
        ));

        engine
            .apply_action(
                DomainAction::TrashTask { task_id },
                meta(7000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert_eq!(
            engine
                .query_view(&ViewQuery {
                    view: ViewKind::Trash,
                    today: Some(today),
                    user_id: Some(user_id),
                })
                .tasks
                .len(),
            1
        );

        engine
            .apply_action(
                DomainAction::RestoreTask { task_id },
                meta(8000),
                ActorCapabilities::default(),
                Some(today),
            )
            .unwrap();
        assert!(engine.snapshot().tasks[0].trashed_at.is_none());
    }

    #[test]
    fn area_project_and_snapshot_export_import_roundtrip() {
        let mut engine = EngineCore::from_snapshot_json(None).unwrap();
        let area_id = AreaId::new();
        let project_id = ProjectId::new();

        engine
            .apply_action(
                DomainAction::CreateArea {
                    area_id,
                    name: "Work".to_string(),
                    tag_ids: vec![],
                },
                meta(1000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();

        engine
            .apply_action(
                DomainAction::CreateProject {
                    project_id,
                    title: "M0 Foundation".to_string(),
                    notes: "Core + WASM".to_string(),
                    area_id: Some(area_id),
                    planning: PlanningBucket::Active,
                    deadline: None,
                    tag_ids: vec![],
                },
                meta(2000),
                ActorCapabilities::default(),
                None,
            )
            .unwrap();

        let exported = engine.export_snapshot_json().unwrap();
        let mut hydrated = EngineCore::from_snapshot_json(Some(&exported)).unwrap();
        assert_eq!(hydrated.snapshot(), engine.snapshot());

        let summary = hydrated.import_snapshot_json(&exported).unwrap();
        assert_eq!(summary.areas, 1);
        assert_eq!(summary.projects, 1);
    }

    #[test]
    fn apply_action_json_accepts_bare_action_and_enforces_validation() {
        let mut engine = EngineCore::from_snapshot_json(None).unwrap();
        let area_json = serde_json::json!({
            "type": "create_area",
            "area_id": AreaId::new(),
            "name": "   ",
            "tag_ids": []
        })
        .to_string();

        let err = engine.apply_action_json(&area_json).unwrap_err();
        assert!(matches!(err, DomainError::InvalidInput(_)));

        let valid_task_json = serde_json::json!({
            "type": "create_task",
            "task_id": TaskId::new(),
            "title": "Bare action task",
            "notes": "",
            "processing": "inbox",
            "parent": null,
            "deadline": null,
            "effort_minutes": null,
            "assignee_id": null,
            "source_url": null,
            "tag_ids": []
        })
        .to_string();
        let res = engine.apply_action_json(&valid_task_json).unwrap();
        assert_eq!(res.affected_ids.len(), 1);
        assert_eq!(engine.snapshot().tasks.len(), 1);
    }
}
