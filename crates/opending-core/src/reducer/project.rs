//! Project CRUD, planning, completion, cancellation, reopen, and cascading trash/restore reducers.

use crate::action::{ActionMetadata, FieldPatch};
use crate::calendar::CalendarDate;
use crate::error::DomainError;
use crate::model::{
    AreaId, LifecycleState, PlanningBucket, Project, ProjectId, TagId, TaskId, TaskParent,
};
use crate::reducer::{
    ActionEffect, LoggingPolicy, PatchBuilder, WorkspaceState, actor_user_id, apply_field_patch,
    dedup_preserve_order, run_atomic,
};

pub(crate) struct CreateProjectInput {
    pub project_id: ProjectId,
    pub title: String,
    pub notes: String,
    pub area_id: Option<AreaId>,
    pub planning: PlanningBucket,
    pub deadline: Option<CalendarDate>,
    pub tag_ids: Vec<TagId>,
}

pub(crate) struct UpdateProjectInput {
    pub project_id: ProjectId,
    pub title: Option<String>,
    pub notes: Option<String>,
    pub area_id: FieldPatch<AreaId>,
    pub planning: Option<PlanningBucket>,
    pub deadline: FieldPatch<CalendarDate>,
    pub evening_intent: Option<bool>,
}

pub(crate) fn reduce_create_project(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    input: CreateProjectInput,
) -> Result<(), DomainError> {
    let trimmed_title = input.title.trim();
    if trimmed_title.is_empty() {
        return Err(DomainError::InvalidInput(
            "project title must not be empty".to_string(),
        ));
    }
    if state.projects.contains_key(&input.project_id) {
        return Err(DomainError::InvalidTransition(format!(
            "project already exists: {}",
            input.project_id
        )));
    }
    if let Some(area_id) = input.area_id
        && !state.areas.contains_key(&area_id)
    {
        return Err(DomainError::NotFound {
            entity: "area",
            id: area_id.to_string(),
        });
    }

    let actor = actor_user_id(&meta);
    let project = Project {
        id: input.project_id,
        title: trimmed_title.to_string(),
        notes: input.notes,
        area_id: input.area_id,
        planning: input.planning,
        deadline: input.deadline,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        tag_ids: dedup_preserve_order(input.tag_ids),
        created_by: actor,
        updated_by: actor,
        created_at: meta.timestamp_ms,
        updated_at: meta.timestamp_ms,
    };
    patch.upsert_project(state, project);
    Ok(())
}

pub(crate) fn reduce_update_project(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    today: Option<CalendarDate>,
    input: UpdateProjectInput,
) -> Result<(), DomainError> {
    let mut project = get_active_project(state, input.project_id)?;

    if let Some(new_title) = input.title {
        let trimmed = new_title.trim();
        if trimmed.is_empty() {
            return Err(DomainError::InvalidInput(
                "project title must not be empty".to_string(),
            ));
        }
        project.title = trimmed.to_string();
    }
    if let Some(new_notes) = input.notes {
        project.notes = new_notes;
    }
    if let FieldPatch::Set(area_id) = input.area_id
        && !state.areas.contains_key(&area_id)
    {
        return Err(DomainError::NotFound {
            entity: "area",
            id: area_id.to_string(),
        });
    }
    apply_field_patch(&mut project.area_id, input.area_id);

    if let Some(new_planning) = input.planning {
        let planning_changed = new_planning != project.planning;
        project.planning = new_planning;
        if input.evening_intent.is_none()
            && (!matches!(new_planning, PlanningBucket::Scheduled(_))
                || planning_changed
                || today.is_some_and(|today_date| {
                    new_planning != PlanningBucket::Scheduled(today_date)
                }))
        {
            project.evening_intent = false;
        }
    }
    apply_field_patch(&mut project.deadline, input.deadline);

    if let Some(new_evening) = input.evening_intent {
        if new_evening {
            if !matches!(project.planning, PlanningBucket::Scheduled(_)) {
                return Err(DomainError::InvalidTransition(
                    "project evening_intent requires a scheduled planning bucket".to_string(),
                ));
            }
            if let Some(today_date) = today
                && project.planning != PlanningBucket::Scheduled(today_date)
            {
                return Err(DomainError::InvalidTransition(
                    "project evening_intent is only valid when scheduled on today's date"
                        .to_string(),
                ));
            }
        }
        project.evening_intent = new_evening;
    }

    project.updated_by = actor_user_id(&meta);
    project.updated_at = meta.timestamp_ms;
    patch.upsert_project(state, project);
    Ok(())
}

pub(crate) fn reduce_complete_project(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    project_id: ProjectId,
) -> Result<(), DomainError> {
    let mut project = get_active_project(state, project_id)?;
    let actor = actor_user_id(&meta);
    let immediate_log = state.logging_policy == LoggingPolicy::Immediate;

    project.lifecycle = LifecycleState::Completed {
        at: meta.timestamp_ms,
    };
    if immediate_log && project.logged_at.is_none() {
        project.logged_at = Some(meta.timestamp_ms);
    }
    project.updated_by = actor;
    project.updated_at = meta.timestamp_ms;
    patch.upsert_project(state, project);

    // Cascade completion timestamp to all open, non-trashed child tasks under this project,
    // and stamp `logged_at` per the workspace's logging policy.
    let child_task_ids: Vec<TaskId> = state
        .tasks
        .values()
        .filter(|t| {
            !t.is_trashed()
                && matches!(
                    t.parent,
                    Some(TaskParent::Project {
                        project_id: pid,
                        ..
                    }) if pid == project_id
                )
        })
        .map(|t| t.id)
        .collect();

    for tid in child_task_ids {
        let mut task = state.tasks[&tid].clone();
        let mut changed = false;
        if task.lifecycle.is_open() {
            task.lifecycle = LifecycleState::Completed {
                at: meta.timestamp_ms,
            };
            task.completed_by = Some(actor);
            changed = true;
        }
        if immediate_log && task.logged_at.is_none() {
            task.logged_at = Some(meta.timestamp_ms);
            changed = true;
        }
        if changed {
            task.updated_by = actor;
            task.updated_at = meta.timestamp_ms;
            patch.upsert_task(state, task);
        }
    }

    Ok(())
}

/// Cancels an active project, stamping `logged_at` per workspace [`LoggingPolicy`].
pub fn cancel_project(
    state: &mut WorkspaceState,
    project_id: ProjectId,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    run_atomic(state, meta.op_id, |state, patch| {
        let mut project = get_active_project(state, project_id)?;
        let actor = actor_user_id(&meta);
        project.lifecycle = LifecycleState::Canceled {
            at: meta.timestamp_ms,
        };
        if state.logging_policy == LoggingPolicy::Immediate && project.logged_at.is_none() {
            project.logged_at = Some(meta.timestamp_ms);
        }
        project.updated_by = actor;
        project.updated_at = meta.timestamp_ms;
        patch.upsert_project(state, project);
        Ok(())
    })
}

/// Reopens a completed or canceled project back to [`LifecycleState::Open`].
pub fn reopen_project(
    state: &mut WorkspaceState,
    project_id: ProjectId,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    run_atomic(state, meta.op_id, |state, patch| {
        let mut project = get_active_project(state, project_id)?;
        let actor = actor_user_id(&meta);
        project.lifecycle = LifecycleState::Open;
        project.logged_at = None;
        project.updated_by = actor;
        project.updated_at = meta.timestamp_ms;
        patch.upsert_project(state, project);
        Ok(())
    })
}

/// Soft-deletes a project into Trash and cascades `trashed_at` to all currently non-trashed
/// child tasks, storing a cascading recovery link so [`restore_project`] restores those exact
/// children without un-trashing tasks that were individually trashed beforehand.
pub fn trash_project(
    state: &mut WorkspaceState,
    project_id: ProjectId,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    run_atomic(state, meta.op_id, |state, patch| {
        let mut project =
            state
                .projects
                .get(&project_id)
                .cloned()
                .ok_or_else(|| DomainError::NotFound {
                    entity: "project",
                    id: project_id.to_string(),
                })?;

        let actor = actor_user_id(&meta);
        if project.trashed_at.is_none() {
            project.trashed_at = Some(meta.timestamp_ms);
        }
        project.updated_by = actor;
        project.updated_at = meta.timestamp_ms;
        patch.upsert_project(state, project);

        let cascaded_task_ids: Vec<TaskId> = state
            .tasks
            .values()
            .filter(|t| {
                !t.is_trashed()
                    && matches!(
                        t.parent,
                        Some(TaskParent::Project {
                            project_id: pid,
                            ..
                        }) if pid == project_id
                    )
            })
            .map(|t| t.id)
            .collect();

        for &tid in &cascaded_task_ids {
            let mut task = state.tasks[&tid].clone();
            task.trashed_at = Some(meta.timestamp_ms);
            task.updated_by = actor;
            task.updated_at = meta.timestamp_ms;
            patch.upsert_task(state, task);
        }

        if !cascaded_task_ids.is_empty() {
            let mut combined = state
                .project_trash_links
                .get(&project_id)
                .cloned()
                .unwrap_or_default();
            for tid in cascaded_task_ids {
                if !combined.contains(&tid) {
                    combined.push(tid);
                }
            }
            patch.set_project_trash_links(state, project_id, combined);
        }

        Ok(())
    })
}

/// Restores a trashed project and all child tasks linked via the cascading trash recovery link.
pub fn restore_project(
    state: &mut WorkspaceState,
    project_id: ProjectId,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    run_atomic(state, meta.op_id, |state, patch| {
        let mut project =
            state
                .projects
                .get(&project_id)
                .cloned()
                .ok_or_else(|| DomainError::NotFound {
                    entity: "project",
                    id: project_id.to_string(),
                })?;
        if project.trashed_at.is_none() {
            return Err(DomainError::InvalidTransition(format!(
                "project is not in Trash: {project_id}"
            )));
        }

        let actor = actor_user_id(&meta);
        project.trashed_at = None;
        if let Some(aid) = project.area_id
            && !state.areas.contains_key(&aid)
        {
            project.area_id = None;
        }
        project.updated_by = actor;
        project.updated_at = meta.timestamp_ms;
        patch.upsert_project(state, project);

        let linked_task_ids = state
            .project_trash_links
            .get(&project_id)
            .cloned()
            .unwrap_or_default();

        for tid in linked_task_ids {
            if let Some(mut task) = state.tasks.get(&tid).cloned()
                && task.is_trashed()
                && matches!(
                    task.parent,
                    Some(TaskParent::Project {
                        project_id: pid,
                        ..
                    }) if pid == project_id
                )
            {
                task.trashed_at = None;
                task.updated_by = actor;
                task.updated_at = meta.timestamp_ms;
                patch.upsert_task(state, task);
            }
        }

        patch.clear_project_trash_links(state, project_id);
        Ok(())
    })
}

fn get_active_project(
    state: &WorkspaceState,
    project_id: ProjectId,
) -> Result<Project, DomainError> {
    let project =
        state
            .projects
            .get(&project_id)
            .cloned()
            .ok_or_else(|| DomainError::NotFound {
                entity: "project",
                id: project_id.to_string(),
            })?;
    if project.trashed_at.is_some() {
        return Err(DomainError::InvalidTransition(format!(
            "cannot mutate trashed project: {project_id}"
        )));
    }
    Ok(project)
}
