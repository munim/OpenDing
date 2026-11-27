//! Area CRUD reducers.
//!
//! By design, [`Area`] records represent ongoing responsibilities that cannot nest and never
//! carry deadlines, start dates, checklists, or terminal completion states.

use uuid::Uuid;

use crate::action::ActionMetadata;
use crate::error::DomainError;
use crate::model::{Area, AreaId, OrderContext, ProjectId, TagId, TaskId, TaskParent};
use crate::reducer::{
    ActionEffect, PatchBuilder, WorkspaceState, actor_user_id, dedup_preserve_order, run_atomic,
};

pub(crate) fn reduce_create_area(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    area_id: AreaId,
    name: String,
    tag_ids: Vec<TagId>,
) -> Result<(), DomainError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(DomainError::InvalidInput(
            "area name must not be empty".to_string(),
        ));
    }
    if state.areas.contains_key(&area_id) {
        return Err(DomainError::InvalidTransition(format!(
            "area already exists: {area_id}"
        )));
    }

    let actor = actor_user_id(&meta);
    let area = Area {
        id: area_id,
        name: trimmed.to_string(),
        tag_ids: dedup_preserve_order(tag_ids),
        created_by: actor,
        updated_by: actor,
        created_at: meta.timestamp_ms,
        updated_at: meta.timestamp_ms,
    };
    patch.upsert_area(state, area);
    Ok(())
}

pub(crate) fn reduce_update_area(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    area_id: AreaId,
    name: String,
) -> Result<(), DomainError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(DomainError::InvalidInput(
            "area name must not be empty".to_string(),
        ));
    }
    let mut area = state
        .areas
        .get(&area_id)
        .cloned()
        .ok_or_else(|| DomainError::NotFound {
            entity: "area",
            id: area_id.to_string(),
        })?;
    area.name = trimmed.to_string();
    area.updated_by = actor_user_id(&meta);
    area.updated_at = meta.timestamp_ms;
    patch.upsert_area(state, area);
    Ok(())
}

/// Deletes an [`Area`], detaching any child projects and tasks (without deleting them) and
/// cleaning up ordering entries scoped to the area.
pub fn delete_area(
    state: &mut WorkspaceState,
    area_id: AreaId,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    run_atomic(state, meta.op_id, |state, patch| {
        if !state.areas.contains_key(&area_id) {
            return Err(DomainError::NotFound {
                entity: "area",
                id: area_id.to_string(),
            });
        }

        let actor = actor_user_id(&meta);

        let child_projects: Vec<ProjectId> = state
            .projects
            .values()
            .filter(|p| p.area_id == Some(area_id))
            .map(|p| p.id)
            .collect();
        for pid in child_projects {
            let mut project = state.projects[&pid].clone();
            project.area_id = None;
            project.updated_by = actor;
            project.updated_at = meta.timestamp_ms;
            patch.upsert_project(state, project);
        }

        let child_tasks: Vec<TaskId> = state
            .tasks
            .values()
            .filter(|t| t.parent == Some(TaskParent::Area(area_id)))
            .map(|t| t.id)
            .collect();
        for tid in child_tasks {
            let mut task = state.tasks[&tid].clone();
            task.parent = None;
            task.updated_by = actor;
            task.updated_at = meta.timestamp_ms;
            patch.upsert_task(state, task);
        }

        let area_orders: Vec<(OrderContext, Uuid)> = state
            .order_entries
            .keys()
            .copied()
            .filter(|(ctx, id)| *ctx == OrderContext::Area(area_id) || *id == Uuid::from(area_id))
            .collect();
        for (ctx, id) in area_orders {
            patch.delete_order_entry(state, ctx, id);
        }

        patch.delete_area(state, area_id);
        Ok(())
    })
}
