use uuid::Uuid;

use super::area::delete_area;
use super::checklist::{
    check_all_checklist_items, reorder_checklist_item, uncheck_all_checklist_items,
};
use super::heading::move_heading;
use super::project::{cancel_project, reopen_project, restore_project, trash_project};
use super::tag::delete_tag;
use super::task::{duplicate_task, move_task_to_heading, move_task_to_project};
use super::*;
use crate::action::{ActorCapabilities, PurgeTarget, TagTarget};
use crate::calendar::{IanaTz, LocalWallTime, Weekday};
use crate::model::{
    ActorId, ActorType, ExternalSyncMode, LifecycleState, OrderKey, PlanningBucket,
    ProcessingState, ReminderState, RepeatCadence, RepeatMode, RepeatTargetKind, Timestamp,
};

fn meta(actor: UserId, ts_ms: i64) -> ActionMetadata {
    ActionMetadata {
        op_id: OpId::new(),
        actor_id: ActorId::from_uuid(actor.as_uuid()),
        actor_type: ActorType::Human,
        timestamp_ms: Timestamp::from_millis(ts_ms),
    }
}

fn agent_meta(actor: UserId, ts_ms: i64) -> ActionMetadata {
    ActionMetadata {
        op_id: OpId::new(),
        actor_id: ActorId::from_uuid(actor.as_uuid()),
        actor_type: ActorType::Agent,
        timestamp_ms: Timestamp::from_millis(ts_ms),
    }
}

fn create_inbox_task(
    state: &mut WorkspaceState,
    task_id: TaskId,
    title: &str,
    actor: UserId,
    ts_ms: i64,
) -> ActionEffect {
    apply_action(
        state,
        DomainAction::CreateTask {
            task_id,
            title: title.to_string(),
            notes: String::new(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
        meta(actor, ts_ms),
    )
    .unwrap()
}

fn assert_undo_and_replay(before: &WorkspaceState, after: &WorkspaceState, effect: &ActionEffect) {
    let mut undone = after.clone();
    apply_undo(&mut undone, &effect.undo_patch).unwrap();
    assert_eq!(&undone, before, "apply_undo must restore exact prior state");

    let mut replayed = before.clone();
    apply_op_patch(&mut replayed, &effect.op_patch).unwrap();
    assert_eq!(
        &replayed, after,
        "apply_op_patch must reproduce exact post-action state"
    );
}

#[test]
fn task_crud_inbox_retention_and_processing_transitions() {
    let mut state = WorkspaceState::new();
    let user = UserId::new();
    let task_id = TaskId::new();
    let area_id = AreaId::new();
    let tag_id = TagId::new();
    let today = CalendarDate::new(2026, 11, 27).unwrap();
    let deadline = CalendarDate::new(2026, 12, 10).unwrap();

    // Create task in Inbox.
    let before = state.clone();
    let eff = create_inbox_task(&mut state, task_id, "  Draft RFC  ", user, 1_000);
    assert_eq!(state.tasks[&task_id].title, "Draft RFC");
    assert_eq!(state.tasks[&task_id].processing, ProcessingState::Inbox);
    assert_undo_and_replay(&before, &state, &eff);

    // Updating notes, source_url, effort, deadline, and tags keeps task in Inbox.
    apply_action(
        &mut state,
        DomainAction::UpdateTaskContent {
            task_id,
            title: Some("Draft RFC v2".to_string()),
            notes: Some("Key sections".to_string()),
            assignee_id: FieldPatch::Set(user),
            source_url: FieldPatch::Set("https://example.com/rfc".to_string()),
        },
        meta(user, 1_100),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::AssignDeadline {
            task_id,
            deadline: Some(deadline),
        },
        meta(user, 1_200),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::SetEffort {
            task_id,
            effort_minutes: Some(45),
        },
        meta(user, 1_300),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::SetItemTags {
            target: TagTarget::Task(task_id),
            tag_ids: vec![tag_id, tag_id],
        },
        meta(user, 1_400),
    )
    .unwrap();

    let task = &state.tasks[&task_id];
    assert_eq!(task.processing, ProcessingState::Inbox);
    assert_eq!(task.notes, "Key sections");
    assert_eq!(task.effort_minutes, Some(45));
    assert_eq!(task.deadline, Some(deadline));
    assert_eq!(task.source_url.as_deref(), Some("https://example.com/rfc"));
    assert_eq!(task.tag_ids, vec![tag_id]);

    // Scheduling a date transitions Inbox -> Processed, and undo restores Inbox.
    let before_plan = state.clone();
    let plan_eff = apply_action_with_context(
        &mut state,
        DomainAction::AssignPersonalPlan {
            user_id: user,
            task_id,
            planning: PlanningBucket::Scheduled(today),
            evening_intent: true,
            today_order: FieldPatch::Set(OrderKey::new("V1").unwrap()),
        },
        meta(user, 1_500),
        ActionContext {
            capabilities: ActorCapabilities::default(),
            today: Some(today),
        },
    )
    .unwrap();
    assert_eq!(state.tasks[&task_id].processing, ProcessingState::Processed);
    assert!(state.user_task_plans[&(user, task_id)].evening_intent);
    assert_undo_and_replay(&before_plan, &state, &plan_eff);

    // Evening intent for a future date is rejected when ctx.today is set (state unchanged).
    let before_err = state.clone();
    let tomorrow = today.add_days(1).unwrap();
    let err = apply_action_with_context(
        &mut state,
        DomainAction::AssignPersonalPlan {
            user_id: user,
            task_id,
            planning: PlanningBucket::Scheduled(tomorrow),
            evening_intent: true,
            today_order: FieldPatch::Unchanged,
        },
        meta(user, 1_600),
        ActionContext {
            capabilities: ActorCapabilities::default(),
            today: Some(today),
        },
    );
    assert!(matches!(err, Err(DomainError::InvalidTransition(_))));
    assert_eq!(state, before_err);

    // Assigning a parent via MoveTask transitions a fresh Inbox task to Processed.
    let inbox_task_2 = TaskId::new();
    create_inbox_task(&mut state, inbox_task_2, "Triage me", user, 1_700);
    apply_action(
        &mut state,
        DomainAction::CreateArea {
            area_id,
            name: "Work".to_string(),
            tag_ids: vec![],
        },
        meta(user, 1_750),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::MoveTask {
            task_id: inbox_task_2,
            parent: Some(TaskParent::Area(area_id)),
            processing: ProcessingState::Inbox,
        },
        meta(user, 1_800),
    )
    .unwrap();
    assert_eq!(
        state.tasks[&inbox_task_2].processing,
        ProcessingState::Processed
    );
    assert_eq!(
        state.tasks[&inbox_task_2].parent,
        Some(TaskParent::Area(area_id))
    );
}

#[test]
fn move_task_across_area_project_heading_and_none() {
    let mut state = WorkspaceState::new();
    let user = UserId::new();
    let area_id = AreaId::new();
    let p1 = ProjectId::new();
    let p2 = ProjectId::new();
    let h1 = HeadingId::new();
    let h2 = HeadingId::new();
    let task_id = TaskId::new();

    apply_action(
        &mut state,
        DomainAction::CreateArea {
            area_id,
            name: "Product".to_string(),
            tag_ids: vec![],
        },
        meta(user, 100),
    )
    .unwrap();
    for (pid, title) in [(p1, "Alpha"), (p2, "Beta")] {
        apply_action(
            &mut state,
            DomainAction::CreateProject {
                project_id: pid,
                title: title.to_string(),
                notes: String::new(),
                area_id: Some(area_id),
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: vec![],
            },
            meta(user, 200),
        )
        .unwrap();
    }
    apply_action(
        &mut state,
        DomainAction::CreateHeading {
            heading_id: h1,
            project_id: p1,
            title: "Phase 1".to_string(),
        },
        meta(user, 300),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::CreateHeading {
            heading_id: h2,
            project_id: p2,
            title: "Launch".to_string(),
        },
        meta(user, 300),
    )
    .unwrap();
    create_inbox_task(&mut state, task_id, "Ship feature", user, 400);

    // Moving to a Heading ALWAYS sets parent project to `heading.project_id`, even if mismatched project_id was passed.
    apply_action(
        &mut state,
        DomainAction::MoveTask {
            task_id,
            parent: Some(TaskParent::Project {
                project_id: p2, // mismatched on purpose; h1 belongs to p1
                heading_id: Some(h1),
            }),
            processing: ProcessingState::Processed,
        },
        meta(user, 500),
    )
    .unwrap();
    assert_eq!(
        state.tasks[&task_id].parent,
        Some(TaskParent::Project {
            project_id: p1,
            heading_id: Some(h1),
        })
    );

    // Changing project while passing the old heading auto-clears the stale heading.
    apply_action(
        &mut state,
        DomainAction::MoveTask {
            task_id,
            parent: Some(TaskParent::Project {
                project_id: p2,
                heading_id: Some(h1),
            }),
            processing: ProcessingState::Processed,
        },
        meta(user, 600),
    )
    .unwrap();
    assert_eq!(
        state.tasks[&task_id].parent,
        Some(TaskParent::Project {
            project_id: p2,
            heading_id: None,
        })
    );

    // Helper move_task_to_heading sets heading.project_id; move_task_to_project clears heading.
    move_task_to_heading(&mut state, task_id, h2, meta(user, 700)).unwrap();
    assert_eq!(
        state.tasks[&task_id].parent,
        Some(TaskParent::Project {
            project_id: p2,
            heading_id: Some(h2),
        })
    );
    move_task_to_project(&mut state, task_id, p1, meta(user, 800)).unwrap();
    assert_eq!(
        state.tasks[&task_id].parent,
        Some(TaskParent::Project {
            project_id: p1,
            heading_id: None,
        })
    );

    // Moving to None removes parent.
    apply_action(
        &mut state,
        DomainAction::MoveTask {
            task_id,
            parent: None,
            processing: ProcessingState::Processed,
        },
        meta(user, 900),
    )
    .unwrap();
    assert_eq!(state.tasks[&task_id].parent, None);
    assert_eq!(state.tasks[&task_id].processing, ProcessingState::Processed);
}

#[test]
fn task_lifecycle_manual_vs_immediate_logging_and_reopen() {
    let mut state = WorkspaceState::new();
    let user = UserId::new();
    let t1 = TaskId::new();
    let t2 = TaskId::new();
    let t_open = TaskId::new();
    create_inbox_task(&mut state, t1, "Task 1", user, 100);
    create_inbox_task(&mut state, t2, "Task 2", user, 100);
    create_inbox_task(&mut state, t_open, "Still open", user, 100);

    // Default Manual policy: CompleteTask and CancelTask do NOT set logged_at.
    apply_action(
        &mut state,
        DomainAction::CompleteTask {
            task_id: t1,
            completed_by: user,
        },
        meta(user, 200),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::CancelTask { task_id: t2 },
        meta(user, 210),
    )
    .unwrap();
    assert_eq!(
        state.tasks[&t1].lifecycle,
        LifecycleState::Completed {
            at: Timestamp::from_millis(200)
        }
    );
    assert_eq!(state.tasks[&t1].logged_at, None);
    assert_eq!(
        state.tasks[&t2].lifecycle,
        LifecycleState::Canceled {
            at: Timestamp::from_millis(210)
        }
    );
    assert_eq!(state.tasks[&t2].logged_at, None);

    // LogCompleted fails atomically if any target is still Open.
    let before_err = state.clone();
    let err = apply_action(
        &mut state,
        DomainAction::LogCompleted {
            task_ids: vec![t1, t_open],
            project_ids: vec![],
        },
        meta(user, 300),
    );
    assert!(matches!(err, Err(DomainError::InvalidTransition(_))));
    assert_eq!(state, before_err);

    // LogCompleted stamps logged_at on completed & canceled tasks.
    let before_log = state.clone();
    let log_eff = apply_action(
        &mut state,
        DomainAction::LogCompleted {
            task_ids: vec![t1, t2],
            project_ids: vec![],
        },
        meta(user, 350),
    )
    .unwrap();
    assert_eq!(
        state.tasks[&t1].logged_at,
        Some(Timestamp::from_millis(350))
    );
    assert_eq!(
        state.tasks[&t2].logged_at,
        Some(Timestamp::from_millis(350))
    );
    assert_undo_and_replay(&before_log, &state, &log_eff);

    // Reopen clears lifecycle, completed_by, and logged_at.
    apply_action(
        &mut state,
        DomainAction::ReopenTask { task_id: t1 },
        meta(user, 400),
    )
    .unwrap();
    assert_eq!(state.tasks[&t1].lifecycle, LifecycleState::Open);
    assert_eq!(state.tasks[&t1].completed_by, None);
    assert_eq!(state.tasks[&t1].logged_at, None);

    // Immediate policy automatically sets logged_at on completion.
    state.logging_policy = LoggingPolicy::Immediate;
    apply_action(
        &mut state,
        DomainAction::CompleteTask {
            task_id: t_open,
            completed_by: user,
        },
        meta(user, 500),
    )
    .unwrap();
    assert_eq!(
        state.tasks[&t_open].logged_at,
        Some(Timestamp::from_millis(500))
    );
}

#[test]
fn trash_restore_preserves_logged_at_and_handles_trashed_parent_plus_purge_guards() {
    let mut state = WorkspaceState::new();
    let user = UserId::new();
    let pid = ProjectId::new();
    let t_logged = TaskId::new();
    let t_orphan = TaskId::new();

    apply_action(
        &mut state,
        DomainAction::CreateProject {
            project_id: pid,
            title: "Website".to_string(),
            notes: String::new(),
            area_id: None,
            planning: PlanningBucket::Active,
            deadline: None,
            tag_ids: vec![],
        },
        meta(user, 100),
    )
    .unwrap();
    for tid in [t_logged, t_orphan] {
        apply_action(
            &mut state,
            DomainAction::CreateTask {
                task_id: tid,
                title: "Task".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id: pid,
                    heading_id: None,
                }),
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
            meta(user, 150),
        )
        .unwrap();
    }

    // Complete & log t_logged, then trash it: logged_at must remain untouched.
    apply_action(
        &mut state,
        DomainAction::CompleteTask {
            task_id: t_logged,
            completed_by: user,
        },
        meta(user, 200),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::LogCompleted {
            task_ids: vec![t_logged],
            project_ids: vec![],
        },
        meta(user, 250),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::TrashTask { task_id: t_logged },
        meta(user, 300),
    )
    .unwrap();
    assert_eq!(
        state.tasks[&t_logged].trashed_at,
        Some(Timestamp::from_millis(300))
    );
    assert_eq!(
        state.tasks[&t_logged].logged_at,
        Some(Timestamp::from_millis(250))
    );

    // Restore while project is active -> retains parent project and logged_at.
    apply_action(
        &mut state,
        DomainAction::RestoreTask { task_id: t_logged },
        meta(user, 350),
    )
    .unwrap();
    assert_eq!(state.tasks[&t_logged].trashed_at, None);
    assert_eq!(
        state.tasks[&t_logged].logged_at,
        Some(Timestamp::from_millis(250))
    );
    assert_eq!(
        state.tasks[&t_logged].parent,
        Some(TaskParent::Project {
            project_id: pid,
            heading_id: None
        })
    );

    // Trash project (cascades to t_orphan), then restore t_orphan individually while project is still trashed -> detaches to None (Anytime).
    trash_project(&mut state, pid, meta(user, 400)).unwrap();
    assert!(state.tasks[&t_orphan].is_trashed());
    apply_action(
        &mut state,
        DomainAction::RestoreTask { task_id: t_orphan },
        meta(user, 450),
    )
    .unwrap();
    assert!(!state.tasks[&t_orphan].is_trashed());
    assert_eq!(state.tasks[&t_orphan].parent, None);

    // Agent without allow_permanent_purge cannot purge trashed project.
    let err = apply_action(
        &mut state,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Project(pid),
        },
        agent_meta(user, 500),
    );
    assert!(matches!(err, Err(DomainError::PermissionDenied(_))));

    // Human cannot purge non-trashed task.
    let err = apply_action(
        &mut state,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Task(t_orphan),
        },
        meta(user, 510),
    );
    assert!(matches!(err, Err(DomainError::InvalidTransition(_))));

    // Agent with elevated capability can purge trashed project; undo restores everything.
    let before_purge = state.clone();
    let purge_eff = apply_action_with_context(
        &mut state,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Project(pid),
        },
        agent_meta(user, 520),
        ActionContext {
            capabilities: ActorCapabilities {
                allow_permanent_purge: true,
            },
            today: None,
        },
    )
    .unwrap();
    assert!(!state.projects.contains_key(&pid));
    assert!(!state.tasks.contains_key(&t_logged));
    assert_undo_and_replay(&before_purge, &state, &purge_eff);
}

#[test]
fn convert_task_to_project_inherits_fields_and_converts_ordered_checklist() {
    let mut state = WorkspaceState::new();
    let user = UserId::new();
    let area_id = AreaId::new();
    let tag_id = TagId::new();
    let task_id = TaskId::new();
    let new_project_id = ProjectId::new();
    let c1 = ChecklistItemId::new();
    let c2 = ChecklistItemId::new();
    let c3 = ChecklistItemId::new();
    let start_date = CalendarDate::new(2026, 11, 27).unwrap();
    let deadline = CalendarDate::new(2026, 12, 20).unwrap();

    apply_action(
        &mut state,
        DomainAction::CreateArea {
            area_id,
            name: "Engineering".to_string(),
            tag_ids: vec![],
        },
        meta(user, 100),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::CreateTask {
            task_id,
            title: "Build sync engine".to_string(),
            notes: "CRDT + op-log".to_string(),
            processing: ProcessingState::Processed,
            parent: Some(TaskParent::Area(area_id)),
            deadline: Some(deadline),
            effort_minutes: Some(120),
            assignee_id: Some(user),
            source_url: None,
            tag_ids: vec![tag_id],
        },
        meta(user, 200),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::AssignPersonalPlan {
            user_id: user,
            task_id,
            planning: PlanningBucket::Scheduled(start_date),
            evening_intent: true,
            today_order: FieldPatch::Set(OrderKey::new("V1").unwrap()),
        },
        meta(user, 250),
    )
    .unwrap();

    // Add 3 checklist items and give them explicit custom order: c3 < c1 < c2.
    for (cid, text, completed) in [
        (c1, "Step second", false),
        (c2, "Step third", true),
        (c3, "Step first", false),
    ] {
        apply_action(
            &mut state,
            DomainAction::UpsertChecklistItem {
                item_id: cid,
                task_id,
                text: text.to_string(),
                completed,
            },
            meta(user, 300),
        )
        .unwrap();
    }
    reorder_checklist_item(
        &mut state,
        c3,
        OrderKey::new("a1").unwrap(),
        meta(user, 310),
    )
    .unwrap();
    reorder_checklist_item(
        &mut state,
        c1,
        OrderKey::new("b1").unwrap(),
        meta(user, 311),
    )
    .unwrap();
    reorder_checklist_item(
        &mut state,
        c2,
        OrderKey::new("c1").unwrap(),
        meta(user, 312),
    )
    .unwrap();

    let before = state.clone();
    let eff = apply_action(
        &mut state,
        DomainAction::ConvertTaskToProject {
            task_id,
            new_project_id,
            area_id: None, // should inherit area_id from task parent
        },
        meta(user, 400),
    )
    .unwrap();

    // Original task & checklist items removed; new project created with inherited fields.
    assert!(!state.tasks.contains_key(&task_id));
    assert!(state.checklist_items.is_empty());
    let project = &state.projects[&new_project_id];
    assert_eq!(project.title, "Build sync engine");
    assert_eq!(project.notes, "CRDT + op-log");
    assert_eq!(project.area_id, Some(area_id));
    assert_eq!(project.tag_ids, vec![tag_id]);
    assert_eq!(project.deadline, Some(deadline));
    assert_eq!(project.planning, PlanningBucket::Scheduled(start_date));
    assert!(project.evening_intent);

    // Child tasks exist under new_project_id in exact checklist order (c3, c1, c2).
    let mut children: Vec<(&OrderKey, &Task)> = state
        .tasks
        .values()
        .filter(|t| {
            t.parent
                == Some(TaskParent::Project {
                    project_id: new_project_id,
                    heading_id: None,
                })
        })
        .map(|t| {
            let pos = &state.order_entries
                [&(OrderContext::Project(new_project_id), Uuid::from(t.id))]
                .position;
            (pos, t)
        })
        .collect();
    children.sort_by(|a, b| a.0.cmp(b.0));

    let titles: Vec<&str> = children.iter().map(|(_, t)| t.title.as_str()).collect();
    assert_eq!(titles, vec!["Step first", "Step second", "Step third"]);
    assert!(children[0].1.lifecycle.is_open());
    assert!(children[1].1.lifecycle.is_open());
    assert!(matches!(
        children[2].1.lifecycle,
        LifecycleState::Completed { .. }
    ));

    // Full undo & replay verification!
    assert_undo_and_replay(&before, &state, &eff);
}

#[test]
fn duplicate_task_clones_fields_and_checklist_in_order() {
    let mut state = WorkspaceState::new();
    let user = UserId::new();
    let src = TaskId::new();
    let dst = TaskId::new();
    let c1 = ChecklistItemId::new();
    let c2 = ChecklistItemId::new();

    create_inbox_task(&mut state, src, "Weekly checklist", user, 100);
    apply_action(
        &mut state,
        DomainAction::UpsertChecklistItem {
            item_id: c1,
            task_id: src,
            text: "Review metrics".to_string(),
            completed: true,
        },
        meta(user, 110),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::UpsertChecklistItem {
            item_id: c2,
            task_id: src,
            text: "Send summary".to_string(),
            completed: false,
        },
        meta(user, 120),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::CompleteTask {
            task_id: src,
            completed_by: user,
        },
        meta(user, 130),
    )
    .unwrap();

    let before = state.clone();
    let eff = duplicate_task(&mut state, src, dst, meta(user, 200)).unwrap();
    assert_eq!(state.tasks[&dst].title, "Weekly checklist");
    assert_eq!(state.tasks[&dst].lifecycle, LifecycleState::Open);
    let copied_steps: Vec<&ChecklistItem> = state
        .checklist_items
        .values()
        .filter(|c| c.task_id == dst)
        .collect();
    assert_eq!(copied_steps.len(), 2);
    assert!(copied_steps.iter().all(|c| !c.completed));
    assert_undo_and_replay(&before, &state, &eff);
}

#[test]
fn project_completion_and_cascading_trash_restore_links() {
    let mut state = WorkspaceState::new();
    let user = UserId::new();
    let pid = ProjectId::new();
    let t_open = TaskId::new();
    let t_already_trashed = TaskId::new();

    apply_action(
        &mut state,
        DomainAction::CreateProject {
            project_id: pid,
            title: "Release v1".to_string(),
            notes: String::new(),
            area_id: None,
            planning: PlanningBucket::Active,
            deadline: None,
            tag_ids: vec![],
        },
        meta(user, 100),
    )
    .unwrap();
    for (tid, title) in [(t_open, "Active step"), (t_already_trashed, "Dropped step")] {
        apply_action(
            &mut state,
            DomainAction::CreateTask {
                task_id: tid,
                title: title.to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id: pid,
                    heading_id: None,
                }),
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
            meta(user, 110),
        )
        .unwrap();
    }

    // Individually trash one child BEFORE trashing the project.
    apply_action(
        &mut state,
        DomainAction::TrashTask {
            task_id: t_already_trashed,
        },
        meta(user, 120),
    )
    .unwrap();

    // Trash project -> cascades to t_open only, records recovery link.
    let before_trash = state.clone();
    let trash_eff = trash_project(&mut state, pid, meta(user, 200)).unwrap();
    assert_eq!(
        state.projects[&pid].trashed_at,
        Some(Timestamp::from_millis(200))
    );
    assert_eq!(
        state.tasks[&t_open].trashed_at,
        Some(Timestamp::from_millis(200))
    );
    assert_eq!(
        state.tasks[&t_already_trashed].trashed_at,
        Some(Timestamp::from_millis(120))
    );
    assert_eq!(state.project_trash_links[&pid], vec![t_open]);
    assert_undo_and_replay(&before_trash, &state, &trash_eff);

    // Restore project -> restores t_open back into project, keeps t_already_trashed in Trash!
    let before_restore = state.clone();
    let restore_eff = restore_project(&mut state, pid, meta(user, 300)).unwrap();
    assert_eq!(state.projects[&pid].trashed_at, None);
    assert_eq!(state.tasks[&t_open].trashed_at, None);
    assert_eq!(
        state.tasks[&t_already_trashed].trashed_at,
        Some(Timestamp::from_millis(120))
    );
    assert!(!state.project_trash_links.contains_key(&pid));
    assert_undo_and_replay(&before_restore, &state, &restore_eff);

    // CompleteProject under Immediate logging cascades completion & logged_at to t_open, ignores trashed task.
    state.logging_policy = LoggingPolicy::Immediate;
    let before_complete = state.clone();
    let complete_eff = apply_action(
        &mut state,
        DomainAction::CompleteProject { project_id: pid },
        meta(user, 400),
    )
    .unwrap();
    assert_eq!(
        state.projects[&pid].lifecycle,
        LifecycleState::Completed {
            at: Timestamp::from_millis(400)
        }
    );
    assert_eq!(
        state.projects[&pid].logged_at,
        Some(Timestamp::from_millis(400))
    );
    assert_eq!(
        state.tasks[&t_open].lifecycle,
        LifecycleState::Completed {
            at: Timestamp::from_millis(400)
        }
    );
    assert_eq!(
        state.tasks[&t_open].logged_at,
        Some(Timestamp::from_millis(400))
    );
    assert!(state.tasks[&t_already_trashed].lifecycle.is_open());
    assert_undo_and_replay(&before_complete, &state, &complete_eff);

    // Reopen and cancel project helpers.
    reopen_project(&mut state, pid, meta(user, 450)).unwrap();
    assert_eq!(state.projects[&pid].lifecycle, LifecycleState::Open);
    assert_eq!(state.projects[&pid].logged_at, None);
    cancel_project(&mut state, pid, meta(user, 460)).unwrap();
    assert!(matches!(
        state.projects[&pid].lifecycle,
        LifecycleState::Canceled { .. }
    ));
}

#[test]
fn area_crud_and_delete_detaches_without_deleting_children() {
    let mut state = WorkspaceState::new();
    let user = UserId::new();
    let area_id = AreaId::new();
    let pid = ProjectId::new();
    let tid = TaskId::new();

    apply_action(
        &mut state,
        DomainAction::CreateArea {
            area_id,
            name: "Health".to_string(),
            tag_ids: vec![],
        },
        meta(user, 100),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::UpdateArea {
            area_id,
            name: "Health & Fitness".to_string(),
        },
        meta(user, 110),
    )
    .unwrap();
    assert_eq!(state.areas[&area_id].name, "Health & Fitness");

    apply_action(
        &mut state,
        DomainAction::CreateProject {
            project_id: pid,
            title: "Marathon".to_string(),
            notes: String::new(),
            area_id: Some(area_id),
            planning: PlanningBucket::Active,
            deadline: None,
            tag_ids: vec![],
        },
        meta(user, 120),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::CreateTask {
            task_id: tid,
            title: "Book checkup".to_string(),
            notes: String::new(),
            processing: ProcessingState::Processed,
            parent: Some(TaskParent::Area(area_id)),
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
        meta(user, 130),
    )
    .unwrap();

    let before = state.clone();
    let eff = delete_area(&mut state, area_id, meta(user, 200)).unwrap();
    assert!(!state.areas.contains_key(&area_id));
    assert_eq!(state.projects[&pid].area_id, None);
    assert_eq!(state.tasks[&tid].parent, None);
    assert_undo_and_replay(&before, &state, &eff);
}

#[test]
fn heading_move_moves_child_tasks_and_archive_works() {
    let mut state = WorkspaceState::new();
    let user = UserId::new();
    let p1 = ProjectId::new();
    let p2 = ProjectId::new();
    let hid = HeadingId::new();
    let t1 = TaskId::new();
    let t2 = TaskId::new();

    for (pid, title) in [(p1, "P1"), (p2, "P2")] {
        apply_action(
            &mut state,
            DomainAction::CreateProject {
                project_id: pid,
                title: title.to_string(),
                notes: String::new(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: vec![],
            },
            meta(user, 100),
        )
        .unwrap();
    }
    apply_action(
        &mut state,
        DomainAction::CreateHeading {
            heading_id: hid,
            project_id: p1,
            title: "Backend".to_string(),
        },
        meta(user, 110),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::RenameHeading {
            heading_id: hid,
            title: "Core Backend".to_string(),
        },
        meta(user, 120),
    )
    .unwrap();
    assert_eq!(state.headings[&hid].title, "Core Backend");

    for (tid, title) in [(t1, "API"), (t2, "DB")] {
        apply_action(
            &mut state,
            DomainAction::CreateTask {
                task_id: tid,
                title: title.to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id: p1,
                    heading_id: Some(hid),
                }),
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
            meta(user, 130),
        )
        .unwrap();
    }

    // Move heading from p1 -> p2: both child tasks follow into p2 under hid.
    let before_move = state.clone();
    let move_eff = move_heading(&mut state, hid, p2, meta(user, 200)).unwrap();
    assert_eq!(state.headings[&hid].project_id, p2);
    for tid in [t1, t2] {
        assert_eq!(
            state.tasks[&tid].parent,
            Some(TaskParent::Project {
                project_id: p2,
                heading_id: Some(hid),
            })
        );
    }
    assert_undo_and_replay(&before_move, &state, &move_eff);

    // Archive heading.
    apply_action(
        &mut state,
        DomainAction::ArchiveHeading { heading_id: hid },
        meta(user, 300),
    )
    .unwrap();
    assert_eq!(
        state.headings[&hid].archived_at,
        Some(Timestamp::from_millis(300))
    );
}

#[test]
fn checklist_crud_toggle_check_uncheck_all_and_reorder() {
    let mut state = WorkspaceState::new();
    let user = UserId::new();
    let tid = TaskId::new();
    let c1 = ChecklistItemId::new();
    let c2 = ChecklistItemId::new();

    create_inbox_task(&mut state, tid, "Pack bags", user, 100);
    apply_action(
        &mut state,
        DomainAction::UpsertChecklistItem {
            item_id: c1,
            task_id: tid,
            text: "Passport".to_string(),
            completed: false,
        },
        meta(user, 110),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::UpsertChecklistItem {
            item_id: c2,
            task_id: tid,
            text: "Charger".to_string(),
            completed: false,
        },
        meta(user, 120),
    )
    .unwrap();

    // Toggle individual item.
    apply_action(
        &mut state,
        DomainAction::ToggleChecklistItem {
            item_id: c1,
            completed: true,
        },
        meta(user, 130),
    )
    .unwrap();
    assert!(state.checklist_items[&c1].completed);

    // Check all / uncheck all with undo verification.
    let before_check_all = state.clone();
    let eff = check_all_checklist_items(&mut state, tid, meta(user, 140)).unwrap();
    assert!(state.checklist_items[&c1].completed);
    assert!(state.checklist_items[&c2].completed);
    assert_undo_and_replay(&before_check_all, &state, &eff);

    uncheck_all_checklist_items(&mut state, tid, meta(user, 150)).unwrap();
    assert!(!state.checklist_items[&c1].completed);
    assert!(!state.checklist_items[&c2].completed);

    // Reorder checklist via DomainAction::ReorderItem.
    apply_action(
        &mut state,
        DomainAction::ReorderItem {
            context: OrderContext::Checklist(tid),
            item_id: Uuid::from(c2),
            position: OrderKey::new("a1").unwrap(),
        },
        meta(user, 160),
    )
    .unwrap();
    assert_eq!(
        state.order_entries[&(OrderContext::Checklist(tid), Uuid::from(c2))]
            .position
            .as_str(),
        "a1"
    );

    // Delete checklist item cleans up its order entry.
    apply_action(
        &mut state,
        DomainAction::DeleteChecklistItem { item_id: c2 },
        meta(user, 170),
    )
    .unwrap();
    assert!(!state.checklist_items.contains_key(&c2));
    assert!(
        !state
            .order_entries
            .contains_key(&(OrderContext::Checklist(tid), Uuid::from(c2)))
    );
}

#[test]
fn delete_tag_strips_associations_without_deleting_entities_and_reparents_children() {
    let mut state = WorkspaceState::new();
    let user = UserId::new();
    let root_tag = TagId::new();
    let mid_tag = TagId::new();
    let leaf_tag = TagId::new();
    let area_id = AreaId::new();
    let pid = ProjectId::new();
    let tid = TaskId::new();

    apply_action(
        &mut state,
        DomainAction::UpsertTag {
            tag_id: root_tag,
            name: "Context".to_string(),
            parent_id: None,
            shortcut_slot: Some(1),
        },
        meta(user, 100),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::UpsertTag {
            tag_id: mid_tag,
            name: "Office".to_string(),
            parent_id: Some(root_tag),
            shortcut_slot: Some(2),
        },
        meta(user, 110),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::UpsertTag {
            tag_id: leaf_tag,
            name: "Desk".to_string(),
            parent_id: Some(mid_tag),
            shortcut_slot: None,
        },
        meta(user, 120),
    )
    .unwrap();

    // Cycle detection rejects making root_tag a child of leaf_tag.
    let err = apply_action(
        &mut state,
        DomainAction::UpsertTag {
            tag_id: root_tag,
            name: "Context".to_string(),
            parent_id: Some(leaf_tag),
            shortcut_slot: Some(1),
        },
        meta(user, 125),
    );
    assert!(matches!(err, Err(DomainError::InvalidTransition(_))));

    apply_action(
        &mut state,
        DomainAction::CreateArea {
            area_id,
            name: "Work".to_string(),
            tag_ids: vec![mid_tag, root_tag],
        },
        meta(user, 130),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::CreateProject {
            project_id: pid,
            title: "Q4".to_string(),
            notes: String::new(),
            area_id: Some(area_id),
            planning: PlanningBucket::Active,
            deadline: None,
            tag_ids: vec![mid_tag],
        },
        meta(user, 140),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::CreateTask {
            task_id: tid,
            title: "Budget".to_string(),
            notes: String::new(),
            processing: ProcessingState::Processed,
            parent: Some(TaskParent::Project {
                project_id: pid,
                heading_id: None,
            }),
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![mid_tag, leaf_tag],
        },
        meta(user, 150),
    )
    .unwrap();

    // Deleting mid_tag strips it from Task, Project, Area without deleting any of them,
    // and reparents leaf_tag -> root_tag.
    let before = state.clone();
    let eff = delete_tag(&mut state, mid_tag, meta(user, 200)).unwrap();
    assert!(!state.tags.contains_key(&mid_tag));
    assert!(state.areas.contains_key(&area_id));
    assert!(state.projects.contains_key(&pid));
    assert!(state.tasks.contains_key(&tid));
    assert_eq!(state.areas[&area_id].tag_ids, vec![root_tag]);
    assert!(state.projects[&pid].tag_ids.is_empty());
    assert_eq!(state.tasks[&tid].tag_ids, vec![leaf_tag]);
    assert_eq!(state.tags[&leaf_tag].parent_id, Some(root_tag));
    assert_undo_and_replay(&before, &state, &eff);
}

#[test]
fn today_manual_order_is_independent_from_project_and_heading_order() {
    let mut state = WorkspaceState::new();
    let alice = UserId::new();
    let bob = UserId::new();
    let pid = ProjectId::new();
    let hid = HeadingId::new();
    let tid = TaskId::new();
    let today = CalendarDate::new(2026, 11, 27).unwrap();

    apply_action(
        &mut state,
        DomainAction::CreateProject {
            project_id: pid,
            title: "Shared Project".to_string(),
            notes: String::new(),
            area_id: None,
            planning: PlanningBucket::Active,
            deadline: None,
            tag_ids: vec![],
        },
        meta(alice, 100),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::CreateHeading {
            heading_id: hid,
            project_id: pid,
            title: "Sprint".to_string(),
        },
        meta(alice, 110),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::CreateTask {
            task_id: tid,
            title: "Design schema".to_string(),
            notes: String::new(),
            processing: ProcessingState::Processed,
            parent: Some(TaskParent::Project {
                project_id: pid,
                heading_id: Some(hid),
            }),
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
        meta(alice, 120),
    )
    .unwrap();

    // Order in Heading context.
    apply_action(
        &mut state,
        DomainAction::ReorderItem {
            context: OrderContext::Heading(hid),
            item_id: Uuid::from(tid),
            position: OrderKey::new("H1").unwrap(),
        },
        meta(alice, 130),
    )
    .unwrap();

    // Order in Alice's PersonalToday and Bob's PersonalToday independently.
    apply_action(
        &mut state,
        DomainAction::AssignPersonalPlan {
            user_id: alice,
            task_id: tid,
            planning: PlanningBucket::Scheduled(today),
            evening_intent: false,
            today_order: FieldPatch::Set(OrderKey::new("A1").unwrap()),
        },
        meta(alice, 140),
    )
    .unwrap();
    apply_action(
        &mut state,
        DomainAction::ReorderItem {
            context: OrderContext::PersonalToday(bob),
            item_id: Uuid::from(tid),
            position: OrderKey::new("B9").unwrap(),
        },
        meta(bob, 150),
    )
    .unwrap();

    // Reordering in Heading does NOT touch Alice's or Bob's Today order.
    apply_action(
        &mut state,
        DomainAction::ReorderItem {
            context: OrderContext::Heading(hid),
            item_id: Uuid::from(tid),
            position: OrderKey::new("H9").unwrap(),
        },
        meta(alice, 160),
    )
    .unwrap();

    // Reordering in Alice's Today does NOT touch Heading order or Bob's Today order.
    apply_action(
        &mut state,
        DomainAction::ReorderItem {
            context: OrderContext::PersonalToday(alice),
            item_id: Uuid::from(tid),
            position: OrderKey::new("A5").unwrap(),
        },
        meta(alice, 170),
    )
    .unwrap();

    assert_eq!(
        state.order_entries[&(OrderContext::Heading(hid), Uuid::from(tid))]
            .position
            .as_str(),
        "H9"
    );
    assert_eq!(
        state.user_task_plans[&(alice, tid)]
            .today_order
            .as_ref()
            .unwrap()
            .as_str(),
        "A5"
    );
    assert_eq!(
        state.user_task_plans[&(bob, tid)]
            .today_order
            .as_ref()
            .unwrap()
            .as_str(),
        "B9"
    );
}

#[test]
fn reminders_repeat_templates_external_refs_and_snapshot_roundtrip() {
    let mut state = WorkspaceState::new();
    let user = UserId::new();
    let tid = TaskId::new();
    let rid = ReminderId::new();
    let tmpl_id = RepeatTemplateId::new();
    let ext_id = ExternalRefId::new();
    let time = LocalWallTime::new(9, 30).unwrap();
    let tz = IanaTz::new("UTC").unwrap();

    create_inbox_task(&mut state, tid, "Check CI", user, 100);

    // Reminder lifecycle: Upsert -> Snooze -> Dismiss.
    apply_action(
        &mut state,
        DomainAction::UpsertReminder {
            reminder_id: rid,
            task_id: tid,
            time,
            timezone: tz,
        },
        meta(user, 200),
    )
    .unwrap();
    assert_eq!(state.reminders[&rid].state, ReminderState::Pending);

    apply_action(
        &mut state,
        DomainAction::SnoozeReminder {
            reminder_id: rid,
            until: Timestamp::from_millis(500),
        },
        meta(user, 250),
    )
    .unwrap();
    assert_eq!(
        state.reminders[&rid].state,
        ReminderState::Snoozed {
            until: Timestamp::from_millis(500)
        }
    );

    apply_action(
        &mut state,
        DomainAction::DismissReminder { reminder_id: rid },
        meta(user, 300),
    )
    .unwrap();
    assert_eq!(
        state.reminders[&rid].state,
        ReminderState::Dismissed {
            at: Timestamp::from_millis(300)
        }
    );

    // Repeat template lifecycle: Upsert -> Pause -> Resume -> Stop -> reject pause.
    apply_action(
        &mut state,
        DomainAction::UpsertRepeatTemplate {
            template_id: tmpl_id,
            target_kind: RepeatTargetKind::Task,
            title: "Weekly Review".to_string(),
            notes: "Clean inbox".to_string(),
            parent: None,
            mode: RepeatMode::FixedSchedule,
            cadence: RepeatCadence::Weekly {
                interval: 1,
                weekdays: vec![Weekday::Fri],
            },
            deadline_offset_days: Some(2),
            reminder_time: Some(time),
            end_date: None,
        },
        meta(user, 400),
    )
    .unwrap();
    assert!(!state.repeat_templates[&tmpl_id].paused);

    apply_action(
        &mut state,
        DomainAction::PauseRepeatTemplate {
            template_id: tmpl_id,
            paused: true,
        },
        meta(user, 410),
    )
    .unwrap();
    assert!(state.repeat_templates[&tmpl_id].paused);

    apply_action(
        &mut state,
        DomainAction::StopRepeatTemplate {
            template_id: tmpl_id,
        },
        meta(user, 420),
    )
    .unwrap();
    assert_eq!(
        state.repeat_templates[&tmpl_id].stopped_at,
        Some(Timestamp::from_millis(420))
    );
    assert!(!state.repeat_templates[&tmpl_id].paused);

    let err = apply_action(
        &mut state,
        DomainAction::PauseRepeatTemplate {
            template_id: tmpl_id,
            paused: false,
        },
        meta(user, 430),
    );
    assert!(matches!(err, Err(DomainError::InvalidTransition(_))));

    // External reference upsert.
    apply_action(
        &mut state,
        DomainAction::UpsertExternalRef {
            external_ref_id: ext_id,
            task_id: tid,
            provider: "github".to_string(),
            external_id: "munim/OpenDing#7".to_string(),
            external_url: "https://github.com/munim/OpenDing/issues/7".to_string(),
            remote_status: Some("open".to_string()),
            sync_mode: ExternalSyncMode::TwoWayComplete,
        },
        meta(user, 500),
    )
    .unwrap();
    assert_eq!(state.external_refs[&ext_id].provider, "github");

    // Snapshot roundtrip preserves all tables.
    let snapshot = state.to_snapshot();
    let hydrated = WorkspaceState::from_snapshot(snapshot.clone());
    assert_eq!(hydrated.to_snapshot(), snapshot);
}

#[test]
fn rescheduling_project_and_task_to_future_date_clears_evening_intent() {
    let mut state = WorkspaceState::new();
    let user = UserId::new();
    let pid = ProjectId::new();
    let tid = TaskId::new();
    let today = CalendarDate::new(2026, 11, 27).unwrap();
    let tomorrow = today.add_days(1).unwrap();
    let ctx_today = ActionContext {
        capabilities: ActorCapabilities::default(),
        today: Some(today),
    };

    // Create project scheduled on today and enable evening_intent.
    apply_action(
        &mut state,
        DomainAction::CreateProject {
            project_id: pid,
            title: "Evening project".to_string(),
            notes: String::new(),
            area_id: None,
            planning: PlanningBucket::Scheduled(today),
            deadline: None,
            tag_ids: vec![],
        },
        meta(user, 100),
    )
    .unwrap();
    apply_action_with_context(
        &mut state,
        DomainAction::UpdateProject {
            project_id: pid,
            title: None,
            notes: None,
            area_id: FieldPatch::Unchanged,
            planning: None,
            deadline: FieldPatch::Unchanged,
            evening_intent: Some(true),
        },
        meta(user, 110),
        ctx_today,
    )
    .unwrap();
    assert!(state.projects[&pid].evening_intent);

    // Updating title/notes or re-setting the same Scheduled(today) preserves evening_intent.
    apply_action_with_context(
        &mut state,
        DomainAction::UpdateProject {
            project_id: pid,
            title: Some("Evening project v2".to_string()),
            notes: None,
            area_id: FieldPatch::Unchanged,
            planning: Some(PlanningBucket::Scheduled(today)),
            deadline: FieldPatch::Unchanged,
            evening_intent: None,
        },
        meta(user, 115),
        ctx_today,
    )
    .unwrap();
    assert!(state.projects[&pid].evening_intent);

    // Rescheduling from Scheduled(today) -> Scheduled(tomorrow) with evening_intent: None clears it.
    let before_reschedule = state.clone();
    let eff = apply_action_with_context(
        &mut state,
        DomainAction::UpdateProject {
            project_id: pid,
            title: None,
            notes: None,
            area_id: FieldPatch::Unchanged,
            planning: Some(PlanningBucket::Scheduled(tomorrow)),
            deadline: FieldPatch::Unchanged,
            evening_intent: None,
        },
        meta(user, 120),
        ctx_today,
    )
    .unwrap();
    assert_eq!(
        state.projects[&pid].planning,
        PlanningBucket::Scheduled(tomorrow)
    );
    assert!(!state.projects[&pid].evening_intent);
    assert_undo_and_replay(&before_reschedule, &state, &eff);

    // Also clears even when ctx.today is None because the scheduled date changed.
    apply_action(
        &mut state,
        DomainAction::UpdateProject {
            project_id: pid,
            title: None,
            notes: None,
            area_id: FieldPatch::Unchanged,
            planning: Some(PlanningBucket::Scheduled(today)),
            deadline: FieldPatch::Unchanged,
            evening_intent: Some(true),
        },
        meta(user, 125),
    )
    .unwrap();
    assert!(state.projects[&pid].evening_intent);
    apply_action(
        &mut state,
        DomainAction::UpdateProject {
            project_id: pid,
            title: None,
            notes: None,
            area_id: FieldPatch::Unchanged,
            planning: Some(PlanningBucket::Scheduled(tomorrow)),
            deadline: FieldPatch::Unchanged,
            evening_intent: None,
        },
        meta(user, 130),
    )
    .unwrap();
    assert!(!state.projects[&pid].evening_intent);

    // Task rescheduling from Scheduled(today) w/ evening_intent = true -> Scheduled(tomorrow)
    // rejects evening_intent = true when ctx.today is set, and clears evening_intent when false.
    create_inbox_task(&mut state, tid, "Evening task", user, 200);
    apply_action_with_context(
        &mut state,
        DomainAction::AssignPersonalPlan {
            user_id: user,
            task_id: tid,
            planning: PlanningBucket::Scheduled(today),
            evening_intent: true,
            today_order: FieldPatch::Unchanged,
        },
        meta(user, 210),
        ctx_today,
    )
    .unwrap();
    assert!(state.user_task_plans[&(user, tid)].evening_intent);

    let err = apply_action_with_context(
        &mut state,
        DomainAction::AssignPersonalPlan {
            user_id: user,
            task_id: tid,
            planning: PlanningBucket::Scheduled(tomorrow),
            evening_intent: true,
            today_order: FieldPatch::Unchanged,
        },
        meta(user, 220),
        ctx_today,
    );
    assert!(matches!(err, Err(DomainError::InvalidTransition(_))));

    apply_action_with_context(
        &mut state,
        DomainAction::AssignPersonalPlan {
            user_id: user,
            task_id: tid,
            planning: PlanningBucket::Scheduled(tomorrow),
            evening_intent: false,
            today_order: FieldPatch::Unchanged,
        },
        meta(user, 230),
        ctx_today,
    )
    .unwrap();
    assert_eq!(
        state.user_task_plans[&(user, tid)].planning,
        PlanningBucket::Scheduled(tomorrow)
    );
    assert!(!state.user_task_plans[&(user, tid)].evening_intent);
}
