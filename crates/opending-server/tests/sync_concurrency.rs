mod common;

use common::{TestServer, WS_TIMEOUT, make_op};
use opending_core::sync::{
    CONFLICT_END_MARKER, CONFLICT_SEPARATOR_MARKER, CONFLICT_START_MARKER, SyncApplyContext,
    SyncState, apply_remote_op,
};
use opending_core::wire::{OpEnvelope, PushOpStatus};
use opending_core::{
    ActorCapabilities, AreaId, CalendarDate, ChecklistItemId, DomainAction, FieldPatch, HeadingId,
    OrderContext, OrderKey, PlanningBucket, ProcessingState, ProjectId, PurgeTarget, ShareRole,
    Snapshot, TaskId, TaskParent, Timestamp, WorkspaceState,
};
use opending_server::realtime::LiveDeltaEvent;
use opending_server::sharing::{CreateInviteInput, ResourceType, project_scope_key};
use reqwest::StatusCode;
use serde_json::Value;

fn client_apply_ctx() -> SyncApplyContext {
    SyncApplyContext {
        capabilities: ActorCapabilities {
            allow_permanent_purge: true,
        },
        today: None,
        forbid_hard_delete: false,
        now_ms: None,
    }
}

fn canonical_workspace_json(ws: &WorkspaceState) -> Value {
    let mut snap: Snapshot = ws.to_snapshot();
    snap.tasks.sort_by_key(|t| t.id);
    snap.projects.sort_by_key(|p| p.id);
    snap.areas.sort_by_key(|a| a.id);
    snap.headings.sort_by_key(|h| h.id);
    snap.checklist_items.sort_by_key(|c| c.id);
    snap.tags.sort_by_key(|t| t.id);
    snap.reminders.sort_by_key(|r| r.id);
    snap.repeat_templates.sort_by_key(|r| r.id);
    snap.user_task_plans.sort_by_key(|p| (p.user_id, p.task_id));
    snap.order_entries
        .sort_by(|a, b| a.context.cmp(&b.context).then(a.item_id.cmp(&b.item_id)));
    snap.external_refs.sort_by_key(|e| e.id);
    snap.share_grants.sort_by_key(|g| g.user_id);
    serde_json::to_value(snap).expect("serialize canonical snapshot")
}

async fn pull_all_since(
    server: &TestServer,
    bearer: &str,
    mut since: u64,
    page_limit: u32,
) -> (Vec<opending_core::wire::ServerOpRecord>, u64) {
    let mut all = Vec::new();
    loop {
        let resp = server.pull(bearer, since, page_limit).await;
        all.extend(resp.ops);
        since = resp.next_seq;
        if !resp.has_more {
            return (all, since);
        }
    }
}

#[tokio::test]
async fn scenario_1_fifty_plus_fifty_offline_ops_convergence() {
    let server = TestServer::start().await;
    let alice = server.register_user("alice").await;
    let bob = server.register_user("bob").await;

    let project_id = ProjectId::new();
    let task_scalar = TaskId::new();
    let task_notes_clean = TaskId::new();
    let task_notes_conflict = TaskId::new();
    let task_checklist = TaskId::new();
    let task_order_a = TaskId::new();
    let task_order_b = TaskId::new();
    let base_cl_1 = ChecklistItemId::new();
    let base_cl_2 = ChecklistItemId::new();

    let base_clean_note =
        "Line 1: Intro\nLine 2: Context\nLine 3: Scope\nLine 4: Risks\nLine 5: Next steps";
    let base_conflict_note = "Header\nShared Target Line\nFooter";

    let base_ts = 1_750_000_000_000_i64;
    let seed_ops = vec![
        make_op(
            alice.id,
            base_ts,
            1,
            DomainAction::CreateProject {
                project_id,
                title: "Shared Launch".to_string(),
                notes: "Project notes".to_string(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: vec![],
            },
        ),
        make_op(
            alice.id,
            base_ts + 1,
            2,
            DomainAction::CreateTask {
                task_id: task_scalar,
                title: "Scalar target".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: None,
                }),
                deadline: None,
                effort_minutes: Some(15),
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_op(
            alice.id,
            base_ts + 2,
            3,
            DomainAction::CreateTask {
                task_id: task_notes_clean,
                title: "Clean merge notes".to_string(),
                notes: base_clean_note.to_string(),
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
        ),
        make_op(
            alice.id,
            base_ts + 3,
            4,
            DomainAction::CreateTask {
                task_id: task_notes_conflict,
                title: "Conflict merge notes".to_string(),
                notes: base_conflict_note.to_string(),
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
        ),
        make_op(
            alice.id,
            base_ts + 4,
            5,
            DomainAction::CreateTask {
                task_id: task_checklist,
                title: "Checklist hub".to_string(),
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
        ),
        make_op(
            alice.id,
            base_ts + 5,
            6,
            DomainAction::UpsertChecklistItem {
                item_id: base_cl_1,
                task_id: task_checklist,
                text: "Initial step 1".to_string(),
                completed: false,
            },
        ),
        make_op(
            alice.id,
            base_ts + 6,
            7,
            DomainAction::UpsertChecklistItem {
                item_id: base_cl_2,
                task_id: task_checklist,
                text: "Initial step 2".to_string(),
                completed: false,
            },
        ),
        make_op(
            alice.id,
            base_ts + 7,
            8,
            DomainAction::CreateTask {
                task_id: task_order_a,
                title: "Order Anchor A".to_string(),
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
        ),
        make_op(
            alice.id,
            base_ts + 8,
            9,
            DomainAction::CreateTask {
                task_id: task_order_b,
                title: "Order Anchor B".to_string(),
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
        ),
        make_op(
            alice.id,
            base_ts + 9,
            10,
            DomainAction::ReorderItem {
                context: OrderContext::Project(project_id),
                item_id: task_order_a.as_uuid(),
                position: OrderKey::new("a").unwrap(),
            },
        ),
        make_op(
            alice.id,
            base_ts + 10,
            11,
            DomainAction::ReorderItem {
                context: OrderContext::Project(project_id),
                item_id: task_order_b.as_uuid(),
                position: OrderKey::new("z").unwrap(),
            },
        ),
    ];
    let seed_push = server.push(&alice.pat, "alice-dev", seed_ops).await;
    assert!(seed_push.rejected.is_empty());

    // Invite Bob as Editor via token invite and have Bob accept.
    let (invite_status, invite_body) = server
        .create_invite(
            &alice.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Editor,
                email: None,
                username: None,
                max_uses: Some(1),
                expires_in_secs: Some(3600),
                expires_at: None,
            },
        )
        .await;
    assert_eq!(invite_status, StatusCode::CREATED);
    let invite_token = invite_body["token"]
        .as_str()
        .expect("token invite plaintext");
    let (accept_status, _) = server.accept_invite(&bob.pat, invite_token).await;
    assert_eq!(accept_status, StatusCode::OK);

    // Both Alice and Bob bootstrap from the identical shared snapshot before going offline.
    let alice_snap = server.snapshot(&alice.pat).await;
    let bob_snap = server.snapshot(&bob.pat).await;
    assert_eq!(alice_snap.latest_seq, bob_snap.latest_seq);
    let base_seq = alice_snap.latest_seq;

    let mut alice_state =
        SyncState::from_workspace(WorkspaceState::from_snapshot(alice_snap.to_core_snapshot()));
    let mut bob_state =
        SyncState::from_workspace(WorkspaceState::from_snapshot(bob_snap.to_core_snapshot()));

    // =========================================================================
    // Build 50 offline ops for Alice and 50 offline ops for Bob
    // =========================================================================
    let mut alice_ops: Vec<OpEnvelope> = Vec::with_capacity(50);
    let mut bob_ops: Vec<OpEnvelope> = Vec::with_capacity(50);
    let mut a_seq = 100_u64;
    let mut b_seq = 100_u64;
    let offline_ts = base_ts + 10_000;

    // 1) 10 scalar edits each (title, deadline, effort) with interleaved timestamps.
    for i in 0..10_i64 {
        a_seq += 1;
        let action = match i % 3 {
            0 => DomainAction::UpdateTaskContent {
                task_id: task_scalar,
                title: Some(format!("Alice title revision {i}")),
                notes: None,
                assignee_id: FieldPatch::Unchanged,
                source_url: FieldPatch::Unchanged,
            },
            1 => DomainAction::AssignDeadline {
                task_id: task_scalar,
                deadline: Some(CalendarDate::new(2026, 12, (1 + i) as u8).unwrap()),
            },
            _ => DomainAction::SetEffort {
                task_id: task_scalar,
                effort_minutes: Some((20 + i * 5) as u16),
            },
        };
        alice_ops.push(make_op(alice.id, offline_ts + i * 20, a_seq, action));

        b_seq += 1;
        let b_action = match i % 3 {
            0 => DomainAction::UpdateTaskContent {
                task_id: task_scalar,
                title: Some(format!("Bob title revision {i}")),
                notes: None,
                assignee_id: FieldPatch::Unchanged,
                source_url: FieldPatch::Unchanged,
            },
            1 => DomainAction::AssignDeadline {
                task_id: task_scalar,
                deadline: Some(CalendarDate::new(2026, 12, (12 + i) as u8).unwrap()),
            },
            _ => DomainAction::SetEffort {
                task_id: task_scalar,
                effort_minutes: Some((30 + i * 5) as u16),
            },
        };
        bob_ops.push(make_op(bob.id, offline_ts + i * 20 + 10, b_seq, b_action));
    }

    // 2) 12 checklist CRUD ops each (creates, updates, toggles, deletes).
    let mut alice_cl_ids = Vec::new();
    let mut bob_cl_ids = Vec::new();
    for i in 0..6_i64 {
        let a_item = ChecklistItemId::new();
        alice_cl_ids.push(a_item);
        a_seq += 1;
        alice_ops.push(make_op(
            alice.id,
            offline_ts + 500 + i * 10,
            a_seq,
            DomainAction::UpsertChecklistItem {
                item_id: a_item,
                task_id: task_checklist,
                text: format!("Alice step {i}"),
                completed: false,
            },
        ));
        a_seq += 1;
        alice_ops.push(make_op(
            alice.id,
            offline_ts + 600 + i * 10,
            a_seq,
            if i == 5 {
                DomainAction::DeleteChecklistItem { item_id: a_item }
            } else {
                DomainAction::ToggleChecklistItem {
                    item_id: a_item,
                    completed: i % 2 == 0,
                }
            },
        ));

        let b_item = ChecklistItemId::new();
        bob_cl_ids.push(b_item);
        b_seq += 1;
        bob_ops.push(make_op(
            bob.id,
            offline_ts + 505 + i * 10,
            b_seq,
            DomainAction::UpsertChecklistItem {
                item_id: b_item,
                task_id: task_checklist,
                text: format!("Bob step {i}"),
                completed: false,
            },
        ));
        b_seq += 1;
        bob_ops.push(make_op(
            bob.id,
            offline_ts + 605 + i * 10,
            b_seq,
            if i == 5 {
                DomainAction::DeleteChecklistItem { item_id: b_item }
            } else {
                DomainAction::ToggleChecklistItem {
                    item_id: b_item,
                    completed: i % 2 == 1,
                }
            },
        ));
    }

    // Also mutate shared initial checklist items (2 ops each -> 24 total so far).
    a_seq += 1;
    alice_ops.push(make_op(
        alice.id,
        offline_ts + 700,
        a_seq,
        DomainAction::ToggleChecklistItem {
            item_id: base_cl_1,
            completed: true,
        },
    ));
    a_seq += 1;
    alice_ops.push(make_op(
        alice.id,
        offline_ts + 701,
        a_seq,
        DomainAction::UpsertChecklistItem {
            item_id: base_cl_2,
            task_id: task_checklist,
            text: "Initial step 2 (Alice edit)".to_string(),
            completed: false,
        },
    ));
    b_seq += 1;
    bob_ops.push(make_op(
        bob.id,
        offline_ts + 702,
        b_seq,
        DomainAction::ToggleChecklistItem {
            item_id: base_cl_1,
            completed: false,
        },
    ));
    b_seq += 1;
    bob_ops.push(make_op(
        bob.id,
        offline_ts + 703,
        b_seq,
        DomainAction::ToggleChecklistItem {
            item_id: base_cl_2,
            completed: true,
        },
    ));

    // 3) 24 ops each: 12 new tasks + 12 fractional OrderKey inserts between "a" and "z" (48 total so far).
    let mut a_prev_key = OrderKey::new("a").unwrap();
    let mut b_prev_key = OrderKey::new("a").unwrap();
    let upper_key = OrderKey::new("z").unwrap();
    for i in 0..12_i64 {
        let a_tid = TaskId::new();
        let a_key = OrderKey::between(Some(&a_prev_key), Some(&upper_key), 1000 + i as u64);
        a_prev_key = a_key.clone();
        a_seq += 1;
        alice_ops.push(make_op(
            alice.id,
            offline_ts + 1_000 + i * 20,
            a_seq,
            DomainAction::CreateTask {
                task_id: a_tid,
                title: format!("Alice offline task {i}"),
                notes: format!("Alice task note {i}"),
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
        ));
        a_seq += 1;
        alice_ops.push(make_op(
            alice.id,
            offline_ts + 1_001 + i * 20,
            a_seq,
            DomainAction::ReorderItem {
                context: OrderContext::Project(project_id),
                item_id: a_tid.as_uuid(),
                position: a_key,
            },
        ));

        let b_tid = TaskId::new();
        let b_key = OrderKey::between(Some(&b_prev_key), Some(&upper_key), 2000 + i as u64);
        b_prev_key = b_key.clone();
        b_seq += 1;
        bob_ops.push(make_op(
            bob.id,
            offline_ts + 1_005 + i * 20,
            b_seq,
            DomainAction::CreateTask {
                task_id: b_tid,
                title: format!("Bob offline task {i}"),
                notes: format!("Bob task note {i}"),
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
        ));
        b_seq += 1;
        bob_ops.push(make_op(
            bob.id,
            offline_ts + 1_006 + i * 20,
            b_seq,
            DomainAction::ReorderItem {
                context: OrderContext::Project(project_id),
                item_id: b_tid.as_uuid(),
                position: b_key,
            },
        ));
    }

    // 4) 2 Markdown note edits each: one non-overlapping, one overlapping (50 ops each!).
    let alice_clean_note = "Line 1: Intro (Alice offline update)\nLine 2: Context\nLine 3: Scope\nLine 4: Risks\nLine 5: Next steps";
    let bob_clean_note = "Line 1: Intro\nLine 2: Context\nLine 3: Scope\nLine 4: Risks\nLine 5: Next steps (Bob offline update)";

    let alice_conflict_note = "Header\nShared Target Line — Alice critical details\nFooter";
    let bob_conflict_note = "Header\nShared Target Line — Bob critical details\nFooter";

    a_seq += 1;
    alice_ops.push(make_op(
        alice.id,
        offline_ts + 2_000,
        a_seq,
        DomainAction::UpdateTaskContent {
            task_id: task_notes_clean,
            title: None,
            notes: Some(alice_clean_note.to_string()),
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    ));
    a_seq += 1;
    alice_ops.push(make_op(
        alice.id,
        offline_ts + 2_001,
        a_seq,
        DomainAction::UpdateTaskContent {
            task_id: task_notes_conflict,
            title: None,
            notes: Some(alice_conflict_note.to_string()),
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    ));

    b_seq += 1;
    bob_ops.push(make_op(
        bob.id,
        offline_ts + 2_002,
        b_seq,
        DomainAction::UpdateTaskContent {
            task_id: task_notes_clean,
            title: None,
            notes: Some(bob_clean_note.to_string()),
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    ));
    b_seq += 1;
    bob_ops.push(make_op(
        bob.id,
        offline_ts + 2_003,
        b_seq,
        DomainAction::UpdateTaskContent {
            task_id: task_notes_conflict,
            title: None,
            notes: Some(bob_conflict_note.to_string()),
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    ));

    assert_eq!(
        alice_ops.len(),
        50,
        "Alice must generate exactly 50 offline ops"
    );
    assert_eq!(
        bob_ops.len(),
        50,
        "Bob must generate exactly 50 offline ops"
    );

    // Apply each client's own 50 ops locally while offline.
    for op in &alice_ops {
        let res = apply_remote_op(&mut alice_state, op, client_apply_ctx());
        assert_eq!(
            res.status,
            PushOpStatus::Applied,
            "alice local apply: {res:?}"
        );
    }
    for op in &bob_ops {
        let res = apply_remote_op(&mut bob_state, op, client_apply_ctx());
        assert_eq!(
            res.status,
            PushOpStatus::Applied,
            "bob local apply: {res:?}"
        );
    }

    // Reconnect and push in arbitrary interleaved batches (Bob first, then Alice, interleaved).
    let chunks_bob = [
        bob_ops[0..17].to_vec(),
        bob_ops[17..35].to_vec(),
        bob_ops[35..50].to_vec(),
    ];
    let chunks_alice = [
        alice_ops[0..13].to_vec(),
        alice_ops[13..31].to_vec(),
        alice_ops[31..50].to_vec(),
    ];

    for (b_chunk, a_chunk) in chunks_bob.into_iter().zip(chunks_alice.into_iter()) {
        let rb = server.push(&bob.pat, "bob-dev", b_chunk).await;
        assert!(
            rb.rejected.is_empty(),
            "Bob push rejections: {:?}",
            rb.rejected
        );
        let ra = server.push(&alice.pat, "alice-dev", a_chunk).await;
        assert!(
            ra.rejected.is_empty(),
            "Alice push rejections: {:?}",
            ra.rejected
        );
    }

    // Both clients pull paginated deltas since `base_seq` and reconcile.
    let (alice_pulled, alice_cursor) = pull_all_since(&server, &alice.pat, base_seq, 23).await;
    let (bob_pulled, bob_cursor) = pull_all_since(&server, &bob.pat, base_seq, 19).await;
    assert_eq!(alice_cursor, bob_cursor);
    assert_eq!(alice_pulled.len(), 100);
    assert_eq!(bob_pulled.len(), 100);

    for rec in &alice_pulled {
        let res = apply_remote_op(&mut alice_state, &rec.envelope, client_apply_ctx());
        assert_ne!(
            res.status,
            PushOpStatus::Rejected,
            "alice reconcile rejected: {res:?}"
        );
    }
    for rec in &bob_pulled {
        let res = apply_remote_op(&mut bob_state, &rec.envelope, client_apply_ctx());
        assert_ne!(
            res.status,
            PushOpStatus::Rejected,
            "bob reconcile rejected: {res:?}"
        );
    }

    // 1. Assert byte-identical converged state across Alice and Bob!
    let alice_json = canonical_workspace_json(&alice_state.workspace);
    let bob_json = canonical_workspace_json(&bob_state.workspace);
    assert_eq!(
        alice_json, bob_json,
        "Alice and Bob must converge to byte-identical workspace state"
    );

    // 2. Assert server's materialized /snapshot ALSO converges identically!
    let server_snap = server.snapshot(&alice.pat).await;
    let server_ws = WorkspaceState::from_snapshot(server_snap.to_core_snapshot());
    assert_eq!(
        canonical_workspace_json(&server_ws),
        alice_json,
        "Server materialized snapshot must match converged clients byte-for-byte"
    );

    // 3. Assert ZERO lost note text for both non-overlapping and overlapping Markdown edits!
    let clean_notes = &alice_state.workspace.tasks[&task_notes_clean].notes;
    assert!(
        clean_notes.contains("Alice offline update") && clean_notes.contains("Bob offline update"),
        "non-overlapping note merge must preserve both edits, got:\n{clean_notes}"
    );
    assert!(
        !clean_notes.contains(CONFLICT_START_MARKER),
        "non-overlapping note merge should be conflict-free, got:\n{clean_notes}"
    );

    let conflict_notes = &alice_state.workspace.tasks[&task_notes_conflict].notes;
    assert!(
        conflict_notes.contains("Alice critical details")
            && conflict_notes.contains("Bob critical details"),
        "overlapping note merge must preserve BOTH authors' text with zero data loss, got:\n{conflict_notes}"
    );
    assert!(
        conflict_notes.contains(CONFLICT_START_MARKER)
            && conflict_notes.contains(CONFLICT_SEPARATOR_MARKER)
            && conflict_notes.contains(CONFLICT_END_MARKER),
        "overlapping note merge must emit deterministic conflict markers, got:\n{conflict_notes}"
    );
    assert_eq!(
        server_ws.tasks[&task_notes_clean].notes, *clean_notes,
        "server snapshot clean merged notes must match clients"
    );
    assert_eq!(
        server_ws.tasks[&task_notes_conflict].notes, *conflict_notes,
        "server snapshot conflict merged notes must match clients"
    );
}

#[tokio::test]
async fn scenario_2_network_chaos_retries_oob_partial_reject_and_410_gone() {
    let server = TestServer::start().await;
    let alice = server.register_user("alice").await;
    let bob = server.register_user("bob").await;

    let project_id = ProjectId::new();
    let shared_task = TaskId::new();
    let ts = 1_750_010_000_000_i64;

    let create_batch = vec![
        make_op(
            alice.id,
            ts,
            1,
            DomainAction::CreateProject {
                project_id,
                title: "Chaos Project".to_string(),
                notes: String::new(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: vec![],
            },
        ),
        make_op(
            alice.id,
            ts + 1,
            2,
            DomainAction::CreateTask {
                task_id: shared_task,
                title: "Initial Chaos Title".to_string(),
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
        ),
    ];

    // 1) Duplicate /sync/push retries (op_id replay).
    let first_push = server
        .push(&alice.pat, "alice-dev", create_batch.clone())
        .await;
    assert_eq!(first_push.accepted_op_ids.len(), 2);
    assert!(first_push.duplicate_op_ids.is_empty());
    let seq_after_first = first_push.latest_seq;

    let retry_push = server.push(&alice.pat, "alice-dev", create_batch).await;
    assert!(retry_push.accepted_op_ids.is_empty());
    assert_eq!(retry_push.duplicate_op_ids.len(), 2);
    assert_eq!(retry_push.latest_seq, seq_after_first);
    assert!(
        retry_push
            .acks
            .iter()
            .all(|ack| ack.status == PushOpStatus::Duplicate)
    );

    // 2) Out-of-order op delivery (newer timestamp pushed before older timestamp -> newer LWW wins).
    let newer_edit = make_op(
        alice.id,
        ts + 5_000,
        3,
        DomainAction::UpdateTaskContent {
            task_id: shared_task,
            title: Some("Newer LWW Winner".to_string()),
            notes: None,
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );
    let stale_edit = make_op(
        alice.id,
        ts + 1_000,
        4,
        DomainAction::UpdateTaskContent {
            task_id: shared_task,
            title: Some("Stale Delayed Edit".to_string()),
            notes: None,
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );
    let ooo_push = server
        .push(&alice.pat, "alice-dev", vec![newer_edit, stale_edit])
        .await;
    assert_eq!(ooo_push.accepted_op_ids.len(), 2);
    assert!(ooo_push.rejected.is_empty());
    let snap_after_ooo = server.snapshot(&alice.pat).await;
    let task_after_ooo = snap_after_ooo
        .entities
        .tasks
        .iter()
        .find(|t| t.id == shared_task)
        .expect("shared task exists");
    assert_eq!(task_after_ooo.title, "Newer LWW Winner");

    // Share Project with Bob as Viewer.
    let (inv_status, _) = server
        .create_invite(
            &alice.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Viewer,
                email: Some(bob.email.clone()),
                username: None,
                max_uses: None,
                expires_in_secs: None,
                expires_at: None,
            },
        )
        .await;
    assert_eq!(inv_status, StatusCode::CREATED);

    let bob_cursor_before_batch = server.snapshot(&bob.pat).await.latest_seq;

    // 3) Mid-batch partial rejection + reconnect resume.
    let bob_personal_task = TaskId::new();
    let op_ok_1 = make_op(
        bob.id,
        ts + 6_000,
        1,
        DomainAction::CreateTask {
            task_id: bob_personal_task,
            title: "Bob inbox capture".to_string(),
            notes: String::new(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
    );
    let op_forbidden_2 = make_op(
        bob.id,
        ts + 6_001,
        2,
        DomainAction::UpdateTaskContent {
            task_id: shared_task,
            title: Some("Viewer hijack attempt".to_string()),
            notes: None,
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );
    let op_ok_3 = make_op(
        bob.id,
        ts + 6_002,
        3,
        DomainAction::AssignPersonalPlan {
            user_id: bob.id,
            task_id: shared_task,
            planning: PlanningBucket::Scheduled(CalendarDate::new(2026, 11, 28).unwrap()),
            evening_intent: false,
            today_order: FieldPatch::Set(OrderKey::new("m").unwrap()),
        },
    );

    let partial = server
        .push(
            &bob.pat,
            "bob-dev",
            vec![op_ok_1.clone(), op_forbidden_2.clone(), op_ok_3.clone()],
        )
        .await;
    assert_eq!(
        partial.accepted_op_ids,
        vec![op_ok_1.op_id, op_ok_3.op_id],
        "valid ops before and after rejected op must still commit"
    );
    assert_eq!(partial.rejected.len(), 1);
    assert_eq!(partial.rejected[0].op_id, op_forbidden_2.op_id);
    assert_eq!(partial.rejected[0].code, "permission_denied");

    // Reconnect resume via /sync/pull sees ONLY the 2 accepted ops (never the rejected op).
    let bob_resumed = server.pull(&bob.pat, bob_cursor_before_batch, 50).await;
    let pulled_ids: Vec<_> = bob_resumed.ops.iter().map(|r| r.envelope.op_id).collect();
    assert!(pulled_ids.contains(&op_ok_1.op_id));
    assert!(pulled_ids.contains(&op_ok_3.op_id));
    assert!(!pulled_ids.contains(&op_forbidden_2.op_id));

    // 4) 410 Gone compaction watermark recovery via /snapshot preserving unpushed local ops.
    let stale_bob_cursor = bob_resumed.next_seq;

    let alice_compacted_task = TaskId::new();
    let alice_advance = server
        .push(
            &alice.pat,
            "alice-dev",
            vec![make_op(
                alice.id,
                ts + 9_000,
                5,
                DomainAction::CreateTask {
                    task_id: alice_compacted_task,
                    title: "Created before compaction".to_string(),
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
            )],
        )
        .await;
    let compaction_seq = alice_advance.latest_seq as i64;
    server
        .repo
        .set_compaction_watermark(
            &project_scope_key(project_id),
            compaction_seq,
            Timestamp::from_millis(ts + 9_500),
        )
        .await
        .expect("set project compaction watermark");

    // Bob has an unpushed local outbox op while offline.
    let bob_unpushed_task = TaskId::new();
    let bob_unpushed_op = make_op(
        bob.id,
        ts + 9_600,
        4,
        DomainAction::CreateTask {
            task_id: bob_unpushed_task,
            title: "Bob unpushed offline task".to_string(),
            notes: String::new(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
    );

    // Pulling with stale cursor returns 410 Gone with watermark metadata.
    let (gone_status, gone_body) = server.pull_raw(&bob.pat, stale_bob_cursor, 50).await;
    assert_eq!(gone_status, StatusCode::GONE);
    assert_eq!(gone_body["code"], "resync_required");
    assert_eq!(
        gone_body["details"]["compaction_watermark"].as_u64(),
        Some(compaction_seq as u64)
    );

    // Recover via /snapshot, then flush preserved unpushed op.
    let recovered_snap = server.snapshot(&bob.pat).await;
    assert!(
        recovered_snap
            .entities
            .tasks
            .iter()
            .any(|t| t.id == alice_compacted_task),
        "snapshot recovery must include Alice's compacted task"
    );
    assert!(recovered_snap.latest_seq >= compaction_seq as u64);

    let flush_unpushed = server
        .push(&bob.pat, "bob-dev", vec![bob_unpushed_op.clone()])
        .await;
    assert_eq!(flush_unpushed.accepted_op_ids, vec![bob_unpushed_op.op_id]);

    // Subsequent pull from the recovered cursor works cleanly without 410 and includes Bob's flushed op.
    let post_recovery_pull = server.pull(&bob.pat, recovered_snap.latest_seq, 50).await;
    assert!(
        post_recovery_pull
            .ops
            .iter()
            .any(|r| r.envelope.op_id == bob_unpushed_op.op_id)
    );
    let final_bob_snap = server.snapshot(&bob.pat).await;
    assert!(
        final_bob_snap
            .entities
            .tasks
            .iter()
            .any(|t| t.id == alice_compacted_task)
    );
    assert!(
        final_bob_snap
            .entities
            .tasks
            .iter()
            .any(|t| t.id == bob_unpushed_task)
    );
}

#[tokio::test]
async fn scenario_3_personal_today_overlay_isolation() {
    let server = TestServer::start().await;
    let alice = server.register_user("alice").await;
    let bob = server.register_user("bob").await;

    let project_id = ProjectId::new();
    let shared_task = TaskId::new();
    let ts = 1_750_020_000_000_i64;

    let seed = server
        .push(
            &alice.pat,
            "alice-dev",
            vec![
                make_op(
                    alice.id,
                    ts,
                    1,
                    DomainAction::CreateProject {
                        project_id,
                        title: "Overlay Isolation Project".to_string(),
                        notes: String::new(),
                        area_id: None,
                        planning: PlanningBucket::Active,
                        deadline: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 1,
                    2,
                    DomainAction::CreateTask {
                        task_id: shared_task,
                        title: "Shared Task X".to_string(),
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
                ),
            ],
        )
        .await;
    assert!(seed.rejected.is_empty());

    let (inv_status, _) = server
        .create_invite(
            &alice.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Editor,
                email: Some(bob.email.clone()),
                username: None,
                max_uses: None,
                expires_in_secs: None,
                expires_at: None,
            },
        )
        .await;
    assert_eq!(inv_status, StatusCode::CREATED);

    let mut alice_ws = server.connect_ws_bearer(&alice.pat).await;
    let mut bob_ws = server.connect_ws_bearer(&bob.pat).await;

    let today = CalendarDate::new(2026, 11, 28).unwrap();
    let next_friday = CalendarDate::new(2026, 12, 4).unwrap();
    let alice_today_key = OrderKey::new("b").unwrap();
    let bob_today_key = OrderKey::new("y").unwrap();

    // Alice schedules Task X for Today + This Evening + custom Today order.
    let alice_plan_push = server
        .push(
            &alice.pat,
            "alice-dev",
            vec![
                make_op(
                    alice.id,
                    ts + 100,
                    3,
                    DomainAction::AssignPersonalPlan {
                        user_id: alice.id,
                        task_id: shared_task,
                        planning: PlanningBucket::Scheduled(today),
                        evening_intent: true,
                        today_order: FieldPatch::Set(alice_today_key.clone()),
                    },
                ),
                make_op(
                    alice.id,
                    ts + 101,
                    4,
                    DomainAction::ReorderItem {
                        context: OrderContext::PersonalToday(alice.id),
                        item_id: shared_task.as_uuid(),
                        position: alice_today_key.clone(),
                    },
                ),
            ],
        )
        .await;
    assert_eq!(alice_plan_push.accepted_op_ids.len(), 2);

    // Bob schedules Task X for next Friday + different order.
    let bob_plan_push = server
        .push(
            &bob.pat,
            "bob-dev",
            vec![
                make_op(
                    bob.id,
                    ts + 200,
                    1,
                    DomainAction::AssignPersonalPlan {
                        user_id: bob.id,
                        task_id: shared_task,
                        planning: PlanningBucket::Scheduled(next_friday),
                        evening_intent: false,
                        today_order: FieldPatch::Set(bob_today_key.clone()),
                    },
                ),
                make_op(
                    bob.id,
                    ts + 201,
                    2,
                    DomainAction::ReorderItem {
                        context: OrderContext::PersonalToday(bob.id),
                        item_id: shared_task.as_uuid(),
                        position: bob_today_key.clone(),
                    },
                ),
            ],
        )
        .await;
    assert_eq!(bob_plan_push.accepted_op_ids.len(), 2);

    // Deterministic WS verification via per-user sentinel ops (zero sleeps!).
    let alice_sentinel = make_op(
        alice.id,
        ts + 300,
        5,
        DomainAction::CreateTask {
            task_id: TaskId::new(),
            title: "Alice sentinel".to_string(),
            notes: String::new(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
    );
    let alice_sentinel_id = alice_sentinel.op_id;
    let _ = server
        .push(&alice.pat, "alice-dev", vec![alice_sentinel])
        .await;

    let bob_sentinel = make_op(
        bob.id,
        ts + 301,
        3,
        DomainAction::CreateTask {
            task_id: TaskId::new(),
            title: "Bob sentinel".to_string(),
            notes: String::new(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
    );
    let bob_sentinel_id = bob_sentinel.op_id;
    let _ = server.push(&bob.pat, "bob-dev", vec![bob_sentinel]).await;

    let alice_events = alice_ws
        .recv_until(WS_TIMEOUT, |ev| {
            matches!(ev, LiveDeltaEvent::OpsAvailable { ops, .. } if ops.iter().any(|r| r.envelope.op_id == alice_sentinel_id))
        })
        .await;
    for ev in &alice_events {
        if let LiveDeltaEvent::OpsAvailable { ops, .. } = ev {
            for rec in ops {
                assert!(
                    !matches!(rec.envelope.action, DomainAction::AssignPersonalPlan { user_id, .. } if user_id == bob.id),
                    "Alice WS must NEVER receive Bob's AssignPersonalPlan"
                );
                assert!(
                    !matches!(rec.envelope.action, DomainAction::ReorderItem { context: OrderContext::PersonalToday(uid), .. } if uid == bob.id),
                    "Alice WS must NEVER receive Bob's PersonalToday order"
                );
            }
        }
    }

    let bob_events = bob_ws
        .recv_until(WS_TIMEOUT, |ev| {
            matches!(ev, LiveDeltaEvent::OpsAvailable { ops, .. } if ops.iter().any(|r| r.envelope.op_id == bob_sentinel_id))
        })
        .await;
    for ev in &bob_events {
        if let LiveDeltaEvent::OpsAvailable { ops, .. } = ev {
            for rec in ops {
                assert!(
                    !matches!(rec.envelope.action, DomainAction::AssignPersonalPlan { user_id, .. } if user_id == alice.id),
                    "Bob WS must NEVER receive Alice's AssignPersonalPlan"
                );
                assert!(
                    !matches!(rec.envelope.action, DomainAction::ReorderItem { context: OrderContext::PersonalToday(uid), .. } if uid == alice.id),
                    "Bob WS must NEVER receive Alice's PersonalToday order"
                );
            }
        }
    }

    // Pull isolation.
    let (alice_pull, _) = pull_all_since(&server, &alice.pat, 0, 200).await;
    assert!(alice_pull.iter().all(|r| !matches!(
        r.envelope.action,
        DomainAction::AssignPersonalPlan { user_id, .. } if user_id == bob.id
    )));
    assert!(alice_pull.iter().all(|r| !matches!(
        r.envelope.action,
        DomainAction::ReorderItem { context: OrderContext::PersonalToday(uid), .. } if uid == bob.id
    )));

    let (bob_pull, _) = pull_all_since(&server, &bob.pat, 0, 200).await;
    assert!(bob_pull.iter().all(|r| !matches!(
        r.envelope.action,
        DomainAction::AssignPersonalPlan { user_id, .. } if user_id == alice.id
    )));
    assert!(bob_pull.iter().all(|r| !matches!(
        r.envelope.action,
        DomainAction::ReorderItem { context: OrderContext::PersonalToday(uid), .. } if uid == alice.id
    )));

    // Snapshot isolation.
    let alice_snap = server.snapshot(&alice.pat).await;
    assert_eq!(alice_snap.user_task_plans.len(), 1);
    assert_eq!(alice_snap.user_task_plans[0].user_id, alice.id);
    assert_eq!(
        alice_snap.user_task_plans[0].planning,
        PlanningBucket::Scheduled(today)
    );
    assert!(alice_snap.user_task_plans[0].evening_intent);
    assert_eq!(
        alice_snap.user_task_plans[0].today_order.as_ref(),
        Some(&alice_today_key)
    );
    assert!(alice_snap.order_entries.iter().all(|e| !matches!(
        e.context,
        OrderContext::PersonalToday(uid) if uid != alice.id
    )));

    let bob_snap = server.snapshot(&bob.pat).await;
    assert_eq!(bob_snap.user_task_plans.len(), 1);
    assert_eq!(bob_snap.user_task_plans[0].user_id, bob.id);
    assert_eq!(
        bob_snap.user_task_plans[0].planning,
        PlanningBucket::Scheduled(next_friday)
    );
    assert!(!bob_snap.user_task_plans[0].evening_intent);
    assert_eq!(
        bob_snap.user_task_plans[0].today_order.as_ref(),
        Some(&bob_today_key)
    );
    assert!(bob_snap.order_entries.iter().all(|e| !matches!(
        e.context,
        OrderContext::PersonalToday(uid) if uid != bob.id
    )));

    // Cross-user mutation attempt rejected.
    let hijack = server
        .push(
            &bob.pat,
            "bob-dev",
            vec![make_op(
                bob.id,
                ts + 400,
                4,
                DomainAction::AssignPersonalPlan {
                    user_id: alice.id,
                    task_id: shared_task,
                    planning: PlanningBucket::Someday,
                    evening_intent: false,
                    today_order: FieldPatch::Clear,
                },
            )],
        )
        .await;
    assert_eq!(hijack.rejected.len(), 1);
    assert_eq!(hijack.rejected[0].code, "permission_denied");
}

#[tokio::test]
async fn scenario_4_scope_revoked_live_offline_and_area_move() {
    let server = TestServer::start().await;
    let alice = server.register_user("alice").await;
    let bob = server.register_user("bob").await;
    let ts = 1_750_030_000_000_i64;
    let today = CalendarDate::new(2026, 11, 28).unwrap();

    // =========================================================================
    // Part A: Direct member removal from shared Project
    // =========================================================================
    let project_p = ProjectId::new();
    let task_x = TaskId::new();
    let seed = server
        .push(
            &alice.pat,
            "alice-dev",
            vec![
                make_op(
                    alice.id,
                    ts,
                    1,
                    DomainAction::CreateProject {
                        project_id: project_p,
                        title: "Revoke Project P".to_string(),
                        notes: String::new(),
                        area_id: None,
                        planning: PlanningBucket::Active,
                        deadline: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 1,
                    2,
                    DomainAction::CreateTask {
                        task_id: task_x,
                        title: "Task X in P".to_string(),
                        notes: String::new(),
                        processing: ProcessingState::Processed,
                        parent: Some(TaskParent::Project {
                            project_id: project_p,
                            heading_id: None,
                        }),
                        deadline: None,
                        effort_minutes: None,
                        assignee_id: None,
                        source_url: None,
                        tag_ids: vec![],
                    },
                ),
            ],
        )
        .await;
    assert!(seed.rejected.is_empty());

    let (inv_status, _) = server
        .create_invite(
            &alice.pat,
            ResourceType::Project,
            project_p.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Editor,
                email: Some(bob.email.clone()),
                username: None,
                max_uses: None,
                expires_in_secs: None,
                expires_at: None,
            },
        )
        .await;
    assert_eq!(inv_status, StatusCode::CREATED);

    // Bob creates a Personal Today plan on Task X.
    let plan_push = server
        .push(
            &bob.pat,
            "bob-dev",
            vec![make_op(
                bob.id,
                ts + 10,
                1,
                DomainAction::AssignPersonalPlan {
                    user_id: bob.id,
                    task_id: task_x,
                    planning: PlanningBucket::Scheduled(today),
                    evening_intent: true,
                    today_order: FieldPatch::Set(OrderKey::new("m").unwrap()),
                },
            )],
        )
        .await;
    assert_eq!(plan_push.accepted_op_ids.len(), 1);
    let cursor_before_revoke = plan_push.latest_seq;

    let mut bob_ws = server.connect_ws_bearer(&bob.pat).await;

    // Alice removes Bob from Project P.
    let (rm_status, _) = server
        .remove_member(
            &alice.pat,
            ResourceType::Project,
            project_p.as_uuid(),
            bob.id,
        )
        .await;
    assert_eq!(rm_status, StatusCode::OK);

    // 1) Live WS immediately delivers ScopeRevoked.
    let ws_frames = bob_ws
        .recv_until(WS_TIMEOUT, |ev| {
            matches!(
                ev,
                LiveDeltaEvent::ScopeRevoked {
                    resource_type: ResourceType::Project,
                    resource_id,
                } if *resource_id == project_p.as_uuid()
            )
        })
        .await;
    assert!(ws_frames.iter().any(|ev| matches!(
        ev,
        LiveDeltaEvent::ScopeRevoked {
            resource_type: ResourceType::Project,
            resource_id,
        } if *resource_id == project_p.as_uuid()
    )));

    // 2) Offline /pull delivers revoked_scopes notice.
    let pull_after_revoke = server.pull(&bob.pat, cursor_before_revoke, 100).await;
    assert!(
        pull_after_revoke.revoked_scopes.iter().any(|notice| {
            notice.resource_type == ResourceType::Project
                && notice.resource_id == project_p.as_uuid()
        }),
        "offline /pull must include ScopeRevoked notice, got: {:?}",
        pull_after_revoke.revoked_scopes
    );

    // 3) Bob's user_task_plans for Task X are purged on server & excluded from /snapshot.
    assert!(
        server
            .repo
            .get_user_task_plan(bob.id, task_x)
            .await
            .expect("query plan")
            .is_none(),
        "Bob's user_task_plan for Task X must be purged upon revocation"
    );
    let bob_snap_after = server.snapshot(&bob.pat).await;
    assert!(
        !bob_snap_after
            .entities
            .projects
            .iter()
            .any(|p| p.id == project_p)
    );
    assert!(!bob_snap_after.entities.tasks.iter().any(|t| t.id == task_x));
    assert!(
        !bob_snap_after
            .user_task_plans
            .iter()
            .any(|p| p.task_id == task_x)
    );

    // 4) Subsequent sync push by Bob to Task X is blocked, and Alice's edits are NOT fanned out to Bob!
    let blocked_push = server
        .push(
            &bob.pat,
            "bob-dev",
            vec![make_op(
                bob.id,
                ts + 20,
                2,
                DomainAction::UpdateTaskContent {
                    task_id: task_x,
                    title: Some("Post-revocation edit".to_string()),
                    notes: None,
                    assignee_id: FieldPatch::Unchanged,
                    source_url: FieldPatch::Unchanged,
                },
            )],
        )
        .await;
    assert_eq!(blocked_push.rejected.len(), 1);
    assert_eq!(blocked_push.rejected[0].code, "permission_denied");

    let alice_secret_edit = make_op(
        alice.id,
        ts + 30,
        3,
        DomainAction::UpdateTaskContent {
            task_id: task_x,
            title: Some("Alice post-revoke confidential edit".to_string()),
            notes: None,
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );
    let alice_secret_op_id = alice_secret_edit.op_id;
    let _ = server
        .push(&alice.pat, "alice-dev", vec![alice_secret_edit])
        .await;

    let bob_sentinel = make_op(
        bob.id,
        ts + 31,
        3,
        DomainAction::CreateTask {
            task_id: TaskId::new(),
            title: "Bob post-revoke sentinel".to_string(),
            notes: String::new(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
    );
    let bob_sentinel_id = bob_sentinel.op_id;
    let _ = server.push(&bob.pat, "bob-dev", vec![bob_sentinel]).await;

    let bob_post_frames = bob_ws
        .recv_until(WS_TIMEOUT, |ev| {
            matches!(ev, LiveDeltaEvent::OpsAvailable { ops, .. } if ops.iter().any(|r| r.envelope.op_id == bob_sentinel_id))
        })
        .await;
    for ev in &bob_post_frames {
        if let LiveDeltaEvent::OpsAvailable { ops, .. } = ev {
            assert!(
                !ops.iter().any(|r| r.envelope.op_id == alice_secret_op_id),
                "Bob WS must NOT receive ops on revoked project P"
            );
        }
    }
    let bob_post_pull = server.pull(&bob.pat, pull_after_revoke.next_seq, 100).await;
    assert!(
        !bob_post_pull
            .ops
            .iter()
            .any(|r| r.envelope.op_id == alice_secret_op_id),
        "Bob /pull must NOT return ops on revoked project P"
    );

    // =========================================================================
    // Part B: Moving a Project out of a shared Area revokes inherited access
    // =========================================================================
    let area_a = AreaId::new();
    let project_q = ProjectId::new();
    let task_y = TaskId::new();

    let area_seed = server
        .push(
            &alice.pat,
            "alice-dev",
            vec![
                make_op(
                    alice.id,
                    ts + 100,
                    4,
                    DomainAction::CreateArea {
                        area_id: area_a,
                        name: "Shared Area A".to_string(),
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 101,
                    5,
                    DomainAction::CreateProject {
                        project_id: project_q,
                        title: "Project Q in Area A".to_string(),
                        notes: String::new(),
                        area_id: Some(area_a),
                        planning: PlanningBucket::Active,
                        deadline: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 102,
                    6,
                    DomainAction::CreateTask {
                        task_id: task_y,
                        title: "Task Y in Q".to_string(),
                        notes: String::new(),
                        processing: ProcessingState::Processed,
                        parent: Some(TaskParent::Project {
                            project_id: project_q,
                            heading_id: None,
                        }),
                        deadline: None,
                        effort_minutes: None,
                        assignee_id: None,
                        source_url: None,
                        tag_ids: vec![],
                    },
                ),
            ],
        )
        .await;
    assert!(area_seed.rejected.is_empty());

    let (area_inv_status, _) = server
        .create_invite(
            &alice.pat,
            ResourceType::Area,
            area_a.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Editor,
                email: Some(bob.email.clone()),
                username: None,
                max_uses: None,
                expires_in_secs: None,
                expires_at: None,
            },
        )
        .await;
    assert_eq!(area_inv_status, StatusCode::CREATED);

    let bob_plan_y = server
        .push(
            &bob.pat,
            "bob-dev",
            vec![make_op(
                bob.id,
                ts + 110,
                4,
                DomainAction::AssignPersonalPlan {
                    user_id: bob.id,
                    task_id: task_y,
                    planning: PlanningBucket::Scheduled(today),
                    evening_intent: false,
                    today_order: FieldPatch::Unchanged,
                },
            )],
        )
        .await;
    assert_eq!(bob_plan_y.accepted_op_ids.len(), 1);
    let cursor_before_move = bob_plan_y.latest_seq;

    let mut bob_ws_area = server.connect_ws_bearer(&bob.pat).await;

    // Alice moves Project Q out of shared Area A (`area_id: FieldPatch::Clear`).
    let move_out = server
        .push(
            &alice.pat,
            "alice-dev",
            vec![make_op(
                alice.id,
                ts + 120,
                7,
                DomainAction::UpdateProject {
                    project_id: project_q,
                    title: None,
                    notes: None,
                    area_id: FieldPatch::Clear,
                    planning: None,
                    deadline: FieldPatch::Unchanged,
                    evening_intent: None,
                },
            )],
        )
        .await;
    assert!(move_out.rejected.is_empty());

    // Live WS delivers ScopeRevoked for Project Q.
    let area_ws_frames = bob_ws_area
        .recv_until(WS_TIMEOUT, |ev| {
            matches!(
                ev,
                LiveDeltaEvent::ScopeRevoked {
                    resource_type: ResourceType::Project,
                    resource_id,
                } if *resource_id == project_q.as_uuid()
            )
        })
        .await;
    assert!(area_ws_frames.iter().any(|ev| matches!(
        ev,
        LiveDeltaEvent::ScopeRevoked {
            resource_type: ResourceType::Project,
            resource_id,
        } if *resource_id == project_q.as_uuid()
    )));

    // Offline /pull delivers ScopeRevoked for Project Q.
    let pull_after_move = server.pull(&bob.pat, cursor_before_move, 100).await;
    assert!(pull_after_move.revoked_scopes.iter().any(|notice| {
        notice.resource_type == ResourceType::Project && notice.resource_id == project_q.as_uuid()
    }));

    // Bob's user_task_plan for Task Y is purged, and Bob cannot mutate Task Y.
    assert!(
        server
            .repo
            .get_user_task_plan(bob.id, task_y)
            .await
            .expect("query plan Y")
            .is_none()
    );
    let blocked_y = server
        .push(
            &bob.pat,
            "bob-dev",
            vec![make_op(
                bob.id,
                ts + 130,
                5,
                DomainAction::UpdateTaskContent {
                    task_id: task_y,
                    title: Some("Unauthorized edit after area move".to_string()),
                    notes: None,
                    assignee_id: FieldPatch::Unchanged,
                    source_url: FieldPatch::Unchanged,
                },
            )],
        )
        .await;
    assert_eq!(blocked_y.rejected.len(), 1);
    assert_eq!(blocked_y.rejected[0].code, "permission_denied");
}

#[tokio::test]
async fn scenario_5_heading_trash_restore_and_purge_multi_client_sync_and_realtime() {
    let server = TestServer::start().await;
    let alice = server.register_user("alice").await;
    let bob = server.register_user("bob").await;
    let eve = server.register_user("eve").await;
    let ts = 1_750_200_000_000_i64;

    let project_id = ProjectId::new();
    let h_detach = HeadingId::new();
    let h_cascade = HeadingId::new();
    let task_detach = TaskId::new();
    let task_cascade = TaskId::new();

    // Seed shared project, headings, and open tasks.
    let seed = server
        .push(
            &alice.pat,
            "alice-dev",
            vec![
                make_op(
                    alice.id,
                    ts,
                    1,
                    DomainAction::CreateProject {
                        project_id,
                        title: "Heading Sync Shared Project".to_string(),
                        notes: String::new(),
                        area_id: None,
                        planning: PlanningBucket::Active,
                        deadline: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 1,
                    2,
                    DomainAction::CreateHeading {
                        heading_id: h_detach,
                        project_id,
                        title: "Detach Section".to_string(),
                    },
                ),
                make_op(
                    alice.id,
                    ts + 2,
                    3,
                    DomainAction::CreateHeading {
                        heading_id: h_cascade,
                        project_id,
                        title: "Cascade Section".to_string(),
                    },
                ),
                make_op(
                    alice.id,
                    ts + 3,
                    4,
                    DomainAction::CreateTask {
                        task_id: task_detach,
                        title: "Detach Task".to_string(),
                        notes: String::new(),
                        processing: ProcessingState::Processed,
                        parent: Some(TaskParent::Project {
                            project_id,
                            heading_id: Some(h_detach),
                        }),
                        deadline: None,
                        effort_minutes: None,
                        assignee_id: None,
                        source_url: None,
                        tag_ids: vec![],
                    },
                ),
                make_op(
                    alice.id,
                    ts + 4,
                    5,
                    DomainAction::CreateTask {
                        task_id: task_cascade,
                        title: "Cascade Task".to_string(),
                        notes: String::new(),
                        processing: ProcessingState::Processed,
                        parent: Some(TaskParent::Project {
                            project_id,
                            heading_id: Some(h_cascade),
                        }),
                        deadline: None,
                        effort_minutes: None,
                        assignee_id: None,
                        source_url: None,
                        tag_ids: vec![],
                    },
                ),
            ],
        )
        .await;
    assert_eq!(seed.accepted_op_ids.len(), 5);

    // Share project with Bob as Editor; Eve remains an outsider.
    let (inv_status, inv_body) = server
        .create_invite(
            &alice.pat,
            ResourceType::Project,
            project_id.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Editor,
                email: None,
                username: None,
                max_uses: Some(1),
                expires_in_secs: Some(3600),
                expires_at: None,
            },
        )
        .await;
    assert_eq!(inv_status, StatusCode::CREATED);
    let invite_token = inv_body["token"].as_str().expect("invite token");
    let (accept_status, _) = server.accept_invite(&bob.pat, invite_token).await;
    assert_eq!(accept_status, StatusCode::OK);

    // Bootstrap client states from snapshots and open WS connections.
    let alice_snap = server.snapshot(&alice.pat).await;
    let bob_snap = server.snapshot(&bob.pat).await;
    let mut alice_state = SyncState::from_workspace(opending_core::workspace_state_from_snapshot(
        alice_snap.to_core_snapshot(),
    ));
    let mut bob_state = SyncState::from_workspace(opending_core::workspace_state_from_snapshot(
        bob_snap.to_core_snapshot(),
    ));
    let alice_cursor = alice_snap.latest_seq;
    let mut bob_cursor = bob_snap.latest_seq;

    let mut alice_ws = server.connect_ws_bearer(&alice.pat).await;
    let mut bob_ws = server.connect_ws_bearer(&bob.pat).await;
    let mut eve_ws = server.connect_ws_bearer(&eve.pat).await;

    // 1. Alice pushes TrashHeading (detach + cascade).
    let op_trash_detach = make_op(
        alice.id,
        ts + 10,
        6,
        DomainAction::TrashHeading {
            heading_id: h_detach,
            trash_open_tasks: false,
        },
    );
    let op_trash_cascade = make_op(
        alice.id,
        ts + 11,
        7,
        DomainAction::TrashHeading {
            heading_id: h_cascade,
            trash_open_tasks: true,
        },
    );
    let trash_cascade_id = op_trash_cascade.op_id;
    let push_trash = server
        .push(
            &alice.pat,
            "alice-dev",
            vec![op_trash_detach, op_trash_cascade],
        )
        .await;
    assert_eq!(push_trash.accepted_op_ids.len(), 2);

    // Bob receives live WS delta for TrashHeading.
    let bob_trash_frames = bob_ws
        .recv_until(WS_TIMEOUT, |ev| {
            matches!(ev, LiveDeltaEvent::OpsAvailable { ops, .. } if ops.iter().any(|r| r.envelope.op_id == trash_cascade_id))
        })
        .await;
    assert!(bob_trash_frames.iter().any(|ev| matches!(
        ev,
        LiveDeltaEvent::OpsAvailable { ops, .. } if ops.iter().any(|r| r.envelope.op_id == trash_cascade_id)
    )));

    // Bob pulls and applies; snapshot also reflects heading_trash_links.
    let (bob_ops_1, next_bob) = pull_all_since(&server, &bob.pat, bob_cursor, 100).await;
    bob_cursor = next_bob;
    for rec in &bob_ops_1 {
        let res = apply_remote_op(&mut bob_state, &rec.envelope, client_apply_ctx());
        assert_eq!(res.status, PushOpStatus::Applied);
    }
    assert!(bob_state.workspace.headings[&h_detach].trashed_at.is_some());
    assert_eq!(
        bob_state.workspace.tasks[&task_detach].parent,
        Some(TaskParent::Project {
            project_id,
            heading_id: None,
        })
    );
    assert!(
        bob_state.workspace.headings[&h_cascade]
            .trashed_at
            .is_some()
    );
    assert!(
        bob_state.workspace.tasks[&task_cascade]
            .trashed_at
            .is_some()
    );
    assert_eq!(
        bob_state.workspace.heading_trash_links.get(&h_cascade),
        Some(&vec![task_cascade])
    );

    let mid_bob_snap = server.snapshot(&bob.pat).await;
    assert_eq!(
        mid_bob_snap.heading_trash_links.get(&h_cascade),
        Some(&vec![task_cascade])
    );

    // 2. Bob (Editor) pushes RestoreHeading on h_cascade.
    let op_restore = make_op(
        bob.id,
        ts + 20,
        1,
        DomainAction::RestoreHeading {
            heading_id: h_cascade,
        },
    );
    let restore_id = op_restore.op_id;
    let push_restore = server.push(&bob.pat, "bob-dev", vec![op_restore]).await;
    assert_eq!(push_restore.accepted_op_ids.len(), 1);

    // Alice receives live WS delta for RestoreHeading.
    let _alice_restore_frames = alice_ws
        .recv_until(WS_TIMEOUT, |ev| {
            matches!(ev, LiveDeltaEvent::OpsAvailable { ops, .. } if ops.iter().any(|r| r.envelope.op_id == restore_id))
        })
        .await;

    // 3. Alice purges trashed h_detach; Bob MUST receive live WS delta + pull op!
    let op_purge = make_op(
        alice.id,
        ts + 30,
        8,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Heading(h_detach),
        },
    );
    let purge_id = op_purge.op_id;
    let push_purge = server.push(&alice.pat, "alice-dev", vec![op_purge]).await;
    assert_eq!(push_purge.accepted_op_ids.len(), 1);

    let bob_purge_frames = bob_ws
        .recv_until(WS_TIMEOUT, |ev| {
            matches!(ev, LiveDeltaEvent::OpsAvailable { ops, .. } if ops.iter().any(|r| r.envelope.op_id == purge_id))
        })
        .await;
    assert!(bob_purge_frames.iter().any(|ev| matches!(
        ev,
        LiveDeltaEvent::OpsAvailable { ops, .. } if ops.iter().any(|r| r.envelope.op_id == purge_id)
    )));

    // Final convergence: both Alice and Bob pull all remaining ops and match server snapshot.
    let (alice_ops, _) = pull_all_since(&server, &alice.pat, alice_cursor, 100).await;
    for rec in &alice_ops {
        let _ = apply_remote_op(&mut alice_state, &rec.envelope, client_apply_ctx());
    }
    let (bob_ops_2, _) = pull_all_since(&server, &bob.pat, bob_cursor, 100).await;
    for rec in &bob_ops_2 {
        let _ = apply_remote_op(&mut bob_state, &rec.envelope, client_apply_ctx());
    }

    assert!(!alice_state.workspace.headings.contains_key(&h_detach));
    assert!(!bob_state.workspace.headings.contains_key(&h_detach));
    assert!(
        alice_state.workspace.headings[&h_cascade]
            .trashed_at
            .is_none()
    );
    assert!(
        bob_state.workspace.headings[&h_cascade]
            .trashed_at
            .is_none()
    );
    assert!(
        alice_state.workspace.tasks[&task_cascade]
            .trashed_at
            .is_none()
    );
    assert!(
        bob_state.workspace.tasks[&task_cascade]
            .trashed_at
            .is_none()
    );
    assert!(alice_state.workspace.heading_trash_links.is_empty());
    assert!(bob_state.workspace.heading_trash_links.is_empty());

    assert_eq!(
        canonical_workspace_json(&alice_state.workspace),
        canonical_workspace_json(&bob_state.workspace)
    );

    // 4. Outsider Eve MUST NOT receive any heading ops via WS or /pull or /snapshot.
    let eve_sentinel = make_op(
        eve.id,
        ts + 40,
        1,
        DomainAction::CreateTask {
            task_id: TaskId::new(),
            title: "Eve sentinel".to_string(),
            notes: String::new(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
    );
    let eve_sentinel_id = eve_sentinel.op_id;
    let _ = server.push(&eve.pat, "eve-dev", vec![eve_sentinel]).await;
    let eve_frames = eve_ws
        .recv_until(WS_TIMEOUT, |ev| {
            matches!(ev, LiveDeltaEvent::OpsAvailable { ops, .. } if ops.iter().any(|r| r.envelope.op_id == eve_sentinel_id))
        })
        .await;
    for ev in &eve_frames {
        if let LiveDeltaEvent::OpsAvailable { ops, .. } = ev {
            assert!(
                !ops.iter().any(|r| matches!(
                    r.envelope.action,
                    DomainAction::TrashHeading { .. }
                        | DomainAction::RestoreHeading { .. }
                        | DomainAction::PurgeTrashed {
                            target: PurgeTarget::Heading(_)
                        }
                )),
                "Outsider Eve must never receive heading trash/restore/purge WS frames"
            );
        }
    }
    let eve_pull = server.pull(&eve.pat, 0, 200).await;
    assert!(!eve_pull.ops.iter().any(|r| matches!(
        r.envelope.action,
        DomainAction::TrashHeading { .. }
            | DomainAction::RestoreHeading { .. }
            | DomainAction::PurgeTrashed {
                target: PurgeTarget::Heading(_)
            }
    )));
    let eve_snap = server.snapshot(&eve.pat).await;
    assert!(eve_snap.entities.headings.is_empty());
    assert!(eve_snap.heading_trash_links.is_empty());
}
