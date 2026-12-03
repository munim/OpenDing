//! Core-only conditional reducer for an exact project completion inverse.

use super::*;
use crate::model::ActorType;

/// The fields a project completion is allowed to undo on the project itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectLifecycle {
    pub lifecycle: LifecycleState,
    pub logged_at: Option<Timestamp>,
}

impl From<&Project> for ProjectLifecycle {
    fn from(project: &Project) -> Self {
        Self {
            lifecycle: project.lifecycle,
            logged_at: project.logged_at,
        }
    }
}

/// The fields a project completion is allowed to undo on one of its tasks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TaskLifecycle {
    pub lifecycle: LifecycleState,
    pub completed_by: Option<UserId>,
    pub logged_at: Option<Timestamp>,
}

impl From<&Task> for TaskLifecycle {
    fn from(task: &Task) -> Self {
        Self {
            lifecycle: task.lifecycle,
            completed_by: task.completed_by,
            logged_at: task.logged_at,
        }
    }
}

/// A lifecycle tuple captured before and after the original completion workflow.
/// The trusted caller captures the winning revisions with `after`, not at undo time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletionChange<T> {
    pub before: T,
    pub after: T,
    /// Also covers task `completed_by`, which shares the lifecycle field clock.
    pub lifecycle_revision: FieldStamp,
    pub log_revision: FieldStamp,
}

/// An inverse built by a trusted local caller from a project completion's exact effects.
/// This is deliberately not a [`DomainAction`], and has no wire representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoProjectCompletion {
    pub project_id: ProjectId,
    pub project: CompletionChange<ProjectLifecycle>,
    pub tasks: BTreeMap<TaskId, CompletionChange<TaskLifecycle>>,
}

impl UndoProjectCompletion {
    /// Atomically restores the captured lifecycle fields in a local projection.
    ///
    /// The caller must supply the original tuples and revisions, an authenticated actor, and a
    /// projection with all applicable share grants. Call only in local staging; this reducer
    /// neither emits a sync operation nor changes cursors or an outbox. A stale, moved-out,
    /// trashed or unauthorized target rejects the entire inverse. Entity content and audit metadata
    /// are preserved even when other writers have changed them since completion.
    pub fn apply_local(&self, state: &mut SyncState, meta: ActionMetadata) -> Result<(), ApiError> {
        if meta.actor_type != ActorType::Human
            || meta.actor_id != self.project.lifecycle_revision.actor_id
        {
            return Err(ApiError::new(
                "permission_denied",
                "only the completing user may undo project completion",
            ));
        }

        if meta.op_id.as_uuid().is_nil() || state.is_op_applied(meta.op_id) {
            return Err(ApiError::new(
                "invalid_input",
                "undo requires a fresh operation ID",
            ));
        }
        if self.project.before == self.project.after && self.tasks.is_empty() {
            return Err(ApiError::new(
                "invalid_input",
                "project completion has no changes to undo",
            ));
        }

        // Use a new causal stamp so the inverse cannot rewrite the lifecycle that
        // earlier heading-trash operations observed. Commit the clock only on success.
        let mut clock = state.hlc.clone();
        let hlc = clock
            .tick(u64::try_from(meta.timestamp_ms.as_millis()).unwrap_or_default())
            .map_err(|error| ApiError::new("hlc_logical_overflow", error.to_string()))?;
        let stamp = FieldStamp::from_hlc(hlc, meta.actor_id, meta.op_id);
        let pid = self.project_id.as_uuid();
        state.check_not_purged(EntityKind::Project, pid)?;
        let project = state
            .workspace
            .projects
            .get(&self.project_id)
            .ok_or_else(|| not_found_err("project", self.project_id))?;
        let actor = UserId::from_uuid(meta.actor_id.as_uuid());
        if state
            .effective_project_role(self.project_id, actor)
            .is_none()
            && project.created_by != actor
        {
            return Err(ApiError::new(
                "permission_denied",
                "only the owner can mutate a private project",
            ));
        }
        state.check_project_write_access(self.project_id, actor)?;

        if project.trashed_at.is_some()
            || ProjectLifecycle::from(project) != self.project.after
            || !is_original_completion(
                self.project.after.lifecycle,
                self.project.lifecycle_revision,
            )
        {
            return Err(stale_completion());
        }
        check_revisions(state, EntityKind::Project, pid, &self.project, stamp)?;
        check_log_write(
            &self.project,
            self.project.before.logged_at,
            self.project.after.logged_at,
            meta,
        )?;

        for (&task_id, change) in &self.tasks {
            let tid = task_id.as_uuid();
            state.check_not_purged(EntityKind::Task, tid)?;
            let task = state
                .workspace
                .tasks
                .get(&task_id)
                .ok_or_else(|| not_found_err("task", task_id))?;
            if change.before == change.after
                || task.is_trashed()
                || !matches!(task.parent, Some(TaskParent::Project { project_id, .. }) if project_id == self.project_id)
                || TaskLifecycle::from(task) != change.after
                || !change.after.lifecycle.is_terminal()
                || lifecycle_changed(change)
                    && (!change.before.lifecycle.is_open()
                        || !is_original_completion(
                            change.after.lifecycle,
                            change.lifecycle_revision,
                        )
                        || change.lifecycle_revision.actor_id != meta.actor_id
                        || change.after.completed_by != Some(actor))
            {
                return Err(stale_completion());
            }
            check_revisions(state, EntityKind::Task, tid, change, stamp)?;
            check_log_write(
                change,
                change.before.logged_at,
                change.after.logged_at,
                meta,
            )?;
        }

        // All fallible checks precede any write. Only stamp fields actually restored.
        let project = state.workspace.projects.get_mut(&self.project_id).unwrap();
        if self.project.before.lifecycle != self.project.after.lifecycle {
            project.lifecycle = self.project.before.lifecycle;
            state
                .field_clocks
                .insert((EntityKind::Project, pid, FieldKey::Lifecycle), stamp);
        }
        if self.project.before.logged_at != self.project.after.logged_at {
            project.logged_at = self.project.before.logged_at;
            state
                .field_clocks
                .insert((EntityKind::Project, pid, FieldKey::LoggedAt), stamp);
        }
        for (&task_id, change) in &self.tasks {
            let tid = task_id.as_uuid();
            state.ensure_task_cascade_baseline(task_id);
            let task = state.workspace.tasks.get_mut(&task_id).unwrap();
            if lifecycle_changed(change) {
                task.lifecycle = change.before.lifecycle;
                task.completed_by = change.before.completed_by;
                state
                    .field_clocks
                    .insert((EntityKind::Task, tid, FieldKey::Lifecycle), stamp);
            }
            let log_changed = change.before.logged_at != change.after.logged_at;
            if log_changed {
                task.logged_at = change.before.logged_at;
                state
                    .field_clocks
                    .insert((EntityKind::Task, tid, FieldKey::LoggedAt), stamp);
            }
            if lifecycle_changed(change) {
                state.record_task_lifecycle_write(
                    task_id,
                    stamp,
                    change.before.lifecycle.is_open(),
                );
            }
            if log_changed {
                state.record_task_logged_write(task_id, stamp, change.before.logged_at.is_some());
            }
        }
        state.hlc = clock;
        Ok(())
    }
}

fn stale_completion() -> ApiError {
    ApiError::new("invalid_transition", "project completion no longer matches")
}

fn lifecycle_changed(change: &CompletionChange<TaskLifecycle>) -> bool {
    change.before.lifecycle != change.after.lifecycle
        || change.before.completed_by != change.after.completed_by
}

fn is_original_completion(lifecycle: LifecycleState, stamp: FieldStamp) -> bool {
    lifecycle
        == (LifecycleState::Completed {
            at: stamp.timestamp_ms,
        })
        && !stamp.op_id.as_uuid().is_nil()
}

fn check_revisions<T>(
    state: &SyncState,
    kind: EntityKind,
    id: Uuid,
    change: &CompletionChange<T>,
    stamp: FieldStamp,
) -> Result<(), ApiError> {
    for (field, expected) in [
        (FieldKey::Lifecycle, change.lifecycle_revision),
        (FieldKey::LoggedAt, change.log_revision),
    ] {
        if state.current_stamp(kind, id, field) != Some(expected)
            || stamp <= expected
            || stamp.op_id == expected.op_id
        {
            return Err(stale_completion());
        }
    }
    Ok(())
}

fn check_log_write<T>(
    change: &CompletionChange<T>,
    before: Option<Timestamp>,
    after: Option<Timestamp>,
    meta: ActionMetadata,
) -> Result<(), ApiError> {
    if before != after
        && (after != Some(change.log_revision.timestamp_ms)
            || change.log_revision.actor_id != meta.actor_id
            || change.log_revision.op_id.as_uuid().is_nil())
    {
        return Err(stale_completion());
    }
    Ok(())
}

#[cfg(test)]
#[path = "project_completion_tests.rs"]
mod tests;
