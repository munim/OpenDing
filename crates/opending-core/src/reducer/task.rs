//! Task CRUD, movement, scheduling, lifecycle, logging, trash/restore/purge, duplication,
//! and task-to-project promotion reducers.

use uuid::Uuid;

use crate::action::{ActionMetadata, ActorCapabilities, DomainAction, FieldPatch, PurgeTarget};
use crate::calendar::CalendarDate;
use crate::error::DomainError;
use crate::model::{
    AreaId, ChecklistItem, ChecklistItemId, ExternalRefId, HeadingId, LifecycleState, OrderContext,
    OrderEntry, OrderKey, PlanningBucket, ProcessingState, Project, ProjectId, ReminderId,
    RepeatTemplateId, TagId, Task, TaskId, TaskParent, UserId, UserTaskPlan,
};
use crate::order::rebalance_keys;
use crate::reducer::{
    ActionEffect, LoggingPolicy, PatchBuilder, WorkspaceState, actor_user_id, apply_field_patch,
    dedup_preserve_order, run_atomic, validate_parent,
};

pub(crate) struct CreateTaskInput {
    pub task_id: TaskId,
    pub title: String,
    pub notes: String,
    pub processing: ProcessingState,
    pub parent: Option<TaskParent>,
    pub deadline: Option<CalendarDate>,
    pub effort_minutes: Option<u16>,
    pub assignee_id: Option<UserId>,
    pub source_url: Option<String>,
    pub tag_ids: Vec<TagId>,
}

pub(crate) fn reduce_create_task(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    input: CreateTaskInput,
) -> Result<(), DomainError> {
    let trimmed_title = input.title.trim();
    if trimmed_title.is_empty() {
        return Err(DomainError::InvalidInput(
            "task title must not be empty".to_string(),
        ));
    }
    if state.tasks.contains_key(&input.task_id) {
        return Err(DomainError::InvalidTransition(format!(
            "task already exists: {}",
            input.task_id
        )));
    }
    validate_parent(state, input.parent)?;

    let actor = actor_user_id(&meta);
    let task = Task {
        id: input.task_id,
        title: trimmed_title.to_string(),
        notes: input.notes,
        processing: input.processing,
        parent: input.parent,
        deadline: input.deadline,
        effort_minutes: input.effort_minutes,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        assignee_id: input.assignee_id,
        created_by: actor,
        updated_by: actor,
        completed_by: None,
        repeat_occurrence: None,
        source_url: input.source_url,
        tag_ids: dedup_preserve_order(input.tag_ids),
        created_at: meta.timestamp_ms,
        updated_at: meta.timestamp_ms,
    };
    patch.upsert_task(state, task);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reduce_update_task_content(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    task_id: TaskId,
    title: Option<String>,
    notes: Option<String>,
    assignee_id: FieldPatch<UserId>,
    source_url: FieldPatch<String>,
) -> Result<(), DomainError> {
    let mut task = get_active_task(state, task_id)?;
    if let Some(new_title) = title {
        let trimmed = new_title.trim();
        if trimmed.is_empty() {
            return Err(DomainError::InvalidInput(
                "task title must not be empty".to_string(),
            ));
        }
        task.title = trimmed.to_string();
    }
    if let Some(new_notes) = notes {
        task.notes = new_notes;
    }
    apply_field_patch(&mut task.assignee_id, assignee_id);
    apply_field_patch(&mut task.source_url, source_url);
    // Editing title/notes/assignee/source_url does NOT alter Inbox processing state.
    task.updated_by = actor_user_id(&meta);
    task.updated_at = meta.timestamp_ms;
    patch.upsert_task(state, task);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn reduce_assign_personal_plan(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    today: Option<CalendarDate>,
    user_id: UserId,
    task_id: TaskId,
    planning: PlanningBucket,
    evening_intent: bool,
    today_order: FieldPatch<OrderKey>,
) -> Result<(), DomainError> {
    let mut task = get_active_task(state, task_id)?;

    let mut resolved_order = state
        .user_task_plans
        .get(&(user_id, task_id))
        .and_then(|p| p.today_order.clone());
    apply_field_patch(&mut resolved_order, today_order.clone());

    let plan = UserTaskPlan {
        user_id,
        task_id,
        planning,
        evening_intent,
        today_order: resolved_order.clone(),
        updated_at: meta.timestamp_ms,
    };
    if let Some(today_date) = today {
        plan.validate(today_date)?;
    }

    patch.upsert_user_task_plan(state, plan);

    // Keep PersonalToday OrderEntry synchronized with UserTaskPlan.today_order
    // while remaining completely independent of parent Project/Heading ordering.
    match today_order {
        FieldPatch::Set(position) => {
            patch.upsert_order_entry(
                state,
                OrderEntry {
                    context: OrderContext::PersonalToday(user_id),
                    item_id: Uuid::from(task_id),
                    position,
                    updated_at: meta.timestamp_ms,
                },
            );
        }
        FieldPatch::Clear => {
            patch.delete_order_entry(
                state,
                OrderContext::PersonalToday(user_id),
                Uuid::from(task_id),
            );
        }
        FieldPatch::Unchanged => {}
    }

    // Setting a scheduled date (or Someday) transitions Inbox -> Processed.
    if task.processing == ProcessingState::Inbox
        && matches!(
            planning,
            PlanningBucket::Scheduled(_) | PlanningBucket::Someday
        )
    {
        task.processing = ProcessingState::Processed;
        task.updated_by = actor_user_id(&meta);
        task.updated_at = meta.timestamp_ms;
        patch.upsert_task(state, task);
    }

    Ok(())
}

pub(crate) fn reduce_assign_deadline(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    task_id: TaskId,
    deadline: Option<CalendarDate>,
) -> Result<(), DomainError> {
    let mut task = get_active_task(state, task_id)?;
    task.deadline = deadline;
    // Assigning a deadline alone does NOT move a task out of Inbox.
    task.updated_by = actor_user_id(&meta);
    task.updated_at = meta.timestamp_ms;
    patch.upsert_task(state, task);
    Ok(())
}

pub(crate) fn reduce_set_effort(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    task_id: TaskId,
    effort_minutes: Option<u16>,
) -> Result<(), DomainError> {
    let mut task = get_active_task(state, task_id)?;
    task.effort_minutes = effort_minutes;
    task.updated_by = actor_user_id(&meta);
    task.updated_at = meta.timestamp_ms;
    patch.upsert_task(state, task);
    Ok(())
}

pub(crate) fn reduce_move_task(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    task_id: TaskId,
    parent: Option<TaskParent>,
    processing: ProcessingState,
) -> Result<(), DomainError> {
    let mut task = get_active_task(state, task_id)?;
    let normalized_parent = resolve_move_parent(state, task.parent, parent)?;

    task.parent = normalized_parent;
    // Assigning a structural parent via MoveTask always transitions Inbox -> Processed.
    task.processing = if normalized_parent.is_some() {
        ProcessingState::Processed
    } else {
        processing
    };
    task.updated_by = actor_user_id(&meta);
    task.updated_at = meta.timestamp_ms;
    patch.upsert_task(state, task);
    Ok(())
}

fn resolve_move_parent(
    state: &WorkspaceState,
    current_parent: Option<TaskParent>,
    requested_parent: Option<TaskParent>,
) -> Result<Option<TaskParent>, DomainError> {
    match requested_parent {
        None => Ok(None),
        Some(TaskParent::Area(area_id)) => {
            if !state.areas.contains_key(&area_id) {
                return Err(DomainError::NotFound {
                    entity: "area",
                    id: area_id.to_string(),
                });
            }
            Ok(Some(TaskParent::Area(area_id)))
        }
        Some(TaskParent::Project {
            project_id,
            heading_id: None,
        }) => {
            validate_active_project(state, project_id)?;
            Ok(Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }))
        }
        Some(TaskParent::Project {
            project_id,
            heading_id: Some(hid),
        }) => {
            let heading = state
                .headings
                .get(&hid)
                .ok_or_else(|| DomainError::NotFound {
                    entity: "heading",
                    id: hid.to_string(),
                })?;

            // If the task is already under this heading and only the project changed,
            // auto-clear the stale heading instead of bouncing back to the old project.
            if let Some(TaskParent::Project {
                project_id: old_pid,
                heading_id: Some(old_hid),
            }) = current_parent
                && old_hid == hid
                && project_id != old_pid
                && heading.project_id == old_pid
            {
                validate_active_project(state, project_id)?;
                return Ok(Some(TaskParent::Project {
                    project_id,
                    heading_id: None,
                }));
            }

            // Moving to a Heading ALWAYS sets the parent project to `heading.project_id`.
            if heading.is_trashed() {
                return Err(DomainError::InvalidTransition(format!(
                    "cannot assign task to trashed heading: {hid}"
                )));
            }
            let target_project_id = heading.project_id;
            validate_active_project(state, target_project_id)?;
            Ok(Some(TaskParent::Project {
                project_id: target_project_id,
                heading_id: Some(hid),
            }))
        }
    }
}

/// Moves a task directly into a [`crate::model::Heading`], always setting its structural parent
/// project to `heading.project_id` and marking the task [`ProcessingState::Processed`].
pub fn move_task_to_heading(
    state: &mut WorkspaceState,
    task_id: TaskId,
    heading_id: HeadingId,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    run_atomic(state, meta.op_id, |state, patch| {
        let heading = state
            .headings
            .get(&heading_id)
            .ok_or_else(|| DomainError::NotFound {
                entity: "heading",
                id: heading_id.to_string(),
            })?;
        let project_id = heading.project_id;
        reduce_move_task(
            state,
            patch,
            meta,
            task_id,
            Some(TaskParent::Project {
                project_id,
                heading_id: Some(heading_id),
            }),
            ProcessingState::Processed,
        )
    })
}

/// Moves a task to a [`Project`], clearing any prior heading if the project changes.
pub fn move_task_to_project(
    state: &mut WorkspaceState,
    task_id: TaskId,
    project_id: ProjectId,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    run_atomic(state, meta.op_id, |state, patch| {
        reduce_move_task(
            state,
            patch,
            meta,
            task_id,
            Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }),
            ProcessingState::Processed,
        )
    })
}

pub(crate) fn reduce_complete_task(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    task_id: TaskId,
    completed_by: UserId,
) -> Result<(), DomainError> {
    let mut task = get_active_task(state, task_id)?;
    task.lifecycle = LifecycleState::Completed {
        at: meta.timestamp_ms,
    };
    task.completed_by = Some(completed_by);
    if state.logging_policy == LoggingPolicy::Immediate && task.logged_at.is_none() {
        task.logged_at = Some(meta.timestamp_ms);
    }
    task.updated_by = actor_user_id(&meta);
    task.updated_at = meta.timestamp_ms;
    patch.upsert_task(state, task);
    Ok(())
}

pub(crate) fn reduce_cancel_task(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    task_id: TaskId,
) -> Result<(), DomainError> {
    let mut task = get_active_task(state, task_id)?;
    task.lifecycle = LifecycleState::Canceled {
        at: meta.timestamp_ms,
    };
    task.completed_by = None;
    if state.logging_policy == LoggingPolicy::Immediate && task.logged_at.is_none() {
        task.logged_at = Some(meta.timestamp_ms);
    }
    task.updated_by = actor_user_id(&meta);
    task.updated_at = meta.timestamp_ms;
    patch.upsert_task(state, task);
    Ok(())
}

pub(crate) fn reduce_reopen_task(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    task_id: TaskId,
) -> Result<(), DomainError> {
    let mut task = get_active_task(state, task_id)?;
    task.lifecycle = LifecycleState::Open;
    task.completed_by = None;
    task.logged_at = None;
    task.updated_by = actor_user_id(&meta);
    task.updated_at = meta.timestamp_ms;
    patch.upsert_task(state, task);
    Ok(())
}

pub(crate) fn reduce_log_completed(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    task_ids: Vec<TaskId>,
    project_ids: Vec<ProjectId>,
) -> Result<(), DomainError> {
    let task_ids = dedup_preserve_order(task_ids);
    let project_ids = dedup_preserve_order(project_ids);

    // Validate all targets before mutating so LogCompleted is strictly atomic.
    for &task_id in &task_ids {
        let task = state
            .tasks
            .get(&task_id)
            .ok_or_else(|| DomainError::NotFound {
                entity: "task",
                id: task_id.to_string(),
            })?;
        if task.is_trashed() {
            return Err(DomainError::InvalidTransition(format!(
                "cannot log trashed task: {task_id}"
            )));
        }
        if !task.lifecycle.is_terminal() {
            return Err(DomainError::InvalidTransition(format!(
                "cannot log open task: {task_id}"
            )));
        }
    }
    for &project_id in &project_ids {
        let project = state
            .projects
            .get(&project_id)
            .ok_or_else(|| DomainError::NotFound {
                entity: "project",
                id: project_id.to_string(),
            })?;
        if project.trashed_at.is_some() {
            return Err(DomainError::InvalidTransition(format!(
                "cannot log trashed project: {project_id}"
            )));
        }
        if !project.lifecycle.is_terminal() {
            return Err(DomainError::InvalidTransition(format!(
                "cannot log open project: {project_id}"
            )));
        }
    }

    let actor = actor_user_id(&meta);
    for task_id in task_ids {
        let mut task = state.tasks[&task_id].clone();
        if task.logged_at.is_none() {
            task.logged_at = Some(meta.timestamp_ms);
        }
        task.updated_by = actor;
        task.updated_at = meta.timestamp_ms;
        patch.upsert_task(state, task);
    }
    for project_id in project_ids {
        let mut project = state.projects[&project_id].clone();
        if project.logged_at.is_none() {
            project.logged_at = Some(meta.timestamp_ms);
        }
        project.updated_by = actor;
        project.updated_at = meta.timestamp_ms;
        patch.upsert_project(state, project);
    }
    Ok(())
}

pub(crate) fn reduce_trash_task(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    task_id: TaskId,
) -> Result<(), DomainError> {
    let mut task = state
        .tasks
        .get(&task_id)
        .cloned()
        .ok_or_else(|| DomainError::NotFound {
            entity: "task",
            id: task_id.to_string(),
        })?;
    // Soft-delete sets trashed_at without modifying logged_at or lifecycle.
    if task.trashed_at.is_none() {
        task.trashed_at = Some(meta.timestamp_ms);
    }
    task.updated_by = actor_user_id(&meta);
    task.updated_at = meta.timestamp_ms;
    patch.upsert_task(state, task);
    Ok(())
}

pub(crate) fn reduce_restore_task(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    task_id: TaskId,
) -> Result<(), DomainError> {
    let mut task = state
        .tasks
        .get(&task_id)
        .cloned()
        .ok_or_else(|| DomainError::NotFound {
            entity: "task",
            id: task_id.to_string(),
        })?;
    if !task.is_trashed() {
        return Err(DomainError::InvalidTransition(format!(
            "task is not in Trash: {task_id}"
        )));
    }

    task.trashed_at = None;
    // Restore prior parent if it still exists and is non-trashed; otherwise detach to Inbox/Anytime.
    task.parent = match task.parent {
        None => None,
        Some(TaskParent::Area(area_id)) => {
            if state.areas.contains_key(&area_id) {
                Some(TaskParent::Area(area_id))
            } else {
                None
            }
        }
        Some(TaskParent::Project {
            project_id,
            heading_id,
        }) => match state.projects.get(&project_id) {
            Some(project) if project.trashed_at.is_none() => {
                let valid_heading = heading_id.filter(|hid| {
                    state
                        .headings
                        .get(hid)
                        .is_some_and(|h| h.project_id == project_id && !h.is_trashed())
                });
                Some(TaskParent::Project {
                    project_id,
                    heading_id: valid_heading,
                })
            }
            _ => None,
        },
    };
    task.updated_by = actor_user_id(&meta);
    task.updated_at = meta.timestamp_ms;
    patch.upsert_task(state, task);

    // If this task was linked to a trashed project, detach it from the cascading recovery link.
    let linked_projects: Vec<(ProjectId, Vec<TaskId>)> = state
        .project_trash_links
        .iter()
        .filter(|(_, ids)| ids.contains(&task_id))
        .map(|(&pid, ids)| {
            (
                pid,
                ids.iter().copied().filter(|&id| id != task_id).collect(),
            )
        })
        .collect();
    for (pid, remaining) in linked_projects {
        if remaining.is_empty() {
            patch.clear_project_trash_links(state, pid);
        } else {
            patch.set_project_trash_links(state, pid, remaining);
        }
    }

    // If this task was linked to a trashed heading, detach it from the cascading recovery link.
    let linked_headings: Vec<(HeadingId, Vec<TaskId>)> = state
        .heading_trash_links
        .iter()
        .filter(|(_, ids)| ids.contains(&task_id))
        .map(|(&hid, ids)| {
            (
                hid,
                ids.iter().copied().filter(|&id| id != task_id).collect(),
            )
        })
        .collect();
    for (hid, remaining) in linked_headings {
        if remaining.is_empty() {
            patch.clear_heading_trash_links(state, hid);
        } else {
            patch.set_heading_trash_links(state, hid, remaining);
        }
    }

    Ok(())
}

pub(crate) fn reduce_purge_trashed(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    capabilities: ActorCapabilities,
    target: PurgeTarget,
) -> Result<(), DomainError> {
    match target {
        PurgeTarget::Task(task_id) => {
            let task = state
                .tasks
                .get(&task_id)
                .ok_or_else(|| DomainError::NotFound {
                    entity: "task",
                    id: task_id.to_string(),
                })?;
            DomainAction::validate_purge_trashed(&meta, capabilities, task.trashed_at)?;
            purge_task_cascade(state, patch, task_id);
            Ok(())
        }
        PurgeTarget::Project(project_id) => {
            let project = state
                .projects
                .get(&project_id)
                .ok_or_else(|| DomainError::NotFound {
                    entity: "project",
                    id: project_id.to_string(),
                })?;
            DomainAction::validate_purge_trashed(&meta, capabilities, project.trashed_at)?;

            let actor = actor_user_id(&meta);
            let heading_ids: Vec<HeadingId> = state
                .headings
                .values()
                .filter(|h| h.project_id == project_id)
                .map(|h| h.id)
                .collect();

            let child_tasks: Vec<(TaskId, bool)> = state
                .tasks
                .values()
                .filter(|t| {
                    matches!(
                        t.parent,
                        Some(TaskParent::Project {
                            project_id: pid,
                            ..
                        }) if pid == project_id
                    )
                })
                .map(|t| (t.id, t.is_trashed()))
                .collect();

            for (tid, is_trashed) in child_tasks {
                if is_trashed {
                    purge_task_cascade(state, patch, tid);
                } else if let Some(mut task) = state.tasks.get(&tid).cloned() {
                    task.parent = None;
                    task.updated_by = actor;
                    task.updated_at = meta.timestamp_ms;
                    patch.upsert_task(state, task);
                }
            }

            for hid in heading_ids {
                let heading_orders: Vec<(OrderContext, Uuid)> = state
                    .order_entries
                    .keys()
                    .copied()
                    .filter(|(ctx, id)| {
                        *ctx == OrderContext::Heading(hid) || *id == Uuid::from(hid)
                    })
                    .collect();
                for (ctx, id) in heading_orders {
                    patch.delete_order_entry(state, ctx, id);
                }
                patch.clear_heading_trash_links(state, hid);
                patch.delete_heading(state, hid);
            }

            let project_orders: Vec<(OrderContext, Uuid)> = state
                .order_entries
                .keys()
                .copied()
                .filter(|(ctx, id)| {
                    *ctx == OrderContext::Project(project_id) || *id == Uuid::from(project_id)
                })
                .collect();
            for (ctx, id) in project_orders {
                patch.delete_order_entry(state, ctx, id);
            }

            patch.clear_project_trash_links(state, project_id);
            patch.delete_project(state, project_id);
            Ok(())
        }
        PurgeTarget::Heading(heading_id) => {
            let heading = state
                .headings
                .get(&heading_id)
                .ok_or_else(|| DomainError::NotFound {
                    entity: "heading",
                    id: heading_id.to_string(),
                })?;
            DomainAction::validate_purge_trashed(&meta, capabilities, heading.trashed_at)?;

            let actor = actor_user_id(&meta);
            let child_task_ids: Vec<TaskId> = state
                .tasks
                .values()
                .filter(|t| {
                    matches!(
                        t.parent,
                        Some(TaskParent::Project {
                            heading_id: Some(hid),
                            ..
                        }) if hid == heading_id
                    )
                })
                .map(|t| t.id)
                .collect();
            for tid in child_task_ids {
                if let Some(mut task) = state.tasks.get(&tid).cloned()
                    && let Some(TaskParent::Project { project_id, .. }) = task.parent
                {
                    task.parent = Some(TaskParent::Project {
                        project_id,
                        heading_id: None,
                    });
                    task.updated_by = actor;
                    task.updated_at = meta.timestamp_ms;
                    patch.upsert_task(state, task);
                }
            }

            let template_ids: Vec<RepeatTemplateId> = state
                .repeat_templates
                .values()
                .filter(|tpl| {
                    matches!(
                        tpl.parent,
                        Some(TaskParent::Project {
                            heading_id: Some(hid),
                            ..
                        }) if hid == heading_id
                    )
                })
                .map(|tpl| tpl.id)
                .collect();
            for tpl_id in template_ids {
                if let Some(mut tpl) = state.repeat_templates.get(&tpl_id).cloned()
                    && let Some(TaskParent::Project { project_id, .. }) = tpl.parent
                {
                    tpl.parent = Some(TaskParent::Project {
                        project_id,
                        heading_id: None,
                    });
                    tpl.updated_at = meta.timestamp_ms;
                    patch.upsert_repeat_template(state, tpl);
                }
            }

            let heading_orders: Vec<(OrderContext, Uuid)> = state
                .order_entries
                .keys()
                .copied()
                .filter(|(ctx, id)| {
                    *ctx == OrderContext::Heading(heading_id) || *id == Uuid::from(heading_id)
                })
                .collect();
            for (ctx, id) in heading_orders {
                patch.delete_order_entry(state, ctx, id);
            }

            patch.clear_heading_trash_links(state, heading_id);
            patch.delete_heading(state, heading_id);
            Ok(())
        }
    }
}

fn purge_task_cascade(state: &mut WorkspaceState, patch: &mut PatchBuilder, task_id: TaskId) {
    let plan_keys: Vec<(UserId, TaskId)> = state
        .user_task_plans
        .keys()
        .copied()
        .filter(|(_, tid)| *tid == task_id)
        .collect();
    for (uid, tid) in plan_keys {
        patch.delete_user_task_plan(state, uid, tid);
    }

    let checklist_ids: Vec<ChecklistItemId> = state
        .checklist_items
        .values()
        .filter(|c| c.task_id == task_id)
        .map(|c| c.id)
        .collect();
    for cid in checklist_ids {
        patch.delete_checklist_item(state, cid);
    }

    let reminder_ids: Vec<ReminderId> = state
        .reminders
        .values()
        .filter(|r| r.task_id == task_id)
        .map(|r| r.id)
        .collect();
    for rid in reminder_ids {
        patch.delete_reminder(state, rid);
    }

    let ext_ref_ids: Vec<ExternalRefId> = state
        .external_refs
        .values()
        .filter(|e| e.task_id == task_id)
        .map(|e| e.id)
        .collect();
    for eid in ext_ref_ids {
        patch.delete_external_ref(state, eid);
    }

    let order_keys: Vec<(OrderContext, Uuid)> = state
        .order_entries
        .keys()
        .copied()
        .filter(|(ctx, id)| *ctx == OrderContext::Checklist(task_id) || *id == Uuid::from(task_id))
        .collect();
    for (ctx, id) in order_keys {
        patch.delete_order_entry(state, ctx, id);
    }

    let linked_projects: Vec<(ProjectId, Vec<TaskId>)> = state
        .project_trash_links
        .iter()
        .filter(|(_, ids)| ids.contains(&task_id))
        .map(|(&pid, ids)| {
            (
                pid,
                ids.iter().copied().filter(|&id| id != task_id).collect(),
            )
        })
        .collect();
    for (pid, remaining) in linked_projects {
        if remaining.is_empty() {
            patch.clear_project_trash_links(state, pid);
        } else {
            patch.set_project_trash_links(state, pid, remaining);
        }
    }

    let linked_headings: Vec<(HeadingId, Vec<TaskId>)> = state
        .heading_trash_links
        .iter()
        .filter(|(_, ids)| ids.contains(&task_id))
        .map(|(&hid, ids)| {
            (
                hid,
                ids.iter().copied().filter(|&id| id != task_id).collect(),
            )
        })
        .collect();
    for (hid, remaining) in linked_headings {
        if remaining.is_empty() {
            patch.clear_heading_trash_links(state, hid);
        } else {
            patch.set_heading_trash_links(state, hid, remaining);
        }
    }

    patch.delete_task(state, task_id);
}

pub(crate) fn reduce_convert_task_to_project(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    task_id: TaskId,
    new_project_id: ProjectId,
    explicit_area_id: Option<AreaId>,
) -> Result<(), DomainError> {
    let task = get_active_task(state, task_id)?;
    if state.projects.contains_key(&new_project_id) {
        return Err(DomainError::InvalidTransition(format!(
            "project already exists: {new_project_id}"
        )));
    }

    // Resolve inherited Area: explicit override > task's Area parent > task's Project's Area.
    let resolved_area_id = match explicit_area_id {
        Some(aid) => Some(aid),
        None => match task.parent {
            Some(TaskParent::Area(aid)) => Some(aid),
            Some(TaskParent::Project { project_id, .. }) => {
                state.projects.get(&project_id).and_then(|p| p.area_id)
            }
            None => None,
        },
    };
    if let Some(aid) = resolved_area_id
        && !state.areas.contains_key(&aid)
    {
        return Err(DomainError::NotFound {
            entity: "area",
            id: aid.to_string(),
        });
    }

    let actor = actor_user_id(&meta);

    // Inherit schedule (`planning` and `evening_intent`) from actor's UserTaskPlan
    // (or fallback to any single existing plan for the task).
    let inherited_plan = state
        .user_task_plans
        .get(&(actor, task_id))
        .or_else(|| {
            state
                .user_task_plans
                .values()
                .find(|p| p.task_id == task_id)
        })
        .cloned();
    let (planning, evening_intent) = inherited_plan
        .map(|p| (p.planning, p.evening_intent))
        .unwrap_or((PlanningBucket::Active, false));

    let project = Project {
        id: new_project_id,
        title: task.title.clone(),
        notes: task.notes.clone(),
        area_id: resolved_area_id,
        planning,
        deadline: task.deadline,
        evening_intent,
        lifecycle: task.lifecycle,
        logged_at: task.logged_at,
        trashed_at: None,
        tag_ids: task.tag_ids.clone(),
        created_by: actor,
        updated_by: actor,
        created_at: meta.timestamp_ms,
        updated_at: meta.timestamp_ms,
    };
    patch.upsert_project(state, project);

    // Collect checklist items sorted by OrderContext::Checklist(task_id), then (created_at, id).
    let sorted_checklist = ordered_checklist_items(state, task_id);
    let seed = u64::from_le_bytes(
        meta.op_id.as_uuid().as_bytes()[..8]
            .try_into()
            .expect("uuid has 16 bytes"),
    );
    let child_keys = rebalance_keys(sorted_checklist.len(), seed);

    for (item, position) in sorted_checklist.into_iter().zip(child_keys) {
        // Deterministic UUIDv5 derived from (op_id, checklist_item.id) so offline replicas agree.
        let child_task_id = TaskId::from_uuid(Uuid::new_v5(
            &meta.op_id.as_uuid(),
            item.id.as_uuid().as_bytes(),
        ));
        let (lifecycle, completed_by) = if item.completed {
            (
                LifecycleState::Completed {
                    at: meta.timestamp_ms,
                },
                Some(actor),
            )
        } else {
            (LifecycleState::Open, None)
        };
        let child_task = Task {
            id: child_task_id,
            title: item.text.clone(),
            notes: String::new(),
            processing: ProcessingState::Processed,
            parent: Some(TaskParent::Project {
                project_id: new_project_id,
                heading_id: None,
            }),
            deadline: None,
            effort_minutes: None,
            lifecycle,
            logged_at: None,
            trashed_at: None,
            assignee_id: None,
            created_by: actor,
            updated_by: actor,
            completed_by,
            repeat_occurrence: None,
            source_url: None,
            tag_ids: Vec::new(),
            created_at: meta.timestamp_ms,
            updated_at: meta.timestamp_ms,
        };
        patch.upsert_task(state, child_task);
        patch.upsert_order_entry(
            state,
            OrderEntry {
                context: OrderContext::Project(new_project_id),
                item_id: Uuid::from(child_task_id),
                position,
                updated_at: meta.timestamp_ms,
            },
        );
        patch.delete_order_entry(state, OrderContext::Checklist(task_id), Uuid::from(item.id));
        patch.delete_checklist_item(state, item.id);
    }

    // Remove the promoted source task and its per-task auxiliary entries.
    purge_task_cascade(state, patch, task_id);

    Ok(())
}

/// Duplicates an existing active [`Task`] along with its [`ChecklistItem`]s (reset to open /
/// unchecked) under `new_task_id`, preserving checklist display order.
pub fn duplicate_task(
    state: &mut WorkspaceState,
    source_task_id: TaskId,
    new_task_id: TaskId,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    run_atomic(state, meta.op_id, |state, patch| {
        let source = get_active_task(state, source_task_id)?;
        if state.tasks.contains_key(&new_task_id) {
            return Err(DomainError::InvalidTransition(format!(
                "task already exists: {new_task_id}"
            )));
        }

        let actor = actor_user_id(&meta);
        let copy = Task {
            id: new_task_id,
            title: source.title,
            notes: source.notes,
            processing: source.processing,
            parent: source.parent,
            deadline: source.deadline,
            effort_minutes: source.effort_minutes,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            assignee_id: source.assignee_id,
            created_by: actor,
            updated_by: actor,
            completed_by: None,
            repeat_occurrence: None,
            source_url: source.source_url,
            tag_ids: source.tag_ids,
            created_at: meta.timestamp_ms,
            updated_at: meta.timestamp_ms,
        };
        patch.upsert_task(state, copy);

        let checklist = ordered_checklist_items(state, source_task_id);
        let seed = u64::from_le_bytes(
            meta.op_id.as_uuid().as_bytes()[..8]
                .try_into()
                .expect("uuid has 16 bytes"),
        );
        let keys = rebalance_keys(checklist.len(), seed);

        for (item, position) in checklist.into_iter().zip(keys) {
            let new_item_id = ChecklistItemId::from_uuid(Uuid::new_v5(
                &meta.op_id.as_uuid(),
                item.id.as_uuid().as_bytes(),
            ));
            let cloned_item = ChecklistItem {
                id: new_item_id,
                task_id: new_task_id,
                text: item.text,
                completed: false,
                created_at: meta.timestamp_ms,
                updated_at: meta.timestamp_ms,
            };
            patch.upsert_checklist_item(state, cloned_item);
            patch.upsert_order_entry(
                state,
                OrderEntry {
                    context: OrderContext::Checklist(new_task_id),
                    item_id: Uuid::from(new_item_id),
                    position,
                    updated_at: meta.timestamp_ms,
                },
            );
        }

        Ok(())
    })
}

pub(crate) fn ordered_checklist_items(
    state: &WorkspaceState,
    task_id: TaskId,
) -> Vec<ChecklistItem> {
    let mut items: Vec<ChecklistItem> = state
        .checklist_items
        .values()
        .filter(|c| c.task_id == task_id)
        .cloned()
        .collect();
    items.sort_by(|a, b| {
        let pos_a = state
            .order_entries
            .get(&(OrderContext::Checklist(task_id), Uuid::from(a.id)))
            .map(|e| e.position.as_str());
        let pos_b = state
            .order_entries
            .get(&(OrderContext::Checklist(task_id), Uuid::from(b.id)))
            .map(|e| e.position.as_str());
        match (pos_a, pos_b) {
            (Some(pa), Some(pb)) => pa.cmp(pb),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| a.created_at.cmp(&b.created_at))
        .then_with(|| a.id.cmp(&b.id))
    });
    items
}

fn get_active_task(state: &WorkspaceState, task_id: TaskId) -> Result<Task, DomainError> {
    let task = state
        .tasks
        .get(&task_id)
        .cloned()
        .ok_or_else(|| DomainError::NotFound {
            entity: "task",
            id: task_id.to_string(),
        })?;
    if task.is_trashed() {
        return Err(DomainError::InvalidTransition(format!(
            "cannot mutate trashed task: {task_id}"
        )));
    }
    Ok(task)
}

fn validate_active_project(
    state: &WorkspaceState,
    project_id: ProjectId,
) -> Result<(), DomainError> {
    let project = state
        .projects
        .get(&project_id)
        .ok_or_else(|| DomainError::NotFound {
            entity: "project",
            id: project_id.to_string(),
        })?;
    if project.trashed_at.is_some() {
        return Err(DomainError::InvalidTransition(format!(
            "cannot move task into trashed project: {project_id}"
        )));
    }
    Ok(())
}
