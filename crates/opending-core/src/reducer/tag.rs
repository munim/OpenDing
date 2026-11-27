//! Tag CRUD, item tag assignment, and safe non-destructive tag deletion reducers.

use std::collections::HashSet;

use uuid::Uuid;

use crate::action::{ActionMetadata, TagTarget};
use crate::error::DomainError;
use crate::model::{AreaId, OrderContext, ProjectId, Tag, TagId, TaskId};
use crate::reducer::{
    ActionEffect, PatchBuilder, WorkspaceState, actor_user_id, dedup_preserve_order, run_atomic,
};

pub(crate) fn reduce_upsert_tag(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    tag_id: TagId,
    name: String,
    parent_id: Option<TagId>,
    shortcut_slot: Option<u8>,
) -> Result<(), DomainError> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err(DomainError::InvalidInput(
            "tag name must not be empty".to_string(),
        ));
    }
    if let Some(slot) = shortcut_slot
        && !(1..=9).contains(&slot)
    {
        return Err(DomainError::InvalidInput(format!(
            "tag shortcut_slot must be in 1..=9, got {slot}"
        )));
    }
    if let Some(pid) = parent_id {
        if pid == tag_id {
            return Err(DomainError::InvalidTransition(format!(
                "tag cannot be its own parent: {tag_id}"
            )));
        }
        if !state.tags.contains_key(&pid) {
            return Err(DomainError::NotFound {
                entity: "tag",
                id: pid.to_string(),
            });
        }
        // Prevent parent cycles in the tag hierarchy.
        let mut cursor = Some(pid);
        let mut visited = HashSet::new();
        while let Some(curr) = cursor {
            if curr == tag_id {
                return Err(DomainError::InvalidTransition(format!(
                    "setting parent {pid} on tag {tag_id} would create a cycle"
                )));
            }
            if !visited.insert(curr) {
                break;
            }
            cursor = state.tags.get(&curr).and_then(|t| t.parent_id);
        }
    }

    let created_at = state
        .tags
        .get(&tag_id)
        .map_or(meta.timestamp_ms, |t| t.created_at);
    let tag = Tag {
        id: tag_id,
        name: trimmed.to_string(),
        parent_id,
        shortcut_slot,
        created_at,
        updated_at: meta.timestamp_ms,
    };
    patch.upsert_tag(state, tag);
    Ok(())
}

pub(crate) fn reduce_set_item_tags(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    target: TagTarget,
    tag_ids: Vec<TagId>,
) -> Result<(), DomainError> {
    let actor = actor_user_id(&meta);
    let deduped = dedup_preserve_order(tag_ids);

    match target {
        TagTarget::Task(task_id) => {
            let mut task =
                state
                    .tasks
                    .get(&task_id)
                    .cloned()
                    .ok_or_else(|| DomainError::NotFound {
                        entity: "task",
                        id: task_id.to_string(),
                    })?;
            if task.is_trashed() {
                return Err(DomainError::InvalidTransition(format!(
                    "cannot update tags on trashed task: {task_id}"
                )));
            }
            // Adding or editing tags alone does NOT change Inbox processing state.
            task.tag_ids = deduped;
            task.updated_by = actor;
            task.updated_at = meta.timestamp_ms;
            patch.upsert_task(state, task);
        }
        TagTarget::Project(project_id) => {
            let mut project =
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
                    "cannot update tags on trashed project: {project_id}"
                )));
            }
            project.tag_ids = deduped;
            project.updated_by = actor;
            project.updated_at = meta.timestamp_ms;
            patch.upsert_project(state, project);
        }
        TagTarget::Area(area_id) => {
            let mut area =
                state
                    .areas
                    .get(&area_id)
                    .cloned()
                    .ok_or_else(|| DomainError::NotFound {
                        entity: "area",
                        id: area_id.to_string(),
                    })?;
            area.tag_ids = deduped;
            area.updated_by = actor;
            area.updated_at = meta.timestamp_ms;
            patch.upsert_area(state, area);
        }
    }
    Ok(())
}

/// Deletes a [`Tag`] and strips all associations from Tasks, Projects, and Areas
/// without deleting any Task, Project, or Area. Child tags are reparented to the
/// deleted tag's parent (if any).
pub fn delete_tag(
    state: &mut WorkspaceState,
    tag_id: TagId,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    run_atomic(state, meta.op_id, |state, patch| {
        let deleted_tag =
            state
                .tags
                .get(&tag_id)
                .cloned()
                .ok_or_else(|| DomainError::NotFound {
                    entity: "tag",
                    id: tag_id.to_string(),
                })?;

        let actor = actor_user_id(&meta);

        let tagged_tasks: Vec<TaskId> = state
            .tasks
            .values()
            .filter(|t| t.tag_ids.contains(&tag_id))
            .map(|t| t.id)
            .collect();
        for tid in tagged_tasks {
            let mut task = state.tasks[&tid].clone();
            task.tag_ids.retain(|&id| id != tag_id);
            task.updated_by = actor;
            task.updated_at = meta.timestamp_ms;
            patch.upsert_task(state, task);
        }

        let tagged_projects: Vec<ProjectId> = state
            .projects
            .values()
            .filter(|p| p.tag_ids.contains(&tag_id))
            .map(|p| p.id)
            .collect();
        for pid in tagged_projects {
            let mut project = state.projects[&pid].clone();
            project.tag_ids.retain(|&id| id != tag_id);
            project.updated_by = actor;
            project.updated_at = meta.timestamp_ms;
            patch.upsert_project(state, project);
        }

        let tagged_areas: Vec<AreaId> = state
            .areas
            .values()
            .filter(|a| a.tag_ids.contains(&tag_id))
            .map(|a| a.id)
            .collect();
        for aid in tagged_areas {
            let mut area = state.areas[&aid].clone();
            area.tag_ids.retain(|&id| id != tag_id);
            area.updated_by = actor;
            area.updated_at = meta.timestamp_ms;
            patch.upsert_area(state, area);
        }

        // Reparent any direct child tags to the deleted tag's parent.
        let child_tags: Vec<TagId> = state
            .tags
            .values()
            .filter(|t| t.parent_id == Some(tag_id))
            .map(|t| t.id)
            .collect();
        for child_id in child_tags {
            let mut child = state.tags[&child_id].clone();
            child.parent_id = deleted_tag.parent_id;
            child.updated_at = meta.timestamp_ms;
            patch.upsert_tag(state, child);
        }

        patch.delete_order_entry(state, OrderContext::Tags, Uuid::from(tag_id));
        patch.delete_tag(state, tag_id);
        Ok(())
    })
}
