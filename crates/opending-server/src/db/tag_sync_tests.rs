use opending_core::sync::order_entity_uuid;

use super::{
    ActorId, ActorType, Area, AreaId, DbError, FieldClock, LifecycleState, NewSyncOp, OpId,
    OrderContext, OrderEntry, OrderKey, PlanningBucket, Project, ProjectId, Repository,
    SqliteRepository, SyncOpStatus, Tag, TagId, TaskParent, TempDirGuard, UserId, UserRole,
    contract_sync_ops_idempotency_rollback_clocks_watermarks, make_task, make_user, ts,
};
use crate::db::models::{TagParentSourceChange, TagSyncPatch};

fn tag_op(owner: UserId, tag: TagId, timestamp: i64) -> NewSyncOp {
    NewSyncOp {
        op_id: OpId::new(),
        scope_key: format!("user:{owner}"),
        entity_type: "tag".into(),
        entity_id: tag.to_string(),
        actor_id: ActorId::from_uuid(owner.as_uuid()),
        actor_type: ActorType::Human,
        client_timestamp: ts(timestamp),
        payload_json: "{}".into(),
        received_at: ts(timestamp + 1),
    }
}

fn clock(op: &NewSyncOp, field_name: &str) -> FieldClock {
    FieldClock {
        entity_type: op.entity_type.clone(),
        entity_id: op.entity_id.clone(),
        field_name: field_name.into(),
        hlc_timestamp: op.client_timestamp,
        actor_id: op.actor_id,
        op_id: op.op_id,
    }
}

struct DeletedTag {
    owner: UserId,
    victim: Tag,
    child: Tag,
    op: NewSyncOp,
    seq: i64,
}

async fn commit_delete_contract(repo: &dyn Repository) -> DeletedTag {
    let tag_owner = make_user("tag_sync", UserRole::Member);
    let owner = tag_owner.id;
    let other = make_user("tag_sync_other", UserRole::Member);
    repo.create_user(&tag_owner).await.unwrap();
    repo.create_user(&other).await.unwrap();

    let make_tag = |name: &str, parent_id| Tag {
        id: TagId::new(),
        name: name.into(),
        parent_id,
        shortcut_slot: None,
        created_at: ts(100),
        updated_at: ts(101),
    };
    let root = make_tag("root", None);
    let victim = make_tag("victim", Some(root.id));
    let mut child = make_tag("child", Some(victim.id));
    for tag in [&root, &victim, &child] {
        repo.upsert_tag(owner, tag).await.unwrap();
    }
    let foreign = make_tag("foreign", None);
    repo.upsert_tag(other.id, &foreign).await.unwrap();
    let area = Area {
        id: AreaId::new(),
        name: "Tagged Area".into(),
        tag_ids: vec![victim.id, root.id],
        created_by: other.id,
        updated_by: other.id,
        created_at: ts(200),
        updated_at: ts(201),
    };
    repo.upsert_area(other.id, &area).await.unwrap();
    let project = Project {
        id: ProjectId::new(),
        title: "Trashed tagged Project".into(),
        notes: String::new(),
        area_id: Some(area.id),
        planning: PlanningBucket::Active,
        deadline: None,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: Some(ts(301)),
        tag_ids: vec![victim.id],
        created_by: other.id,
        updated_by: other.id,
        created_at: ts(300),
        updated_at: ts(301),
    };
    repo.upsert_project(other.id, &project).await.unwrap();
    let order = OrderEntry {
        context: OrderContext::Tags,
        item_id: victim.id.as_uuid(),
        position: OrderKey::new("a1").unwrap(),
        updated_at: ts(400),
    };
    let other_order = OrderEntry {
        context: OrderContext::Inbox,
        ..order.clone()
    };
    for (owner, entry) in [(owner, &order), (owner, &other_order), (other.id, &order)] {
        repo.upsert_order_entry(owner, entry).await.unwrap();
    }
    let parent_clock = clock(&tag_op(owner, victim.id, 100), "parent_id");
    let child_clock = clock(&tag_op(owner, child.id, 101), "parent_id");
    let order_clock = FieldClock {
        entity_type: "order_entry".into(),
        entity_id: order_entity_uuid(OrderContext::Tags, victim.id.as_uuid()).to_string(),
        ..clock(&tag_op(owner, victim.id, 400), "position")
    };
    repo.upsert_field_clocks(&[
        parent_clock.clone(),
        child_clock.clone(),
        order_clock.clone(),
        clock(&tag_op(owner, victim.id, 100), "name"),
    ])
    .await
    .unwrap();

    let op = tag_op(owner, victim.id, 500);
    let project_scope = format!("project:{}", project.id);
    let area_scope = format!("area:{}", area.id);
    let mut patch = TagSyncPatch {
        delete_tag: Some(repo.list_tag_references(victim.id).await.unwrap()),
        projected_parents: [(child.id, Some(root.id))].into(),
        parent_sources: [
            (victim.id, TagParentSourceChange::Set(Some(root.id))),
            (child.id, TagParentSourceChange::Set(Some(victim.id))),
        ]
        .into(),
        field_clocks: vec![clock(&op, "deleted")],
        resync_scopes: vec![
            op.scope_key.clone(),
            project_scope.clone(),
            area_scope.clone(),
        ],
        ..TagSyncPatch::default()
    };

    // Simulate a reference appearing after the caller inspected/authorized the reverse links.
    let mut task = make_task(other.id, "New tagged Task", "untouched");
    task.parent = Some(TaskParent::Project {
        project_id: project.id,
        heading_id: None,
    });
    task.tag_ids = vec![victim.id, root.id];
    task.tag_ids.sort_unstable();
    task.trashed_at = Some(ts(450));
    repo.upsert_task(other.id, &task).await.unwrap();
    assert!(matches!(
        repo.commit_tag_sync_op(owner, &op, &patch).await,
        Err(DbError::Conflict(_))
    ));

    patch.delete_tag = Some(repo.list_tag_references(victim.id).await.unwrap());
    patch.resync_scopes.push("global".into());
    assert!(matches!(
        repo.commit_tag_sync_op(owner, &op, &patch).await,
        Err(DbError::InvalidInput(_))
    ));
    patch.resync_scopes.pop();
    patch.projected_parents.insert(foreign.id, Some(root.id));
    assert!(matches!(
        repo.commit_tag_sync_op(owner, &op, &patch).await,
        Err(DbError::Conflict(_))
    ));
    patch.projected_parents.remove(&foreign.id);
    assert_eq!(repo.get_tag(foreign.id).await.unwrap(), Some(foreign));

    // After metadata writes, an FK failure during projection must roll back the whole patch.
    patch.projected_parents.insert(child.id, Some(TagId::new()));
    assert!(matches!(
        repo.commit_tag_sync_op(owner, &op, &patch).await,
        Err(DbError::InvalidInput(_))
    ));
    assert_eq!(repo.latest_server_seq().await.unwrap(), 0);
    assert!(
        repo.list_tag_parent_sources(owner)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        repo.get_compaction_watermark(&op.scope_key)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(repo.get_task(task.id).await.unwrap(), Some(task.clone()));
    assert_eq!(repo.get_tag(child.id).await.unwrap(), Some(child.clone()));
    assert_eq!(repo.get_tag(victim.id).await.unwrap(), Some(victim.clone()));

    patch.projected_parents.insert(child.id, Some(root.id));
    let applied = repo.commit_tag_sync_op(owner, &op, &patch).await.unwrap();
    assert_eq!(applied.status, SyncOpStatus::Applied);
    assert!(repo.get_tag(victim.id).await.unwrap().is_none());
    child.parent_id = Some(root.id);
    assert_eq!(repo.get_tag(child.id).await.unwrap(), Some(child.clone()));
    task.tag_ids = vec![root.id];
    assert_eq!(repo.get_task(task.id).await.unwrap(), Some(task));
    assert_eq!(
        repo.get_area(area.id).await.unwrap().unwrap().tag_ids,
        vec![root.id]
    );
    assert!(
        repo.get_project(project.id)
            .await
            .unwrap()
            .unwrap()
            .tag_ids
            .is_empty()
    );
    assert!(
        repo.list_order_entries(owner, OrderContext::Tags)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        repo.list_order_entries(other.id, OrderContext::Tags)
            .await
            .unwrap(),
        vec![order]
    );
    assert_eq!(
        repo.list_order_entries(owner, OrderContext::Inbox)
            .await
            .unwrap(),
        vec![other_order]
    );
    assert_eq!(
        repo.get_field_clocks("tag", &child.id.to_string())
            .await
            .unwrap(),
        vec![child_clock]
    );
    assert!(
        repo.get_field_clocks("order_entry", &order_clock.entity_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        repo.get_field_clocks("tag", &victim.id.to_string())
            .await
            .unwrap(),
        vec![clock(&op, "deleted"), parent_clock]
    );

    let unrelated_scope = format!("user:{}", other.id);
    let retry_patch = TagSyncPatch {
        upsert_tag: Some(victim.clone()),
        resync_scopes: vec![unrelated_scope.clone()],
        ..TagSyncPatch::default()
    };
    let duplicate = repo
        .commit_tag_sync_op(owner, &op, &retry_patch)
        .await
        .unwrap();
    assert_eq!(duplicate.status, SyncOpStatus::Duplicate);
    assert_eq!(duplicate.server_seq, applied.server_seq);
    assert!(repo.get_tag(victim.id).await.unwrap().is_none());
    assert!(
        repo.list_tag_parent_sources(other.id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        repo.get_compaction_watermark(&unrelated_scope)
            .await
            .unwrap()
            .is_none()
    );
    for scope in [&op.scope_key, &project_scope, &area_scope] {
        let watermark = repo.get_compaction_watermark(scope).await.unwrap().unwrap();
        assert_eq!(watermark.compacted_before_seq, applied.server_seq);
    }
    let rows = repo
        .pull_sync_ops(0, std::slice::from_ref(&op.scope_key), 10)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].op_id, op.op_id);
    assert_eq!(rows[0].server_seq, applied.server_seq);

    DeletedTag {
        owner,
        victim,
        child,
        op,
        seq: applied.server_seq,
    }
}

async fn reopened_contract(repo: &dyn Repository, fixture: DeletedTag) {
    let DeletedTag {
        owner,
        victim,
        mut child,
        op,
        seq,
    } = fixture;
    assert_eq!(repo.latest_server_seq().await.unwrap(), seq);
    assert_eq!(
        repo.list_tag_parent_sources(owner).await.unwrap(),
        [(victim.id, victim.parent_id), (child.id, Some(victim.id)),].into()
    );
    assert!(
        repo.get_field_clocks("tag", &victim.id.to_string())
            .await
            .unwrap()
            .contains(&clock(&op, "deleted"))
    );

    let late = tag_op(owner, victim.id, 600);
    // Even a newer UpsertTag cannot materialize the deleted row again.
    let resurrection = TagSyncPatch {
        upsert_tag: Some(victim.clone()),
        ..TagSyncPatch::default()
    };
    assert!(matches!(
        repo.commit_tag_sync_op(owner, &late, &resurrection).await,
        Err(DbError::Conflict(_))
    ));
    let patch = TagSyncPatch {
        projected_parents: [(child.id, None)].into(),
        parent_sources: [(victim.id, TagParentSourceChange::Set(None))].into(),
        field_clocks: vec![clock(&late, "parent_id")],
        resync_scopes: vec![op.scope_key.clone()],
        ..TagSyncPatch::default()
    };
    let applied = repo.commit_tag_sync_op(owner, &late, &patch).await.unwrap();
    assert_eq!(applied.status, SyncOpStatus::Applied);
    child.parent_id = None;
    assert_eq!(repo.get_tag(child.id).await.unwrap(), Some(child.clone()));
    assert!(repo.get_tag(victim.id).await.unwrap().is_none());
    assert_eq!(
        repo.get_field_clocks("tag", &victim.id.to_string())
            .await
            .unwrap(),
        vec![clock(&op, "deleted"), clock(&late, "parent_id")]
    );

    // Once the live child's declared parent is also root, its sparse override is removed.
    let move_op = tag_op(owner, child.id, 700);
    let patch = TagSyncPatch {
        upsert_tag: Some(child.clone()),
        parent_sources: [(child.id, TagParentSourceChange::Clear)].into(),
        field_clocks: vec![clock(&move_op, "parent_id")],
        ..TagSyncPatch::default()
    };
    repo.commit_tag_sync_op(owner, &move_op, &patch)
        .await
        .unwrap();
    assert_eq!(
        repo.list_tag_parent_sources(owner).await.unwrap(),
        [(victim.id, None)].into()
    );
}

#[tokio::test]
async fn tag_sync_patch_sqlite_wal() {
    let dir = TempDirGuard::new("tag-sync");
    let url = format!(
        "sqlite://{}?mode=rwc",
        dir.path().join("opending.db").display()
    );
    let repo = SqliteRepository::connect(&url, 2).await.unwrap();
    let fixture = commit_delete_contract(&repo).await;
    repo.reader_pool().close().await;
    repo.writer_pool().close().await;
    let reopened = SqliteRepository::connect(&url, 2).await.unwrap();
    reopened_contract(&reopened, fixture).await;
    contract_sync_ops_idempotency_rollback_clocks_watermarks(&reopened).await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn tag_sync_patch_postgres_isolated_schema() {
    use crate::db::PostgresRepository;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use uuid::Uuid;

    let Ok(url) = std::env::var("TEST_POSTGRES_URL") else {
        return;
    };
    if url.trim().is_empty() {
        return;
    }
    let opts: PgConnectOptions = url.parse().expect("valid TEST_POSTGRES_URL");
    let schema = format!("tag_sync_{}", Uuid::now_v7().simple());
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(opts.clone())
        .await
        .unwrap();
    sqlx::query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await
        .unwrap();
    let isolated = opts.options([("search_path", schema.as_str())]);
    let test_schema = schema.clone();
    let result = tokio::spawn(async move {
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(isolated.clone())
            .await
            .unwrap();
        let current: String = sqlx::query_scalar("SELECT current_schema()")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(current, test_schema);
        let repo = PostgresRepository::from_pool(pool).await.unwrap();
        let fixture = commit_delete_contract(&repo).await;
        repo.pool().close().await;
        let pool = PgPoolOptions::new()
            .max_connections(2)
            .connect_with(isolated)
            .await
            .unwrap();
        let reopened = PostgresRepository::from_pool(pool).await.unwrap();
        reopened_contract(&reopened, fixture).await;
        contract_sync_ops_idempotency_rollback_clocks_watermarks(&reopened).await;
        reopened.pool().close().await;
    })
    .await;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&admin)
        .await
        .unwrap();
    result.unwrap();
}
