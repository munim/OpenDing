//! Project section [`Heading`] CRUD, archiving, and cross-project move reducers.

use uuid::Uuid;

use crate::action::ActionMetadata;
use crate::error::DomainError;
use crate::model::{Heading, HeadingId, OrderContext, ProjectId, TaskId, TaskParent};
use crate::reducer::{ActionEffect, PatchBuilder, WorkspaceState, actor_user_id, run_atomic};

pub(crate) fn reduce_create_heading(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    heading_id: HeadingId,
    project_id: ProjectId,
    title: String,
) -> Result<(), DomainError> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err(DomainError::InvalidInput(
            "heading title must not be empty".to_string(),
        ));
    }
    if state.headings.contains_key(&heading_id) {
        return Err(DomainError::InvalidTransition(format!(
            "heading already exists: {heading_id}"
        )));
    }
    let project = state
        .projects
        .get(&project_id)
        .ok_or_else(|| DomainError::NotFound {
            entity: "project",
            id: project_id.to_string(),
        })?;
    if project.trashed_at.is_some() {
        return Err(DomainError::InvalidTransition(format!(
            "cannot create heading in trashed project: {project_id}"
        )));
    }

    let heading = Heading {
        id: heading_id,
        project_id,
        title: trimmed.to_string(),
        archived_at: None,
        created_at: meta.timestamp_ms,
        updated_at: meta.timestamp_ms,
    };
    patch.upsert_heading(state, heading);
    Ok(())
}

pub(crate) fn reduce_rename_heading(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    heading_id: HeadingId,
    title: String,
) -> Result<(), DomainError> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err(DomainError::InvalidInput(
            "heading title must not be empty".to_string(),
        ));
    }
    let mut heading =
        state
            .headings
            .get(&heading_id)
            .cloned()
            .ok_or_else(|| DomainError::NotFound {
                entity: "heading",
                id: heading_id.to_string(),
            })?;
    heading.title = trimmed.to_string();
    heading.updated_at = meta.timestamp_ms;
    patch.upsert_heading(state, heading);
    Ok(())
}

pub(crate) fn reduce_archive_heading(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    heading_id: HeadingId,
) -> Result<(), DomainError> {
    let mut heading =
        state
            .headings
            .get(&heading_id)
            .cloned()
            .ok_or_else(|| DomainError::NotFound {
                entity: "heading",
                id: heading_id.to_string(),
            })?;
    if heading.archived_at.is_none() {
        heading.archived_at = Some(meta.timestamp_ms);
    }
    heading.updated_at = meta.timestamp_ms;
    patch.upsert_heading(state, heading);
    Ok(())
}

pub(crate) fn reduce_unarchive_heading(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    heading_id: HeadingId,
) -> Result<(), DomainError> {
    let mut heading =
        state
            .headings
            .get(&heading_id)
            .cloned()
            .ok_or_else(|| DomainError::NotFound {
                entity: "heading",
                id: heading_id.to_string(),
            })?;
    if heading.archived_at.is_some() {
        heading.archived_at = None;
    }
    heading.updated_at = meta.timestamp_ms;
    patch.upsert_heading(state, heading);
    Ok(())
}

/// Moves a [`Heading`] from its current project to `target_project_id`, updating every
/// child task's parent `project_id` to `target_project_id` while keeping its `heading_id`
/// and heading-scoped manual ordering intact.
pub fn move_heading(
    state: &mut WorkspaceState,
    heading_id: HeadingId,
    target_project_id: ProjectId,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    run_atomic(state, meta.op_id, |state, patch| {
        let mut heading =
            state
                .headings
                .get(&heading_id)
                .cloned()
                .ok_or_else(|| DomainError::NotFound {
                    entity: "heading",
                    id: heading_id.to_string(),
                })?;
        let target_project =
            state
                .projects
                .get(&target_project_id)
                .ok_or_else(|| DomainError::NotFound {
                    entity: "project",
                    id: target_project_id.to_string(),
                })?;
        if target_project.trashed_at.is_some() {
            return Err(DomainError::InvalidTransition(format!(
                "cannot move heading into trashed project: {target_project_id}"
            )));
        }

        let old_project_id = heading.project_id;
        if old_project_id == target_project_id {
            return Ok(());
        }

        heading.project_id = target_project_id;
        heading.updated_at = meta.timestamp_ms;
        patch.upsert_heading(state, heading);

        // Detach heading's manual order entry from the previous project scope.
        patch.delete_order_entry(
            state,
            OrderContext::Project(old_project_id),
            Uuid::from(heading_id),
        );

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
            let mut task = state.tasks[&tid].clone();
            task.parent = Some(TaskParent::Project {
                project_id: target_project_id,
                heading_id: Some(heading_id),
            });
            task.updated_by = actor;
            task.updated_at = meta.timestamp_ms;
            patch.upsert_task(state, task);
        }

        Ok(())
    })
}
