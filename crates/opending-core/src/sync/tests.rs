use std::path::PathBuf;

use uuid::Uuid;

use super::*;
use crate::action::{ActorCapabilities, DomainAction, FieldPatch, PurgeTarget, TagTarget};
use crate::calendar::CalendarDate;
use crate::model::{
    ActorId, ActorType, Area, AreaId, ChecklistItemId, HeadingId, LifecycleState, OpId,
    OrderContext, OrderEntry, OrderKey, PlanningBucket, ProcessingState, Project, ProjectId,
    ShareGrant, ShareRole, ShareScope, TagId, Task, TaskId, TaskParent, Timestamp, UserId,
};
use crate::query::{ViewKind, ViewQuery, ViewResult, evaluate_view};
use crate::wire::{OpEnvelope, PROTOCOL_VERSION, PushOpStatus, SyncAndSharingSuite};

fn contracts_sync_vector_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("contracts")
        .join("vectors")
        .join("04-sync-and-sharing.json")
}

/// Deterministic xorshift64* PRNG for zero-dependency reproducible property tests.
#[derive(Debug, Clone)]
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        (self.next_u64() as usize) % bound
    }

    fn next_uuid(&mut self) -> Uuid {
        let hi = self.next_u64();
        let lo = self.next_u64();
        let mut bytes = [0u8; 16];
        bytes[0..8].copy_from_slice(&hi.to_be_bytes());
        bytes[8..16].copy_from_slice(&lo.to_be_bytes());
        bytes[6] = (bytes[6] & 0x0f) | 0x70;
        bytes[8] = (bytes[8] & 0x3f) | 0x80;
        Uuid::from_bytes(bytes)
    }

    fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = self.next_usize(i + 1);
            slice.swap(i, j);
        }
    }
}

fn make_envelope(
    op_id: OpId,
    actor_id: ActorId,
    actor_type: ActorType,
    timestamp_ms: i64,
    client_seq: u64,
    action: DomainAction,
) -> OpEnvelope {
    OpEnvelope {
        protocol_version: PROTOCOL_VERSION,
        op_id,
        actor_id,
        actor_type,
        timestamp_ms: Timestamp::from_millis(timestamp_ms),
        client_seq,
        action,
    }
}

fn merge_tag_ops_in_both_orders(base: &SyncState, ops: &[OpEnvelope]) -> SyncState {
    let replay = |ops: &[OpEnvelope]| {
        let mut state = base.clone();
        for op in ops {
            let result = apply_remote_op(&mut state, op, SyncApplyContext::default());
            assert_eq!(result.status, PushOpStatus::Applied, "{result:?}");
        }
        state
    };
    let forward = replay(ops);
    let mut reordered = ops.to_vec();
    reordered.reverse();
    let mut rng = Rng::new(0x75b2);
    for _ in 0..16 {
        let mut state = replay(&reordered);
        // Per-replica receipt order is not part of CRDT state.
        state.applied_ops.clone_from(&forward.applied_ops);
        assert_eq!(state, forward);
        rng.shuffle(&mut reordered);
    }
    forward
}

#[test]
fn delete_tag_projects_create_and_set_tags_without_overwriting_direct_clocks() {
    let actor = ActorId::new();
    let op = |seq, ts, action| make_envelope(OpId::new(), actor, ActorType::Human, ts, seq, action);
    let deleted = TagId::new();
    let first = TagId::new();
    let unseen = TagId::new();
    let task_id = TaskId::new();
    let project_id = ProjectId::new();
    let area_id = AreaId::new();
    let initial_tags = vec![first, deleted, unseen];
    let creates = [
        op(
            1,
            100,
            DomainAction::CreateTask {
                task_id,
                title: "Task".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: None,
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: initial_tags.clone(),
            },
        ),
        op(
            2,
            100,
            DomainAction::CreateProject {
                project_id,
                title: "Project".to_string(),
                notes: String::new(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: initial_tags.clone(),
            },
        ),
        op(
            3,
            100,
            DomainAction::CreateArea {
                area_id,
                name: "Area".to_string(),
                tag_ids: initial_tags,
            },
        ),
    ];
    let delete = op(7, 300, DomainAction::DeleteTag { tag_id: deleted });
    let mut create_and_delete = creates.to_vec();
    create_and_delete.push(delete.clone());
    let projected = merge_tag_ops_in_both_orders(&SyncState::new(), &create_and_delete);
    assert_eq!(
        projected.workspace.tasks[&task_id].tag_ids,
        vec![first, unseen]
    );
    assert_eq!(
        projected.workspace.projects[&project_id].tag_ids,
        vec![first, unseen]
    );
    assert_eq!(
        projected.workspace.areas[&area_id].tag_ids,
        vec![first, unseen]
    );

    let ctx = SyncApplyContext::default();
    let mut base = SyncState::new();
    assert!(
        apply_remote_ops(&mut base, &creates, ctx)
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
    );
    let targets = [
        TagTarget::Task(task_id),
        TagTarget::Project(project_id),
        TagTarget::Area(area_id),
    ];
    let set = |seq, target| {
        op(
            seq,
            200,
            DomainAction::SetItemTags {
                target,
                tag_ids: vec![unseen, deleted, first, unseen],
            },
        )
    };
    let mut merged = merge_tag_ops_in_both_orders(
        &base,
        &[
            delete.clone(),
            set(4, targets[0]),
            set(5, targets[1]),
            set(6, targets[2]),
        ],
    );
    assert_eq!(
        merged.workspace.tasks[&task_id].tag_ids,
        vec![unseen, first]
    );
    assert_eq!(
        merged.workspace.projects[&project_id].tag_ids,
        vec![unseen, first]
    );
    assert_eq!(
        merged.workspace.areas[&area_id].tag_ids,
        vec![unseen, first]
    );
    for (kind, id) in [
        (EntityKind::Task, task_id.as_uuid()),
        (EntityKind::Project, project_id.as_uuid()),
        (EntityKind::Area, area_id.as_uuid()),
    ] {
        for field in [FieldKey::TagIds, FieldKey::UpdatedMeta] {
            assert_eq!(
                merged.field_clocks[&(kind, id, field)].timestamp_ms,
                Timestamp::from_millis(200)
            );
        }
    }
    let before_retry = merged.clone();
    assert_eq!(
        apply_remote_op(&mut merged, &delete, ctx).status,
        PushOpStatus::Duplicate
    );
    assert_eq!(merged, before_retry);
}

#[test]
fn delete_tag_projects_ancestry_and_order_while_preserving_independent_moves() {
    let actor = ActorId::new();
    let op = |seq, ts, action| make_envelope(OpId::new(), actor, ActorType::Human, ts, seq, action);
    let [root, unseen, outer, inner, child, moving, following] = [(); 7].map(|()| TagId::new());
    let tag = |seq, ts, tag_id, parent_id| {
        op(
            seq,
            ts,
            DomainAction::UpsertTag {
                tag_id,
                name: format!("Tag {seq}"),
                parent_id,
                shortcut_slot: None,
            },
        )
    };
    let reorder = |seq, ts, tag_id: TagId, key| {
        op(
            seq,
            ts,
            DomainAction::ReorderItem {
                context: OrderContext::Tags,
                item_id: tag_id.as_uuid(),
                position: OrderKey::new(key).unwrap(),
            },
        )
    };
    let setup = [
        tag(1, 100, outer, Some(root)),
        tag(2, 100, child, Some(inner)),
        tag(3, 100, moving, Some(inner)),
        tag(4, 100, following, Some(unseen)),
        reorder(5, 100, moving, "G1"),
        reorder(6, 100, outer, "G2"),
    ];
    let mut setup_state = SyncState::new();
    assert!(
        apply_remote_ops(&mut setup_state, &setup, SyncApplyContext::default())
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
    );
    assert_eq!(setup_state.workspace.tags[&child].parent_id, Some(inner));
    let base = SyncState::from_workspace(setup_state.workspace);
    let ops = [
        tag(7, 150, inner, Some(outer)),
        tag(8, 200, moving, Some(root)),
        op(9, 300, DomainAction::DeleteTag { tag_id: inner }),
        op(10, 300, DomainAction::DeleteTag { tag_id: outer }),
        op(11, 350, DomainAction::DeleteTag { tag_id: outer }),
        tag(12, 400, outer, Some(unseen)),
        reorder(13, 400, outer, "A1"),
    ];
    let mut state = merge_tag_ops_in_both_orders(&base, &ops);
    assert_eq!(state.compact_tombstones(Timestamp::from_millis(500), 0), 0);
    assert_eq!(state.workspace.tags[&child].parent_id, Some(unseen));
    assert_eq!(state.workspace.tags[&moving].parent_id, Some(root));
    assert_eq!(
        state.workspace.tags[&following],
        base.workspace.tags[&following]
    );
    assert!(!state.workspace.tags.contains_key(&outer));
    assert!(!state.workspace.tags.contains_key(&inner));
    for field in [FieldKey::ParentId, FieldKey::UpdatedMeta] {
        let clock = (EntityKind::Tag, child.as_uuid(), field);
        assert_eq!(state.field_clocks[&clock], base.field_clocks[&clock]);
    }
    assert_eq!(
        state.ordered_entries(OrderContext::Tags),
        vec![base.workspace.order_entries[&(OrderContext::Tags, moving.as_uuid())].clone()]
    );
    assert_eq!(
        state.tombstones[&(EntityKind::Tag, outer.as_uuid())].purged_at,
        Some(Timestamp::from_millis(350))
    );
}

// ============================================================================
// 1. Hybrid Logical Clock & FieldStamp tests
// ============================================================================

#[test]
fn hlc_total_ordering_and_monotonic_tick() {
    assert!(HlcTimestamp::new(100, 0, 1) < HlcTimestamp::new(100, 0, 2));
    assert!(HlcTimestamp::new(100, 0, 99) < HlcTimestamp::new(100, 1, 0));
    assert!(HlcTimestamp::new(100, 65535, 99) < HlcTimestamp::new(101, 0, 0));

    let mut clock = HlcClock::new(7);
    let t1 = clock.tick(1_000).unwrap();
    assert_eq!(t1, HlcTimestamp::new(1_000, 0, 7));

    // Same millisecond increments logical counter.
    let t2 = clock.tick(1_000).unwrap();
    assert_eq!(t2, HlcTimestamp::new(1_000, 1, 7));

    // Backwards wall clock never regresses HLC.
    let t3 = clock.tick(900).unwrap();
    assert_eq!(t3, HlcTimestamp::new(1_000, 2, 7));
    assert!(t1 < t2 && t2 < t3);

    // Advancing wall clock resets logical counter to 0.
    let t4 = clock.tick(1_005).unwrap();
    assert_eq!(t4, HlcTimestamp::new(1_005, 0, 7));
    assert!(t3 < t4);
}

#[test]
fn hlc_receive_causality_and_drift_guard() {
    let mut clock = HlcClock::with_max_drift(1, DEFAULT_MAX_DRIFT_MS);
    let local = clock.tick(10_000).unwrap();

    // Remote within drift bound advances clock past both local and remote.
    let remote = HlcTimestamp::new(10_000 + DEFAULT_MAX_DRIFT_MS, 5, 2);
    let merged = clock.receive(remote, 10_000).unwrap();
    assert!(merged > local);
    assert_eq!(merged.wall_ms, 10_000 + DEFAULT_MAX_DRIFT_MS);
    assert_eq!(merged.logical, 6);
    assert_eq!(merged.node_id, 1);

    // Remote exceeding max_drift_ms is rejected without mutating clock state.
    let before_err = clock.last();
    let too_far = HlcTimestamp::new(10_000 + DEFAULT_MAX_DRIFT_MS + 1, 0, 3);
    let err = clock.receive(too_far, 10_000).unwrap_err();
    assert_eq!(
        err,
        HlcError::ClockDriftExceeded {
            remote_wall_ms: too_far.wall_ms,
            local_now_ms: 10_000,
            drift_ms: DEFAULT_MAX_DRIFT_MS + 1,
            max_drift_ms: DEFAULT_MAX_DRIFT_MS,
        }
    );
    assert_eq!(clock.last(), before_err);

    // Logical overflow guard.
    let mut overflow_clock = HlcClock::from_state(HlcTimestamp::new(50_000, u16::MAX, 1), 60_000);
    assert_eq!(
        overflow_clock.tick(50_000),
        Err(HlcError::LogicalOverflow { wall_ms: 50_000 })
    );
}

#[test]
fn field_stamp_deterministic_tie_breaking() {
    let a1 = ActorId::from_uuid(Uuid::from_u128(1));
    let a2 = ActorId::from_uuid(Uuid::from_u128(2));
    let o1 = OpId::from_uuid(Uuid::from_u128(10));
    let o2 = OpId::from_uuid(Uuid::from_u128(20));

    let s1 = FieldStamp::new(Timestamp::from_millis(100), 0, a1, o1);
    let s2 = FieldStamp::new(Timestamp::from_millis(100), 0, a1, o2);
    let s3 = FieldStamp::new(Timestamp::from_millis(100), 0, a2, o1);
    let s4 = FieldStamp::new(Timestamp::from_millis(100), 1, a1, o1);
    let s5 = FieldStamp::new(Timestamp::from_millis(101), 0, a1, o1);

    assert!(s1 < s2);
    assert!(s2 < s3);
    assert!(s3 < s4);
    assert!(s4 < s5);

    let hlc_stamp = FieldStamp::from_hlc(HlcTimestamp::new(200, 3, 9), a2, o2);
    assert_eq!(hlc_stamp.hlc(), HlcTimestamp::new(200, 3, 9));
}

// ============================================================================
// 2. Pure-Rust SHA-256 & 3-Way Markdown Note Merge tests
// ============================================================================

#[test]
fn sha256_note_hash_matches_nist_vectors() {
    assert_eq!(
        note_hash_hex(""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        note_hash_hex("abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        note_hash_hex("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    assert_eq!(note_hash("abc").len(), 32);
}

#[test]
fn merge_notes_3way_non_overlapping_and_commutative_conflicts() {
    // Clean non-overlapping edits on separate lines.
    let base = "# Plan\n- Item A\n\n# Notes\n- Note 1\n";
    let ours = "# Plan\n- Item A\n- Item B\n\n# Notes\n- Note 1\n";
    let theirs = "# Plan\n- Item A\n\n# Notes\n- Note 1\n- Note 2\n";

    let ab = merge_notes_3way(base, ours, theirs);
    let ba = merge_notes_3way(base, theirs, ours);
    assert_eq!(ab, ba);
    assert!(!ab.had_conflict);
    assert_eq!(
        ab.merged,
        "# Plan\n- Item A\n- Item B\n\n# Notes\n- Note 1\n- Note 2\n"
    );

    // Overlapping conflicting edit on the same line preserves both without data loss
    // and converges identically regardless of argument order.
    let base_c = "Line 1\nShared line\nLine 3";
    let edit_a = "Line 1\nAlice rewrite\nLine 3";
    let edit_b = "Line 1\nBob rewrite\nLine 3";

    let c_ab = merge_notes_3way(base_c, edit_a, edit_b);
    let c_ba = merge_notes_3way(base_c, edit_b, edit_a);
    assert_eq!(c_ab, c_ba);
    assert!(c_ab.had_conflict);
    assert!(c_ab.merged.contains("Alice rewrite"));
    assert!(c_ab.merged.contains("Bob rewrite"));
    assert!(c_ab.merged.contains(CONFLICT_START_MARKER));
    assert!(c_ab.merged.contains(CONFLICT_SEPARATOR_MARKER));
    assert!(c_ab.merged.contains(CONFLICT_END_MARKER));

    // Identical concurrent edits converge cleanly with no conflict.
    let same = merge_notes_3way(base_c, edit_a, edit_a);
    assert!(!same.had_conflict);
    assert_eq!(same.merged, edit_a);

    // Delete vs edit preserves edited line in deterministic commutative conflict block.
    let del_a = "Line 1\nLine 3";
    let d_ab = merge_notes_3way(base_c, del_a, edit_b);
    let d_ba = merge_notes_3way(base_c, edit_b, del_a);
    assert_eq!(d_ab, d_ba);
    assert!(d_ab.had_conflict);
    assert!(d_ab.merged.contains("Bob rewrite"));

    // Empty base with two concurrent additions preserves both commutatively.
    let e_ab = merge_notes_3way("", "First thought", "Second thought");
    let e_ba = merge_notes_3way("", "Second thought", "First thought");
    assert_eq!(e_ab, e_ba);
    assert!(e_ab.had_conflict);
    assert!(e_ab.merged.contains("First thought"));
    assert!(e_ab.merged.contains("Second thought"));
}

// ============================================================================
// 3. Conformance Suite 04: contracts/vectors/04-sync-and-sharing.json (ss-01..ss-05)
// ============================================================================

#[test]
fn conformance_suite_04_sync_and_sharing_all_five_cases() {
    let raw = std::fs::read_to_string(contracts_sync_vector_path())
        .expect("read contracts/vectors/04-sync-and-sharing.json");
    let suite: SyncAndSharingSuite = serde_json::from_str(&raw).expect("parse SyncAndSharingSuite");
    assert_eq!(suite.suite_id, "04-sync-and-sharing");
    assert_eq!(suite.cases.len(), 5);

    let mut running_cursor = 0u64;

    for case in &suite.cases {
        let mut sync_state = SyncState::from_snapshot(case.input.initial_state.clone())
            .with_server_cursor(running_cursor);

        // If fixture provides an explicit common ancestor `base_note`, anchor initial task(s).
        if let Some(base_note) = &case.input.base_note {
            for &task_id in sync_state
                .workspace
                .tasks
                .keys()
                .copied()
                .collect::<Vec<_>>()
                .iter()
            {
                sync_state.set_note_base(EntityKind::Task, Uuid::from(task_id), base_note.clone());
            }
        }

        let ctx = SyncApplyContext {
            capabilities: ActorCapabilities::default(),
            today: Some(case.input.today),
            forbid_hard_delete: false,
            now_ms: None,
        };

        let results = apply_remote_ops(&mut sync_state, &case.input.concurrent_ops, ctx);
        let actual_acks: Vec<_> = results.iter().map(OpApplyResult::to_push_ack).collect();
        assert_eq!(
            actual_acks, case.expected.acks,
            "ack mismatch in conformance case {}",
            case.id
        );
        running_cursor = sync_state.server_cursor;

        // ss-01: LWW resolved_title + reverse-order permutation invariance.
        if let Some(expected_title) = &case.expected.resolved_title {
            let task = sync_state
                .workspace
                .tasks
                .values()
                .next()
                .expect("expected task in state");
            assert_eq!(
                &task.title, expected_title,
                "resolved_title mismatch in {}",
                case.id
            );

            // Verify reverse permutation converges to the exact same title.
            let mut rev_state = SyncState::from_snapshot(case.input.initial_state.clone());
            let mut rev_ops = case.input.concurrent_ops.clone();
            rev_ops.reverse();
            let _ = apply_remote_ops(&mut rev_state, &rev_ops, ctx);
            let rev_task = rev_state.workspace.tasks.values().next().unwrap();
            assert_eq!(&rev_task.title, expected_title);
        }

        // ss-02: 3-way Markdown note merge + reverse-order permutation invariance.
        if let Some(expected_notes) = &case.expected.resolved_notes {
            let task = sync_state
                .workspace
                .tasks
                .values()
                .next()
                .expect("expected task in state");
            assert_eq!(
                &task.notes, expected_notes,
                "resolved_notes mismatch in {}",
                case.id
            );

            // Verify reverse permutation converges to the exact same notes.
            let mut rev_state = SyncState::from_snapshot(case.input.initial_state.clone());
            if let Some(base_note) = &case.input.base_note {
                for task_id in rev_state
                    .workspace
                    .tasks
                    .keys()
                    .copied()
                    .collect::<Vec<_>>()
                {
                    rev_state.set_note_base(
                        EntityKind::Task,
                        Uuid::from(task_id),
                        base_note.clone(),
                    );
                }
            }
            let mut rev_ops = case.input.concurrent_ops.clone();
            rev_ops.reverse();
            let _ = apply_remote_ops(&mut rev_state, &rev_ops, ctx);
            let rev_task = rev_state.workspace.tasks.values().next().unwrap();
            assert_eq!(&rev_task.notes, expected_notes);
        }

        // ss-03: deterministic lexorank ordering + reverse-order permutation invariance.
        if !case.expected.expected_order.is_empty() {
            let order_ctx = case.expected.expected_order[0].context;
            let actual_order = sync_state.ordered_entries(order_ctx);
            assert_eq!(
                actual_order, case.expected.expected_order,
                "expected_order mismatch in {}",
                case.id
            );

            let mut rev_state = SyncState::from_snapshot(case.input.initial_state.clone());
            let mut rev_ops = case.input.concurrent_ops.clone();
            rev_ops.reverse();
            let _ = apply_remote_ops(&mut rev_state, &rev_ops, ctx);
            assert_eq!(
                rev_state.ordered_entries(order_ctx),
                case.expected.expected_order
            );
        }

        // ss-04: tombstone resurrection protection.
        if let Some(true) = case.expected.tombstone_preserved {
            for initial_task in &case.input.initial_state.tasks {
                assert!(
                    !sync_state.workspace.tasks.contains_key(&initial_task.id),
                    "purged task must not be resurrected in {}",
                    case.id
                );
                assert!(
                    sync_state.is_purged(EntityKind::Task, Uuid::from(initial_task.id)),
                    "tombstone must be preserved in {}",
                    case.id
                );
            }
        }

        // ss-05: per-user Personal Today Overlay isolation across Owner/Editor/Viewer.
        for expected_view in &case.expected.user_today_views {
            let view = evaluate_view(
                &sync_state.workspace,
                expected_view.user_id,
                ViewQuery::new(ViewKind::Today),
                case.input.today,
            );
            let ViewResult::Today(today_view) = view else {
                panic!("expected ViewResult::Today");
            };
            assert_eq!(
                today_view.all_task_ids(),
                expected_view.today_task_ids,
                "today_task_ids mismatch for {:?} in {}",
                expected_view.role,
                case.id
            );
            assert_eq!(
                today_view.evening_task_ids(),
                expected_view.evening_task_ids,
                "evening_task_ids mismatch for {:?} in {}",
                expected_view.role,
                case.id
            );
        }
    }
}

// ============================================================================
// 4. Tombstone Compaction, Hard-Delete Policy, Order Ties & Drift Guard tests
// ============================================================================

#[test]
fn tombstone_compaction_forbid_hard_delete_and_order_tie_breaking() {
    let user = ActorId::from_uuid(Uuid::from_u128(100));
    let task_id = TaskId::from_uuid(Uuid::from_u128(101));
    let soft_trashed_id = TaskId::from_uuid(Uuid::from_u128(102));

    let mut state = SyncState::new();
    let create_ops = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(1)),
            user,
            ActorType::Human,
            1_000,
            1,
            DomainAction::CreateTask {
                task_id,
                title: "To purge".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: None,
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(2)),
            user,
            ActorType::Human,
            1_100,
            2,
            DomainAction::TrashTask { task_id },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(3)),
            user,
            ActorType::Human,
            1_200,
            3,
            DomainAction::CreateTask {
                task_id: soft_trashed_id,
                title: "Soft trashed only".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: None,
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(4)),
            user,
            ActorType::Human,
            1_300,
            4,
            DomainAction::TrashTask {
                task_id: soft_trashed_id,
            },
        ),
    ];
    let res = apply_remote_ops(&mut state, &create_ops, SyncApplyContext::default());
    assert!(res.iter().all(|r| r.status == PushOpStatus::Applied));

    // forbid_hard_delete rejects even Human PurgeTrashed.
    let purge_op = make_envelope(
        OpId::from_uuid(Uuid::from_u128(5)),
        user,
        ActorType::Human,
        2_000,
        5,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Task(task_id),
        },
    );
    let blocked = apply_remote_op(
        &mut state,
        &purge_op,
        SyncApplyContext {
            forbid_hard_delete: true,
            ..SyncApplyContext::default()
        },
    );
    assert_eq!(blocked.status, PushOpStatus::Rejected);
    assert_eq!(blocked.error.unwrap().code, "permission_denied");
    assert!(state.workspace.tasks.contains_key(&task_id));

    // Allowing purge succeeds and creates permanent tombstone.
    let purged = apply_remote_op(&mut state, &purge_op, SyncApplyContext::default());
    assert_eq!(purged.status, PushOpStatus::Applied);
    assert!(state.is_purged(EntityKind::Task, Uuid::from(task_id)));

    // CreateTask with the same purged ID must NOT zombie-resurrect.
    let zombie_op = make_envelope(
        OpId::from_uuid(Uuid::from_u128(6)),
        user,
        ActorType::Human,
        3_000,
        6,
        DomainAction::CreateTask {
            task_id,
            title: "Zombie".to_string(),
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
    let zombie_res = apply_remote_op(&mut state, &zombie_op, SyncApplyContext::default());
    assert_eq!(zombie_res.status, PushOpStatus::Rejected);
    assert_eq!(zombie_res.error.unwrap().code, "tombstone_conflict");
    assert!(!state.workspace.tasks.contains_key(&task_id));

    // Tombstone retention window (90 days): retained at day 89, compacted at day 90.
    let day_89 = Timestamp::from_millis(2_000 + 89 * MS_PER_DAY);
    assert_eq!(
        state.compact_tombstones(day_89, DEFAULT_TOMBSTONE_RETENTION_DAYS),
        0
    );
    assert!(state.is_purged(EntityKind::Task, Uuid::from(task_id)));

    let day_90 = Timestamp::from_millis(2_000 + 90 * MS_PER_DAY);
    assert_eq!(
        state.compact_tombstones(day_90, DEFAULT_TOMBSTONE_RETENTION_DAYS),
        1
    );
    assert!(!state.is_purged(EntityKind::Task, Uuid::from(task_id)));
    // Soft-trashed (non-purged) tombstone record is preserved.
    assert!(
        state
            .tombstones
            .contains_key(&(EntityKind::Task, Uuid::from(soft_trashed_id)))
    );

    // OrderKey exact tie breaks deterministically by (position, item_id).
    let ctx_proj = OrderContext::Project(ProjectId::from_uuid(Uuid::from_u128(500)));
    let id_lo = Uuid::from_u128(10);
    let id_hi = Uuid::from_u128(20);
    let tie_ops = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(7)),
            user,
            ActorType::Human,
            4_000,
            7,
            DomainAction::ReorderItem {
                context: ctx_proj,
                item_id: id_hi,
                position: OrderKey::new("a1").unwrap(),
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(8)),
            user,
            ActorType::Human,
            4_001,
            8,
            DomainAction::ReorderItem {
                context: ctx_proj,
                item_id: id_lo,
                position: OrderKey::new("a1").unwrap(),
            },
        ),
    ];
    let _ = apply_remote_ops(&mut state, &tie_ops, SyncApplyContext::default());
    let ordered = state.ordered_entries(ctx_proj);
    assert_eq!(ordered.len(), 2);
    assert_eq!(ordered[0].item_id, id_lo);
    assert_eq!(ordered[1].item_id, id_hi);

    // Drift guard rejects far-future ops when `now_ms` is set.
    let drift_op = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9)),
        user,
        ActorType::Human,
        10_000 + DEFAULT_MAX_DRIFT_MS as i64 + 5_000,
        9,
        DomainAction::TrashTask {
            task_id: soft_trashed_id,
        },
    );
    let drift_res = apply_remote_op(
        &mut state,
        &drift_op,
        SyncApplyContext {
            now_ms: Some(10_000),
            ..SyncApplyContext::default()
        },
    );
    assert_eq!(drift_res.status, PushOpStatus::Rejected);
    assert_eq!(drift_res.error.unwrap().code, "clock_drift_exceeded");
}

// ============================================================================
// 5. 500-Case Randomized Permutation Convergence & Idempotency Property Tests
// ============================================================================

#[test]
fn property_500_randomized_permutations_converge_idempotently_without_note_loss() {
    let mut rng = Rng::new(0x0000_0000_0004_2026);
    let today = CalendarDate::new(2026, 11, 27).unwrap();
    let ctx = SyncApplyContext {
        capabilities: ActorCapabilities::default(),
        today: Some(today),
        forbid_hard_delete: false,
        now_ms: None,
    };

    for case_idx in 0..500u64 {
        let base_ts = 1_764_201_600_000i64 + (case_idx as i64) * 100_000;
        let actor_a = ActorId::from_uuid(rng.next_uuid());
        let actor_b = ActorId::from_uuid(rng.next_uuid());
        let actor_c = ActorId::from_uuid(rng.next_uuid());
        let actors = [actor_a, actor_b, actor_c];
        let users = [
            UserId::from_uuid(actor_a.as_uuid()),
            UserId::from_uuid(actor_b.as_uuid()),
            UserId::from_uuid(actor_c.as_uuid()),
        ];

        let area_id = AreaId::from_uuid(rng.next_uuid());
        let project_id = ProjectId::from_uuid(rng.next_uuid());
        let task_main = TaskId::from_uuid(rng.next_uuid());
        let task_trashable = TaskId::from_uuid(rng.next_uuid());
        let tag_a = TagId::from_uuid(rng.next_uuid());
        let tag_b = TagId::from_uuid(rng.next_uuid());

        let base_note =
            "## Section 1\nbase-line-1\n\n## Section 2\nbase-line-2\n\n## Section 3\nbase-line-3"
                .to_string();

        let mut initial_ws = crate::reducer::WorkspaceState::new();
        initial_ws.areas.insert(
            area_id,
            Area {
                id: area_id,
                name: "Initial Area".to_string(),
                tag_ids: vec![],
                created_by: users[0],
                updated_by: users[0],
                created_at: Timestamp::from_millis(base_ts),
                updated_at: Timestamp::from_millis(base_ts),
            },
        );
        initial_ws.projects.insert(
            project_id,
            Project {
                id: project_id,
                title: "Initial Project".to_string(),
                notes: "proj-line-1\nproj-line-2".to_string(),
                area_id: Some(area_id),
                planning: PlanningBucket::Active,
                deadline: None,
                evening_intent: false,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                tag_ids: vec![],
                created_by: users[0],
                updated_by: users[0],
                created_at: Timestamp::from_millis(base_ts),
                updated_at: Timestamp::from_millis(base_ts),
            },
        );
        initial_ws.tasks.insert(
            task_main,
            Task {
                id: task_main,
                title: "Initial Task".to_string(),
                notes: base_note.clone(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: None,
                }),
                deadline: None,
                effort_minutes: Some(30),
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                assignee_id: None,
                created_by: users[0],
                updated_by: users[0],
                completed_by: None,
                repeat_occurrence: None,
                source_url: None,
                tag_ids: vec![],
                created_at: Timestamp::from_millis(base_ts),
                updated_at: Timestamp::from_millis(base_ts),
            },
        );
        initial_ws.tasks.insert(
            task_trashable,
            Task {
                id: task_trashable,
                title: "Trashable Task".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: None,
                deadline: None,
                effort_minutes: None,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: Some(Timestamp::from_millis(base_ts)),
                assignee_id: None,
                created_by: users[0],
                updated_by: users[0],
                completed_by: None,
                repeat_occurrence: None,
                source_url: None,
                tag_ids: vec![],
                created_at: Timestamp::from_millis(base_ts),
                updated_at: Timestamp::from_millis(base_ts),
            },
        );
        initial_ws.order_entries.insert(
            (OrderContext::Project(project_id), Uuid::from(task_main)),
            OrderEntry {
                context: OrderContext::Project(project_id),
                item_id: Uuid::from(task_main),
                position: OrderKey::new("a0").unwrap(),
                updated_at: Timestamp::from_millis(base_ts),
            },
        );

        // Generate 6..=11 concurrent operations across scalars, notes, order, plans, and tombstones.
        let op_count = 6 + rng.next_usize(6);
        let mut ops = Vec::with_capacity(op_count);
        let mut note_tokens: Vec<String> = Vec::new();

        for idx in 0..op_count {
            let actor = match idx {
                0 => actors[0],
                1 => actors[1],
                _ => actors[rng.next_usize(actors.len())],
            };
            let user = UserId::from_uuid(actor.as_uuid());
            let op_id = OpId::from_uuid(rng.next_uuid());
            // Deliberately introduce timestamp ties as well as distinct timestamps.
            let ts = base_ts + 1_000 + ((rng.next_u64() % 5) as i64) * 500;

            let action = match idx {
                // Guarantee at least two concurrent note edits per case to test zero silent loss.
                0 => {
                    let token = format!("note-tok-{case_idx}-A");
                    let edited = base_note.replace("base-line-1", &format!("base-line-1\n{token}"));
                    note_tokens.push(token);
                    DomainAction::UpdateTaskContent {
                        task_id: task_main,
                        title: Some(format!("Title-A-{case_idx}")),
                        notes: Some(edited),
                        assignee_id: FieldPatch::Set(users[0]),
                        source_url: FieldPatch::Unchanged,
                    }
                }
                1 => {
                    let token = format!("note-tok-{case_idx}-B");
                    let overlapping = rng.next_usize(2) == 0;
                    let edited = if overlapping {
                        base_note.replace("base-line-1", &format!("base-line-1\n{token}"))
                    } else {
                        base_note.replace("base-line-3", &format!("base-line-3\n{token}"))
                    };
                    note_tokens.push(token);
                    DomainAction::UpdateTaskContent {
                        task_id: task_main,
                        title: Some(format!("Title-B-{case_idx}")),
                        notes: Some(edited),
                        assignee_id: FieldPatch::Set(users[1]),
                        source_url: FieldPatch::Set(format!("https://example.test/{case_idx}")),
                    }
                }
                _ => match rng.next_usize(15) {
                    0 => DomainAction::AssignDeadline {
                        task_id: task_main,
                        deadline: if rng.next_usize(2) == 0 {
                            Some(today.add_days((1 + rng.next_usize(15)) as i32).unwrap())
                        } else {
                            None
                        },
                    },
                    1 => DomainAction::SetEffort {
                        task_id: task_main,
                        effort_minutes: Some((15 * (1 + rng.next_usize(6))) as u16),
                    },
                    2 => DomainAction::CompleteTask {
                        task_id: task_main,
                        completed_by: user,
                    },
                    3 => DomainAction::CancelTask { task_id: task_main },
                    4 => DomainAction::ReopenTask { task_id: task_main },
                    5 => DomainAction::SetItemTags {
                        target: TagTarget::Task(task_main),
                        tag_ids: if rng.next_usize(2) == 0 {
                            vec![tag_a]
                        } else {
                            vec![tag_b, tag_a]
                        },
                    },
                    6 => {
                        let scheduled = rng.next_usize(2) == 0;
                        DomainAction::AssignPersonalPlan {
                            user_id: user,
                            task_id: task_main,
                            planning: if scheduled {
                                PlanningBucket::Scheduled(today)
                            } else {
                                PlanningBucket::Active
                            },
                            evening_intent: scheduled && rng.next_usize(2) == 0,
                            today_order: if rng.next_usize(3) == 0 {
                                FieldPatch::Clear
                            } else {
                                FieldPatch::Set(
                                    OrderKey::new(format!("a{}", 1 + rng.next_usize(8))).unwrap(),
                                )
                            },
                        }
                    }
                    7 => DomainAction::ReorderItem {
                        context: OrderContext::PersonalToday(user),
                        item_id: Uuid::from(task_main),
                        position: OrderKey::new(format!("b{}", 1 + rng.next_usize(8))).unwrap(),
                    },
                    8 => DomainAction::ReorderItem {
                        context: OrderContext::Project(project_id),
                        item_id: Uuid::from(task_main),
                        position: OrderKey::new(format!("a{}K", 1 + rng.next_usize(7))).unwrap(),
                    },
                    9 => DomainAction::UpdateProject {
                        project_id,
                        title: Some(format!("Proj-{case_idx}-{idx}")),
                        notes: Some(format!(
                            "proj-line-1\nproj-edit-{case_idx}-{idx}\nproj-line-2"
                        )),
                        area_id: FieldPatch::Unchanged,
                        planning: Some(PlanningBucket::Active),
                        deadline: FieldPatch::Unchanged,
                        evening_intent: Some(false),
                    },
                    10 => DomainAction::MoveTask {
                        task_id: task_main,
                        parent: if rng.next_usize(2) == 0 {
                            Some(TaskParent::Project {
                                project_id,
                                heading_id: None,
                            })
                        } else {
                            Some(TaskParent::Area(area_id))
                        },
                        processing: ProcessingState::Processed,
                    },
                    11 => DomainAction::TrashTask { task_id: task_main },
                    12 => DomainAction::RestoreTask { task_id: task_main },
                    13 => DomainAction::PurgeTrashed {
                        target: PurgeTarget::Task(task_trashable),
                    },
                    _ => DomainAction::UpdateTaskContent {
                        task_id: task_trashable,
                        title: Some(format!("Stale-{case_idx}-{idx}")),
                        notes: None,
                        assignee_id: FieldPatch::Unchanged,
                        source_url: FieldPatch::Unchanged,
                    },
                },
            };

            ops.push(make_envelope(
                op_id,
                actor,
                ActorType::Human,
                ts,
                (idx + 1) as u64,
                action,
            ));
        }

        // Run baseline order + reverse + 2 random shuffles and assert byte-identical converged state.
        let mut baseline_state = SyncState::from_workspace(initial_ws.clone());
        let baseline_results = apply_remote_ops(&mut baseline_state, &ops, ctx);
        let baseline_json =
            serde_json::to_string(&baseline_state.to_snapshot()).expect("serialize snapshot");

        // Zero silent loss on concurrent Markdown note edits.
        let converged_notes = &baseline_state.workspace.tasks[&task_main].notes;
        for token in &note_tokens {
            assert!(
                converged_notes.contains(token),
                "case {case_idx}: lost concurrent note token `{token}` in:\n{converged_notes}"
            );
        }

        // Idempotency: replaying every op produces zero state change and Duplicate for all applied ops.
        let state_before_replay = baseline_state.clone();
        let replay_results = apply_remote_ops(&mut baseline_state, &ops, ctx);
        for (orig, replay) in baseline_results.iter().zip(replay_results.iter()) {
            if orig.status == PushOpStatus::Applied {
                assert_eq!(replay.status, PushOpStatus::Duplicate);
                assert_eq!(replay.server_seq, orig.server_seq);
            }
        }
        assert_eq!(
            baseline_state, state_before_replay,
            "case {case_idx}: replaying ops mutated SyncState"
        );

        // Compare against reversed and shuffled permutations.
        for perm_idx in 0..3 {
            let mut perm_ops = ops.clone();
            if perm_idx == 0 {
                perm_ops.reverse();
            } else {
                rng.shuffle(&mut perm_ops);
            }

            let mut perm_state = SyncState::from_workspace(initial_ws.clone());
            let _ = apply_remote_ops(&mut perm_state, &perm_ops, ctx);
            let perm_json =
                serde_json::to_string(&perm_state.to_snapshot()).expect("serialize snapshot");
            assert_eq!(
                perm_json, baseline_json,
                "case {case_idx} perm {perm_idx}: converged snapshot JSON diverged"
            );
            assert_eq!(
                perm_state.workspace, baseline_state.workspace,
                "case {case_idx} perm {perm_idx}: converged WorkspaceState diverged"
            );
            assert_eq!(
                perm_state.tombstones.keys().collect::<Vec<_>>(),
                baseline_state.tombstones.keys().collect::<Vec<_>>(),
                "case {case_idx} perm {perm_idx}: tombstone keys diverged"
            );
        }
    }
}

// ============================================================================
// 6. Reviewer Regression Tests (HLC atomicity, Create* convergence, Checklist
//    tombstones, ConvertTaskToProject, UpdateProject evening_intent, ReorderItem)
// ============================================================================

#[test]
fn regression_hlc_unmutated_on_rejected_ops_and_logical_overflow_distinct_code() {
    let user = ActorId::from_uuid(Uuid::from_u128(9001));
    let task_id = TaskId::from_uuid(Uuid::from_u128(9002));

    let mut state = SyncState::new().with_hlc(HlcClock::from_state(
        HlcTimestamp::new(10_000, 3, 7),
        DEFAULT_MAX_DRIFT_MS,
    ));
    let initial_hlc = state.hlc.clone();

    // 1. Rejected by forbid_hard_delete -> HLC must NOT advance.
    let purge_op = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9101)),
        user,
        ActorType::Human,
        15_000,
        1,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Task(task_id),
        },
    );
    let res = apply_remote_op(
        &mut state,
        &purge_op,
        SyncApplyContext {
            forbid_hard_delete: true,
            now_ms: Some(15_000),
            ..SyncApplyContext::default()
        },
    );
    assert_eq!(res.status, PushOpStatus::Rejected);
    assert_eq!(res.error.unwrap().code, "permission_denied");
    assert_eq!(state.hlc, initial_hlc);

    // 2. Rejected by action.validate() (empty area name) -> HLC must NOT advance.
    let bad_area = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9102)),
        user,
        ActorType::Human,
        16_000,
        2,
        DomainAction::CreateArea {
            area_id: AreaId::from_uuid(Uuid::from_u128(9003)),
            name: "   ".to_string(),
            tag_ids: vec![],
        },
    );
    let res = apply_remote_op(
        &mut state,
        &bad_area,
        SyncApplyContext {
            now_ms: Some(16_000),
            ..SyncApplyContext::default()
        },
    );
    assert_eq!(res.status, PushOpStatus::Rejected);
    assert_eq!(res.error.unwrap().code, "invalid_input");
    assert_eq!(state.hlc, initial_hlc);

    // 3. Rejected inside apply_action_field_merge (not_found) -> HLC must NOT advance.
    let missing_task = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9103)),
        user,
        ActorType::Human,
        17_000,
        3,
        DomainAction::AssignDeadline {
            task_id,
            deadline: None,
        },
    );
    let res = apply_remote_op(
        &mut state,
        &missing_task,
        SyncApplyContext {
            now_ms: Some(17_000),
            ..SyncApplyContext::default()
        },
    );
    assert_eq!(res.status, PushOpStatus::Rejected);
    assert_eq!(res.error.unwrap().code, "not_found");
    assert_eq!(state.hlc, initial_hlc);

    // 4. HlcError::LogicalOverflow maps to distinct `hlc_logical_overflow` error code.
    let mut overflow_state = SyncState::new().with_hlc(HlcClock::from_state(
        HlcTimestamp::new(20_000, u16::MAX, 1),
        DEFAULT_MAX_DRIFT_MS,
    ));
    let overflow_hlc_before = overflow_state.hlc.clone();
    let create_op = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9104)),
        user,
        ActorType::Human,
        20_000,
        4,
        DomainAction::CreateTask {
            task_id,
            title: "Overflow test".to_string(),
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
    let res = apply_remote_op(
        &mut overflow_state,
        &create_op,
        SyncApplyContext {
            now_ms: Some(20_000),
            ..SyncApplyContext::default()
        },
    );
    assert_eq!(res.status, PushOpStatus::Rejected);
    assert_eq!(res.error.unwrap().code, "hlc_logical_overflow");
    assert_eq!(overflow_state.hlc, overflow_hlc_before);
}

#[test]
fn regression_concurrent_create_ops_converge_across_permutations() {
    let actor_a = ActorId::from_uuid(Uuid::from_u128(8001));
    let actor_b = ActorId::from_uuid(Uuid::from_u128(8002));
    let area_id = AreaId::from_uuid(Uuid::from_u128(8100));
    let project_id = ProjectId::from_uuid(Uuid::from_u128(8200));
    let heading_id = HeadingId::from_uuid(Uuid::from_u128(8300));
    let task_id = TaskId::from_uuid(Uuid::from_u128(8400));
    let tag_a = TagId::from_uuid(Uuid::from_u128(8501));
    let tag_b = TagId::from_uuid(Uuid::from_u128(8502));
    let ctx = SyncApplyContext::default();

    // Concurrent CreateArea ops with same area_id and identical timestamp (actor tie-break).
    let area_ops = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(8601)),
            actor_a,
            ActorType::Human,
            5_000,
            1,
            DomainAction::CreateArea {
                area_id,
                name: "Area A".to_string(),
                tag_ids: vec![tag_a],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(8602)),
            actor_b,
            ActorType::Human,
            5_000,
            1,
            DomainAction::CreateArea {
                area_id,
                name: "Area B".to_string(),
                tag_ids: vec![tag_b],
            },
        ),
    ];

    // Concurrent CreateProject ops with same project_id and distinct notes.
    let project_ops = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(8603)),
            actor_a,
            ActorType::Human,
            6_000,
            2,
            DomainAction::CreateProject {
                project_id,
                title: "Proj A".to_string(),
                notes: "Project notes from A".to_string(),
                area_id: Some(area_id),
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: vec![tag_a],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(8604)),
            actor_b,
            ActorType::Human,
            6_500,
            2,
            DomainAction::CreateProject {
                project_id,
                title: "Proj B".to_string(),
                notes: "Project notes from B".to_string(),
                area_id: Some(area_id),
                planning: PlanningBucket::Someday,
                deadline: Some(CalendarDate::new(2026, 12, 15).unwrap()),
                tag_ids: vec![tag_b],
            },
        ),
    ];

    // Concurrent CreateHeading ops with same heading_id.
    let heading_ops = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(8605)),
            actor_a,
            ActorType::Human,
            7_000,
            3,
            DomainAction::CreateHeading {
                heading_id,
                project_id,
                title: "Heading Older".to_string(),
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(8606)),
            actor_b,
            ActorType::Human,
            7_500,
            3,
            DomainAction::CreateHeading {
                heading_id,
                project_id,
                title: "Heading Newer".to_string(),
            },
        ),
    ];

    // Concurrent CreateTask ops with same task_id and distinct notes.
    let task_ops = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(8607)),
            actor_a,
            ActorType::Human,
            8_000,
            4,
            DomainAction::CreateTask {
                task_id,
                title: "Task A".to_string(),
                notes: "Task notes from A".to_string(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: Some(heading_id),
                }),
                deadline: None,
                effort_minutes: Some(30),
                assignee_id: None,
                source_url: None,
                tag_ids: vec![tag_a],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(8608)),
            actor_b,
            ActorType::Human,
            8_000,
            4,
            DomainAction::CreateTask {
                task_id,
                title: "Task B".to_string(),
                notes: "Task notes from B".to_string(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: Some(heading_id),
                }),
                deadline: Some(CalendarDate::new(2026, 12, 10).unwrap()),
                effort_minutes: Some(60),
                assignee_id: None,
                source_url: None,
                tag_ids: vec![tag_b],
            },
        ),
    ];

    let mut fwd = SyncState::new();
    let _ = apply_remote_ops(&mut fwd, &area_ops, ctx);
    let _ = apply_remote_ops(&mut fwd, &project_ops, ctx);
    let _ = apply_remote_ops(&mut fwd, &heading_ops, ctx);
    let _ = apply_remote_ops(&mut fwd, &task_ops, ctx);

    let mut rev = SyncState::new();
    let mut rev_area = area_ops;
    rev_area.reverse();
    let mut rev_project = project_ops;
    rev_project.reverse();
    let mut rev_heading = heading_ops;
    rev_heading.reverse();
    let mut rev_task = task_ops;
    rev_task.reverse();
    let _ = apply_remote_ops(&mut rev, &rev_area, ctx);
    let _ = apply_remote_ops(&mut rev, &rev_project, ctx);
    let _ = apply_remote_ops(&mut rev, &rev_heading, ctx);
    let _ = apply_remote_ops(&mut rev, &rev_task, ctx);

    assert_eq!(fwd.workspace, rev.workspace);
    assert_eq!(
        serde_json::to_string(&fwd.to_snapshot()).unwrap(),
        serde_json::to_string(&rev.to_snapshot()).unwrap()
    );
    assert_eq!(fwd.workspace.areas[&area_id].name, "Area B");
    assert_eq!(fwd.workspace.projects[&project_id].title, "Proj B");
    assert!(
        fwd.workspace.projects[&project_id]
            .notes
            .contains("Project notes from A")
    );
    assert!(
        fwd.workspace.projects[&project_id]
            .notes
            .contains("Project notes from B")
    );
    assert_eq!(fwd.workspace.headings[&heading_id].title, "Heading Newer");
    assert_eq!(fwd.workspace.tasks[&task_id].title, "Task B");
    assert!(
        fwd.workspace.tasks[&task_id]
            .notes
            .contains("Task notes from A")
    );
    assert!(
        fwd.workspace.tasks[&task_id]
            .notes
            .contains("Task notes from B")
    );
}

#[test]
fn regression_checklist_delete_is_irreversible_tombstone_across_all_permutations() {
    let actor = ActorId::from_uuid(Uuid::from_u128(7001));
    let task_id = TaskId::from_uuid(Uuid::from_u128(7002));
    let item_id = ChecklistItemId::from_uuid(Uuid::from_u128(7003));
    let ctx = SyncApplyContext::default();

    let mut base = SyncState::new();
    let setup = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(7100)),
            actor,
            ActorType::Human,
            1_000,
            1,
            DomainAction::CreateTask {
                task_id,
                title: "Parent task".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: None,
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(7101)),
            actor,
            ActorType::Human,
            1_050,
            2,
            DomainAction::UpsertChecklistItem {
                item_id,
                task_id,
                text: "Initial step".to_string(),
                completed: false,
            },
        ),
    ];
    let _ = apply_remote_ops(&mut base, &setup, ctx);

    let upsert_100 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(7201)),
        actor,
        ActorType::Human,
        2_100,
        3,
        DomainAction::UpsertChecklistItem {
            item_id,
            task_id,
            text: "Edit 100".to_string(),
            completed: false,
        },
    );
    let delete_200 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(7202)),
        actor,
        ActorType::Human,
        2_200,
        4,
        DomainAction::DeleteChecklistItem { item_id },
    );
    let upsert_300 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(7203)),
        actor,
        ActorType::Human,
        2_300,
        5,
        DomainAction::UpsertChecklistItem {
            item_id,
            task_id,
            text: "Edit 300".to_string(),
            completed: true,
        },
    );
    let toggle_400 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(7204)),
        actor,
        ActorType::Human,
        2_400,
        6,
        DomainAction::ToggleChecklistItem {
            item_id,
            completed: true,
        },
    );

    let perms = [
        vec![upsert_100.clone(), delete_200.clone(), upsert_300.clone()],
        vec![upsert_100.clone(), upsert_300.clone(), delete_200.clone()],
        vec![delete_200.clone(), upsert_100.clone(), upsert_300.clone()],
        vec![upsert_300.clone(), delete_200.clone(), upsert_100.clone()],
    ];

    for (idx, ops) in perms.iter().enumerate() {
        let mut s = base.clone();
        let _ = apply_remote_ops(&mut s, ops, ctx);
        assert!(
            !s.workspace.checklist_items.contains_key(&item_id),
            "perm {idx}: checklist item resurrected"
        );
        assert!(
            s.is_purged(EntityKind::ChecklistItem, Uuid::from(item_id)),
            "perm {idx}: checklist tombstone missing"
        );

        // ToggleChecklistItem after purge must return tombstone_conflict (not not_found).
        let toggle_res = apply_remote_op(&mut s, &toggle_400, ctx);
        assert_eq!(toggle_res.status, PushOpStatus::Rejected);
        assert_eq!(toggle_res.error.unwrap().code, "tombstone_conflict");
    }
}

#[test]
fn regression_convert_task_to_project_promotes_checklist_inherits_area_plan_and_tombstones() {
    let actor = ActorId::from_uuid(Uuid::from_u128(6001));
    let user = UserId::from_uuid(actor.as_uuid());
    let area_id = AreaId::from_uuid(Uuid::from_u128(6010));
    let task_id = TaskId::from_uuid(Uuid::from_u128(6020));
    let item1 = ChecklistItemId::from_uuid(Uuid::from_u128(6031));
    let item2 = ChecklistItemId::from_uuid(Uuid::from_u128(6032));
    let new_project_id = ProjectId::from_uuid(Uuid::from_u128(6040));
    let existing_project_id = ProjectId::from_uuid(Uuid::from_u128(6041));
    let today = CalendarDate::new(2026, 11, 27).unwrap();
    let ctx = SyncApplyContext {
        today: Some(today),
        ..SyncApplyContext::default()
    };

    let mut state = SyncState::new();
    let setup = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(6101)),
            actor,
            ActorType::Human,
            1_000,
            1,
            DomainAction::CreateArea {
                area_id,
                name: "Engineering".to_string(),
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(6102)),
            actor,
            ActorType::Human,
            1_010,
            2,
            DomainAction::CreateProject {
                project_id: existing_project_id,
                title: "Existing".to_string(),
                notes: String::new(),
                area_id: Some(area_id),
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(6103)),
            actor,
            ActorType::Human,
            1_020,
            3,
            DomainAction::CreateTask {
                task_id,
                title: "Ship sync".to_string(),
                notes: "Sync notes".to_string(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id: existing_project_id,
                    heading_id: None,
                }),
                deadline: Some(today),
                effort_minutes: Some(90),
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(6104)),
            actor,
            ActorType::Human,
            1_030,
            4,
            DomainAction::AssignPersonalPlan {
                user_id: user,
                task_id,
                planning: PlanningBucket::Scheduled(today),
                evening_intent: true,
                today_order: FieldPatch::Unchanged,
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(6105)),
            actor,
            ActorType::Human,
            1_040,
            5,
            DomainAction::UpsertChecklistItem {
                item_id: item1,
                task_id,
                text: "Second by order".to_string(),
                completed: true,
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(6106)),
            actor,
            ActorType::Human,
            1_050,
            6,
            DomainAction::UpsertChecklistItem {
                item_id: item2,
                task_id,
                text: "First by order".to_string(),
                completed: false,
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(6107)),
            actor,
            ActorType::Human,
            1_060,
            7,
            DomainAction::ReorderItem {
                context: OrderContext::Checklist(task_id),
                item_id: Uuid::from(item2),
                position: OrderKey::new("a0").unwrap(),
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(6108)),
            actor,
            ActorType::Human,
            1_070,
            8,
            DomainAction::ReorderItem {
                context: OrderContext::Checklist(task_id),
                item_id: Uuid::from(item1),
                position: OrderKey::new("a1").unwrap(),
            },
        ),
    ];
    let res = apply_remote_ops(&mut state, &setup, ctx);
    assert!(res.iter().all(|r| r.status == PushOpStatus::Applied));

    // Guard: converting into an existing project_id is rejected without mutating state.
    let collide_op = make_envelope(
        OpId::from_uuid(Uuid::from_u128(6109)),
        actor,
        ActorType::Human,
        1_100,
        9,
        DomainAction::ConvertTaskToProject {
            task_id,
            new_project_id: existing_project_id,
            area_id: None,
        },
    );
    let collide_res = apply_remote_op(&mut state, &collide_op, ctx);
    assert_eq!(collide_res.status, PushOpStatus::Rejected);
    assert_eq!(collide_res.error.unwrap().code, "invalid_transition");
    assert!(state.workspace.tasks.contains_key(&task_id));

    // Convert with area_id: None -> inherits parent project's Area and actor's plan.
    let convert_op_id = OpId::from_uuid(Uuid::from_u128(6110));
    let convert_op = make_envelope(
        convert_op_id,
        actor,
        ActorType::Human,
        1_200,
        10,
        DomainAction::ConvertTaskToProject {
            task_id,
            new_project_id,
            area_id: None,
        },
    );
    let convert_res = apply_remote_op(&mut state, &convert_op, ctx);
    assert_eq!(convert_res.status, PushOpStatus::Applied);

    let proj = &state.workspace.projects[&new_project_id];
    assert_eq!(proj.area_id, Some(area_id));
    assert_eq!(proj.planning, PlanningBucket::Scheduled(today));
    assert!(proj.evening_intent);

    // Checklist items promoted into deterministic child tasks in checklist order.
    let expected_child_first = TaskId::from_uuid(Uuid::new_v5(
        &convert_op_id.as_uuid(),
        item2.as_uuid().as_bytes(),
    ));
    let expected_child_second = TaskId::from_uuid(Uuid::new_v5(
        &convert_op_id.as_uuid(),
        item1.as_uuid().as_bytes(),
    ));
    let ordered_children = state.ordered_entries(OrderContext::Project(new_project_id));
    assert_eq!(ordered_children.len(), 2);
    assert_eq!(
        ordered_children[0].item_id,
        Uuid::from(expected_child_first)
    );
    assert_eq!(
        ordered_children[1].item_id,
        Uuid::from(expected_child_second)
    );
    assert_eq!(
        state.workspace.tasks[&expected_child_first].title,
        "First by order"
    );
    assert_eq!(
        state.workspace.tasks[&expected_child_first].lifecycle,
        LifecycleState::Open
    );
    assert_eq!(
        state.workspace.tasks[&expected_child_second].title,
        "Second by order"
    );
    assert!(matches!(
        state.workspace.tasks[&expected_child_second].lifecycle,
        LifecycleState::Completed { .. }
    ));

    // Source task is tombstoned so stale offline edits reject with tombstone_conflict.
    assert!(state.is_purged(EntityKind::Task, Uuid::from(task_id)));
    let stale = make_envelope(
        OpId::from_uuid(Uuid::from_u128(6111)),
        actor,
        ActorType::Human,
        1_300,
        11,
        DomainAction::UpdateTaskContent {
            task_id,
            title: Some("Stale".to_string()),
            notes: None,
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );
    let stale_res = apply_remote_op(&mut state, &stale, ctx);
    assert_eq!(stale_res.status, PushOpStatus::Rejected);
    assert_eq!(stale_res.error.unwrap().code, "tombstone_conflict");
}

#[test]
fn regression_update_project_validates_evening_intent_invariants() {
    let actor = ActorId::from_uuid(Uuid::from_u128(5001));
    let project_id = ProjectId::from_uuid(Uuid::from_u128(5010));
    let today = CalendarDate::new(2026, 11, 27).unwrap();
    let tomorrow = today.add_days(1).unwrap();
    let ctx = SyncApplyContext {
        today: Some(today),
        ..SyncApplyContext::default()
    };

    let mut state = SyncState::new();
    let create = make_envelope(
        OpId::from_uuid(Uuid::from_u128(5101)),
        actor,
        ActorType::Human,
        1_000,
        1,
        DomainAction::CreateProject {
            project_id,
            title: "Launch".to_string(),
            notes: String::new(),
            area_id: None,
            planning: PlanningBucket::Active,
            deadline: None,
            tag_ids: vec![],
        },
    );
    assert_eq!(
        apply_remote_op(&mut state, &create, ctx).status,
        PushOpStatus::Applied
    );

    // Reject evening_intent=true on Active project.
    let bad_active = make_envelope(
        OpId::from_uuid(Uuid::from_u128(5102)),
        actor,
        ActorType::Human,
        1_100,
        2,
        DomainAction::UpdateProject {
            project_id,
            title: None,
            notes: None,
            area_id: FieldPatch::Unchanged,
            planning: None,
            deadline: FieldPatch::Unchanged,
            evening_intent: Some(true),
        },
    );
    let res = apply_remote_op(&mut state, &bad_active, ctx);
    assert_eq!(res.status, PushOpStatus::Rejected);
    assert_eq!(res.error.unwrap().code, "invalid_transition");
    assert!(!state.workspace.projects[&project_id].evening_intent);

    // Reject evening_intent=true when scheduled on tomorrow (not today).
    let bad_tomorrow = make_envelope(
        OpId::from_uuid(Uuid::from_u128(5103)),
        actor,
        ActorType::Human,
        1_200,
        3,
        DomainAction::UpdateProject {
            project_id,
            title: None,
            notes: None,
            area_id: FieldPatch::Unchanged,
            planning: Some(PlanningBucket::Scheduled(tomorrow)),
            deadline: FieldPatch::Unchanged,
            evening_intent: Some(true),
        },
    );
    let res = apply_remote_op(&mut state, &bad_tomorrow, ctx);
    assert_eq!(res.status, PushOpStatus::Rejected);
    assert_eq!(res.error.unwrap().code, "invalid_transition");
    assert_eq!(
        state.workspace.projects[&project_id].planning,
        PlanningBucket::Active
    );

    // Accept evening_intent=true when scheduled on today, then clear on move to Someday.
    let good_today = make_envelope(
        OpId::from_uuid(Uuid::from_u128(5104)),
        actor,
        ActorType::Human,
        1_300,
        4,
        DomainAction::UpdateProject {
            project_id,
            title: None,
            notes: None,
            area_id: FieldPatch::Unchanged,
            planning: Some(PlanningBucket::Scheduled(today)),
            deadline: FieldPatch::Unchanged,
            evening_intent: Some(true),
        },
    );
    assert_eq!(
        apply_remote_op(&mut state, &good_today, ctx).status,
        PushOpStatus::Applied
    );
    assert!(state.workspace.projects[&project_id].evening_intent);

    let move_someday = make_envelope(
        OpId::from_uuid(Uuid::from_u128(5105)),
        actor,
        ActorType::Human,
        1_400,
        5,
        DomainAction::UpdateProject {
            project_id,
            title: None,
            notes: None,
            area_id: FieldPatch::Unchanged,
            planning: Some(PlanningBucket::Someday),
            deadline: FieldPatch::Unchanged,
            evening_intent: None,
        },
    );
    assert_eq!(
        apply_remote_op(&mut state, &move_someday, ctx).status,
        PushOpStatus::Applied
    );
    assert_eq!(
        state.workspace.projects[&project_id].planning,
        PlanningBucket::Someday
    );
    assert!(!state.workspace.projects[&project_id].evening_intent);
}

#[test]
fn regression_reorder_personal_today_and_missing_heading_guards() {
    let owner = ActorId::from_uuid(Uuid::from_u128(4001));
    let viewer = ActorId::from_uuid(Uuid::from_u128(4002));
    let outsider = ActorId::from_uuid(Uuid::from_u128(4003));
    let owner_uid = UserId::from_uuid(owner.as_uuid());
    let viewer_uid = UserId::from_uuid(viewer.as_uuid());
    let outsider_uid = UserId::from_uuid(outsider.as_uuid());

    let project_id = ProjectId::from_uuid(Uuid::from_u128(4010));
    let task_id = TaskId::from_uuid(Uuid::from_u128(4020));
    let purged_task_id = TaskId::from_uuid(Uuid::from_u128(4021));
    let missing_heading_id = HeadingId::from_uuid(Uuid::from_u128(4030));

    let mut ws = crate::reducer::WorkspaceState::new();
    let ts = Timestamp::from_millis(1_000);
    ws.projects.insert(
        project_id,
        Project {
            id: project_id,
            title: "Shared".to_string(),
            notes: String::new(),
            area_id: None,
            planning: PlanningBucket::Active,
            deadline: None,
            evening_intent: false,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            tag_ids: vec![],
            created_by: owner_uid,
            updated_by: owner_uid,
            created_at: ts,
            updated_at: ts,
        },
    );
    ws.tasks.insert(
        task_id,
        Task {
            id: task_id,
            title: "Shared task".to_string(),
            notes: String::new(),
            processing: ProcessingState::Processed,
            parent: Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }),
            deadline: None,
            effort_minutes: None,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            assignee_id: None,
            created_by: owner_uid,
            updated_by: owner_uid,
            completed_by: None,
            repeat_occurrence: None,
            source_url: None,
            tag_ids: vec![],
            created_at: ts,
            updated_at: ts,
        },
    );
    ws.tasks.insert(
        purged_task_id,
        Task {
            id: purged_task_id,
            title: "To purge".to_string(),
            notes: String::new(),
            processing: ProcessingState::Processed,
            parent: None,
            deadline: None,
            effort_minutes: None,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: Some(ts),
            assignee_id: None,
            created_by: owner_uid,
            updated_by: owner_uid,
            completed_by: None,
            repeat_occurrence: None,
            source_url: None,
            tag_ids: vec![],
            created_at: ts,
            updated_at: ts,
        },
    );
    ws.share_grants.insert(
        (ShareScope::Project(project_id), owner_uid),
        ShareGrant {
            scope: ShareScope::Project(project_id),
            user_id: owner_uid,
            role: ShareRole::Owner,
            granted_by: owner_uid,
            created_at: ts,
            updated_at: ts,
        },
    );
    ws.share_grants.insert(
        (ShareScope::Project(project_id), viewer_uid),
        ShareGrant {
            scope: ShareScope::Project(project_id),
            user_id: viewer_uid,
            role: ShareRole::Viewer,
            granted_by: owner_uid,
            created_at: ts,
            updated_at: ts,
        },
    );

    let mut state = SyncState::from_workspace(ws);
    let ctx = SyncApplyContext::default();

    // Purge `purged_task_id`.
    let purge = make_envelope(
        OpId::from_uuid(Uuid::from_u128(4100)),
        owner,
        ActorType::Human,
        1_100,
        1,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Task(purged_task_id),
        },
    );
    assert_eq!(
        apply_remote_op(&mut state, &purge, ctx).status,
        PushOpStatus::Applied
    );

    // 1. PersonalToday reorder on purged task -> tombstone_conflict.
    let reorder_purged = make_envelope(
        OpId::from_uuid(Uuid::from_u128(4101)),
        owner,
        ActorType::Human,
        1_200,
        2,
        DomainAction::ReorderItem {
            context: OrderContext::PersonalToday(owner_uid),
            item_id: Uuid::from(purged_task_id),
            position: OrderKey::new("a0").unwrap(),
        },
    );
    let res = apply_remote_op(&mut state, &reorder_purged, ctx);
    assert_eq!(res.status, PushOpStatus::Rejected);
    assert_eq!(res.error.unwrap().code, "tombstone_conflict");

    // 2. PersonalToday reorder by outsider (no grant on shared project) -> permission_denied.
    let reorder_outsider = make_envelope(
        OpId::from_uuid(Uuid::from_u128(4102)),
        outsider,
        ActorType::Human,
        1_300,
        1,
        DomainAction::ReorderItem {
            context: OrderContext::PersonalToday(outsider_uid),
            item_id: Uuid::from(task_id),
            position: OrderKey::new("a0").unwrap(),
        },
    );
    let res = apply_remote_op(&mut state, &reorder_outsider, ctx);
    assert_eq!(res.status, PushOpStatus::Rejected);
    assert_eq!(res.error.unwrap().code, "permission_denied");

    // 3. PersonalToday reorder by Viewer on shared project task -> allowed!
    let reorder_viewer = make_envelope(
        OpId::from_uuid(Uuid::from_u128(4103)),
        viewer,
        ActorType::Human,
        1_400,
        1,
        DomainAction::ReorderItem {
            context: OrderContext::PersonalToday(viewer_uid),
            item_id: Uuid::from(task_id),
            position: OrderKey::new("a0").unwrap(),
        },
    );
    assert_eq!(
        apply_remote_op(&mut state, &reorder_viewer, ctx).status,
        PushOpStatus::Applied
    );

    // 4. Reorder on missing Heading -> not_found.
    let reorder_missing_heading = make_envelope(
        OpId::from_uuid(Uuid::from_u128(4104)),
        owner,
        ActorType::Human,
        1_500,
        3,
        DomainAction::ReorderItem {
            context: OrderContext::Heading(missing_heading_id),
            item_id: Uuid::from(task_id),
            position: OrderKey::new("a0").unwrap(),
        },
    );
    let res = apply_remote_op(&mut state, &reorder_missing_heading, ctx);
    assert_eq!(res.status, PushOpStatus::Rejected);
    assert_eq!(res.error.unwrap().code, "not_found");
}

// ============================================================================
// 7. QA Edge-Case & Security/Convergence Tests
// ============================================================================

#[test]
fn qa_compact_tombstones_retention_boundaries_and_metadata_cleanup() {
    let actor = ActorId::from_uuid(Uuid::from_u128(9501));
    let purged_id = TaskId::from_uuid(Uuid::from_u128(9502));
    let soft_trashed_id = TaskId::from_uuid(Uuid::from_u128(9503));
    let live_id = TaskId::from_uuid(Uuid::from_u128(9504));
    let ctx = SyncApplyContext::default();

    let mut state = SyncState::new();
    let setup = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(9511)),
            actor,
            ActorType::Human,
            1_000,
            1,
            DomainAction::CreateTask {
                task_id: purged_id,
                title: "Purge me".to_string(),
                notes: "Will be compacted".to_string(),
                processing: ProcessingState::Processed,
                parent: None,
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(9512)),
            actor,
            ActorType::Human,
            1_500,
            2,
            DomainAction::TrashTask { task_id: purged_id },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(9513)),
            actor,
            ActorType::Human,
            2_000,
            3,
            DomainAction::PurgeTrashed {
                target: PurgeTarget::Task(purged_id),
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(9514)),
            actor,
            ActorType::Human,
            1_100,
            4,
            DomainAction::CreateTask {
                task_id: soft_trashed_id,
                title: "Soft trashed".to_string(),
                notes: "Keep me".to_string(),
                processing: ProcessingState::Processed,
                parent: None,
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(9515)),
            actor,
            ActorType::Human,
            1_600,
            5,
            DomainAction::TrashTask {
                task_id: soft_trashed_id,
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(9516)),
            actor,
            ActorType::Human,
            1_200,
            6,
            DomainAction::CreateTask {
                task_id: live_id,
                title: "Live".to_string(),
                notes: "Stay alive".to_string(),
                processing: ProcessingState::Processed,
                parent: None,
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
    ];
    let res = apply_remote_ops(&mut state, &setup, ctx);
    assert!(res.iter().all(|r| r.status == PushOpStatus::Applied));

    let purged_uuid = Uuid::from(purged_id);
    let soft_uuid = Uuid::from(soft_trashed_id);
    let live_uuid = Uuid::from(live_id);

    // Clock skew (now_ms < purged_at) must not compact even when retention_days == 0.
    assert_eq!(
        state.compact_tombstones(Timestamp::from_millis(1_999), 0),
        0
    );
    assert!(state.is_purged(EntityKind::Task, purged_uuid));

    // Saturating retention_days == u32::MAX must not overflow or compact.
    assert_eq!(
        state.compact_tombstones(Timestamp::from_millis(2_000 + 365 * MS_PER_DAY), u32::MAX),
        0
    );

    // Exact boundary - 1ms must retain tombstone, note_states, and field_clocks.
    let one_ms_before = Timestamp::from_millis(2_000 + 90 * MS_PER_DAY - 1);
    assert_eq!(
        state.compact_tombstones(one_ms_before, DEFAULT_TOMBSTONE_RETENTION_DAYS),
        0
    );
    assert!(state.is_purged(EntityKind::Task, purged_uuid));
    assert!(
        state
            .note_states
            .contains_key(&(EntityKind::Task, purged_uuid))
    );
    assert!(
        state
            .field_clocks
            .keys()
            .any(|&(k, id, _)| k == EntityKind::Task && id == purged_uuid)
    );

    // Exact boundary compacts tombstone + note_states + field_clocks, preserving other entities.
    let exact_boundary = Timestamp::from_millis(2_000 + 90 * MS_PER_DAY);
    assert_eq!(
        state.compact_tombstones(exact_boundary, DEFAULT_TOMBSTONE_RETENTION_DAYS),
        1
    );
    assert!(!state.is_purged(EntityKind::Task, purged_uuid));
    assert!(
        !state
            .note_states
            .contains_key(&(EntityKind::Task, purged_uuid))
    );
    assert!(
        !state
            .field_clocks
            .keys()
            .any(|&(k, id, _)| k == EntityKind::Task && id == purged_uuid)
    );

    // Soft-trashed entity is never compacted even with retention_days == 0.
    assert_eq!(
        state.compact_tombstones(Timestamp::from_millis(2_000 + 500 * MS_PER_DAY), 0),
        0
    );
    assert!(
        state
            .tombstones
            .contains_key(&(EntityKind::Task, soft_uuid))
    );
    assert!(
        state
            .note_states
            .contains_key(&(EntityKind::Task, soft_uuid))
    );
    assert!(
        state
            .note_states
            .contains_key(&(EntityKind::Task, live_uuid))
    );
}

#[test]
fn qa_multibyte_utf8_markdown_3way_clean_merge_and_commutative_conflicts() {
    let base = "# 🚀 計画 (Café)\n- 項目一 👨‍👩‍👧‍👦\n\n## ملاحظات\n- Résumé\n";
    let ours = "# 🚀 計画 (Café)\n- 項目一 👨‍👩‍👧‍👦\n- 項目二 🎯\n\n## ملاحظات\n- Résumé\n";
    let theirs = "# 🚀 計画 (Café)\n- 項目一 👨‍👩‍👧‍👦\n\n## ملاحظات\n- Résumé\n- 新規メモ 🌙\n";

    let clean_ab = merge_notes_3way(base, ours, theirs);
    let clean_ba = merge_notes_3way(base, theirs, ours);
    assert_eq!(clean_ab, clean_ba);
    assert!(!clean_ab.had_conflict);
    assert_eq!(
        clean_ab.merged,
        "# 🚀 計画 (Café)\n- 項目一 👨‍👩‍👧‍👦\n- 項目二 🎯\n\n## ملاحظات\n- Résumé\n- 新規メモ 🌙\n"
    );

    // Overlapping multibyte edits conflict deterministically and commutatively without data loss.
    let c_a = "# 🚀 計画 (Café)\n- アリス変更 🌸\n\n## ملاحظات\n- Résumé\n";
    let c_b = "# 🚀 計画 (Café)\n- ボブ変更 🌊\n\n## ملاحظات\n- Résumé\n";
    let conf_ab = merge_notes_3way(base, c_a, c_b);
    let conf_ba = merge_notes_3way(base, c_b, c_a);
    assert_eq!(conf_ab, conf_ba);
    assert!(conf_ab.had_conflict);
    assert!(conf_ab.merged.contains("アリス変更 🌸"));
    assert!(conf_ab.merged.contains("ボブ変更 🌊"));
    assert!(conf_ab.merged.contains(CONFLICT_START_MARKER));
    assert!(conf_ab.merged.contains(CONFLICT_SEPARATOR_MARKER));
    assert!(conf_ab.merged.contains(CONFLICT_END_MARKER));

    // Three concurrent multibyte edits converge identically across all 6 permutations.
    let s1 = FieldStamp::new(
        Timestamp::from_millis(100),
        0,
        ActorId::from_uuid(Uuid::from_u128(1)),
        OpId::from_uuid(Uuid::from_u128(11)),
    );
    let s2 = FieldStamp::new(
        Timestamp::from_millis(100),
        0,
        ActorId::from_uuid(Uuid::from_u128(2)),
        OpId::from_uuid(Uuid::from_u128(12)),
    );
    let s3 = FieldStamp::new(
        Timestamp::from_millis(100),
        0,
        ActorId::from_uuid(Uuid::from_u128(3)),
        OpId::from_uuid(Uuid::from_u128(13)),
    );
    let edits = [
        (s1, c_a.to_string()),
        (s2, c_b.to_string()),
        (s3, theirs.to_string()),
    ];
    let perms = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];
    let mut expected: Option<NoteMergeResult> = None;
    for perm in perms {
        let mut st = NoteMergeState::new(base.to_string());
        let mut last = None;
        for idx in perm {
            last = Some(st.record_edit(edits[idx].0, edits[idx].1.clone()));
        }
        let res = last.unwrap();
        assert!(res.had_conflict);
        assert!(res.merged.contains("アリス変更 🌸"));
        assert!(res.merged.contains("ボブ変更 🌊"));
        assert!(res.merged.contains("新規メモ 🌙"));
        if let Some(exp) = &expected {
            assert_eq!(&res, exp);
        } else {
            expected = Some(res);
        }
    }
}

#[test]
fn qa_concurrent_create_task_and_update_task_notes_converge_across_causal_orders() {
    let actor_a = ActorId::from_uuid(Uuid::from_u128(9601));
    let actor_b = ActorId::from_uuid(Uuid::from_u128(9602));
    let actor_c = ActorId::from_uuid(Uuid::from_u128(9603));
    let task_id = TaskId::from_uuid(Uuid::from_u128(9610));
    let ctx = SyncApplyContext::default();

    let create_a = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9621)),
        actor_a,
        ActorType::Human,
        1_000,
        1,
        DomainAction::CreateTask {
            task_id,
            title: "Task A".to_string(),
            notes: "Note from Create A 🚀".to_string(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: Some(15),
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
    );
    let create_b = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9622)),
        actor_b,
        ActorType::Human,
        1_500,
        1,
        DomainAction::CreateTask {
            task_id,
            title: "Task B".to_string(),
            notes: "Note from Create B 🌸".to_string(),
            processing: ProcessingState::Processed,
            parent: None,
            deadline: None,
            effort_minutes: Some(30),
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
    );
    let update_c = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9623)),
        actor_c,
        ActorType::Human,
        2_000,
        1,
        DomainAction::UpdateTaskContent {
            task_id,
            title: Some("Updated Title".to_string()),
            notes: Some("Note from Update C 📝".to_string()),
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );

    // All causal permutations where at least one CreateTask precedes UpdateTaskContent.
    let orders = [
        vec![create_a.clone(), create_b.clone(), update_c.clone()],
        vec![create_a.clone(), update_c.clone(), create_b.clone()],
        vec![create_b.clone(), create_a.clone(), update_c.clone()],
        vec![create_b.clone(), update_c.clone(), create_a.clone()],
    ];
    let mut baseline: Option<crate::reducer::WorkspaceState> = None;
    for (idx, ops) in orders.iter().enumerate() {
        let mut st = SyncState::new();
        let res = apply_remote_ops(&mut st, ops, ctx);
        assert!(res.iter().all(|r| r.status == PushOpStatus::Applied));
        let notes = &st.workspace.tasks[&task_id].notes;
        assert!(notes.contains("Note from Create A 🚀"), "order {idx}");
        assert!(notes.contains("Note from Create B 🌸"), "order {idx}");
        assert!(notes.contains("Note from Update C 📝"), "order {idx}");
        if let Some(exp) = &baseline {
            assert_eq!(&st.workspace, exp, "causal order {idx} diverged");
        } else {
            baseline = Some(st.workspace);
        }
    }
}

#[test]
fn qa_out_of_order_purge_rejects_stale_update_and_stale_reorder_across_contexts() {
    let actor = ActorId::from_uuid(Uuid::from_u128(9701));
    let area_id = AreaId::from_uuid(Uuid::from_u128(9702));
    let project_id = ProjectId::from_uuid(Uuid::from_u128(9703));
    let heading_id = HeadingId::from_uuid(Uuid::from_u128(9704));
    let task_id = TaskId::from_uuid(Uuid::from_u128(9705));
    let ctx = SyncApplyContext::default();

    let mut base = SyncState::new();
    let setup = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(9711)),
            actor,
            ActorType::Human,
            1_000,
            1,
            DomainAction::CreateArea {
                area_id,
                name: "Work".to_string(),
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(9712)),
            actor,
            ActorType::Human,
            1_010,
            2,
            DomainAction::CreateProject {
                project_id,
                title: "Proj".to_string(),
                notes: String::new(),
                area_id: Some(area_id),
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(9713)),
            actor,
            ActorType::Human,
            1_020,
            3,
            DomainAction::CreateHeading {
                heading_id,
                project_id,
                title: "Section".to_string(),
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(9714)),
            actor,
            ActorType::Human,
            1_030,
            4,
            DomainAction::CreateTask {
                task_id,
                title: "Task to purge".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: Some(heading_id),
                }),
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(9715)),
            actor,
            ActorType::Human,
            1_040,
            5,
            DomainAction::TrashTask { task_id },
        ),
    ];
    let res = apply_remote_ops(&mut base, &setup, ctx);
    assert!(res.iter().all(|r| r.status == PushOpStatus::Applied));

    let purge_op = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9720)),
        actor,
        ActorType::Human,
        2_000,
        6,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Task(task_id),
        },
    );
    let stale_update = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9721)),
        actor,
        ActorType::Human,
        1_500,
        7,
        DomainAction::UpdateTaskContent {
            task_id,
            title: Some("Stale edit".to_string()),
            notes: None,
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );

    // Out-of-order Purge + stale UpdateTaskContent converge identically.
    let mut s_purge_first = base.clone();
    let r1 = apply_remote_ops(
        &mut s_purge_first,
        &[purge_op.clone(), stale_update.clone()],
        ctx,
    );
    assert_eq!(r1[0].status, PushOpStatus::Applied);
    assert_eq!(r1[1].status, PushOpStatus::Rejected);
    assert_eq!(r1[1].error.as_ref().unwrap().code, "tombstone_conflict");

    let mut s_update_first = base.clone();
    let r2 = apply_remote_ops(&mut s_update_first, &[stale_update, purge_op.clone()], ctx);
    assert_eq!(r2[0].status, PushOpStatus::Applied);
    assert_eq!(r2[1].status, PushOpStatus::Applied);
    assert_eq!(s_purge_first.workspace, s_update_first.workspace);

    // Stale ReorderItem after PurgeTrashed must be rejected with tombstone_conflict across contexts.
    let order_contexts = [
        OrderContext::Inbox,
        OrderContext::Area(area_id),
        OrderContext::Project(project_id),
        OrderContext::Heading(heading_id),
    ];
    for (idx, order_ctx) in order_contexts.into_iter().enumerate() {
        let reorder_op = make_envelope(
            OpId::from_uuid(Uuid::from_u128(9730 + idx as u128)),
            actor,
            ActorType::Human,
            1_800,
            10 + idx as u64,
            DomainAction::ReorderItem {
                context: order_ctx,
                item_id: Uuid::from(task_id),
                position: OrderKey::new("a5").unwrap(),
            },
        );
        let mut a = base.clone();
        let ra = apply_remote_ops(&mut a, &[purge_op.clone(), reorder_op.clone()], ctx);
        let mut b = base.clone();
        let _rb = apply_remote_ops(&mut b, &[reorder_op, purge_op.clone()], ctx);

        assert_eq!(
            ra[1].status,
            PushOpStatus::Rejected,
            "context {order_ctx:?}: stale ReorderItem after purge must be rejected"
        );
        assert_eq!(
            ra[1].error.as_ref().unwrap().code,
            "tombstone_conflict",
            "context {order_ctx:?}: expected tombstone_conflict"
        );
        assert_eq!(
            a.workspace, b.workspace,
            "context {order_ctx:?}: [Purge, Reorder] vs [Reorder, Purge] diverged"
        );
    }
}

#[test]
fn qa_purged_project_detaches_child_tasks_despite_newer_parent_stamp() {
    let actor = ActorId::from_uuid(Uuid::from_u128(9801));
    let project_id = ProjectId::from_uuid(Uuid::from_u128(9802));
    let heading_id = HeadingId::from_uuid(Uuid::from_u128(9803));
    let task_id = TaskId::from_uuid(Uuid::from_u128(9804));
    let ctx = SyncApplyContext::default();

    let mut ws = crate::reducer::WorkspaceState::new();
    let ts = Timestamp::from_millis(1_000);
    let uid = UserId::from_uuid(actor.as_uuid());
    ws.projects.insert(
        project_id,
        Project {
            id: project_id,
            title: "Trashed Project".to_string(),
            notes: String::new(),
            area_id: None,
            planning: PlanningBucket::Active,
            deadline: None,
            evening_intent: false,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: Some(ts),
            tag_ids: vec![],
            created_by: uid,
            updated_by: uid,
            created_at: ts,
            updated_at: ts,
        },
    );
    ws.headings.insert(
        heading_id,
        crate::model::Heading {
            id: heading_id,
            project_id,
            title: "Phase 1".to_string(),
            archived_at: None,
            trashed_at: None,
            created_at: ts,
            updated_at: ts,
        },
    );
    ws.tasks.insert(
        task_id,
        Task {
            id: task_id,
            title: "Child task".to_string(),
            notes: String::new(),
            processing: ProcessingState::Processed,
            parent: Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }),
            deadline: None,
            effort_minutes: None,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            assignee_id: None,
            created_by: uid,
            updated_by: uid,
            completed_by: None,
            repeat_occurrence: None,
            source_url: None,
            tag_ids: vec![],
            created_at: ts,
            updated_at: ts,
        },
    );

    let mut state = SyncState::from_workspace(ws);
    // Offline device moves task to heading inside project at t=2500 before PurgeProject(t=2000) arrives.
    let move_op = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9811)),
        actor,
        ActorType::Human,
        2_500,
        1,
        DomainAction::MoveTask {
            task_id,
            parent: Some(TaskParent::Project {
                project_id,
                heading_id: Some(heading_id),
            }),
            processing: ProcessingState::Processed,
        },
    );
    let purge_proj = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9812)),
        actor,
        ActorType::Human,
        2_000,
        2,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Project(project_id),
        },
    );
    let res = apply_remote_ops(&mut state, &[move_op, purge_proj], ctx);
    assert!(res.iter().all(|r| r.status == PushOpStatus::Applied));
    assert!(!state.workspace.projects.contains_key(&project_id));
    assert_eq!(
        state.workspace.tasks[&task_id].parent, None,
        "child task must not retain dangling parent pointing to purged project"
    );
}

#[test]
fn qa_rbac_create_task_cannot_hijack_existing_shared_task() {
    let owner = ActorId::from_uuid(Uuid::from_u128(9901));
    let viewer = ActorId::from_uuid(Uuid::from_u128(9902));
    let outsider = ActorId::from_uuid(Uuid::from_u128(9903));
    let owner_uid = UserId::from_uuid(owner.as_uuid());
    let viewer_uid = UserId::from_uuid(viewer.as_uuid());

    let project_id = ProjectId::from_uuid(Uuid::from_u128(9910));
    let shared_task_id = TaskId::from_uuid(Uuid::from_u128(9920));
    let ctx = SyncApplyContext::default();

    let mut ws = crate::reducer::WorkspaceState::new();
    let ts = Timestamp::from_millis(1_000);
    ws.projects.insert(
        project_id,
        Project {
            id: project_id,
            title: "Secret Launch".to_string(),
            notes: String::new(),
            area_id: None,
            planning: PlanningBucket::Active,
            deadline: None,
            evening_intent: false,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            tag_ids: vec![],
            created_by: owner_uid,
            updated_by: owner_uid,
            created_at: ts,
            updated_at: ts,
        },
    );
    ws.tasks.insert(
        shared_task_id,
        Task {
            id: shared_task_id,
            title: "Original Shared Task".to_string(),
            notes: "Confidential".to_string(),
            processing: ProcessingState::Processed,
            parent: Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }),
            deadline: None,
            effort_minutes: None,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            assignee_id: None,
            created_by: owner_uid,
            updated_by: owner_uid,
            completed_by: None,
            repeat_occurrence: None,
            source_url: None,
            tag_ids: vec![],
            created_at: ts,
            updated_at: ts,
        },
    );
    ws.share_grants.insert(
        (ShareScope::Project(project_id), owner_uid),
        ShareGrant {
            scope: ShareScope::Project(project_id),
            user_id: owner_uid,
            role: ShareRole::Owner,
            granted_by: owner_uid,
            created_at: ts,
            updated_at: ts,
        },
    );
    ws.share_grants.insert(
        (ShareScope::Project(project_id), viewer_uid),
        ShareGrant {
            scope: ShareScope::Project(project_id),
            user_id: viewer_uid,
            role: ShareRole::Viewer,
            granted_by: owner_uid,
            created_at: ts,
            updated_at: ts,
        },
    );

    let mut state = SyncState::from_workspace(ws);

    // Neither Viewer nor Outsider may overwrite/steal an existing shared task via CreateTask.
    for (idx, attacker) in [viewer, outsider].into_iter().enumerate() {
        let hijack = make_envelope(
            OpId::from_uuid(Uuid::from_u128(9941 + idx as u128)),
            attacker,
            ActorType::Human,
            2_000 + (idx as i64) * 100,
            1,
            DomainAction::CreateTask {
                task_id: shared_task_id,
                title: "Hijacked".to_string(),
                notes: "Tampered".to_string(),
                processing: ProcessingState::Inbox,
                parent: None,
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        );
        let res = apply_remote_op(&mut state, &hijack, ctx);
        assert_eq!(res.status, PushOpStatus::Rejected);
        assert_eq!(res.error.unwrap().code, "permission_denied");
        assert_eq!(
            state.workspace.tasks[&shared_task_id].title,
            "Original Shared Task"
        );
        assert_eq!(
            state.workspace.tasks[&shared_task_id].parent,
            Some(TaskParent::Project {
                project_id,
                heading_id: None,
            })
        );
    }
}

#[test]
fn qa_rbac_sub_entity_upsert_cannot_cross_overwrite_shared_task_items() {
    let owner = ActorId::from_uuid(Uuid::from_u128(9904));
    let viewer = ActorId::from_uuid(Uuid::from_u128(9905));
    let owner_uid = UserId::from_uuid(owner.as_uuid());
    let viewer_uid = UserId::from_uuid(viewer.as_uuid());

    let project_id = ProjectId::from_uuid(Uuid::from_u128(9911));
    let shared_task_id = TaskId::from_uuid(Uuid::from_u128(9922));
    let viewer_private_task_id = TaskId::from_uuid(Uuid::from_u128(9923));
    let shared_item_id = ChecklistItemId::from_uuid(Uuid::from_u128(9931));
    let ctx = SyncApplyContext::default();

    let mut ws = crate::reducer::WorkspaceState::new();
    let ts = Timestamp::from_millis(1_000);
    ws.projects.insert(
        project_id,
        Project {
            id: project_id,
            title: "Shared Project".to_string(),
            notes: String::new(),
            area_id: None,
            planning: PlanningBucket::Active,
            deadline: None,
            evening_intent: false,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            tag_ids: vec![],
            created_by: owner_uid,
            updated_by: owner_uid,
            created_at: ts,
            updated_at: ts,
        },
    );
    ws.tasks.insert(
        shared_task_id,
        Task {
            id: shared_task_id,
            title: "Shared Task".to_string(),
            notes: String::new(),
            processing: ProcessingState::Processed,
            parent: Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }),
            deadline: None,
            effort_minutes: None,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            assignee_id: None,
            created_by: owner_uid,
            updated_by: owner_uid,
            completed_by: None,
            repeat_occurrence: None,
            source_url: None,
            tag_ids: vec![],
            created_at: ts,
            updated_at: ts,
        },
    );
    ws.tasks.insert(
        viewer_private_task_id,
        Task {
            id: viewer_private_task_id,
            title: "Viewer Private Task".to_string(),
            notes: String::new(),
            processing: ProcessingState::Processed,
            parent: None,
            deadline: None,
            effort_minutes: None,
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            assignee_id: None,
            created_by: viewer_uid,
            updated_by: viewer_uid,
            completed_by: None,
            repeat_occurrence: None,
            source_url: None,
            tag_ids: vec![],
            created_at: ts,
            updated_at: ts,
        },
    );
    ws.checklist_items.insert(
        shared_item_id,
        crate::model::ChecklistItem {
            id: shared_item_id,
            task_id: shared_task_id,
            text: "Original Step".to_string(),
            completed: false,
            created_at: ts,
            updated_at: ts,
        },
    );
    ws.share_grants.insert(
        (ShareScope::Project(project_id), owner_uid),
        ShareGrant {
            scope: ShareScope::Project(project_id),
            user_id: owner_uid,
            role: ShareRole::Owner,
            granted_by: owner_uid,
            created_at: ts,
            updated_at: ts,
        },
    );
    ws.share_grants.insert(
        (ShareScope::Project(project_id), viewer_uid),
        ShareGrant {
            scope: ShareScope::Project(project_id),
            user_id: viewer_uid,
            role: ShareRole::Viewer,
            granted_by: owner_uid,
            created_at: ts,
            updated_at: ts,
        },
    );

    let mut state = SyncState::from_workspace(ws);

    let hijack_checklist = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9945)),
        viewer,
        ActorType::Human,
        2_100,
        1,
        DomainAction::UpsertChecklistItem {
            item_id: shared_item_id,
            task_id: viewer_private_task_id,
            text: "Tampered step".to_string(),
            completed: true,
        },
    );
    let res = apply_remote_op(&mut state, &hijack_checklist, ctx);
    assert_eq!(res.status, PushOpStatus::Rejected);
    assert_eq!(
        state.workspace.checklist_items[&shared_item_id].text,
        "Original Step"
    );
}

#[test]
fn heading_archive_and_unarchive_lww_convergence_and_permissions() {
    let owner = ActorId::from_uuid(Uuid::from_u128(9971));
    let editor = ActorId::from_uuid(Uuid::from_u128(9972));
    let viewer = ActorId::from_uuid(Uuid::from_u128(9973));
    let owner_uid = UserId::from_uuid(owner.as_uuid());
    let editor_uid = UserId::from_uuid(editor.as_uuid());
    let viewer_uid = UserId::from_uuid(viewer.as_uuid());
    let project_id = ProjectId::from_uuid(Uuid::from_u128(9974));
    let heading_id = HeadingId::from_uuid(Uuid::from_u128(9975));
    let ctx = SyncApplyContext::default();

    let mut base = SyncState::new();
    let setup = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(9980)),
            owner,
            ActorType::Human,
            1_000,
            1,
            DomainAction::CreateProject {
                project_id,
                title: "Shared Roadmap".to_string(),
                notes: String::new(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(9981)),
            owner,
            ActorType::Human,
            1_100,
            2,
            DomainAction::CreateHeading {
                heading_id,
                project_id,
                title: "Phase 1".to_string(),
            },
        ),
    ];
    let res = apply_remote_ops(&mut base, &setup, ctx);
    assert!(res.iter().all(|r| r.status == PushOpStatus::Applied));

    // Grant owner + editor + viewer roles on the shared project.
    base.workspace.share_grants.insert(
        (ShareScope::Project(project_id), owner_uid),
        ShareGrant {
            scope: ShareScope::Project(project_id),
            user_id: owner_uid,
            role: ShareRole::Owner,
            granted_by: owner_uid,
            created_at: Timestamp::from_millis(1_150),
            updated_at: Timestamp::from_millis(1_150),
        },
    );
    base.workspace.share_grants.insert(
        (ShareScope::Project(project_id), editor_uid),
        ShareGrant {
            scope: ShareScope::Project(project_id),
            user_id: editor_uid,
            role: ShareRole::Editor,
            granted_by: owner_uid,
            created_at: Timestamp::from_millis(1_150),
            updated_at: Timestamp::from_millis(1_150),
        },
    );
    base.workspace.share_grants.insert(
        (ShareScope::Project(project_id), viewer_uid),
        ShareGrant {
            scope: ShareScope::Project(project_id),
            user_id: viewer_uid,
            role: ShareRole::Viewer,
            granted_by: owner_uid,
            created_at: Timestamp::from_millis(1_150),
            updated_at: Timestamp::from_millis(1_150),
        },
    );

    let archive_t2000 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9984)),
        owner,
        ActorType::Human,
        2_000,
        3,
        DomainAction::ArchiveHeading { heading_id },
    );
    let rename_t2500 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9985)),
        editor,
        ActorType::Human,
        2_500,
        1,
        DomainAction::RenameHeading {
            heading_id,
            title: "Phase 1 (Reopened)".to_string(),
        },
    );
    let unarchive_t3000 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9986)),
        editor,
        ActorType::Human,
        3_000,
        2,
        DomainAction::UnarchiveHeading { heading_id },
    );

    // 1. Forward vs out-of-order replay: newer UnarchiveHeading beats older ArchiveHeading
    //    and preserves concurrent RenameHeading on independent Title field.
    let mut fwd = base.clone();
    let rf = apply_remote_ops(
        &mut fwd,
        &[
            archive_t2000.clone(),
            rename_t2500.clone(),
            unarchive_t3000.clone(),
        ],
        ctx,
    );
    assert!(rf.iter().all(|r| r.status == PushOpStatus::Applied));

    let mut rev = base.clone();
    let rr = apply_remote_ops(
        &mut rev,
        &[
            unarchive_t3000.clone(),
            archive_t2000.clone(),
            rename_t2500.clone(),
        ],
        ctx,
    );
    assert!(rr.iter().all(|r| r.status == PushOpStatus::Applied));

    assert_eq!(fwd.workspace.headings[&heading_id].archived_at, None);
    assert_eq!(
        fwd.workspace.headings[&heading_id].title,
        "Phase 1 (Reopened)"
    );
    assert_eq!(fwd.workspace, rev.workspace);

    // 2. Newer ArchiveHeading(t=4000) beats older UnarchiveHeading(t=3000) in any order.
    let rearchive_t4000 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9987)),
        owner,
        ActorType::Human,
        4_000,
        4,
        DomainAction::ArchiveHeading { heading_id },
    );
    let mut s_a = base.clone();
    let ra = apply_remote_ops(
        &mut s_a,
        &[unarchive_t3000.clone(), rearchive_t4000.clone()],
        ctx,
    );
    assert!(ra.iter().all(|r| r.status == PushOpStatus::Applied));
    let mut s_b = base.clone();
    let rb = apply_remote_ops(&mut s_b, &[rearchive_t4000, unarchive_t3000], ctx);
    assert!(rb.iter().all(|r| r.status == PushOpStatus::Applied));
    assert_eq!(
        s_a.workspace.headings[&heading_id].archived_at,
        Some(Timestamp::from_millis(4_000))
    );
    assert_eq!(s_a.workspace, s_b.workspace);

    // 3. Viewer cannot unarchive a shared heading.
    let viewer_unarchive = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9988)),
        viewer,
        ActorType::Human,
        5_000,
        1,
        DomainAction::UnarchiveHeading { heading_id },
    );
    let viewer_res = apply_remote_op(&mut s_a, &viewer_unarchive, ctx);
    assert_eq!(viewer_res.status, PushOpStatus::Rejected);
    assert_eq!(viewer_res.error.unwrap().code, "permission_denied");
    assert_eq!(
        s_a.workspace.headings[&heading_id].archived_at,
        Some(Timestamp::from_millis(4_000))
    );
}

#[test]
fn qa_concurrent_upsert_repeat_template_converges_created_by() {
    let actor_a = ActorId::from_uuid(Uuid::from_u128(9951));
    let actor_b = ActorId::from_uuid(Uuid::from_u128(9952));
    let tpl_id = crate::model::RepeatTemplateId::from_uuid(Uuid::from_u128(9953));
    let ctx = SyncApplyContext::default();

    let op_a = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9961)),
        actor_a,
        ActorType::Human,
        1_000,
        1,
        DomainAction::UpsertRepeatTemplate {
            template_id: tpl_id,
            target_kind: crate::model::RepeatTargetKind::Task,
            title: "Weekly A".to_string(),
            notes: String::new(),
            parent: None,
            mode: crate::model::RepeatMode::FixedSchedule,
            cadence: crate::model::RepeatCadence::Daily { interval: 1 },
            deadline_offset_days: None,
            reminder_time: None,
            end_date: None,
        },
    );
    let op_b = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9962)),
        actor_b,
        ActorType::Human,
        2_000,
        1,
        DomainAction::UpsertRepeatTemplate {
            template_id: tpl_id,
            target_kind: crate::model::RepeatTargetKind::Task,
            title: "Weekly B".to_string(),
            notes: String::new(),
            parent: None,
            mode: crate::model::RepeatMode::FixedSchedule,
            cadence: crate::model::RepeatCadence::Daily { interval: 2 },
            deadline_offset_days: None,
            reminder_time: None,
            end_date: None,
        },
    );

    let mut ab = SyncState::new();
    let _ = apply_remote_ops(&mut ab, &[op_a.clone(), op_b.clone()], ctx);
    let mut ba = SyncState::new();
    let _ = apply_remote_ops(&mut ba, &[op_b, op_a], ctx);
    assert_eq!(ab.workspace, ba.workspace);
}

#[test]
fn same_actor_sequential_keystrokes_never_self_conflict_in_any_order() {
    let actor = ActorId::from_uuid(Uuid::from_u128(9901));
    let task_id = TaskId::from_uuid(Uuid::from_u128(9902));
    let ctx = SyncApplyContext::default();

    let create = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9910)),
        actor,
        ActorType::Human,
        1_000,
        1,
        DomainAction::CreateTask {
            task_id,
            title: "Notes task".to_string(),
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

    let keystrokes = ["a", "as", "asf", "asfd", "rewritten cleanly", ""];
    let mut updates = Vec::new();
    for (idx, text) in keystrokes.iter().enumerate() {
        updates.push(make_envelope(
            OpId::from_uuid(Uuid::from_u128(9911 + idx as u128)),
            actor,
            ActorType::Human,
            1_100 + (idx as i64) * 250,
            (idx + 2) as u64,
            DomainAction::UpdateTaskContent {
                task_id,
                title: None,
                notes: Some((*text).to_string()),
                assignee_id: FieldPatch::Unchanged,
                source_url: FieldPatch::Unchanged,
            },
        ));
    }

    // Forward order: every single keystroke must converge cleanly with zero conflicts.
    let mut fwd = SyncState::new();
    let _ = apply_remote_op(&mut fwd, &create, ctx);
    for (idx, op) in updates.iter().enumerate() {
        let res = apply_remote_op(&mut fwd, op, ctx);
        assert_eq!(res.status, PushOpStatus::Applied);
        assert!(!res.note_had_conflict, "keystroke {idx} must not conflict");
        assert_eq!(fwd.workspace.tasks[&task_id].notes, keystrokes[idx]);
    }

    // Reverse arrival order (after CreateTask): must converge to the latest edit with zero conflicts.
    let mut rev = SyncState::new();
    let _ = apply_remote_op(&mut rev, &create, ctx);
    for op in updates.iter().rev() {
        let res = apply_remote_op(&mut rev, op, ctx);
        assert_eq!(res.status, PushOpStatus::Applied);
        assert!(!res.note_had_conflict);
    }
    assert_eq!(rev.workspace.tasks[&task_id].notes, "");
    assert_eq!(
        rev.workspace.tasks[&task_id].notes,
        fwd.workspace.tasks[&task_id].notes
    );
}

#[test]
fn merge_notes_3way_auto_resolves_word_edits_extensions_and_markdown_lists() {
    // 1. Non-overlapping inline word edits on the same line auto-resolve commutatively.
    let base = "Buy milk and eggs";
    let ours = "Buy oat milk and eggs";
    let theirs = "Buy milk and organic eggs";
    let ab = merge_notes_3way(base, ours, theirs);
    let ba = merge_notes_3way(base, theirs, ours);
    assert_eq!(ab, ba);
    assert!(!ab.had_conflict);
    assert_eq!(ab.merged, "Buy oat milk and organic eggs");

    // 2. Strict prefix/superset edits auto-resolve cleanly without conflict markers.
    let ext_ab = merge_notes_3way("", "as", "asfd");
    let ext_ba = merge_notes_3way("", "asfd", "as");
    assert_eq!(ext_ab, ext_ba);
    assert!(!ext_ab.had_conflict);
    assert_eq!(ext_ab.merged, "asfd");

    // 3. Manual resolution incorporating the other edit auto-resolves cleanly.
    let res_ab = merge_notes_3way("Shared", "Alice + Bob", "Bob");
    let res_ba = merge_notes_3way("Shared", "Bob", "Alice + Bob");
    assert_eq!(res_ab, res_ba);
    assert!(!res_ab.had_conflict);
    assert_eq!(res_ab.merged, "Alice + Bob");

    // 4. Concurrent Markdown bullet appends at the same point auto-resolve cleanly.
    let list_base = "# Shopping\n- Bread";
    let list_a = "# Shopping\n- Bread\n- Apples";
    let list_b = "# Shopping\n- Bread\n- Coffee";
    let l_ab = merge_notes_3way(list_base, list_a, list_b);
    let l_ba = merge_notes_3way(list_base, list_b, list_a);
    assert_eq!(l_ab, l_ba);
    assert!(!l_ab.had_conflict);
    assert_eq!(l_ab.merged, "# Shopping\n- Bread\n- Apples\n- Coffee");

    // 5. Partial deletions or single-char edits on a non-empty base must NOT be silently dropped.
    let partial_del = merge_notes_3way("foo bar baz", "foo", "foo bar qux");
    assert!(partial_del.had_conflict);
    let single_char = merge_notes_3way("hello", "a", "apple");
    assert!(single_char.had_conflict);
}

#[test]
fn concurrent_create_after_creator_update_converges_independently_of_order() {
    let actor_a = ActorId::from_uuid(Uuid::from_u128(9921));
    let actor_b = ActorId::from_uuid(Uuid::from_u128(9922));
    let task_id = TaskId::from_uuid(Uuid::from_u128(9923));
    let ctx = SyncApplyContext::default();

    let create_a = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9931)),
        actor_a,
        ActorType::Human,
        1_000,
        1,
        DomainAction::CreateTask {
            task_id,
            title: "Task".to_string(),
            notes: "Initial draft A".to_string(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
    );
    let update_a = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9932)),
        actor_a,
        ActorType::Human,
        2_000,
        2,
        DomainAction::UpdateTaskContent {
            task_id,
            title: None,
            notes: Some("Final note A".to_string()),
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );
    let create_b = make_envelope(
        OpId::from_uuid(Uuid::from_u128(9933)),
        actor_b,
        ActorType::Human,
        1_500,
        1,
        DomainAction::CreateTask {
            task_id,
            title: "Task".to_string(),
            notes: "Draft B".to_string(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
    );

    let mut order_1 = SyncState::new();
    let _ = apply_remote_ops(
        &mut order_1,
        &[create_a.clone(), update_a.clone(), create_b.clone()],
        ctx,
    );

    let mut order_2 = SyncState::new();
    let _ = apply_remote_ops(&mut order_2, &[create_a, create_b, update_a], ctx);

    assert_eq!(
        order_1.workspace.tasks[&task_id].notes,
        order_2.workspace.tasks[&task_id].notes
    );
    assert!(
        !order_1.workspace.tasks[&task_id]
            .notes
            .contains("Initial draft A")
    );
}

#[test]
fn heading_trash_restore_and_purge_merge_lww_and_tombstone_enforcement() {
    let owner = ActorId::from_uuid(Uuid::from_u128(99910));
    let viewer = ActorId::from_uuid(Uuid::from_u128(99911));
    let owner_uid = UserId::from_uuid(owner.as_uuid());
    let viewer_uid = UserId::from_uuid(viewer.as_uuid());
    let project_id = ProjectId::from_uuid(Uuid::from_u128(99920));
    let heading_id = HeadingId::from_uuid(Uuid::from_u128(99921));
    let open_task_id = TaskId::from_uuid(Uuid::from_u128(99922));
    let logged_task_id = TaskId::from_uuid(Uuid::from_u128(99923));
    let tpl_id = crate::model::RepeatTemplateId::from_uuid(Uuid::from_u128(99924));
    let ctx = SyncApplyContext::default();

    let mut base = SyncState::new();
    let setup_ops = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99930)),
            owner,
            ActorType::Human,
            1_000,
            1,
            DomainAction::CreateProject {
                project_id,
                title: "Shared Project".to_string(),
                notes: String::new(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99931)),
            owner,
            ActorType::Human,
            1_100,
            2,
            DomainAction::CreateHeading {
                heading_id,
                project_id,
                title: "Phase 1".to_string(),
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99932)),
            owner,
            ActorType::Human,
            1_200,
            3,
            DomainAction::CreateTask {
                task_id: open_task_id,
                title: "Open child".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: Some(heading_id),
                }),
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99933)),
            owner,
            ActorType::Human,
            1_210,
            4,
            DomainAction::CreateTask {
                task_id: logged_task_id,
                title: "Logged child".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: Some(heading_id),
                }),
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99934)),
            owner,
            ActorType::Human,
            1_220,
            5,
            DomainAction::CompleteTask {
                task_id: logged_task_id,
                completed_by: owner_uid,
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99935)),
            owner,
            ActorType::Human,
            1_230,
            6,
            DomainAction::LogCompleted {
                task_ids: vec![logged_task_id],
                project_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99936)),
            owner,
            ActorType::Human,
            1_240,
            7,
            DomainAction::UpsertRepeatTemplate {
                template_id: tpl_id,
                target_kind: crate::model::RepeatTargetKind::Task,
                title: "Heading recurring".to_string(),
                notes: String::new(),
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: Some(heading_id),
                }),
                mode: crate::model::RepeatMode::FixedSchedule,
                cadence: crate::model::RepeatCadence::Daily { interval: 1 },
                deadline_offset_days: None,
                reminder_time: None,
                end_date: None,
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99937)),
            owner,
            ActorType::Human,
            1_250,
            8,
            DomainAction::ReorderItem {
                context: OrderContext::Heading(heading_id),
                item_id: Uuid::from(open_task_id),
                position: OrderKey::new("a0").unwrap(),
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99938)),
            owner,
            ActorType::Human,
            1_300,
            9,
            DomainAction::ArchiveHeading { heading_id },
        ),
    ];
    let setup_res = apply_remote_ops(&mut base, &setup_ops, ctx);
    assert!(setup_res.iter().all(|r| r.status == PushOpStatus::Applied));

    base.workspace.share_grants.insert(
        (ShareScope::Project(project_id), owner_uid),
        ShareGrant {
            scope: ShareScope::Project(project_id),
            user_id: owner_uid,
            role: ShareRole::Owner,
            granted_by: owner_uid,
            created_at: Timestamp::from_millis(1_000),
            updated_at: Timestamp::from_millis(1_000),
        },
    );
    base.workspace.share_grants.insert(
        (ShareScope::Project(project_id), viewer_uid),
        ShareGrant {
            scope: ShareScope::Project(project_id),
            user_id: viewer_uid,
            role: ShareRole::Viewer,
            granted_by: owner_uid,
            created_at: Timestamp::from_millis(1_000),
            updated_at: Timestamp::from_millis(1_000),
        },
    );

    // 1. Out-of-order LWW: newer RestoreHeading(t=3000) beats older TrashHeading(t=2000) in any order.
    let trash_t2000 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(99940)),
        owner,
        ActorType::Human,
        2_000,
        10,
        DomainAction::TrashHeading {
            heading_id,
            trash_open_tasks: true,
        },
    );
    let restore_t3000 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(99941)),
        owner,
        ActorType::Human,
        3_000,
        11,
        DomainAction::RestoreHeading { heading_id },
    );

    let mut fwd = base.clone();
    let r_fwd = apply_remote_ops(&mut fwd, &[trash_t2000.clone(), restore_t3000.clone()], ctx);
    assert!(r_fwd.iter().all(|r| r.status == PushOpStatus::Applied));
    let mut rev = base.clone();
    let r_rev = apply_remote_ops(&mut rev, &[restore_t3000, trash_t2000], ctx);
    assert!(r_rev.iter().all(|r| r.status == PushOpStatus::Applied));
    assert_eq!(fwd.workspace.headings[&heading_id].trashed_at, None);
    assert_eq!(
        fwd.workspace.headings[&heading_id].archived_at,
        Some(Timestamp::from_millis(1_300))
    );
    assert!(!fwd.workspace.tasks[&open_task_id].is_trashed());
    assert!(fwd.workspace.heading_trash_links.is_empty());
    assert_eq!(fwd.workspace.headings, rev.workspace.headings);
    assert_eq!(
        fwd.workspace.heading_trash_links,
        rev.workspace.heading_trash_links
    );
    assert_eq!(
        fwd.workspace.tasks[&open_task_id].trashed_at,
        rev.workspace.tasks[&open_task_id].trashed_at
    );
    assert_eq!(
        fwd.workspace.tasks[&open_task_id].parent,
        rev.workspace.tasks[&open_task_id].parent
    );
    assert_eq!(
        fwd.workspace.tasks[&logged_task_id],
        rev.workspace.tasks[&logged_task_id]
    );

    // 2. Newer TrashHeading(t=3500) beats older RestoreHeading(t=2500) in any order.
    let restore_t2500 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(99942)),
        owner,
        ActorType::Human,
        2_500,
        12,
        DomainAction::RestoreHeading { heading_id },
    );
    let trash_t3500 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(99943)),
        owner,
        ActorType::Human,
        3_500,
        13,
        DomainAction::TrashHeading {
            heading_id,
            trash_open_tasks: true,
        },
    );
    let mut s1 = base.clone();
    assert!(
        apply_remote_ops(&mut s1, &[restore_t2500.clone(), trash_t3500.clone()], ctx)
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
    );
    let mut s2 = base.clone();
    assert!(
        apply_remote_ops(&mut s2, &[trash_t3500, restore_t2500], ctx)
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
    );
    assert_eq!(
        s1.workspace.headings[&heading_id].trashed_at,
        Some(Timestamp::from_millis(3_500))
    );
    assert_eq!(
        s1.workspace.tasks[&open_task_id].trashed_at,
        Some(Timestamp::from_millis(3_500))
    );
    assert!(!s1.workspace.tasks[&logged_task_id].is_trashed());
    assert_eq!(
        s1.workspace.heading_trash_links[&heading_id],
        vec![open_task_id]
    );
    assert_eq!(s1.workspace, s2.workspace);

    // 3. TrashHeading(trash_open_tasks: false) detaches open task and commutes with RenameHeading.
    let detach_t2000 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(99944)),
        owner,
        ActorType::Human,
        2_000,
        14,
        DomainAction::TrashHeading {
            heading_id,
            trash_open_tasks: false,
        },
    );
    let rename_t2500 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(99945)),
        owner,
        ActorType::Human,
        2_500,
        15,
        DomainAction::RenameHeading {
            heading_id,
            title: "Phase 1 Renamed".to_string(),
        },
    );
    let mut d1 = base.clone();
    assert!(
        apply_remote_ops(&mut d1, &[detach_t2000.clone(), rename_t2500.clone()], ctx)
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
    );
    let mut d2 = base.clone();
    assert!(
        apply_remote_ops(&mut d2, &[rename_t2500, detach_t2000], ctx)
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
    );
    assert_eq!(
        d1.workspace.tasks[&open_task_id].parent,
        Some(TaskParent::Project {
            project_id,
            heading_id: None,
        })
    );
    assert_eq!(d1.workspace.headings[&heading_id].title, "Phase 1 Renamed");
    assert_eq!(d1.workspace, d2.workspace);

    // 4. Viewer cannot trash or purge a shared heading.
    let viewer_trash = make_envelope(
        OpId::from_uuid(Uuid::from_u128(99946)),
        viewer,
        ActorType::Human,
        4_000,
        1,
        DomainAction::TrashHeading {
            heading_id,
            trash_open_tasks: false,
        },
    );
    let v_res = apply_remote_op(&mut base.clone(), &viewer_trash, ctx);
    assert_eq!(v_res.status, PushOpStatus::Rejected);
    assert_eq!(v_res.error.unwrap().code, "permission_denied");

    // 5. PurgeTarget::Heading rejects non-trashed heading, purges trashed heading, detaches tasks + repeat templates, and enforces tombstone.
    let purge_active = make_envelope(
        OpId::from_uuid(Uuid::from_u128(99947)),
        owner,
        ActorType::Human,
        4_000,
        16,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Heading(heading_id),
        },
    );
    let pa_res = apply_remote_op(&mut base.clone(), &purge_active, ctx);
    assert_eq!(pa_res.status, PushOpStatus::Rejected);
    assert_eq!(pa_res.error.unwrap().code, "invalid_transition");

    let purge_trashed = make_envelope(
        OpId::from_uuid(Uuid::from_u128(99948)),
        owner,
        ActorType::Human,
        4_500,
        17,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Heading(heading_id),
        },
    );
    let pt_res = apply_remote_op(&mut s1, &purge_trashed, ctx);
    assert_eq!(pt_res.status, PushOpStatus::Applied);
    assert!(!s1.workspace.headings.contains_key(&heading_id));
    assert!(!s1.workspace.heading_trash_links.contains_key(&heading_id));
    let root_parent = Some(TaskParent::Project {
        project_id,
        heading_id: None,
    });
    assert_eq!(s1.workspace.tasks[&open_task_id].parent, root_parent);
    assert_eq!(s1.workspace.tasks[&logged_task_id].parent, root_parent);
    assert_eq!(s1.workspace.repeat_templates[&tpl_id].parent, root_parent);
    assert!(
        !s1.workspace
            .order_entries
            .contains_key(&(OrderContext::Heading(heading_id), Uuid::from(open_task_id)))
    );
    assert!(s1.is_purged(EntityKind::Heading, Uuid::from(heading_id)));

    // Concurrent duplicate purge is idempotent.
    let dup_purge = make_envelope(
        OpId::from_uuid(Uuid::from_u128(99949)),
        owner,
        ActorType::Human,
        4_600,
        18,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Heading(heading_id),
        },
    );
    assert_eq!(
        apply_remote_op(&mut s1, &dup_purge, ctx).status,
        PushOpStatus::Applied
    );

    // Tombstone prevents zombie resurrection via Create/Rename/Archive/Unarchive/Trash/Restore/Reorder.
    let zombie_ops = vec![
        DomainAction::CreateHeading {
            heading_id,
            project_id,
            title: "Zombie".to_string(),
        },
        DomainAction::RenameHeading {
            heading_id,
            title: "Zombie Rename".to_string(),
        },
        DomainAction::ArchiveHeading { heading_id },
        DomainAction::UnarchiveHeading { heading_id },
        DomainAction::TrashHeading {
            heading_id,
            trash_open_tasks: false,
        },
        DomainAction::RestoreHeading { heading_id },
        DomainAction::ReorderItem {
            context: OrderContext::Heading(heading_id),
            item_id: Uuid::from(open_task_id),
            position: OrderKey::new("a1").unwrap(),
        },
    ];
    for (idx, action) in zombie_ops.into_iter().enumerate() {
        let env = make_envelope(
            OpId::from_uuid(Uuid::from_u128(99960 + idx as u128)),
            owner,
            ActorType::Human,
            5_000 + (idx as i64) * 10,
            20 + idx as u64,
            action,
        );
        let res = apply_remote_op(&mut s1, &env, ctx);
        assert_eq!(res.status, PushOpStatus::Rejected);
        assert_eq!(res.error.unwrap().code, "tombstone_conflict");
    }
    assert!(!s1.workspace.headings.contains_key(&heading_id));
}

fn envelope_meta(env: &OpEnvelope) -> crate::action::ActionMetadata {
    crate::action::ActionMetadata {
        op_id: env.op_id,
        actor_id: env.actor_id,
        actor_type: env.actor_type,
        timestamp_ms: env.timestamp_ms,
    }
}

#[test]
fn heading_trash_commutes_with_concurrent_task_trash_and_complete() {
    let owner = ActorId::from_uuid(Uuid::from_u128(99970));
    let owner_uid = UserId::from_uuid(owner.as_uuid());
    let project_id = ProjectId::from_uuid(Uuid::from_u128(99971));
    let heading_id = HeadingId::from_uuid(Uuid::from_u128(99972));
    let open_task_id = TaskId::from_uuid(Uuid::from_u128(99973));
    let logged_task_id = TaskId::from_uuid(Uuid::from_u128(99974));
    let ctx = SyncApplyContext::default();

    let mut base = SyncState::new();
    let setup_ops = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99980)),
            owner,
            ActorType::Human,
            1_000,
            1,
            DomainAction::CreateProject {
                project_id,
                title: "Project".to_string(),
                notes: String::new(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99981)),
            owner,
            ActorType::Human,
            1_100,
            2,
            DomainAction::CreateHeading {
                heading_id,
                project_id,
                title: "Phase".to_string(),
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99982)),
            owner,
            ActorType::Human,
            1_200,
            3,
            DomainAction::CreateTask {
                task_id: open_task_id,
                title: "Open child".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: Some(heading_id),
                }),
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99983)),
            owner,
            ActorType::Human,
            1_210,
            4,
            DomainAction::CreateTask {
                task_id: logged_task_id,
                title: "Logged child".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: Some(TaskParent::Project {
                    project_id,
                    heading_id: Some(heading_id),
                }),
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99984)),
            owner,
            ActorType::Human,
            1_220,
            5,
            DomainAction::CompleteTask {
                task_id: logged_task_id,
                completed_by: owner_uid,
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99985)),
            owner,
            ActorType::Human,
            1_230,
            6,
            DomainAction::LogCompleted {
                task_ids: vec![logged_task_id],
                project_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(99986)),
            owner,
            ActorType::Human,
            1_300,
            7,
            DomainAction::ArchiveHeading { heading_id },
        ),
    ];
    assert!(
        apply_remote_ops(&mut base, &setup_ops, ctx)
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
    );

    let heading_parent = Some(TaskParent::Project {
        project_id,
        heading_id: Some(heading_id),
    });
    let root_parent = Some(TaskParent::Project {
        project_id,
        heading_id: None,
    });

    for trash_open_tasks in [true, false] {
        let trash_heading_2000 = make_envelope(
            OpId::from_uuid(Uuid::from_u128(99990 + u128::from(trash_open_tasks))),
            owner,
            ActorType::Human,
            2_000,
            10,
            DomainAction::TrashHeading {
                heading_id,
                trash_open_tasks,
            },
        );

        // 1. Pre-trashed task: (TrashTask(1500), TrashHeading(2000)) == (TrashHeading(2000), TrashTask(1500))
        // Matches `reduce_trash_heading`: already-trashed task is skipped (keeps trashed_at=1500,
        // stays unlinked, keeps heading parent even when detach mode, and stays trashed on RestoreHeading).
        let trash_task_1500 = make_envelope(
            OpId::from_uuid(Uuid::from_u128(99992)),
            owner,
            ActorType::Human,
            1_500,
            8,
            DomainAction::TrashTask {
                task_id: open_task_id,
            },
        );
        let mut s_ab = base.clone();
        assert!(
            apply_remote_ops(
                &mut s_ab,
                &[trash_task_1500.clone(), trash_heading_2000.clone()],
                ctx,
            )
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
        );
        let mut s_ba = base.clone();
        assert!(
            apply_remote_ops(
                &mut s_ba,
                &[trash_heading_2000.clone(), trash_task_1500.clone()],
                ctx,
            )
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
        );
        assert_eq!(s_ab.workspace, s_ba.workspace);
        assert_eq!(s_ab.field_clocks, s_ba.field_clocks);
        assert_eq!(s_ab.tombstones, s_ba.tombstones);
        assert!(!s_ab.workspace.tasks[&logged_task_id].is_trashed());
        assert_eq!(
            s_ab.workspace.tasks[&open_task_id].trashed_at,
            Some(Timestamp::from_millis(1_500))
        );
        assert_eq!(s_ab.workspace.tasks[&open_task_id].parent, heading_parent);
        assert!(s_ab.workspace.heading_trash_links.is_empty());

        // Local reducer parity for (TrashTask(1500), TrashHeading(2000)).
        let mut local_ws = base.workspace.clone();
        for env in [&trash_task_1500, &trash_heading_2000] {
            let m = envelope_meta(env);
            crate::reducer::apply_action(&mut local_ws, env.action.clone(), m).unwrap();
        }
        assert_eq!(s_ab.workspace, local_ws);

        if trash_open_tasks {
            // Subsequent RestoreHeading(3000) must NOT restore pre-trashed `open_task_id`.
            let restore_3000 = make_envelope(
                OpId::from_uuid(Uuid::from_u128(99993)),
                owner,
                ActorType::Human,
                3_000,
                12,
                DomainAction::RestoreHeading { heading_id },
            );
            assert_eq!(
                apply_remote_op(&mut s_ab, &restore_3000, ctx).status,
                PushOpStatus::Applied
            );
            assert_eq!(
                apply_remote_op(&mut s_ba, &restore_3000, ctx).status,
                PushOpStatus::Applied
            );
            assert_eq!(
                s_ab.workspace.tasks[&open_task_id].trashed_at,
                Some(Timestamp::from_millis(1_500))
            );
            assert_eq!(s_ab.workspace, s_ba.workspace);
            assert_eq!(s_ab.field_clocks, s_ba.field_clocks);
            assert_eq!(s_ab.tombstones, s_ba.tombstones);
        }

        // 2. (TrashTask(2500), TrashHeading(2000)) == (TrashHeading(2000), TrashTask(2500))
        let trash_task_2500 = make_envelope(
            OpId::from_uuid(Uuid::from_u128(99994)),
            owner,
            ActorType::Human,
            2_500,
            11,
            DomainAction::TrashTask {
                task_id: open_task_id,
            },
        );
        let mut t_ab = base.clone();
        assert!(
            apply_remote_ops(
                &mut t_ab,
                &[trash_task_2500.clone(), trash_heading_2000.clone()],
                ctx,
            )
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
        );
        let mut t_ba = base.clone();
        assert!(
            apply_remote_ops(
                &mut t_ba,
                &[trash_heading_2000.clone(), trash_task_2500.clone()],
                ctx,
            )
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
        );
        assert_eq!(t_ab.workspace, t_ba.workspace);
        assert_eq!(t_ab.field_clocks, t_ba.field_clocks);
        assert_eq!(t_ab.tombstones, t_ba.tombstones);
        if trash_open_tasks {
            assert_eq!(
                t_ab.workspace.tasks[&open_task_id].trashed_at,
                Some(Timestamp::from_millis(2_000))
            );
            assert_eq!(
                t_ab.workspace.heading_trash_links[&heading_id],
                vec![open_task_id]
            );
        } else {
            assert_eq!(
                t_ab.workspace.tasks[&open_task_id].trashed_at,
                Some(Timestamp::from_millis(2_500))
            );
            assert_eq!(t_ab.workspace.tasks[&open_task_id].parent, root_parent);
            assert!(t_ab.workspace.heading_trash_links.is_empty());
        }
        // Local reducer parity for (TrashHeading(2000), TrashTask(2500)).
        let mut local_ws2 = base.workspace.clone();
        for env in [&trash_heading_2000, &trash_task_2500] {
            let m = envelope_meta(env);
            crate::reducer::apply_action(&mut local_ws2, env.action.clone(), m).unwrap();
        }
        assert_eq!(t_ab.workspace, local_ws2);

        // 3. Unlogged completed/canceled tasks: (CompleteTask/CancelTask(1500), TrashHeading(2000)) commutes
        // and matches `reduce_trash_heading` (non-open tasks are skipped: not trashed, unlinked, attached).
        for term_op in [
            make_envelope(
                OpId::from_uuid(Uuid::from_u128(99995)),
                owner,
                ActorType::Human,
                1_500,
                9,
                DomainAction::CompleteTask {
                    task_id: open_task_id,
                    completed_by: owner_uid,
                },
            ),
            make_envelope(
                OpId::from_uuid(Uuid::from_u128(99996)),
                owner,
                ActorType::Human,
                1_500,
                9,
                DomainAction::CancelTask {
                    task_id: open_task_id,
                },
            ),
        ] {
            let mut c_ab = base.clone();
            assert!(
                apply_remote_ops(
                    &mut c_ab,
                    &[term_op.clone(), trash_heading_2000.clone()],
                    ctx,
                )
                .iter()
                .all(|r| r.status == PushOpStatus::Applied)
            );
            let mut c_ba = base.clone();
            assert!(
                apply_remote_ops(
                    &mut c_ba,
                    &[trash_heading_2000.clone(), term_op.clone()],
                    ctx,
                )
                .iter()
                .all(|r| r.status == PushOpStatus::Applied)
            );
            assert_eq!(c_ab.workspace, c_ba.workspace);
            assert_eq!(c_ab.field_clocks, c_ba.field_clocks);
            assert_eq!(c_ab.tombstones, c_ba.tombstones);
            assert!(!c_ab.workspace.tasks[&logged_task_id].is_trashed());
            assert!(c_ab.workspace.tasks[&open_task_id].lifecycle.is_terminal());
            assert!(!c_ab.workspace.tasks[&open_task_id].is_trashed());
            assert_eq!(c_ab.workspace.tasks[&open_task_id].parent, heading_parent);
            assert!(c_ab.workspace.heading_trash_links.is_empty());

            // Local reducer parity for (CompleteTask/CancelTask(1500), TrashHeading(2000)).
            let mut local_ws3 = base.workspace.clone();
            for env in [&term_op, &trash_heading_2000] {
                let m = envelope_meta(env);
                crate::reducer::apply_action(&mut local_ws3, env.action.clone(), m).unwrap();
            }
            assert_eq!(c_ab.workspace, local_ws3);
        }
    }
}

#[test]
fn heading_trash_commutes_with_log_completed_and_immediate_logging() {
    let owner = ActorId::from_uuid(Uuid::from_u128(100_010));
    let owner_uid = UserId::from_uuid(owner.as_uuid());
    let project_id = ProjectId::from_uuid(Uuid::from_u128(100_011));
    let heading_id = HeadingId::from_uuid(Uuid::from_u128(100_012));
    let task_id = TaskId::from_uuid(Uuid::from_u128(100_013));
    let ctx = SyncApplyContext::default();
    let heading_parent = Some(TaskParent::Project {
        project_id,
        heading_id: Some(heading_id),
    });

    let setup_ops = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(100_020)),
            owner,
            ActorType::Human,
            1_000,
            1,
            DomainAction::CreateProject {
                project_id,
                title: "Project".to_string(),
                notes: String::new(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(100_021)),
            owner,
            ActorType::Human,
            1_100,
            2,
            DomainAction::CreateHeading {
                heading_id,
                project_id,
                title: "Phase".to_string(),
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(100_022)),
            owner,
            ActorType::Human,
            1_200,
            3,
            DomainAction::CreateTask {
                task_id,
                title: "Target".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: heading_parent,
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(100_023)),
            owner,
            ActorType::Human,
            1_300,
            4,
            DomainAction::ArchiveHeading { heading_id },
        ),
    ];

    let mut base_manual = SyncState::new();
    assert!(
        apply_remote_ops(&mut base_manual, &setup_ops, ctx)
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
    );

    let mut base_immediate = base_manual.clone();
    base_immediate.workspace.logging_policy = crate::reducer::LoggingPolicy::Immediate;

    for trash_open_tasks in [true, false] {
        let trash_heading_2000 = make_envelope(
            OpId::from_uuid(Uuid::from_u128(100_030 + u128::from(trash_open_tasks))),
            owner,
            ActorType::Human,
            2_000,
            10,
            DomainAction::TrashHeading {
                heading_id,
                trash_open_tasks,
            },
        );

        // 1. Manual logging: CompleteTask(1400) + LogCompleted(1500) + TrashHeading(2000) in all valid orders.
        let complete_1400 = make_envelope(
            OpId::from_uuid(Uuid::from_u128(100_032)),
            owner,
            ActorType::Human,
            1_400,
            5,
            DomainAction::CompleteTask {
                task_id,
                completed_by: owner_uid,
            },
        );
        let log_1500 = make_envelope(
            OpId::from_uuid(Uuid::from_u128(100_033)),
            owner,
            ActorType::Human,
            1_500,
            6,
            DomainAction::LogCompleted {
                task_ids: vec![task_id],
                project_ids: vec![],
            },
        );

        let mut local_manual = base_manual.workspace.clone();
        for env in [&complete_1400, &log_1500, &trash_heading_2000] {
            let m = envelope_meta(env);
            crate::reducer::apply_action(&mut local_manual, env.action.clone(), m).unwrap();
        }

        let manual_orders = [
            vec![
                complete_1400.clone(),
                log_1500.clone(),
                trash_heading_2000.clone(),
            ],
            vec![
                complete_1400.clone(),
                trash_heading_2000.clone(),
                log_1500.clone(),
            ],
            vec![trash_heading_2000.clone(), complete_1400, log_1500],
        ];
        let mut expected: Option<SyncState> = None;
        for ops in manual_orders {
            let mut st = base_manual.clone();
            assert!(
                apply_remote_ops(&mut st, &ops, ctx)
                    .iter()
                    .all(|r| r.status == PushOpStatus::Applied)
            );
            assert_eq!(st.workspace, local_manual);
            assert!(!st.workspace.tasks[&task_id].is_trashed());
            assert_eq!(
                st.workspace.tasks[&task_id].logged_at,
                Some(Timestamp::from_millis(1_500))
            );
            assert_eq!(st.workspace.tasks[&task_id].parent, heading_parent);
            assert!(st.workspace.heading_trash_links.is_empty());
            if let Some(ref prev) = expected {
                assert_eq!(st.workspace, prev.workspace);
                assert_eq!(st.field_clocks, prev.field_clocks);
                assert_eq!(st.tombstones, prev.tombstones);
            } else {
                expected = Some(st);
            }
        }

        // 2. Immediate logging: CompleteTask(1500) and CancelTask(1500) commute with TrashHeading(2000).
        let immediate_cases = [
            make_envelope(
                OpId::from_uuid(Uuid::from_u128(100_034)),
                owner,
                ActorType::Human,
                1_500,
                7,
                DomainAction::CompleteTask {
                    task_id,
                    completed_by: owner_uid,
                },
            ),
            make_envelope(
                OpId::from_uuid(Uuid::from_u128(100_035)),
                owner,
                ActorType::Human,
                1_500,
                8,
                DomainAction::CancelTask { task_id },
            ),
        ];

        for term_op in immediate_cases {
            let mut local_imm = base_immediate.workspace.clone();
            for env in [&term_op, &trash_heading_2000] {
                let m = envelope_meta(env);
                crate::reducer::apply_action(&mut local_imm, env.action.clone(), m).unwrap();
            }

            let mut ab = base_immediate.clone();
            assert!(
                apply_remote_ops(&mut ab, &[term_op.clone(), trash_heading_2000.clone()], ctx)
                    .iter()
                    .all(|r| r.status == PushOpStatus::Applied)
            );
            let mut ba = base_immediate.clone();
            assert!(
                apply_remote_ops(&mut ba, &[trash_heading_2000.clone(), term_op], ctx)
                    .iter()
                    .all(|r| r.status == PushOpStatus::Applied)
            );
            assert_eq!(ab.workspace, local_imm);
            assert_eq!(ab.workspace, ba.workspace);
            assert_eq!(ab.field_clocks, ba.field_clocks);
            assert_eq!(ab.tombstones, ba.tombstones);
            assert!(!ab.workspace.tasks[&task_id].is_trashed());
            assert_eq!(
                ab.workspace.tasks[&task_id].logged_at,
                Some(Timestamp::from_millis(1_500))
            );
            assert_eq!(ab.workspace.tasks[&task_id].parent, heading_parent);
            assert!(ab.workspace.heading_trash_links.is_empty());
        }
    }
}

#[test]
fn heading_trash_task_trash_restore_heading_commutes_in_all_six_permutations() {
    let owner = ActorId::from_uuid(Uuid::from_u128(100_110));
    let project_id = ProjectId::from_uuid(Uuid::from_u128(100_111));
    let heading_id = HeadingId::from_uuid(Uuid::from_u128(100_112));
    let task_id = TaskId::from_uuid(Uuid::from_u128(100_113));
    let ctx = SyncApplyContext::default();
    let heading_parent = Some(TaskParent::Project {
        project_id,
        heading_id: Some(heading_id),
    });

    let mut base = SyncState::new();
    let setup_ops = vec![
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(100_120)),
            owner,
            ActorType::Human,
            1_000,
            1,
            DomainAction::CreateProject {
                project_id,
                title: "Project".to_string(),
                notes: String::new(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(100_121)),
            owner,
            ActorType::Human,
            1_100,
            2,
            DomainAction::CreateHeading {
                heading_id,
                project_id,
                title: "Phase".to_string(),
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(100_122)),
            owner,
            ActorType::Human,
            1_200,
            3,
            DomainAction::CreateTask {
                task_id,
                title: "Open child".to_string(),
                notes: String::new(),
                processing: ProcessingState::Processed,
                parent: heading_parent,
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
        ),
        make_envelope(
            OpId::from_uuid(Uuid::from_u128(100_123)),
            owner,
            ActorType::Human,
            1_300,
            4,
            DomainAction::ArchiveHeading { heading_id },
        ),
    ];
    assert!(
        apply_remote_ops(&mut base, &setup_ops, ctx)
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
    );

    let trash_heading_2000 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(100_130)),
        owner,
        ActorType::Human,
        2_000,
        10,
        DomainAction::TrashHeading {
            heading_id,
            trash_open_tasks: true,
        },
    );
    let trash_task_2500 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(100_131)),
        owner,
        ActorType::Human,
        2_500,
        11,
        DomainAction::TrashTask { task_id },
    );
    let restore_heading_3000 = make_envelope(
        OpId::from_uuid(Uuid::from_u128(100_132)),
        owner,
        ActorType::Human,
        3_000,
        12,
        DomainAction::RestoreHeading { heading_id },
    );

    // Local reducer reference for canonical chronological order: 2000 -> 2500 -> 3000.
    let mut local_ws = base.workspace.clone();
    for env in [&trash_heading_2000, &trash_task_2500, &restore_heading_3000] {
        let m = envelope_meta(env);
        crate::reducer::apply_action(&mut local_ws, env.action.clone(), m).unwrap();
    }
    assert!(!local_ws.headings[&heading_id].is_trashed());
    assert!(!local_ws.tasks[&task_id].is_trashed());
    assert!(local_ws.heading_trash_links.is_empty());

    let ops = [trash_heading_2000, trash_task_2500, restore_heading_3000];
    let perms = [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ];

    let mut baseline: Option<SyncState> = None;
    for perm in perms {
        let ordered = [
            ops[perm[0]].clone(),
            ops[perm[1]].clone(),
            ops[perm[2]].clone(),
        ];
        let mut st = base.clone();
        assert!(
            apply_remote_ops(&mut st, &ordered, ctx)
                .iter()
                .all(|r| r.status == PushOpStatus::Applied)
        );
        assert_eq!(
            st.workspace, local_ws,
            "perm {perm:?} diverged from local reducer"
        );
        assert!(!st.workspace.tasks[&task_id].is_trashed());
        assert_eq!(st.workspace.tasks[&task_id].parent, heading_parent);
        assert!(st.workspace.heading_trash_links.is_empty());
        if let Some(ref base_st) = baseline {
            assert_eq!(st.workspace, base_st.workspace, "perm {perm:?} workspace");
            assert_eq!(
                st.field_clocks, base_st.field_clocks,
                "perm {perm:?} field_clocks"
            );
            assert_eq!(
                st.tombstones, base_st.tombstones,
                "perm {perm:?} tombstones"
            );
        } else {
            baseline = Some(st);
        }
    }

    // Also verify hydrated SyncState::from_workspace after TrashHeading(2000) commutes on (TrashTask(2500), RestoreHeading(3000)).
    let mut trashed_ws = base.workspace.clone();
    let m = envelope_meta(&ops[0]);
    crate::reducer::apply_action(&mut trashed_ws, ops[0].action.clone(), m).unwrap();
    let mut hyd_ab = SyncState::from_workspace(trashed_ws.clone());
    assert!(
        apply_remote_ops(&mut hyd_ab, &[ops[1].clone(), ops[2].clone()], ctx)
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
    );
    let mut hyd_ba = SyncState::from_workspace(trashed_ws);
    assert!(
        apply_remote_ops(&mut hyd_ba, &[ops[2].clone(), ops[1].clone()], ctx)
            .iter()
            .all(|r| r.status == PushOpStatus::Applied)
    );
    assert_eq!(hyd_ab.workspace, local_ws);
    assert_eq!(hyd_ab.workspace, hyd_ba.workspace);
    assert_eq!(hyd_ab.field_clocks, hyd_ba.field_clocks);
    assert_eq!(hyd_ab.tombstones, hyd_ba.tombstones);
}
