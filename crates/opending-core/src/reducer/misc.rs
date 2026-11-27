//! Reducers for manual ordering (`ReorderItem`), reminders, repeat templates, and external refs.

use uuid::Uuid;

use crate::action::ActionMetadata;
use crate::calendar::{CalendarDate, IanaTz, LocalWallTime};
use crate::error::DomainError;
use crate::model::{
    ChecklistItemId, ExternalRef, ExternalRefId, ExternalSyncMode, OrderContext, OrderEntry,
    OrderKey, PlanningBucket, Reminder, ReminderId, ReminderState, RepeatCadence, RepeatMode,
    RepeatTargetKind, RepeatTemplate, RepeatTemplateId, TaskId, TaskParent, Timestamp,
    UserTaskPlan,
};
use crate::reducer::{PatchBuilder, WorkspaceState, actor_user_id, validate_parent};

pub(crate) fn reduce_reorder_item(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    context: OrderContext,
    item_id: Uuid,
    position: OrderKey,
) -> Result<(), DomainError> {
    if let OrderContext::Checklist(task_id) = context {
        let cid = ChecklistItemId::from_uuid(item_id);
        let item = state
            .checklist_items
            .get(&cid)
            .ok_or_else(|| DomainError::NotFound {
                entity: "checklist_item",
                id: cid.to_string(),
            })?;
        if item.task_id != task_id {
            return Err(DomainError::InvalidTransition(format!(
                "checklist item {cid} belongs to task {}, not {task_id}",
                item.task_id
            )));
        }
    }

    patch.upsert_order_entry(
        state,
        OrderEntry {
            context,
            item_id,
            position: position.clone(),
            updated_at: meta.timestamp_ms,
        },
    );

    // PersonalToday ordering updates `UserTaskPlan.today_order` without ever touching
    // manual ordering in the task's parent Project, Heading, Area, or Inbox.
    if let OrderContext::PersonalToday(user_id) = context {
        let task_id = TaskId::from_uuid(item_id);
        if state.tasks.contains_key(&task_id) {
            let plan = if let Some(mut existing) =
                state.user_task_plans.get(&(user_id, task_id)).cloned()
            {
                existing.today_order = Some(position);
                existing.updated_at = meta.timestamp_ms;
                existing
            } else {
                UserTaskPlan {
                    user_id,
                    task_id,
                    planning: PlanningBucket::Active,
                    evening_intent: false,
                    today_order: Some(position),
                    updated_at: meta.timestamp_ms,
                }
            };
            patch.upsert_user_task_plan(state, plan);
        }
    }

    Ok(())
}

pub(crate) fn reduce_upsert_reminder(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    reminder_id: ReminderId,
    task_id: TaskId,
    time: LocalWallTime,
    timezone: IanaTz,
) -> Result<(), DomainError> {
    let task = state
        .tasks
        .get(&task_id)
        .ok_or_else(|| DomainError::NotFound {
            entity: "task",
            id: task_id.to_string(),
        })?;
    if task.is_trashed() {
        return Err(DomainError::InvalidTransition(format!(
            "cannot attach reminder to trashed task: {task_id}"
        )));
    }

    let reminder = Reminder {
        id: reminder_id,
        task_id,
        time,
        timezone,
        state: ReminderState::Pending,
        updated_at: meta.timestamp_ms,
    };
    patch.upsert_reminder(state, reminder);
    Ok(())
}

pub(crate) fn reduce_dismiss_reminder(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    reminder_id: ReminderId,
) -> Result<(), DomainError> {
    let mut reminder =
        state
            .reminders
            .get(&reminder_id)
            .cloned()
            .ok_or_else(|| DomainError::NotFound {
                entity: "reminder",
                id: reminder_id.to_string(),
            })?;
    reminder.state = ReminderState::Dismissed {
        at: meta.timestamp_ms,
    };
    reminder.updated_at = meta.timestamp_ms;
    patch.upsert_reminder(state, reminder);
    Ok(())
}

pub(crate) fn reduce_snooze_reminder(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    reminder_id: ReminderId,
    until: Timestamp,
) -> Result<(), DomainError> {
    let mut reminder =
        state
            .reminders
            .get(&reminder_id)
            .cloned()
            .ok_or_else(|| DomainError::NotFound {
                entity: "reminder",
                id: reminder_id.to_string(),
            })?;
    reminder.state = ReminderState::Snoozed { until };
    reminder.updated_at = meta.timestamp_ms;
    patch.upsert_reminder(state, reminder);
    Ok(())
}

pub(crate) struct UpsertRepeatTemplateInput {
    pub template_id: RepeatTemplateId,
    pub target_kind: RepeatTargetKind,
    pub title: String,
    pub notes: String,
    pub parent: Option<TaskParent>,
    pub mode: RepeatMode,
    pub cadence: RepeatCadence,
    pub deadline_offset_days: Option<u16>,
    pub reminder_time: Option<LocalWallTime>,
    pub end_date: Option<CalendarDate>,
}

pub(crate) fn reduce_upsert_repeat_template(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    input: UpsertRepeatTemplateInput,
) -> Result<(), DomainError> {
    let trimmed = input.title.trim();
    if trimmed.is_empty() {
        return Err(DomainError::InvalidInput(
            "repeat template title must not be empty".to_string(),
        ));
    }
    validate_parent(state, input.parent)?;

    let (created_by, paused, stopped_at) =
        if let Some(existing) = state.repeat_templates.get(&input.template_id) {
            (existing.created_by, existing.paused, existing.stopped_at)
        } else {
            (actor_user_id(&meta), false, None)
        };

    let template = RepeatTemplate {
        id: input.template_id,
        target_kind: input.target_kind,
        title: trimmed.to_string(),
        notes: input.notes,
        parent: input.parent,
        mode: input.mode,
        cadence: input.cadence,
        deadline_offset_days: input.deadline_offset_days,
        reminder_time: input.reminder_time,
        end_date: input.end_date,
        paused,
        stopped_at,
        created_by,
        updated_at: meta.timestamp_ms,
    };
    patch.upsert_repeat_template(state, template);
    Ok(())
}

pub(crate) fn reduce_pause_repeat_template(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    template_id: RepeatTemplateId,
    paused: bool,
) -> Result<(), DomainError> {
    let mut template = state
        .repeat_templates
        .get(&template_id)
        .cloned()
        .ok_or_else(|| DomainError::NotFound {
            entity: "repeat_template",
            id: template_id.to_string(),
        })?;
    if template.stopped_at.is_some() {
        return Err(DomainError::InvalidTransition(format!(
            "cannot pause or resume stopped repeat template: {template_id}"
        )));
    }
    template.paused = paused;
    template.updated_at = meta.timestamp_ms;
    patch.upsert_repeat_template(state, template);
    Ok(())
}

pub(crate) fn reduce_stop_repeat_template(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    template_id: RepeatTemplateId,
) -> Result<(), DomainError> {
    let mut template = state
        .repeat_templates
        .get(&template_id)
        .cloned()
        .ok_or_else(|| DomainError::NotFound {
            entity: "repeat_template",
            id: template_id.to_string(),
        })?;
    if template.stopped_at.is_none() {
        template.stopped_at = Some(meta.timestamp_ms);
    }
    template.paused = false;
    template.updated_at = meta.timestamp_ms;
    patch.upsert_repeat_template(state, template);
    Ok(())
}

pub(crate) struct UpsertExternalRefInput {
    pub external_ref_id: ExternalRefId,
    pub task_id: TaskId,
    pub provider: String,
    pub external_id: String,
    pub external_url: String,
    pub remote_status: Option<String>,
    pub sync_mode: ExternalSyncMode,
}

pub(crate) fn reduce_upsert_external_ref(
    state: &mut WorkspaceState,
    patch: &mut PatchBuilder,
    meta: ActionMetadata,
    input: UpsertExternalRefInput,
) -> Result<(), DomainError> {
    let provider = input.provider.trim();
    let external_id = input.external_id.trim();
    let external_url = input.external_url.trim();
    if provider.is_empty() || external_id.is_empty() || external_url.is_empty() {
        return Err(DomainError::InvalidInput(
            "external_ref provider, external_id, and external_url must not be empty".to_string(),
        ));
    }
    if !state.tasks.contains_key(&input.task_id) {
        return Err(DomainError::NotFound {
            entity: "task",
            id: input.task_id.to_string(),
        });
    }

    let ext = ExternalRef {
        id: input.external_ref_id,
        task_id: input.task_id,
        provider: provider.to_string(),
        external_id: external_id.to_string(),
        external_url: external_url.to_string(),
        remote_status: input.remote_status,
        sync_mode: input.sync_mode,
        last_synced_at: Some(meta.timestamp_ms),
    };
    patch.upsert_external_ref(state, ext);
    Ok(())
}
