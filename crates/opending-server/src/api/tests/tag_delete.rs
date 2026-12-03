use opending_core::sync::FieldStamp;
use opending_core::wire::{OpEnvelope, PROTOCOL_VERSION, PushOpStatus};
use opending_core::{
    ActionMetadata, ActorId, ActorType, OpId, OrderContext, OrderEntry, OrderKey, TagId, TagTarget,
    Timestamp, WorkspaceState, apply_action,
};
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

use super::*;
use crate::sharing::{ResourceType, area_scope_key, project_scope_key, user_scope_key};
use crate::sync::{GLOBAL_WATERMARK_SCOPE, PushResponse, SnapshotEntities, SyncSnapshotResponse};

const DEVICE_ID: &str = "desktop-tag-client";

struct Api<'a>(&'a TestHarness, &'a str);

impl Api<'_> {
    async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        expected: StatusCode,
    ) -> Value {
        let (status, _, bytes) = self
            .0
            .send(method, path, Some(self.1), body, &[], None)
            .await;
        assert_eq!(
            status,
            expected,
            "{path}: {}",
            String::from_utf8_lossy(&bytes)
        );
        if bytes.is_empty() {
            Value::Null
        } else {
            json_body(&bytes)
        }
    }

    async fn post<T: serde::de::DeserializeOwned>(&self, path: &str, body: Value) -> T {
        serde_json::from_value(
            self.request(Method::POST, path, Some(body), StatusCode::CREATED)
                .await,
        )
        .unwrap()
    }

    async fn tag(&self, name: &str, parent_id: Option<TagId>) -> Tag {
        self.post("/api/v1/tags", json!({"name":name,"parent_id":parent_id}))
            .await
    }

    async fn patch(&self, path: &str, body: Value) {
        self.request(Method::PATCH, path, Some(body), StatusCode::OK)
            .await;
    }

    async fn delete(&self, path: &str, expected: StatusCode) {
        self.request(Method::DELETE, path, None, expected).await;
    }

    async fn get(&self, path: &str, expected: StatusCode) -> Value {
        self.request(Method::GET, path, None, expected).await
    }

    async fn push(&self, op: &OpEnvelope) -> PushResponse {
        let body = self
            .request(
                Method::POST,
                "/api/v1/sync/push",
                Some(json!({"protocol_version":PROTOCOL_VERSION,"device_id":DEVICE_ID,"ops":[op]})),
                StatusCode::OK,
            )
            .await;
        serde_json::from_value(body).unwrap()
    }
}

#[tokio::test]
async fn tag_delete_atomic_sqlite() {
    tag_delete_contract(TestHarness::new().await, false).await;
}

#[tokio::test]
async fn tag_delete_sync_push_sqlite() {
    tag_delete_contract(TestHarness::new().await, true).await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn tag_delete_atomic_postgres() {
    postgres_tag_delete_contract(false).await;
}

#[cfg(feature = "postgres")]
#[tokio::test]
async fn tag_delete_sync_push_postgres() {
    postgres_tag_delete_contract(true).await;
}

#[tokio::test]
async fn tag_delete_snapshot_handshake_is_additive_for_v1() {
    #[derive(serde::Deserialize)]
    struct LegacySnapshot {
        protocol_version: u32,
        entities: SnapshotEntities,
        latest_seq: u64,
    }

    let h = TestHarness::new().await;
    let owner = h.create_user("empty-tag-owner").await;
    let (_, pat) = h.create_pat(owner, "read-only", &["read"]).await;
    let mut body = Api(&h, &pat)
        .get("/api/v1/sync/snapshot", StatusCode::OK)
        .await;
    assert_eq!(
        body["tag_sync"],
        json!({
            "owner_id": owner, "deletion_clocks": {}, "parent_clocks": {}, "parent_sources": {},
        })
    );
    let old_reader: LegacySnapshot = serde_json::from_value(body.clone()).unwrap();
    let new_reader: SyncSnapshotResponse = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(old_reader.protocol_version, PROTOCOL_VERSION);
    assert_eq!(old_reader.entities, new_reader.entities);
    assert_eq!(old_reader.latest_seq, new_reader.latest_seq);
    body.as_object_mut().unwrap().remove("tag_sync");
    let from_legacy: SyncSnapshotResponse = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(from_legacy.tag_sync, None);
    assert_eq!(serde_json::to_value(from_legacy).unwrap(), body);
}

#[cfg(feature = "postgres")]
async fn postgres_tag_delete_contract(via_sync: bool) {
    use crate::db::PostgresRepository;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};

    let Ok(url) = std::env::var("TEST_POSTGRES_URL") else {
        return;
    };
    if url.trim().is_empty() {
        return;
    }
    let opts: PgConnectOptions = url.parse().expect("valid TEST_POSTGRES_URL");
    let schema = format!("tag_delete_{}", Uuid::now_v7().simple());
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
    let result = tokio::spawn(async move {
        let pool = PgPoolOptions::new()
            .max_connections(3)
            .connect_with(isolated)
            .await
            .unwrap();
        let repo = PostgresRepository::from_pool(pool.clone()).await.unwrap();
        tag_delete_contract(
            TestHarness::with_repo(Arc::new(repo), ApiRateLimitConfig::default(), true),
            via_sync,
        )
        .await;
        pool.close().await;
    })
    .await;
    sqlx::query(&format!("DROP SCHEMA {schema} CASCADE"))
        .execute(&admin)
        .await
        .unwrap();
    result.unwrap();
}

async fn tag_delete_contract(h: TestHarness, via_sync: bool) {
    let owner = h.create_user("tag-owner").await;
    let area_owner = h.create_user("tag-collab").await;
    let returning_member = h.create_user("tag-returning").await;
    let scopes = ["read", "write_tasks", "sync"];
    let (_, pat) = h.create_pat(owner, "tag-owner", &scopes).await;
    let (_, area_pat) = h.create_pat(area_owner, "area-owner", &scopes).await;
    let (_, returning_pat) = h.create_pat(returning_member, "returning", &scopes).await;
    let api = Api(&h, &pat);
    let shared = Api(&h, &area_pat);
    let root = api.tag("root", None).await;
    let keep = api.tag("keep", None).await;
    let victim = api.tag("victim", Some(root.id)).await;
    let child = api.tag("child", Some(victim.id)).await;
    let leaf = api.tag("leaf", Some(child.id)).await;
    let area: Area = shared
        .post(
            "/api/v1/areas",
            json!({"name":"shared","tag_ids":[victim.id]}),
        )
        .await;
    let project: Project = shared
        .post(
            "/api/v1/projects",
            json!({"title":"project","area_id":area.id,"tag_ids":[victim.id,child.id]}),
        )
        .await;
    let task: Task = shared
        .post(
            "/api/v1/tasks",
            json!({
                "title":"shared tagged task", "tag_ids":[keep.id,victim.id],
                "parent":{"project":{"project_id":project.id,"heading_id":null}}
            }),
        )
        .await;
    let own_task: Task = api
        .post(
            "/api/v1/tasks",
            json!({"title":"private","tag_ids":[victim.id]}),
        )
        .await;
    shared
        .delete(
            &format!("/api/v1/tasks/{}", task.id),
            StatusCode::NO_CONTENT,
        )
        .await;
    let repo = &h.repo;
    let task = repo.get_task(task.id).await.unwrap().unwrap();
    assert!(task.is_trashed());

    let now = now_timestamp();
    for tag in [&keep, &victim] {
        repo.upsert_order_entry(
            owner,
            &OrderEntry {
                context: OrderContext::Tags,
                item_id: tag.id.as_uuid(),
                position: OrderKey::new("a0").unwrap(),
                updated_at: now,
            },
        )
        .await
        .unwrap();
    }
    repo.upsert_share(&ShareGrant {
        scope: ShareScope::Area(area.id),
        user_id: owner,
        role: ShareRole::Viewer,
        granted_by: area_owner,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();
    let delete_path = format!("/api/v1/tags/{}", victim.id);
    let before_seq = repo.latest_server_seq().await.unwrap();
    let refs = repo.list_tag_references(victim.id).await.unwrap();
    let delete_op = OpEnvelope {
        protocol_version: PROTOCOL_VERSION,
        op_id: OpId::new(),
        actor_id: ActorId::from_uuid(owner.as_uuid()),
        actor_type: ActorType::Human,
        timestamp_ms: now,
        client_seq: 42,
        action: DomainAction::DeleteTag { tag_id: victim.id },
    };
    if via_sync {
        assert_eq!(
            shared.push(&delete_op).await.rejected[0].code,
            "actor_mismatch"
        );
        let foreign = OpEnvelope {
            op_id: OpId::new(),
            actor_id: ActorId::from_uuid(area_owner.as_uuid()),
            ..delete_op.clone()
        };
        assert_eq!(shared.push(&foreign).await.rejected[0].code, "not_found");
        assert_eq!(
            api.push(&delete_op).await.rejected[0].code,
            "permission_denied"
        );
    } else {
        shared.delete(&delete_path, StatusCode::NOT_FOUND).await;
        api.delete(&delete_path, StatusCode::FORBIDDEN).await;
    }
    assert_eq!(repo.latest_server_seq().await.unwrap(), before_seq);
    assert_eq!(repo.list_tag_references(victim.id).await.unwrap(), refs);
    assert!(
        repo.get_compaction_watermark(&user_scope_key(owner))
            .await
            .unwrap()
            .is_none()
    );

    // An Editor can remove the tag from shared items, but cannot reparent another user's tag.
    let role_path = format!("/api/v1/shares/area/{}/members/{owner}", area.id);
    shared.patch(&role_path, json!({"role":"editor"})).await;
    let foreign_child = shared.tag("foreign child", Some(victim.id)).await;
    let before_seq = repo.latest_server_seq().await.unwrap();
    if via_sync {
        assert_eq!(
            api.push(&delete_op).await.rejected[0].code,
            "permission_denied"
        );
    } else {
        api.delete(&delete_path, StatusCode::FORBIDDEN).await;
    }
    assert_eq!(repo.latest_server_seq().await.unwrap(), before_seq);
    shared
        .patch(
            &format!("/api/v1/tags/{}", foreign_child.id),
            json!({"parent_id":null}),
        )
        .await;

    let project_invites = format!("/api/v1/shares/project/{}/invites", project.id);
    let project_member = format!(
        "/api/v1/shares/project/{}/members/{returning_member}",
        project.id
    );
    let invite = json!({"username":"tag-returning", "role":"viewer"});
    let _: Value = shared.post(&project_invites, invite.clone()).await;
    shared.delete(&project_member, StatusCode::OK).await;

    let before_seq = repo.latest_server_seq().await.unwrap();
    let task_clocks = repo
        .get_field_clocks("task", &task.id.to_string())
        .await
        .unwrap();
    let child_clocks = repo
        .get_field_clocks("tag", &child.id.to_string())
        .await
        .unwrap();
    let local = if via_sync {
        let (_, agent_pat) = h.create_pat(owner, "agent", &["write_tasks", "mcp"]).await;
        assert_eq!(
            Api(&h, &agent_pat).push(&delete_op).await.rejected[0].code,
            "hard_delete_forbidden"
        );
        let snapshot: SyncSnapshotResponse =
            serde_json::from_value(api.get("/api/v1/sync/snapshot", StatusCode::OK).await).unwrap();
        let mut local = WorkspaceState::from_snapshot(snapshot.to_core_snapshot());
        apply_action(
            &mut local,
            delete_op.action.clone(),
            ActionMetadata {
                op_id: delete_op.op_id,
                actor_id: delete_op.actor_id,
                actor_type: delete_op.actor_type,
                timestamp_ms: delete_op.timestamp_ms,
            },
        )
        .unwrap();

        let (server, mut ws) = connect_v1_realtime(&shared).await;
        let response = api.push(&delete_op).await;
        assert_eq!(response.accepted_op_ids, vec![delete_op.op_id]);
        assert_eq!(response.acks[0].status, PushOpStatus::Applied);
        assert_eq!(response.acks[0].server_seq, (before_seq + 1) as u64);
        assert_eq!(
            next_v1_event(&mut ws).await,
            LiveDeltaEvent::ResyncRequired {
                reason: "tag_projection_changed".into(),
            }
        );
        assert_delete_retry(&api, &delete_op, (before_seq + 1) as u64).await;
        assert!(
            timeout(Duration::from_millis(100), ws.next())
                .await
                .is_err()
        );
        server.abort();
        Some(local)
    } else {
        api.delete(&delete_path, StatusCode::NO_CONTENT).await;
        None
    };
    let seq = repo.latest_server_seq().await.unwrap();
    assert_eq!(seq, before_seq + 1);
    let rows = repo
        .pull_sync_ops(before_seq, &[user_scope_key(owner)], 5)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    let internal: OpEnvelope = serde_json::from_str(&rows[0].payload_json).unwrap();
    assert_eq!(internal.action, delete_op.action);
    if via_sync {
        assert_eq!(internal, delete_op);
        assert_eq!(rows[0].op_id, delete_op.op_id);
        let payload: Value = serde_json::from_str(&rows[0].payload_json).unwrap();
        assert_eq!(payload["device_id"], DEVICE_ID);
    }
    assert!(repo.get_tag(victim.id).await.unwrap().is_none());
    assert_eq!(
        repo.get_tag(child.id).await.unwrap().unwrap(),
        Tag {
            parent_id: Some(root.id),
            ..child.clone()
        }
    );
    assert_eq!(
        repo.get_field_clocks("tag", &child.id.to_string())
            .await
            .unwrap(),
        child_clocks
    );
    assert_eq!(
        repo.get_task(task.id).await.unwrap().unwrap(),
        Task {
            tag_ids: vec![keep.id],
            ..task
        }
    );
    assert_eq!(
        repo.get_field_clocks("task", &task.id.to_string())
            .await
            .unwrap(),
        task_clocks
    );
    assert!(
        repo.get_task(own_task.id)
            .await
            .unwrap()
            .unwrap()
            .tag_ids
            .is_empty()
    );
    assert_eq!(
        repo.get_project(project.id).await.unwrap().unwrap().tag_ids,
        vec![child.id]
    );
    assert!(
        repo.get_area(area.id)
            .await
            .unwrap()
            .unwrap()
            .tag_ids
            .is_empty()
    );
    let order = repo
        .list_order_entries(owner, OrderContext::Tags)
        .await
        .unwrap();
    assert_eq!(
        order.iter().map(|entry| entry.item_id).collect::<Vec<_>>(),
        vec![keep.id.as_uuid()]
    );

    // A fresh service and hub must load the same snapshot barriers from the repository.
    let h = TestHarness::with_repo(h.repo, ApiRateLimitConfig::default(), true);
    let api = Api(&h, &pat);
    let repo = &h.repo;
    if via_sync {
        assert_delete_retry(&api, &delete_op, seq as u64).await;
    }
    for scope in [
        user_scope_key(owner),
        user_scope_key(area_owner),
        project_scope_key(project.id),
        area_scope_key(area.id),
    ] {
        assert_eq!(
            repo.get_compaction_watermark(&scope)
                .await
                .unwrap()
                .unwrap()
                .compacted_before_seq,
            seq
        );
    }
    let old_pull = format!("/api/v1/sync/pull?since={before_seq}");
    for client in [&api, &Api(&h, &area_pat)] {
        assert_eq!(
            client.get(&old_pull, StatusCode::GONE).await["code"],
            "resync_required"
        );
    }
    let returning = Api(&h, &returning_pat);
    returning.get(&old_pull, StatusCode::OK).await;
    let snap: SyncSnapshotResponse =
        serde_json::from_value(api.get("/api/v1/sync/snapshot", StatusCode::OK).await).unwrap();
    assert_eq!(snap.latest_seq, u64::try_from(seq).unwrap());
    let tag_sync = snap.tag_sync.as_ref().unwrap();
    assert_eq!(tag_sync.owner_id, owner);
    let deletion_stamp = FieldStamp::from_envelope(&internal);
    assert_eq!(
        tag_sync.deletion_clocks,
        BTreeMap::from([(victim.id, deletion_stamp)])
    );
    assert_eq!(
        tag_sync.parent_sources,
        BTreeMap::from([(victim.id, Some(root.id)), (child.id, Some(victim.id))])
    );
    let child_parent = child_clocks
        .iter()
        .find(|clock| clock.field_name == "parent_id")
        .unwrap();
    assert_eq!(
        tag_sync.parent_clocks[&child.id],
        FieldStamp::new(
            child_parent.hlc_timestamp,
            0,
            child_parent.actor_id,
            child_parent.op_id
        )
    );
    assert!(tag_sync.parent_clocks.contains_key(&victim.id));
    assert!(!tag_sync.parent_clocks.contains_key(&foreign_child.id));

    let shared = Api(&h, &area_pat);
    let collab: SyncSnapshotResponse =
        serde_json::from_value(shared.get("/api/v1/sync/snapshot", StatusCode::OK).await).unwrap();
    assert_eq!(collab.latest_seq, snap.latest_seq);
    assert!(
        collab
            .entities
            .tags
            .iter()
            .any(|tag| tag.id == child.id && tag.parent_id == Some(root.id))
    );
    let collab_metadata = collab.tag_sync.unwrap();
    assert_eq!(collab_metadata.owner_id, area_owner);
    assert!(collab_metadata.deletion_clocks.is_empty());
    assert!(collab_metadata.parent_sources.is_empty());
    assert_eq!(
        collab_metadata
            .parent_clocks
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![foreign_child.id]
    );
    let export = api.get("/api/v1/export/json", StatusCode::OK).await;
    assert!(!export.as_object().unwrap().contains_key("tag_sync"));

    if let Some(local) = local {
        let synced = WorkspaceState::from_snapshot(snap.to_core_snapshot());
        assert_eq!(synced.tags, local.tags);
        assert_eq!(synced.tasks, local.tasks);
        assert_eq!(synced.projects, local.projects);
        assert_eq!(synced.areas, local.areas);
        assert_eq!(synced.order_entries, local.order_entries);
    }
    assert!(!snap.entities.tags.iter().any(|tag| tag.id == victim.id));
    assert!(
        snap.entities
            .tags
            .iter()
            .any(|tag| tag.id == child.id && tag.parent_id == Some(root.id))
    );
    let at_snapshot = format!("/api/v1/sync/pull?since={seq}");
    assert_eq!(
        api.get(&at_snapshot, StatusCode::OK).await["ops"],
        json!([])
    );

    // A rename with no parent patch must retain the declaration through the deleted tag.
    let child_path = format!("/api/v1/tags/{}", child.id);
    api.patch(&child_path, json!({"name":"renamed"})).await;
    let mut op = OpEnvelope {
        protocol_version: PROTOCOL_VERSION,
        op_id: OpId::new(),
        actor_id: ActorId::from_uuid(owner.as_uuid()),
        actor_type: ActorType::Human,
        timestamp_ms: Timestamp::from_millis(now_timestamp().as_millis() + 1000),
        client_seq: 1,
        action: DomainAction::UpsertTag {
            tag_id: victim.id,
            name: "late".into(),
            parent_id: Some(keep.id),
            shortcut_slot: None,
        },
    };
    let late = api.push(&op).await;
    assert_eq!(late.accepted_op_ids, vec![op.op_id]);
    assert!(repo.get_tag(victim.id).await.unwrap().is_none());
    assert_eq!(
        repo.get_tag(child.id).await.unwrap().unwrap().parent_id,
        Some(keep.id)
    );
    api.get(&at_snapshot, StatusCode::GONE).await;
    let late_snap: SyncSnapshotResponse =
        serde_json::from_value(api.get("/api/v1/sync/snapshot", StatusCode::OK).await).unwrap();
    assert_eq!(late_snap.latest_seq, late.latest_seq);
    let late_metadata = late_snap.tag_sync.unwrap();
    assert_eq!(late_metadata.deletion_clocks[&victim.id], deletion_stamp);
    assert_eq!(
        late_metadata.parent_clocks[&victim.id],
        FieldStamp::from_envelope(&op)
    );
    assert_eq!(late_metadata.parent_sources[&victim.id], Some(keep.id));

    op.op_id = OpId::new();
    op.client_seq += 1;
    op.action = DomainAction::ReorderItem {
        context: OrderContext::Tags,
        item_id: victim.id.as_uuid(),
        position: OrderKey::new("a1").unwrap(),
    };
    let rejected = api.push(&op).await;
    assert_eq!(rejected.rejected[0].code, "tag_deleted");
    assert_eq!(rejected.latest_seq, late.latest_seq);

    op.op_id = OpId::new();
    op.client_seq += 1;
    op.action = DomainAction::SetItemTags {
        target: TagTarget::Task(own_task.id),
        tag_ids: vec![victim.id, keep.id],
    };
    let pull_required = LiveDeltaEvent::ResyncRequired {
        reason: "pull_required".into(),
    };
    let (server, mut owner_ws) = connect_v1_realtime(&api).await;
    assert_eq!(api.push(&op).await.accepted_op_ids, vec![op.op_id]);
    assert_eq!(next_v1_event(&mut owner_ws).await, pull_required);
    server.abort();
    drop(owner_ws);
    let since_late = format!("/api/v1/sync/pull?since={}", late.latest_seq);
    let pull = api.get(&since_late, StatusCode::OK).await;
    assert_eq!(
        pull["ops"][0]["envelope"]["action"]["tag_ids"],
        json!([keep.id])
    );
    assert_eq!(
        repo.get_task(own_task.id).await.unwrap().unwrap().tag_ids,
        vec![keep.id]
    );

    api.delete(&child_path, StatusCode::NO_CONTENT).await;
    let child_delete_seq = repo.latest_server_seq().await.unwrap();
    assert_eq!(
        repo.get_tag(leaf.id).await.unwrap().unwrap().parent_id,
        Some(keep.id)
    );

    // The project barrier must not affect a former member's private live edits.
    let shared = Api(&h, &area_pat);
    let (server, mut returning_ws) = connect_v1_realtime(&returning).await;
    let _: Task = returning
        .post("/api/v1/tasks", json!({"title":"while away"}))
        .await;
    assert!(matches!(
        next_v1_event(&mut returning_ws).await,
        LiveDeltaEvent::OpsAvailable { .. }
    ));

    // Rejoining makes the latest project barrier (the shared child's deletion) effective.
    let _: Value = shared.post(&project_invites, invite).await;
    let gone = returning.get(&old_pull, StatusCode::GONE).await;
    assert_eq!(gone["details"]["compaction_watermark"], child_delete_seq);
    let _: Task = returning
        .post("/api/v1/tasks", json!({"title":"after rejoin"}))
        .await;
    assert_eq!(next_v1_event(&mut returning_ws).await, pull_required);

    // Leaving removes the scoped barrier again, but the global barrier applies independently.
    shared.delete(&project_member, StatusCode::OK).await;
    assert_eq!(
        next_v1_event(&mut returning_ws).await,
        LiveDeltaEvent::ScopeRevoked {
            resource_type: ResourceType::Project,
            resource_id: project.id.as_uuid(),
        }
    );
    returning.get(&old_pull, StatusCode::OK).await;
    let _: Task = returning
        .post("/api/v1/tasks", json!({"title":"after leaving"}))
        .await;
    assert!(matches!(
        next_v1_event(&mut returning_ws).await,
        LiveDeltaEvent::OpsAvailable { .. }
    ));
    repo.set_compaction_watermark(GLOBAL_WATERMARK_SCOPE, seq, now_timestamp())
        .await
        .unwrap();
    returning.get(&old_pull, StatusCode::GONE).await;
    let _: Task = returning
        .post("/api/v1/tasks", json!({"title":"after global compaction"}))
        .await;
    assert_eq!(next_v1_event(&mut returning_ws).await, pull_required);
    server.abort();
}

async fn assert_delete_retry(api: &Api<'_>, op: &OpEnvelope, seq: u64) {
    let retry = api.push(op).await;
    assert_eq!(retry.duplicate_op_ids, vec![op.op_id]);
    assert_eq!(retry.acks[0].status, PushOpStatus::Duplicate);
    assert_eq!(retry.acks[0].server_seq, seq);
    assert_eq!(retry.latest_seq, seq);
}

type V1Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

async fn connect_v1_realtime(api: &Api<'_>) -> (tokio::task::JoinHandle<()>, V1Socket) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = api.0.app.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let mut req = format!("ws://{addr}/api/v1/realtime/ws")
        .into_client_request()
        .unwrap();
    req.headers_mut()
        .insert(AUTHORIZATION, format!("Bearer {}", api.1).parse().unwrap());
    let (client, _) = connect_async(req).await.unwrap();
    (server, client)
}

async fn next_v1_event(client: &mut V1Socket) -> LiveDeltaEvent {
    let frame = timeout(Duration::from_secs(2), client.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(frame.to_text().unwrap()).unwrap()
}
