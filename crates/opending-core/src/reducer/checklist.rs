//! Task [`ChecklistItem`] CRUD, toggle, bulk check/uncheck, and reorder reducers.

use uuid::Uuid;

use crate::action::ActionMetadata;
use crate::error::DomainError;
use crate::model::{ChecklistItem, ChecklistItemId, OrderContext, OrderEntry, OrderKey, TaskId};
use crate::reducer::{ActionEffect, PatchBuilder, WorkspaceState, run_atomic};

pub(crate) fn reduce_upsert_checklist_item(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    item_id: ChecklistItemId,
    task_id: TaskId,
    text: String,
    completed: bool,
) -> Result<(), DomainError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(DomainError::InvalidInput(
            "checklist item text must not be empty".to_string(),
        ));
    }
    let task = state
        .tasks
        .get(&task_id)
        .ok_or_else(|| DomainError::NotFound {
            entity: "task",
            id: task_id.to_string(),
        })?;
    if task.is_trashed() {
        return Err(DomainError::InvalidTransition(format!(
            "cannot modify checklist on trashed task: {task_id}"
        )));
    }

    let created_at = if let Some(existing) = state.checklist_items.get(&item_id) {
        if existing.task_id != task_id {
            return Err(DomainError::InvalidTransition(format!(
                "checklist item {item_id} belongs to task {}, not {task_id}",
                existing.task_id
            )));
        }
        existing.created_at
    } else {
        meta.timestamp_ms
    };

    let item = ChecklistItem {
        id: item_id,
        task_id,
        text: trimmed.to_string(),
        completed,
        created_at,
        updated_at: meta.timestamp_ms,
    };
    patch.upsert_checklist_item(state, item);
    Ok(())
}

pub(crate) fn reduce_toggle_checklist_item(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    item_id: ChecklistItemId,
    completed: bool,
) -> Result<(), DomainError> {
    let mut item = state
        .checklist_items
        .get(&item_id)
        .cloned()
        .ok_or_else(|| DomainError::NotFound {
            entity: "checklist_item",
            id: item_id.to_string(),
        })?;
    item.completed = completed;
    item.updated_at = meta.timestamp_ms;
    patch.upsert_checklist_item(state, item);
    Ok(())
}

pub(crate) fn reduce_delete_checklist_item(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    item_id: ChecklistItemId,
) -> Result<(), DomainError> {
    let item = state
        .checklist_items
        .get(&item_id)
        .cloned()
        .ok_or_else(|| DomainError::NotFound {
            entity: "checklist_item",
            id: item_id.to_string(),
        })?;
    patch.delete_order_entry(
        state,
        OrderContext::Checklist(item.task_id),
        Uuid::from(item_id),
    );
    patch.delete_checklist_item(state, item_id);
    Ok(())
}

/// Sets `completed` on every [`ChecklistItem`] owned by `task_id`.
pub fn set_all_checklist_items_completed(
    state: &mut WorkspaceState,
    task_id: TaskId,
    completed: bool,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    run_atomic(state, meta.op_id, |state, patch| {
        let task = state
            .tasks
            .get(&task_id)
            .ok_or_else(|| DomainError::NotFound {
                entity: "task",
                id: task_id.to_string(),
            })?;
        if task.is_trashed() {
            return Err(DomainError::InvalidTransition(format!(
                "cannot modify checklist on trashed task: {task_id}"
            )));
        }

        let target_ids: Vec<ChecklistItemId> = state
            .checklist_items
            .values()
            .filter(|c| c.task_id == task_id && c.completed != completed)
            .map(|c| c.id)
            .collect();

        for cid in target_ids {
            let mut item = state.checklist_items[&cid].clone();
            item.completed = completed;
            item.updated_at = meta.timestamp_ms;
            patch.upsert_checklist_item(state, item);
        }
        Ok(())
    })
}

/// Marks all [`ChecklistItem`]s belonging to `task_id` as completed.
pub fn check_all_checklist_items(
    state: &mut WorkspaceState,
    task_id: TaskId,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    set_all_checklist_items_completed(state, task_id, true, meta)
}

/// Marks all [`ChecklistItem`]s belonging to `task_id` as incomplete.
pub fn uncheck_all_checklist_items(
    state: &mut WorkspaceState,
    task_id: TaskId,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    set_all_checklist_items_completed(state, task_id, false, meta)
}

/// Reorders a [`ChecklistItem`] within its owning task's [`OrderContext::Checklist`].
pub fn reorder_checklist_item(
    state: &mut WorkspaceState,
    item_id: ChecklistItemId,
    position: OrderKey,
    meta: ActionMetadata,
) -> Result<ActionEffect, DomainError> {
    run_atomic(state, meta.op_id, |state, patch| {
        let item = state
            .checklist_items
            .get(&item_id)
            .ok_or_else(|| DomainError::NotFound {
                entity: "checklist_item",
                id: item_id.to_string(),
            })?;
        let context = OrderContext::Checklist(item.task_id);
        patch.upsert_order_entry(
            state,
            OrderEntry {
                context,
                item_id: Uuid::from(item_id),
                position,
                updated_at: meta.timestamp_ms,
            },
        );
        Ok(())
    })
}
