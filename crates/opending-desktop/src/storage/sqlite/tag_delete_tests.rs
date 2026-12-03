use super::*;
use opending_core::{ActorType, OrderKey, ProcessingState, TagTarget};

fn meta(ms: i64) -> ActionMetadata {
    ActionMetadata {
        op_id: OpId::new(),
        actor_id: ActorId::from_uuid(Uuid::from_u128(1)),
        actor_type: ActorType::Human,
        timestamp_ms: Timestamp::from_millis(ms),
    }
}

fn record(action: DomainAction, ms: i64, seq: u64) -> ServerOpRecord {
    let meta = meta(ms);
    ServerOpRecord {
        server_seq: seq,
        received_at_ms: meta.timestamp_ms,
        envelope: OpEnvelope {
            protocol_version: PROTOCOL_VERSION,
            op_id: meta.op_id,
            actor_id: meta.actor_id,
            actor_type: meta.actor_type,
            timestamp_ms: meta.timestamp_ms,
            client_seq: seq,
            action,
        },
    }
}

fn upsert(tag_id: TagId, parent_id: Option<TagId>) -> DomainAction {
    DomainAction::UpsertTag {
        tag_id,
        parent_id,
        name: tag_id.to_string(),
        shortcut_slot: None,
    }
}

fn order(tag_id: TagId) -> DomainAction {
    DomainAction::ReorderItem {
        context: OrderContext::Tags,
        item_id: tag_id.as_uuid(),
        position: OrderKey::new("abc").unwrap(),
    }
}

struct Fixture {
    root: TagId,
    deleted: TagId,
    child: TagId,
    other: TagId,
    task: TaskId,
    records: Vec<ServerOpRecord>,
}

impl Fixture {
    fn new() -> Self {
        let (root, deleted, child, other) =
            (TagId::new(), TagId::new(), TagId::new(), TagId::new());
        let task = TaskId::new();
        let area = AreaId::new();
        let refs = vec![other, deleted, root];
        let records = [
            upsert(root, None),
            upsert(deleted, Some(root)),
            upsert(child, Some(deleted)),
            upsert(other, None),
            order(root),
            order(deleted),
            order(child),
            DomainAction::CreateTask {
                task_id: task,
                title: "Task".into(),
                notes: String::new(),
                processing: ProcessingState::Inbox,
                parent: None,
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: refs.clone(),
            },
            DomainAction::CreateArea {
                area_id: area,
                name: "Area".into(),
                tag_ids: refs.clone(),
            },
            DomainAction::CreateProject {
                project_id: ProjectId::new(),
                title: "Project".into(),
                notes: String::new(),
                area_id: Some(area),
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: refs,
            },
        ]
        .into_iter()
        .zip(1..)
        .map(|(action, seq)| record(action, 10 * seq as i64, seq))
        .collect();
        Self {
            root,
            deleted,
            child,
            other,
            task,
            records,
        }
    }

    fn delete(&self) -> DomainAction {
        DomainAction::DeleteTag {
            tag_id: self.deleted,
        }
    }

    async fn seed(&self, storage: &SqliteStorage) {
        let summary = storage
            .apply_remote_records(&self.records, None)
            .await
            .unwrap();
        assert_eq!(summary.applied_count, self.records.len());
    }
}

async fn durable_state(storage: &SqliteStorage) -> SyncState {
    hydrate_sync_state(&storage.inner.lock().await.conn).unwrap()
}

#[tokio::test]
async fn tag_delete_reducer_patch_commits_entities_order_clocks_and_metadata_atomically() {
    let storage = SqliteStorage::open_in_memory().unwrap();
    let f = Fixture::new();
    f.seed(&storage).await;
    let before = durable_state(&storage).await;
    let before_meta = storage.get_sync_meta().await.unwrap();
    let delete_meta = meta(200);
    let mut expected = before.workspace.clone();
    apply_action_with_context(
        &mut expected,
        f.delete(),
        delete_meta,
        ActionContext::default(),
    )
    .unwrap();

    // Force a failure after the entity mutations and parent-source/clock writes.
    storage
        .inner
        .lock()
        .await
        .conn
        .execute_batch(
            "CREATE TRIGGER reject_tag_tombstone BEFORE INSERT ON tombstones
         BEGIN SELECT RAISE(ABORT, 'test transaction rollback'); END;",
        )
        .unwrap();
    assert!(matches!(
        storage
            .commit_local_action(f.delete(), delete_meta, ActionContext::default())
            .await,
        Err(DomainError::Storage(_))
    ));
    let rolled_back = durable_state(&storage).await;
    assert_eq!(rolled_back.workspace, before.workspace);
    assert_eq!(rolled_back.field_clocks, before.field_clocks);
    assert!(tag_parent_sources(&rolled_back).unwrap().is_empty());
    assert_eq!(rolled_back.tombstones, before.tombstones);
    assert_eq!(storage.get_sync_meta().await.unwrap(), before_meta);
    assert!(storage.list_pending_outbox(1).await.unwrap().is_empty());
    assert!(!rolled_back.is_op_applied(delete_meta.op_id));

    storage
        .inner
        .lock()
        .await
        .conn
        .execute_batch("DROP TRIGGER reject_tag_tombstone")
        .unwrap();
    let result = storage
        .commit_local_action(f.delete(), delete_meta, ActionContext::default())
        .await
        .unwrap();
    assert_eq!(
        result.entity_deltas.deleted_entities,
        vec![EntityKey {
            kind: KIND_TAG.into(),
            id: f.deleted.to_string()
        }]
    );
    assert_eq!(result.entity_deltas.upserted_entities.len(), 4); // Task, Project, Area, child tag.
    assert_eq!(result.entity_deltas.upserted_orders.len(), 1);
    let after = durable_state(&storage).await;
    assert_eq!(after.workspace, expected);
    assert!(after.is_purged(EntityKind::Tag, f.deleted.as_uuid()));
    assert_eq!(
        after.field_clocks[&(EntityKind::Tag, f.deleted.as_uuid(), FieldKey::Deleted)].op_id,
        delete_meta.op_id
    );
    let own_order = order_entity_uuid(OrderContext::Tags, f.deleted.as_uuid());
    assert!(!after.field_clocks.contains_key(&(
        EntityKind::OrderEntry,
        own_order,
        FieldKey::Position
    )));
    assert!(after.is_op_applied(delete_meta.op_id));
    let pending = storage.list_pending_outbox(1).await.unwrap();
    assert_eq!(pending[0].envelope.op_id, delete_meta.op_id);
    assert!(require_tag_delete_negotiation(&pending[0].envelope.action).is_err());
    // Locally generated reducer patches must not bypass merge removal by
    // recreating a tag or its order entry from a stale UI command.
    for action in [upsert(f.deleted, None), order(f.deleted)] {
        assert!(
            storage
                .dispatch_local_action(action, meta(300), ActionContext::default())
                .await
                .is_err()
        );
    }
    assert_eq!(durable_state(&storage).await, after);
}

#[tokio::test]
async fn tag_sources_and_clocks_survive_migration_and_restarts_with_late_merges() {
    let path = std::env::temp_dir().join(format!("opending-tag-deletion-{}", Uuid::now_v7()));
    let db = path.join("local.db");
    std::fs::create_dir_all(&path).unwrap();
    let f = Fixture::new();
    {
        let conn = Connection::open(&db).unwrap();
        for schema in [
            INIT_PRAGMAS_AND_V1_SCHEMA,
            MIGRATION_V2_SCHEMA,
            MIGRATION_V3_SCHEMA,
        ] {
            conn.execute_batch(schema).unwrap();
        }
        conn.execute("INSERT INTO meta VALUES ('schema_version', '3')", [])
            .unwrap();
        upsert_sync_meta(&conn, META_CURSOR, "1").unwrap();
    }
    let storage = SqliteStorage::open(&db).unwrap();
    assert_eq!(storage.get_sync_meta().await.unwrap().cursor, 1);
    assert_eq!(
        storage.schema_version().await.unwrap().as_deref(),
        Some("4")
    );
    f.seed(&storage).await;
    let task_key = (EntityKind::Task, f.task.as_uuid(), FieldKey::TagIds);
    let original_task_clock = storage.load_field_clocks().await.unwrap()[&task_key];
    let deleted = storage
        .merge_remote_records(&[record(f.delete(), 200, 11)], None)
        .await
        .unwrap();
    assert_eq!(deleted.applied_count, 1);
    drop(storage);

    let storage = SqliteStorage::open(&db).unwrap();
    let after_delete = durable_state(&storage).await;
    assert_eq!(after_delete.field_clocks[&task_key], original_task_clock);
    assert_eq!(
        after_delete.workspace.tags[&f.child].parent_id,
        Some(f.root)
    );
    assert_eq!(
        tag_parent_sources(&after_delete).unwrap()[&f.child],
        Some(f.deleted)
    );
    let late = record(upsert(f.deleted, Some(f.other)), 300, 12);
    storage
        .apply_remote_records(std::slice::from_ref(&late), None)
        .await
        .unwrap();
    drop(storage);

    let storage = SqliteStorage::open(&db).unwrap();
    let stale_refs = DomainAction::SetItemTags {
        target: TagTarget::Task(f.task),
        tag_ids: vec![f.root, f.deleted, f.other],
    };
    let records = [
        record(upsert(f.deleted, None), 250, 13),
        record(order(f.deleted), 500, 14),
        record(stale_refs, 600, 15),
    ];
    let status = storage.apply_remote_records(&records, None).await.unwrap();
    assert_eq!((status.applied_count, status.cursor), (3, 15));
    let mut after = durable_state(&storage).await;
    assert_eq!(after.workspace.tags[&f.child].parent_id, Some(f.other));
    assert!(!after.workspace.tags.contains_key(&f.deleted));
    assert!(
        !after
            .workspace
            .order_entries
            .contains_key(&(OrderContext::Tags, f.deleted.as_uuid()))
    );
    assert!(
        after
            .workspace
            .order_entries
            .contains_key(&(OrderContext::Tags, f.child.as_uuid()))
    );
    assert_eq!(
        after.workspace.tasks[&f.task].tag_ids,
        vec![f.root, f.other]
    );
    assert_eq!(
        after.field_clocks[&(EntityKind::Tag, f.deleted.as_uuid(), FieldKey::ParentId)].op_id,
        late.envelope.op_id
    );
    assert_eq!(
        after.compact_tombstones(Timestamp::from_millis(i64::MAX), 0),
        0
    );
    assert!(after.is_purged(EntityKind::Tag, f.deleted.as_uuid()));
    storage
        .apply_remote_records(&[record(upsert(f.deleted, None), 700, 16)], None)
        .await
        .unwrap();
    drop(storage);

    let storage = SqliteStorage::open(&db).unwrap();
    let root_source = durable_state(&storage).await;
    assert_eq!(
        tag_parent_sources(&root_source).unwrap().get(&f.deleted),
        Some(&None)
    );
    assert_eq!(root_source.workspace.tags[&f.child].parent_id, None);
    storage
        .dispatch_local_action(upsert(f.child, None), meta(750), ActionContext::default())
        .await
        .unwrap();
    let direct = durable_state(&storage).await;
    assert!(!tag_parent_sources(&direct).unwrap().contains_key(&f.child));
    drop(storage);

    let storage = SqliteStorage::open(&db).unwrap();
    storage
        .apply_remote_records(&[record(upsert(f.deleted, Some(f.other)), 800, 17)], None)
        .await
        .unwrap();
    assert_eq!(
        durable_state(&storage).await.workspace.tags[&f.child].parent_id,
        None
    );
    drop(storage);
    std::fs::remove_dir_all(path).unwrap();
}

#[tokio::test]
async fn tag_sync_snapshot_metadata_is_installed_before_pending_outbox_replay() {
    let f = Fixture::new();
    let storage = SqliteStorage::open_in_memory().unwrap();
    let server = SqliteStorage::open_in_memory().unwrap();
    f.seed(&storage).await;
    f.seed(&server).await;
    let delete_child = DomainAction::DeleteTag { tag_id: f.child };
    storage
        .commit_local_action(delete_child, meta(220), ActionContext::default())
        .await
        .unwrap();
    let lagging_refs = DomainAction::SetItemTags {
        target: TagTarget::Task(f.task),
        tag_ids: vec![f.deleted, f.root],
    };
    storage
        .dispatch_local_action(lagging_refs, meta(240), ActionContext::default())
        .await
        .unwrap();
    let server_refs = DomainAction::SetItemTags {
        target: TagTarget::Task(f.task),
        tag_ids: vec![f.other, f.deleted],
    };
    server
        .merge_remote_records(
            &[record(f.delete(), 200, 11), record(server_refs, 260, 12)],
            None,
        )
        .await
        .unwrap();
    let authoritative = durable_state(&server).await;
    let synced_at = Timestamp::from_millis(300);
    let before = durable_state(&storage).await;
    assert!(
        storage
            .replace_snapshot_preserving_outbox(authoritative.to_snapshot(), 12, synced_at)
            .await
            .is_err()
    );
    assert_eq!(durable_state(&storage).await, before);

    let server_clock =
        authoritative.field_clocks[&(EntityKind::Task, f.task.as_uuid(), FieldKey::TagIds)];
    let count = storage
        .install_sync_snapshot_preserving_outbox(authoritative, 12, synced_at, true)
        .await
        .unwrap();
    assert_eq!(count, 2);
    assert_eq!(storage.list_pending_outbox(10).await.unwrap().len(), 2);
    let recovered = durable_state(&storage).await;
    assert_eq!(recovered.server_cursor, 12);
    assert!(recovered.is_purged(EntityKind::Tag, f.deleted.as_uuid()));
    assert!(recovered.is_purged(EntityKind::Tag, f.child.as_uuid()));
    assert_eq!(
        tag_parent_sources(&recovered).unwrap()[&f.child],
        Some(f.deleted)
    );
    assert_eq!(recovered.workspace.tasks[&f.task].tag_ids, vec![f.other]);
    assert_eq!(
        recovered.field_clocks[&(EntityKind::Task, f.task.as_uuid(), FieldKey::TagIds)],
        server_clock
    );
    assert!(
        !recovered
            .workspace
            .order_entries
            .contains_key(&(OrderContext::Tags, f.child.as_uuid()))
    );
}
