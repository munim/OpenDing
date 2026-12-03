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

fn submit(state: &mut SyncState, action: DomainAction, meta: ActionMetadata) {
    let op = OpEnvelope {
        protocol_version: PROTOCOL_VERSION,
        op_id: meta.op_id,
        actor_id: meta.actor_id,
        actor_type: meta.actor_type,
        timestamp_ms: meta.timestamp_ms,
        client_seq: 1,
        action,
    };
    let wire = serde_json::to_string(&op).unwrap();
    let decoded = serde_json::from_str(&wire).unwrap();
    let result = apply_remote_op(state, &decoded, SyncApplyContext::default());
    assert_eq!(result.status, PushOpStatus::Applied, "{result:?}");
}

fn change<T>(
    state: &SyncState,
    kind: EntityKind,
    id: Uuid,
    before: T,
    after: T,
) -> CompletionChange<T> {
    CompletionChange {
        before,
        after,
        lifecycle_revision: state.current_stamp(kind, id, FieldKey::Lifecycle).unwrap(),
        log_revision: state.current_stamp(kind, id, FieldKey::LoggedAt).unwrap(),
    }
}

struct CompletedProject {
    state: SyncState,
    owner: UserId,
    undo: UndoProjectCompletion,
    cascaded: TaskId,
    logged_only: TaskId,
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
    let before_project = ProjectLifecycle::from(&state.workspace.projects[&project_id]);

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
    let before_task = |id| TaskLifecycle::from(&state.workspace.tasks[&id]);
    let before_tasks = [
        (cascaded, before_task(cascaded)),
        (logged_only, before_task(logged_only)),
    ];

    // Model the current v1 multi-action workflow, including separate log writes.
    submit(
        &mut state,
        DomainAction::CompleteProject { project_id },
        meta(owner, 20),
    );
    submit(
        &mut state,
        DomainAction::CompleteTask {
            task_id: cascaded,
            completed_by: owner,
        },
        meta(owner, 21),
    );
    submit(
        &mut state,
        DomainAction::LogCompleted {
            task_ids: vec![cascaded, logged_only],
            project_ids: vec![project_id],
        },
        meta(owner, 22),
    );
    let undo = UndoProjectCompletion {
        project_id,
        project: change(
            &state,
            EntityKind::Project,
            project_id.as_uuid(),
            before_project,
            ProjectLifecycle::from(&state.workspace.projects[&project_id]),
        ),
        tasks: before_tasks
            .into_iter()
            .map(|(id, before)| {
                (
                    id,
                    change(
                        &state,
                        EntityKind::Task,
                        id.as_uuid(),
                        before,
                        TaskLifecycle::from(&state.workspace.tasks[&id]),
                    ),
                )
            })
            .collect(),
    };
    CompletedProject {
        state,
        owner,
        undo,
        cascaded,
        logged_only,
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
fn exact_project_completion_undo_has_no_v1_wire_variant() {
    let payload =
        serde_json::json!({"type": "undo_project_completion", "project_id": ProjectId::new()});
    assert!(serde_json::from_value::<DomainAction>(payload).is_err());
}
