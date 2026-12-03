//! Trusted staging only. This module does not add a dispatch or sync wire action.
//!
//! Before activating native or UI dispatch, the server needs to mint and retain scoped receipts
//! in its forward transaction and authorize and replay the inverse atomically. Negotiate support
//! for both pushes and pulls (including older clients) before enabling dispatch. Publish the TS
//! and OpenAPI contracts together with the wire format.

use super::*;
use crate::model::ActorType;

/// The fields a project completion is allowed to undo on the project itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProjectLifecycle {
    lifecycle: LifecycleState,
    logged_at: Option<Timestamp>,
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
struct TaskLifecycle {
    lifecycle: LifecycleState,
    completed_by: Option<UserId>,
    logged_at: Option<Timestamp>,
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CompletionChange<T> {
    before: T,
    after: T,
    /// Also covers task `completed_by`, which shares the lifecycle field clock.
    lifecycle_revision: FieldStamp,
    log_revision: FieldStamp,
}

impl<T: Copy + Eq> CompletionChange<T> {
    fn capture(state: &SyncState, kind: EntityKind, id: Uuid, before: T) -> Result<Self, ApiError> {
        Ok(Self {
            before,
            after: before,
            lifecycle_revision: state
                .current_stamp(kind, id, FieldKey::Lifecycle)
                .ok_or_else(stale_completion)?,
            log_revision: state
                .current_stamp(kind, id, FieldKey::LoggedAt)
                .ok_or_else(stale_completion)?,
        })
    }

    fn matches(&self, state: &SyncState, kind: EntityKind, id: Uuid, after: T) -> bool {
        self.after == after
            && state.current_stamp(kind, id, FieldKey::Lifecycle) == Some(self.lifecycle_revision)
            && state.current_stamp(kind, id, FieldKey::LoggedAt) == Some(self.log_revision)
    }

    fn accepts_inverse_stamp(&self, stamp: FieldStamp) -> bool {
        [self.lifecycle_revision, self.log_revision]
            .iter()
            .all(|&revision| stamp > revision && stamp.op_id != revision.op_id)
    }
}

/// In-flight capture for a **trusted staging** batch: `CompleteProject`, zero or
/// more `CompleteTask` operations for open child tasks, then optional `LogCompleted`.
/// Capture before reducing the exact authenticated batch with [`apply_remote_ops`],
/// and finish before exposing the staging state. The caller owns the forward
/// transaction; capture does not apply or roll back any operations.
#[derive(Debug)]
pub struct ProjectCompletionCapture {
    receipt: UndoProjectCompletion,
    start_cursor: u64,
    ops: Vec<OpId>,
}

impl ProjectCompletionCapture {
    /// Captures only the expected lifecycle and logging writes of this batch.
    /// Rejects stale stamps, out-of-project targets and reused operation IDs.
    pub fn begin(state: &SyncState, ops: &[OpEnvelope]) -> Result<Self, ApiError> {
        let Some((first, rest)) = ops.split_first() else {
            return Err(invalid_batch());
        };
        let DomainAction::CompleteProject { project_id } = first.action else {
            return Err(invalid_batch());
        };
        let mut unique = BTreeSet::new();
        if first.actor_type != ActorType::Human
            || ops.iter().any(|op| {
                op.actor_id != first.actor_id
                    || op.actor_type != first.actor_type
                    || op.protocol_version != PROTOCOL_VERSION
                    || op.op_id.as_uuid().is_nil()
                    || !unique.insert(op.op_id)
                    || state.is_op_applied(op.op_id)
            })
        {
            return Err(invalid_batch());
        }
        let actor = UserId::from_uuid(first.actor_id.as_uuid());
        let project = completion_project(state, project_id, actor)?;
        let mut project_change = CompletionChange::capture(
            state,
            EntityKind::Project,
            project_id.as_uuid(),
            ProjectLifecycle::from(project),
        )?;
        let immediate = state.workspace.logging_policy == LoggingPolicy::Immediate;
        let stamp = FieldStamp::from_envelope(first);
        project_change.after.lifecycle =
            advance_completion(&mut project_change.lifecycle_revision, stamp)?;
        if immediate {
            project_change.after.logged_at = advance_log(&mut project_change.log_revision, stamp)?;
        }
        let mut tasks = BTreeMap::new();
        for (index, op) in rest.iter().enumerate() {
            let stamp = FieldStamp::from_envelope(op);
            match &op.action {
                DomainAction::CompleteTask {
                    task_id,
                    completed_by,
                } if *completed_by == actor && !tasks.contains_key(task_id) => {
                    let mut change = capture_task(state, project_id, *task_id)?;
                    if !change.before.lifecycle.is_open() {
                        return Err(invalid_batch());
                    }
                    change.after.lifecycle =
                        advance_completion(&mut change.lifecycle_revision, stamp)?;
                    change.after.completed_by = Some(actor);
                    if immediate {
                        change.after.logged_at = advance_log(&mut change.log_revision, stamp)?;
                    }
                    tasks.insert(*task_id, change);
                }
                DomainAction::LogCompleted {
                    task_ids,
                    project_ids,
                } if index + 1 == rest.len() && project_ids.iter().all(|id| *id == project_id) => {
                    if !project_ids.is_empty() {
                        project_change.after.logged_at =
                            advance_log(&mut project_change.log_revision, stamp)?;
                    }
                    for id in dedup_preserve_order(task_ids) {
                        let change = match tasks.entry(id) {
                            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                            std::collections::btree_map::Entry::Vacant(entry) => {
                                entry.insert(capture_task(state, project_id, id)?)
                            }
                        };
                        if !change.after.lifecycle.is_terminal() {
                            return Err(invalid_batch());
                        }
                        change.after.logged_at = advance_log(&mut change.log_revision, stamp)?;
                    }
                }
                _ => return Err(invalid_batch()),
            }
        }
        if project_change.before == project_change.after
            && tasks.values().all(|c| c.before == c.after)
        {
            return Err(invalid_batch());
        }
        Ok(Self {
            receipt: UndoProjectCompletion {
                project_id,
                project: project_change,
                tasks,
            },
            start_cursor: state.server_cursor,
            ops: ops.iter().map(|op| op.op_id).collect(),
        })
    }

    /// Mints a receipt only if every supplied operation applied, consecutively,
    /// and all captured writes are still the winners in this same projection.
    pub fn finish(self, state: &SyncState) -> Result<UndoProjectCompletion, ApiError> {
        let receipt = self.receipt;
        if self.start_cursor.checked_add(self.ops.len() as u64) != Some(state.server_cursor)
            || self.ops.iter().enumerate().any(|(i, op_id)| {
                state.applied_ops.get(op_id).copied() != self.start_cursor.checked_add(i as u64 + 1)
            })
        {
            return Err(stale_completion());
        }
        let project_id = receipt.project_id;
        let actor = UserId::from_uuid(receipt.project.lifecycle_revision.actor_id.as_uuid());
        let project = completion_project(state, project_id, actor)?;
        if !receipt.project.matches(
            state,
            EntityKind::Project,
            project_id.as_uuid(),
            project.into(),
        ) {
            return Err(stale_completion());
        }
        for (&id, change) in &receipt.tasks {
            let task = completion_task(state, project_id, id)?;
            if !change.matches(state, EntityKind::Task, id.as_uuid(), task.into()) {
                return Err(stale_completion());
            }
        }
        Ok(receipt)
    }
}

/// Opaque exact inverse, minted only by [`ProjectCompletionCapture::finish`].
/// This is deliberately not a [`DomainAction`], and has no wire representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoProjectCompletion {
    project_id: ProjectId,
    project: CompletionChange<ProjectLifecycle>,
    tasks: BTreeMap<TaskId, CompletionChange<TaskLifecycle>>,
}

impl UndoProjectCompletion {
    /// Atomically restores the captured lifecycle fields in a local projection.
    ///
    /// The caller must supply an authenticated actor and a projection with all applicable share
    /// grants. Use only in trusted staging: this neither emits a sync operation nor changes cursors
    /// or an outbox, so a host must not dispatch it to a sync-enabled workspace. A stale, moved-out,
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
        // Use a new causal stamp so the inverse cannot rewrite the lifecycle that
        // earlier heading-trash operations observed. Commit the clock only on success.
        let mut clock = state.hlc.clone();
        let hlc = clock
            .tick(u64::try_from(meta.timestamp_ms.as_millis()).unwrap_or_default())
            .map_err(|error| ApiError::new("hlc_logical_overflow", error.to_string()))?;
        let stamp = FieldStamp::from_hlc(hlc, meta.actor_id, meta.op_id);
        let pid = self.project_id.as_uuid();
        let actor = UserId::from_uuid(meta.actor_id.as_uuid());
        let project = completion_project(state, self.project_id, actor)?;
        if !self
            .project
            .matches(state, EntityKind::Project, pid, project.into())
            || !self.project.accepts_inverse_stamp(stamp)
        {
            return Err(stale_completion());
        }

        for (&task_id, change) in &self.tasks {
            let task = completion_task(state, self.project_id, task_id)?;
            if !change.matches(state, EntityKind::Task, task_id.as_uuid(), task.into())
                || !change.accepts_inverse_stamp(stamp)
            {
                return Err(stale_completion());
            }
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
            if change.before == change.after {
                continue;
            }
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

fn completion_project(
    state: &SyncState,
    project_id: ProjectId,
    actor: UserId,
) -> Result<&Project, ApiError> {
    state.check_not_purged(EntityKind::Project, project_id.as_uuid())?;
    let project = state
        .workspace
        .projects
        .get(&project_id)
        .ok_or_else(|| not_found_err("project", project_id))?;
    if state.effective_project_role(project_id, actor).is_none() && project.created_by != actor {
        return Err(ApiError::new(
            "permission_denied",
            "only the owner can mutate a private project",
        ));
    }
    state.check_project_write_access(project_id, actor)?;
    if project.trashed_at.is_some() {
        return Err(stale_completion());
    }
    Ok(project)
}

fn completion_task(
    state: &SyncState,
    project_id: ProjectId,
    id: TaskId,
) -> Result<&Task, ApiError> {
    state.check_not_purged(EntityKind::Task, id.as_uuid())?;
    let task = state
        .workspace
        .tasks
        .get(&id)
        .ok_or_else(|| not_found_err("task", id))?;
    if task.is_trashed()
        || !matches!(task.parent, Some(TaskParent::Project { project_id: pid, .. }) if pid == project_id)
    {
        return Err(stale_completion());
    }
    Ok(task)
}

fn capture_task(
    state: &SyncState,
    project_id: ProjectId,
    id: TaskId,
) -> Result<CompletionChange<TaskLifecycle>, ApiError> {
    let task = completion_task(state, project_id, id)?;
    CompletionChange::capture(state, EntityKind::Task, id.as_uuid(), task.into())
}

fn advance_revision(revision: &mut FieldStamp, stamp: FieldStamp) -> Result<Timestamp, ApiError> {
    if stamp <= *revision {
        return Err(stale_completion());
    }
    *revision = stamp;
    Ok(stamp.timestamp_ms)
}

fn advance_completion(
    revision: &mut FieldStamp,
    stamp: FieldStamp,
) -> Result<LifecycleState, ApiError> {
    Ok(LifecycleState::Completed {
        at: advance_revision(revision, stamp)?,
    })
}

fn advance_log(
    revision: &mut FieldStamp,
    stamp: FieldStamp,
) -> Result<Option<Timestamp>, ApiError> {
    Ok(Some(advance_revision(revision, stamp)?))
}

fn invalid_batch() -> ApiError {
    ApiError::new("invalid_input", "invalid project completion batch")
}

fn stale_completion() -> ApiError {
    ApiError::new("invalid_transition", "project completion no longer matches")
}

fn lifecycle_changed(change: &CompletionChange<TaskLifecycle>) -> bool {
    change.before.lifecycle != change.after.lifecycle
        || change.before.completed_by != change.after.completed_by
}

#[cfg(test)]
#[path = "project_completion_tests.rs"]
mod tests;
