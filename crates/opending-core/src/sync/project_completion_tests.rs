use super::*;
use crate::model::{ActorId, ProcessingState, ShareGrant};

fn meta(actor: UserId, at: i64) -> ActionMetadata {
    ActionMetadata {
        op_id: OpId::new(),
        actor_id: ActorId::from_uuid(actor.as_uuid()),
        actor_type: ActorType::Human,
        timestamp_ms: Timestamp::from_millis(at),
    }
}

fn envelope(action: DomainAction, meta: ActionMetadata) -> OpEnvelope {
    OpEnvelope {
        protocol_version: PROTOCOL_VERSION,
        op_id: meta.op_id,
        actor_id: meta.actor_id,
        actor_type: meta.actor_type,
        timestamp_ms: meta.timestamp_ms,
        client_seq: 1,
        action,
    }
}

fn submit(state: &mut SyncState, action: DomainAction, meta: ActionMetadata) {
    let wire = serde_json::to_string(&envelope(action, meta)).unwrap();
    let decoded = serde_json::from_str(&wire).unwrap();
    let result = apply_remote_op(state, &decoded, SyncApplyContext::default());
    assert_eq!(result.status, PushOpStatus::Applied, "{result:?}");
}

struct CompletedProject {
    state: SyncState,
    owner: UserId,
    undo: UndoProjectCompletion,
    cascaded: TaskId,
    logged_only: TaskId,
    earlier_completer: UserId,
    untouched: TaskId,
}

fn completed_project() -> CompletedProject {
    let mut state = SyncState::new();
    let owner = UserId::new();
    let project_id = ProjectId::new();
    let cascaded = TaskId::new();
    let logged_only = TaskId::new();
    let untouched = TaskId::new();
    submit(
        &mut state,
        DomainAction::CreateProject {
            project_id,
            title: "Project".into(),
            notes: String::new(),
            area_id: None,
            planning: PlanningBucket::Active,
            deadline: None,
            tag_ids: vec![],
        },
        meta(owner, 10),
    );
    submit(
        &mut state,
        DomainAction::CompleteProject { project_id },
        meta(owner, 11),
    );
    submit(
        &mut state,
        DomainAction::LogCompleted {
            task_ids: vec![],
            project_ids: vec![project_id],
        },
        meta(owner, 12),
    );
    for task_id in [cascaded, logged_only, untouched] {
        submit(
            &mut state,
            DomainAction::CreateTask {
                task_id,
                title: "Task".into(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: None,
                }),
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
            meta(owner, 13),
        );
    }
    let earlier_completer = UserId::new();
    submit(
        &mut state,
        DomainAction::CompleteTask {
            task_id: logged_only,
            completed_by: earlier_completer,
        },
        meta(earlier_completer, 14),
    );
    submit(
        &mut state,
        DomainAction::TrashTask { task_id: untouched },
        meta(owner, 15),
    );
    // Model the current v1 multi-action workflow, including separate log writes.
    let ops = [
        envelope(
            DomainAction::CompleteProject { project_id },
            meta(owner, 20),
        ),
        envelope(
            DomainAction::CompleteTask {
                task_id: cascaded,
                completed_by: owner,
            },
            meta(owner, 21),
        ),
        envelope(
            DomainAction::LogCompleted {
                task_ids: vec![cascaded, logged_only],
                project_ids: vec![project_id],
            },
            meta(owner, 22),
        ),
    ];
    let capture = ProjectCompletionCapture::begin(&state, &ops).unwrap();
    for result in apply_remote_ops(&mut state, &ops, SyncApplyContext::default()) {
        assert_eq!(result.status, PushOpStatus::Applied, "{result:?}");
    }
    let undo = capture.finish(&state).unwrap();
    CompletedProject {
        state,
        owner,
        undo,
        cascaded,
        logged_only,
        earlier_completer,
        untouched,
    }
}

#[test]
fn exact_project_completion_undo_preserves_unrelated_changes_and_restores_prior_tuples() {
    let CompletedProject {
        mut state,
        owner,
        undo,
        cascaded,
        logged_only,
        earlier_completer,
        untouched,
    } = completed_project();
    let project_id = undo.project_id;
    submit(
        &mut state,
        DomainAction::UpdateProject {
            project_id,
            title: Some("New project title".into()),
            notes: Some("New project notes".into()),
            area_id: FieldPatch::Unchanged,
            planning: Some(PlanningBucket::Someday),
            deadline: FieldPatch::Unchanged,
            evening_intent: None,
        },
        meta(owner, 30),
    );
    submit(
        &mut state,
        DomainAction::UpdateTaskContent {
            task_id: cascaded,
            title: Some("New task title".into()),
            notes: Some("New task notes".into()),
            assignee_id: FieldPatch::Set(UserId::new()),
            source_url: FieldPatch::Unchanged,
        },
        meta(owner, 50),
    );

    let mut expected = state.workspace.clone();
    let project = expected.projects.get_mut(&project_id).unwrap();
    project.lifecycle = undo.project.before.lifecycle;
    project.logged_at = undo.project.before.logged_at;
    for (&id, change) in &undo.tasks {
        let task = expected.tasks.get_mut(&id).unwrap();
        task.lifecycle = change.before.lifecycle;
        task.completed_by = change.before.completed_by;
        task.logged_at = change.before.logged_at;
    }
    assert!(expected.tasks[&untouched].is_trashed());
    let previous_cursor = state.server_cursor;
    let previous_clock = state.hlc.last();
    let unchanged_clock =
        state.current_stamp(EntityKind::Task, logged_only.as_uuid(), FieldKey::Lifecycle);
    let undo_meta = meta(owner, 40);
    undo.apply_local(&mut state, undo_meta).unwrap();
    assert_eq!(state.workspace, expected);
    assert_eq!(
        state.workspace.projects[&project_id].lifecycle,
        LifecycleState::Completed {
            at: Timestamp::from_millis(11),
        }
    );
    assert_eq!(
        state.workspace.projects[&project_id].logged_at,
        Some(Timestamp::from_millis(12))
    );
    assert_eq!(
        state.workspace.tasks[&cascaded].lifecycle,
        LifecycleState::Open
    );
    assert_eq!(state.workspace.tasks[&cascaded].completed_by, None);
    assert_eq!(state.workspace.tasks[&cascaded].logged_at, None);
    assert_eq!(
        state.workspace.tasks[&logged_only].lifecycle,
        LifecycleState::Completed {
            at: Timestamp::from_millis(14),
        }
    );
    assert_eq!(
        state.workspace.tasks[&logged_only].completed_by,
        Some(earlier_completer)
    );
    assert_eq!(state.workspace.tasks[&logged_only].logged_at, None);
    assert_eq!(state.server_cursor, previous_cursor);
    assert!(state.hlc.last() > previous_clock);
    assert!(!state.is_op_applied(undo_meta.op_id));
    assert_eq!(
        state.current_stamp(EntityKind::Task, logged_only.as_uuid(), FieldKey::Lifecycle),
        unchanged_clock
    );
    assert_eq!(
        state
            .current_stamp(EntityKind::Task, cascaded.as_uuid(), FieldKey::Lifecycle)
            .unwrap()
            .op_id,
        undo_meta.op_id
    );
    assert_rejected_unchanged(&mut state, &undo, meta(owner, 41), "invalid_transition");
}

fn assert_rejected_unchanged(
    state: &mut SyncState,
    undo: &UndoProjectCompletion,
    meta: ActionMetadata,
    code: &str,
) {
    let before = state.clone();
    assert_eq!(undo.apply_local(state, meta).unwrap_err().code, code);
    assert_eq!(
        *state, before,
        "rejected inverse must leave every target untouched"
    );
}

#[test]
fn exact_project_completion_undo_rejects_newer_closure_even_at_same_timestamp() {
    let CompletedProject {
        mut state,
        owner,
        undo,
        cascaded,
        ..
    } = completed_project();
    let expected = undo.tasks[&cascaded];
    let mut newer = meta(owner, expected.lifecycle_revision.timestamp_ms.as_millis());
    newer.op_id = OpId::from_uuid(Uuid::from_u128(
        expected.lifecycle_revision.op_id.as_uuid().as_u128() + 1,
    ));
    submit(
        &mut state,
        DomainAction::CompleteTask {
            task_id: cascaded,
            completed_by: owner,
        },
        newer,
    );
    assert_eq!(
        TaskLifecycle::from(&state.workspace.tasks[&cascaded]),
        expected.after
    );
    assert_rejected_unchanged(&mut state, &undo, meta(owner, 40), "invalid_transition");
}

#[test]
fn exact_project_completion_undo_rejects_newer_logging_or_missing_revisions() {
    let CompletedProject {
        state,
        owner,
        undo,
        logged_only,
        ..
    } = completed_project();
    let mut logged_again = state.clone();
    submit(
        &mut logged_again,
        DomainAction::LogCompleted {
            task_ids: vec![logged_only],
            project_ids: vec![],
        },
        meta(owner, 30),
    );
    assert_rejected_unchanged(
        &mut logged_again,
        &undo,
        meta(owner, 40),
        "invalid_transition",
    );

    let mut missing_revision = state;
    missing_revision.field_clocks.remove(&(
        EntityKind::Task,
        logged_only.as_uuid(),
        FieldKey::LoggedAt,
    ));
    assert_rejected_unchanged(
        &mut missing_revision,
        &undo,
        meta(owner, 40),
        "invalid_transition",
    );
}

#[test]
fn exact_project_completion_undo_rejects_trashed_or_moved_targets() {
    let CompletedProject {
        state,
        owner,
        undo,
        cascaded,
        ..
    } = completed_project();
    let mut trashed = state.clone();
    submit(
        &mut trashed,
        DomainAction::TrashTask { task_id: cascaded },
        meta(owner, 30),
    );
    assert_rejected_unchanged(&mut trashed, &undo, meta(owner, 40), "invalid_transition");

    let mut moved = state;
    submit(
        &mut moved,
        DomainAction::MoveTask {
            task_id: cascaded,
            parent: None,
            processing: ProcessingState::Processed,
        },
        meta(owner, 30),
    );
    assert_rejected_unchanged(&mut moved, &undo, meta(owner, 40), "invalid_transition");
}

#[test]
fn exact_project_completion_undo_checks_author_and_current_role() {
    let CompletedProject {
        mut state,
        owner,
        undo,
        ..
    } = completed_project();
    assert_rejected_unchanged(
        &mut state,
        &undo,
        meta(UserId::new(), 40),
        "permission_denied",
    );
    let mut agent = meta(owner, 40);
    agent.actor_type = ActorType::Agent;
    assert_rejected_unchanged(&mut state, &undo, agent, "permission_denied");

    let scope = ShareScope::Project(undo.project_id);
    let actual_owner = UserId::new();
    state
        .workspace
        .projects
        .get_mut(&undo.project_id)
        .unwrap()
        .created_by = actual_owner;
    assert_rejected_unchanged(&mut state, &undo, meta(owner, 40), "permission_denied");
    let grant = |user_id, role| ShareGrant {
        scope,
        user_id,
        role,
        granted_by: actual_owner,
        created_at: Timestamp::from_millis(32),
        updated_at: Timestamp::from_millis(32),
    };
    state
        .workspace
        .share_grants
        .insert((scope, actual_owner), grant(actual_owner, ShareRole::Owner));
    assert_rejected_unchanged(&mut state, &undo, meta(owner, 40), "permission_denied");
    state
        .workspace
        .share_grants
        .insert((scope, owner), grant(owner, ShareRole::Viewer));
    assert_rejected_unchanged(&mut state, &undo, meta(owner, 40), "permission_denied");
    state
        .workspace
        .share_grants
        .insert((scope, owner), grant(owner, ShareRole::Editor));
    undo.apply_local(&mut state, meta(owner, 40)).unwrap();
}

#[test]
fn project_completion_capture_rejects_unapplied_interleaved_and_replayed_batches() {
    let CompletedProject {
        mut state,
        owner,
        undo,
        ..
    } = completed_project();
    let project_id = undo.project_id;
    let ops = [envelope(
        DomainAction::CompleteProject { project_id },
        meta(owner, 32),
    )];

    let pending = ProjectCompletionCapture::begin(&state, &ops).unwrap();
    assert_eq!(
        pending.finish(&state).unwrap_err().code,
        "invalid_transition"
    );

    let interleaved = ProjectCompletionCapture::begin(&state, &ops).unwrap();
    submit(
        &mut state,
        DomainAction::LogCompleted {
            task_ids: vec![],
            project_ids: vec![project_id],
        },
        meta(owner, 30),
    );
    let result = apply_remote_op(&mut state, &ops[0], SyncApplyContext::default());
    assert_eq!(result.status, PushOpStatus::Applied);
    assert_eq!(
        interleaved.finish(&state).unwrap_err().code,
        "invalid_transition"
    );
    assert_eq!(
        ProjectCompletionCapture::begin(&state, &ops)
            .unwrap_err()
            .code,
        "invalid_input"
    );

    let older = [envelope(
        DomainAction::CompleteProject { project_id },
        meta(owner, 31),
    )];
    assert_eq!(
        ProjectCompletionCapture::begin(&state, &older)
            .unwrap_err()
            .code,
        "invalid_transition"
    );
}

#[test]
fn project_completion_capture_supports_immediate_logging() {
    let CompletedProject {
        mut state,
        owner,
        undo,
        ..
    } = completed_project();
    let project_id = undo.project_id;
    let before = ProjectLifecycle::from(&state.workspace.projects[&project_id]);
    let ops = [envelope(
        DomainAction::CompleteProject { project_id },
        meta(owner, 32),
    )];
    let wrong_policy = ProjectCompletionCapture::begin(&state, &ops).unwrap();
    state.workspace.logging_policy = LoggingPolicy::Immediate;
    let pending = ProjectCompletionCapture::begin(&state, &ops).unwrap();
    let result = apply_remote_op(&mut state, &ops[0], SyncApplyContext::default());
    assert_eq!(result.status, PushOpStatus::Applied);
    assert_eq!(
        wrong_policy.finish(&state).unwrap_err().code,
        "invalid_transition"
    );
    assert_eq!(
        state.workspace.projects[&project_id].logged_at,
        Some(Timestamp::from_millis(32))
    );
    let receipt = pending.finish(&state).unwrap();
    receipt.apply_local(&mut state, meta(owner, 40)).unwrap();
    assert_eq!(
        ProjectLifecycle::from(&state.workspace.projects[&project_id]),
        before
    );
}

#[test]
fn exact_project_completion_undo_has_no_v1_wire_variant() {
    let payload =
        serde_json::json!({"type": "undo_project_completion", "project_id": ProjectId::new()});
    assert!(serde_json::from_value::<DomainAction>(payload).is_err());
}
