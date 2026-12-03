//! Integration tests for `/api/v1/sync/snapshot`, `/api/v1/sync/push`, `/api/v1/sync/pull`,
//! app assembly (`/healthz`, `X-Request-Id`, SPA fallback), and `ScopeRevoked` offline pull.

use std::sync::Arc;

use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, ORIGIN};
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use opending_core::wire::{
    OpEnvelope, PROTOCOL_VERSION, PushOpStatus, SyncPullRequest, SyncPullResponse, SyncPushResponse,
};
use opending_core::{
    ActorId, ActorType, Area, AreaId, CalendarDate, ChecklistItemId, DomainAction, ExternalRefId,
    ExternalSyncMode, FieldPatch, HeadingId, IanaTz, LifecycleState, LocalWallTime, OpId,
    OrderContext, OrderKey, PlanningBucket, ProcessingState, Project, ProjectId, PurgeTarget,
    ReminderId, RepeatCadence, RepeatMode, RepeatTargetKind, RepeatTemplateId, ShareGrant,
    ShareRole, ShareScope, TaskId, TaskParent, Timestamp, UserId,
};
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

use crate::app::{AppState, X_REQUEST_ID_HEADER, build_app};
use crate::auth::AuthConfig;
use crate::auth::crypto::{generate_pat, now_timestamp};
use crate::config::ServerConfig;
use crate::db::{PersonalAccessToken, Repository, SqliteRepository, User, UserRole};
use crate::realtime::RealtimeHub;
use crate::sharing::{ResourceType, area_scope_key, project_scope_key, user_scope_key};
use crate::sync::{
    MAX_PUSH_BATCH_SIZE, PullResponse, PushRequest, PushResponse, SyncSnapshotResponse,
};

struct TestHarness {
    app: Router,
    state: AppState,
    repo: Arc<dyn Repository>,
}

impl TestHarness {
    async fn new() -> Self {
        let sqlite = SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .expect("in-memory sqlite");
        let repo: Arc<dyn Repository> = Arc::new(sqlite);
        let mut config = ServerConfig::with_database_url("sqlite::memory:").unwrap();
        config.cors_allowed_origins = vec!["https://app.example.com".to_string()];
        let auth_config = AuthConfig::from_server_config(&config);
        let state = AppState::new(
            config,
            Arc::clone(&repo),
            auth_config,
            RealtimeHub::default(),
        )
        .expect("app state");
        let app = build_app(state.clone());
        Self { app, state, repo }
    }

    async fn create_user_with_pat(&self, name: &str, scopes: &[&str]) -> (UserId, String) {
        let now = now_timestamp();
        let uid = UserId::new();
        let user = User {
            id: uid,
            email: format!("{name}@example.com"),
            username: name.to_string(),
            display_name: name.to_string(),
            password_hash: None,
            role: UserRole::Member,
            disabled_at: None,
            created_at: now,
            updated_at: now,
        };
        self.repo.create_user(&user).await.unwrap();
        let token = self.mint_pat(uid, scopes).await;
        (uid, token)
    }

    async fn mint_pat(&self, user_id: UserId, scopes: &[&str]) -> String {
        let now = now_timestamp();
        let generated = generate_pat();
        let pat = PersonalAccessToken {
            id: Uuid::now_v7(),
            user_id,
            name: "test-pat".to_string(),
            token_prefix: generated.prefix,
            token_hash: generated.hash,
            scopes: scopes.iter().map(|s| (*s).to_string()).collect(),
            expires_at: None,
            revoked_at: None,
            last_used_at: None,
            created_at: now,
        };
        self.repo.create_pat(&pat).await.unwrap();
        generated.plaintext
    }

    async fn send_json(
        &self,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, Value, axum::http::HeaderMap) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(tok) = token {
            builder = builder.header(AUTHORIZATION, format!("Bearer {tok}"));
        }
        let req = if let Some(payload) = body {
            builder
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from(serde_json::to_vec(&payload).unwrap()))
                .unwrap()
        } else {
            builder.body(Body::empty()).unwrap()
        };

        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).to_string()))
        };
        (status, json, headers)
    }
}

fn make_envelope(actor: UserId, ts_ms: i64, client_seq: u64, action: DomainAction) -> OpEnvelope {
    OpEnvelope {
        protocol_version: PROTOCOL_VERSION,
        op_id: OpId::new(),
        actor_id: ActorId::from_uuid(actor.as_uuid()),
        actor_type: ActorType::Human,
        timestamp_ms: Timestamp::from_millis(ts_ms),
        client_seq,
        action,
    }
}

fn create_task_action(task_id: TaskId, title: &str, parent: Option<TaskParent>) -> DomainAction {
    DomainAction::CreateTask {
        task_id,
        title: title.to_string(),
        notes: String::new(),
        processing: if parent.is_some() {
            ProcessingState::Processed
        } else {
            ProcessingState::Inbox
        },
        parent,
        deadline: None,
        effort_minutes: None,
        assignee_id: None,
        source_url: None,
        tag_ids: Vec::new(),
    }
}

#[tokio::test]
async fn tag_delete_push_requires_write_scope() {
    let h = TestHarness::new().await;
    let (owner, pat) = h.create_user_with_pat("tag-owner", &["sync"]).await;
    let tag_id = opending_core::TagId::new();
    let upsert = make_envelope(
        owner,
        1_764_201_600_000,
        1,
        DomainAction::UpsertTag {
            tag_id,
            name: "Context".to_string(),
            parent_id: None,
            shortcut_slot: None,
        },
    );
    let delete = make_envelope(
        owner,
        1_764_201_600_001,
        2,
        DomainAction::DeleteTag { tag_id },
    );
    let op_id = upsert.op_id;
    let (status, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&pat),
            Some(
                serde_json::to_value(PushRequest {
                    protocol_version: PROTOCOL_VERSION,
                    device_id: "tag-client".to_string(),
                    ops: vec![upsert, delete],
                })
                .unwrap(),
            ),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let response: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(response.accepted_op_ids, vec![op_id]);
    assert_eq!(response.latest_seq, 1);
    assert_eq!(response.acks[1].status, PushOpStatus::Rejected);
    assert_eq!(
        response.acks[1].error.as_ref().unwrap().code,
        "insufficient_scope"
    );
    assert!(h.repo.get_tag(tag_id).await.unwrap().is_some());
}

#[tokio::test]
async fn push_idempotent_retry_deduplicates_without_error_or_seq_bump() {
    let h = TestHarness::new().await;
    let (alice, alice_pat) = h.create_user_with_pat("alice", &["sync"]).await;

    let task_id = TaskId::new();
    let op = make_envelope(
        alice,
        1_764_201_600_000,
        1,
        create_task_action(task_id, "Buy milk", None),
    );
    let op_id = op.op_id;
    let payload = serde_json::to_value(PushRequest {
        protocol_version: PROTOCOL_VERSION,
        device_id: "mac-1".to_string(),
        ops: vec![op.clone()],
    })
    .unwrap();

    // First push applies at server_seq = 1.
    let (status, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(payload.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let resp1: PushResponse = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(resp1.accepted_op_ids, vec![op_id]);
    assert!(resp1.duplicate_op_ids.is_empty());
    assert!(resp1.rejected.is_empty());
    assert_eq!(resp1.latest_seq, 1);
    assert_eq!(resp1.acks.len(), 1);
    assert_eq!(resp1.acks[0].status, PushOpStatus::Applied);
    assert_eq!(resp1.acks[0].server_seq, 1);

    // Wire DTO compatibility with opending_core::SyncPushResponse.
    let wire_resp: SyncPushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(wire_resp.server_cursor, 1);
    assert_eq!(wire_resp.acks[0].status, PushOpStatus::Applied);

    // Second push with identical op_id deduplicates cleanly.
    let (status, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(payload.clone()),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let resp2: PushResponse = serde_json::from_value(body).unwrap();
    assert!(resp2.accepted_op_ids.is_empty());
    assert_eq!(resp2.duplicate_op_ids, vec![op_id]);
    assert!(resp2.rejected.is_empty());
    assert_eq!(resp2.latest_seq, 1);
    assert_eq!(resp2.acks[0].status, PushOpStatus::Duplicate);
    assert_eq!(resp2.acks[0].server_seq, 1);

    // Simulate fresh server restart (empty in-memory dedup cache) and replay the same op_id.
    let fresh_state = AppState::from_config_and_repo(h.state.config.clone(), Arc::clone(&h.repo))
        .expect("fresh app state");
    let fresh_app = build_app(fresh_state);
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/sync/push")
        .header(AUTHORIZATION, format!("Bearer {alice_pat}"))
        .header(CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&payload).unwrap()))
        .unwrap();
    let resp3_http = fresh_app.oneshot(req).await.unwrap();
    assert_eq!(resp3_http.status(), StatusCode::OK);
    let bytes = resp3_http.into_body().collect().await.unwrap().to_bytes();
    let resp3: PushResponse = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(resp3.duplicate_op_ids, vec![op_id]);
    assert_eq!(resp3.latest_seq, 1);
    assert_eq!(resp3.acks[0].status, PushOpStatus::Duplicate);
}

#[tokio::test]
async fn push_mixed_valid_and_unauthorized_batch_rejects_bad_ops_without_corrupting_valid_ops() {
    let h = TestHarness::new().await;
    let (alice, alice_pat) = h.create_user_with_pat("alice", &["sync"]).await;
    let (bob_viewer, bob_pat) = h.create_user_with_pat("bob", &["sync"]).await;
    let (carol_editor, carol_pat) = h.create_user_with_pat("carol", &["sync"]).await;

    // Seed a shared Project owned by Alice, shared with Bob (Viewer) and Carol (Editor).
    let now = now_timestamp();
    let project_id = ProjectId::new();
    let mut project = Project {
        id: project_id,
        title: "Shared Launch".to_string(),
        notes: String::new(),
        area_id: None,
        planning: PlanningBucket::Active,
        deadline: None,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: Some(now), // Mark trashed to test Editor PurgeTrashed(Project) rejection.
        tag_ids: Vec::new(),
        created_by: alice,
        updated_by: alice,
        created_at: now,
        updated_at: now,
    };
    h.repo.upsert_project(alice, &project).await.unwrap();
    for (uid, role) in [
        (alice, ShareRole::Owner),
        (bob_viewer, ShareRole::Viewer),
        (carol_editor, ShareRole::Editor),
    ] {
        h.repo
            .upsert_share(&ShareGrant {
                scope: ShareScope::Project(project_id),
                user_id: uid,
                role,
                granted_by: alice,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
    }

    // Create a shared task via Alice first.
    let shared_task_id = TaskId::new();
    let alice_create = make_envelope(
        alice,
        1_764_201_600_100,
        1,
        create_task_action(
            shared_task_id,
            "Original Shared Title",
            Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }),
        ),
    );
    let (st, _, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({ "ops": [alice_create] })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Bob (Viewer) pushes a mixed batch:
    // 1. Valid: Bob's own Inbox task
    // 2. Unauthorized: Viewer mutating shared task content
    // 3. Unauthorized: Spoofing Alice's actor_id
    // 4. Valid: Bob setting his own UserTaskPlan on the shared task (allowed for Viewers!)
    let bob_own_task_id = TaskId::new();
    let op_bob_valid_inbox = make_envelope(
        bob_viewer,
        1_764_201_600_200,
        1,
        create_task_action(bob_own_task_id, "Bob Private Task", None),
    );
    let op_bob_unauth_edit = make_envelope(
        bob_viewer,
        1_764_201_600_201,
        2,
        DomainAction::UpdateTaskContent {
            task_id: shared_task_id,
            title: Some("Hacked by Viewer".to_string()),
            notes: None,
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );
    let op_bob_spoofed_actor = make_envelope(
        alice,
        1_764_201_600_202,
        3,
        create_task_action(TaskId::new(), "Spoofed", None),
    );
    let op_bob_valid_plan = make_envelope(
        bob_viewer,
        1_764_201_600_203,
        4,
        DomainAction::AssignPersonalPlan {
            user_id: bob_viewer,
            task_id: shared_task_id,
            planning: PlanningBucket::Scheduled(CalendarDate::new(2026, 11, 28).unwrap()),
            evening_intent: false,
            today_order: FieldPatch::Unchanged,
        },
    );

    let (status, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&bob_pat),
            Some(serde_json::json!({
                "ops": [
                    op_bob_valid_inbox,
                    op_bob_unauth_edit,
                    op_bob_spoofed_actor,
                    op_bob_valid_plan,
                ]
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(
        resp.accepted_op_ids,
        vec![op_bob_valid_inbox.op_id, op_bob_valid_plan.op_id]
    );
    assert_eq!(resp.rejected.len(), 2);
    assert_eq!(resp.rejected[0].op_id, op_bob_unauth_edit.op_id);
    assert_eq!(resp.rejected[0].code, "permission_denied");
    assert_eq!(resp.rejected[1].op_id, op_bob_spoofed_actor.op_id);
    assert_eq!(resp.rejected[1].code, "actor_mismatch");

    // Verify valid ops persisted and unauthorized edit did NOT corrupt shared task!
    assert_eq!(
        h.repo
            .get_task(bob_own_task_id)
            .await
            .unwrap()
            .unwrap()
            .title,
        "Bob Private Task"
    );
    assert_eq!(
        h.repo
            .get_task(shared_task_id)
            .await
            .unwrap()
            .unwrap()
            .title,
        "Original Shared Title"
    );
    assert!(
        h.repo
            .get_user_task_plan(bob_viewer, shared_task_id)
            .await
            .unwrap()
            .is_some()
    );

    // Carol (Editor) tries to PurgeTrashed the shared Project (Owner-only) + valid shared task edit.
    let op_carol_purge_proj = make_envelope(
        carol_editor,
        1_764_201_600_300,
        1,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Project(project_id),
        },
    );
    let op_carol_valid_edit = make_envelope(
        carol_editor,
        1_764_201_600_301,
        2,
        DomainAction::UpdateTaskContent {
            task_id: shared_task_id,
            title: Some("Edited by Carol".to_string()),
            notes: None,
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );
    let (status, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&carol_pat),
            Some(serde_json::json!({
                "ops": [op_carol_purge_proj, op_carol_valid_edit]
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(resp.accepted_op_ids, vec![op_carol_valid_edit.op_id]);
    assert_eq!(resp.rejected.len(), 1);
    assert_eq!(resp.rejected[0].op_id, op_carol_purge_proj.op_id);
    assert_eq!(resp.rejected[0].code, "permission_denied");
    assert!(h.repo.get_project(project_id).await.unwrap().is_some());
    assert_eq!(
        h.repo
            .get_task(shared_task_id)
            .await
            .unwrap()
            .unwrap()
            .title,
        "Edited by Carol"
    );

    // MCP/Agent PAT enforces `forbid_hard_delete` on PurgeTrashed(Task).
    project.trashed_at = None;
    h.repo.upsert_project(alice, &project).await.unwrap();
    let mcp_pat = h.mint_pat(alice, &["mcp", "sync"]).await;
    let op_trash = make_envelope(
        alice,
        1_764_201_600_400,
        10,
        DomainAction::TrashTask {
            task_id: shared_task_id,
        },
    );
    let op_purge = make_envelope(
        alice,
        1_764_201_600_401,
        11,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Task(shared_task_id),
        },
    );
    let (status, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&mcp_pat),
            Some(serde_json::json!({ "ops": [op_trash, op_purge] })),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(resp.accepted_op_ids, vec![op_trash.op_id]);
    assert_eq!(resp.rejected.len(), 1);
    assert_eq!(resp.rejected[0].op_id, op_purge.op_id);
    assert_eq!(resp.rejected[0].code, "hard_delete_forbidden");
}

#[tokio::test]
async fn push_exceeding_max_batch_size_returns_413() {
    let h = TestHarness::new().await;
    let (alice, alice_pat) = h.create_user_with_pat("alice", &["sync"]).await;
    let ops: Vec<OpEnvelope> = (0..=MAX_PUSH_BATCH_SIZE)
        .map(|i| {
            make_envelope(
                alice,
                1_764_201_600_000 + i as i64,
                i as u64,
                create_task_action(TaskId::new(), "bulk", None),
            )
        })
        .collect();
    let (status, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({ "ops": ops })),
        )
        .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(body["code"], "batch_too_large");
}

#[tokio::test]
async fn pull_cursor_pagination_and_410_gone_compaction_recovery_via_snapshot() {
    let h = TestHarness::new().await;
    let (alice, alice_pat) = h.create_user_with_pat("alice", &["sync"]).await;

    // Push 5 ops.
    let ops: Vec<OpEnvelope> = (1..=5)
        .map(|i| {
            make_envelope(
                alice,
                1_764_201_600_000 + i,
                i as u64,
                create_task_action(TaskId::new(), &format!("Task {i}"), None),
            )
        })
        .collect();
    let (st, _, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({ "ops": ops })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Page 1: since=0&limit=2
    let (st, body, _) = h
        .send_json(
            Method::GET,
            "/api/v1/sync/pull?since=0&limit=2",
            Some(&alice_pat),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let page1: PullResponse = serde_json::from_value(body.clone()).unwrap();
    assert_eq!(page1.ops.len(), 2);
    assert_eq!(page1.ops[0].server_seq, 1);
    assert_eq!(page1.ops[1].server_seq, 2);
    assert_eq!(page1.next_seq, 2);
    assert!(page1.has_more);
    assert_eq!(page1.latest_seq, 5);
    // Compatible with opending_core::SyncPullResponse.
    let wire_pull: SyncPullResponse = serde_json::from_value(body).unwrap();
    assert_eq!(wire_pull.next_cursor, 2);
    assert!(wire_pull.has_more);

    // Page 2: since=2&limit=2
    let (st, body, _) = h
        .send_json(
            Method::GET,
            "/api/v1/sync/pull?since=2&limit=2",
            Some(&alice_pat),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let page2: PullResponse = serde_json::from_value(body).unwrap();
    assert_eq!(page2.ops.len(), 2);
    assert_eq!(page2.ops[0].server_seq, 3);
    assert_eq!(page2.ops[1].server_seq, 4);
    assert_eq!(page2.next_seq, 4);
    assert!(page2.has_more);

    // Page 3 via POST /api/v1/sync/pull (OpenAPI compat): cursor=4, limit=2
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/pull",
            Some(&alice_pat),
            Some(
                serde_json::to_value(SyncPullRequest {
                    protocol_version: PROTOCOL_VERSION,
                    cursor: 4,
                    limit: 2,
                })
                .unwrap(),
            ),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let page3: PullResponse = serde_json::from_value(body).unwrap();
    assert_eq!(page3.ops.len(), 1);
    assert_eq!(page3.ops[0].server_seq, 5);
    assert_eq!(page3.next_seq, 5);
    assert!(!page3.has_more);

    // Advance compaction watermark to seq 3 for Alice's user scope.
    h.repo
        .set_compaction_watermark(&user_scope_key(alice), 3, now_timestamp())
        .await
        .unwrap();

    // Pulling with since=2 (< watermark 3) MUST return 410 Gone (resync_required).
    let (st, body, _) = h
        .send_json(
            Method::GET,
            "/api/v1/sync/pull?since=2&limit=500",
            Some(&alice_pat),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::GONE);
    assert_eq!(body["code"], "resync_required");
    assert_eq!(body["details"]["compaction_watermark"], 3);
    assert_eq!(body["details"]["latest_seq"], 5);

    // Pulling at since=3 (== watermark) succeeds normally.
    let (st, body, _) = h
        .send_json(
            Method::GET,
            "/api/v1/sync/pull?since=3&limit=500",
            Some(&alice_pat),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let recovered_pull: PullResponse = serde_json::from_value(body).unwrap();
    assert_eq!(recovered_pull.ops.len(), 2);
    assert_eq!(recovered_pull.ops[0].server_seq, 4);

    // Re-bootstrap via GET /api/v1/sync/snapshot recovers full state + latest_seq + watermark.
    let (st, body, _) = h
        .send_json(Method::GET, "/api/v1/sync/snapshot", Some(&alice_pat), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    let snap: SyncSnapshotResponse = serde_json::from_value(body).unwrap();
    assert_eq!(snap.entities.tasks.len(), 5);
    assert_eq!(snap.latest_seq, 5);
    assert_eq!(snap.compaction_watermark, 3);
}

#[tokio::test]
async fn zero_user_task_plan_cross_user_leakage_across_snapshot_and_pull() {
    let h = TestHarness::new().await;
    let (alice, alice_pat) = h.create_user_with_pat("alice", &["sync"]).await;
    let (bob, bob_pat) = h.create_user_with_pat("bob", &["sync"]).await;

    // Shared Project owned by Alice, shared with Bob as Editor.
    let now = now_timestamp();
    let project_id = ProjectId::new();
    let project = Project {
        id: project_id,
        title: "Team Roadmap".to_string(),
        notes: String::new(),
        area_id: None,
        planning: PlanningBucket::Active,
        deadline: None,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        tag_ids: Vec::new(),
        created_by: alice,
        updated_by: alice,
        created_at: now,
        updated_at: now,
    };
    h.repo.upsert_project(alice, &project).await.unwrap();
    h.repo
        .upsert_share(&ShareGrant {
            scope: ShareScope::Project(project_id),
            user_id: alice,
            role: ShareRole::Owner,
            granted_by: alice,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    h.repo
        .upsert_share(&ShareGrant {
            scope: ShareScope::Project(project_id),
            user_id: bob,
            role: ShareRole::Editor,
            granted_by: alice,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // Alice creates a shared task, assigns her own UserTaskPlan, and reorders her PersonalToday.
    let shared_task_id = TaskId::new();
    let op_create = make_envelope(
        alice,
        1_764_201_601_000,
        1,
        create_task_action(
            shared_task_id,
            "Ship M2-5",
            Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }),
        ),
    );
    let op_alice_plan = make_envelope(
        alice,
        1_764_201_601_001,
        2,
        DomainAction::AssignPersonalPlan {
            user_id: alice,
            task_id: shared_task_id,
            planning: PlanningBucket::Scheduled(CalendarDate::new(2026, 11, 28).unwrap()),
            evening_intent: true,
            today_order: FieldPatch::Set(OrderKey::new("a0").unwrap()),
        },
    );
    let op_alice_order = make_envelope(
        alice,
        1_764_201_601_002,
        3,
        DomainAction::ReorderItem {
            context: OrderContext::PersonalToday(alice),
            item_id: shared_task_id.as_uuid(),
            position: OrderKey::new("a5").unwrap(),
        },
    );
    let (st, _, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({ "ops": [op_create, op_alice_plan, op_alice_order] })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Bob sets his own distinct UserTaskPlan on the same shared task.
    let op_bob_plan = make_envelope(
        bob,
        1_764_201_601_010,
        1,
        DomainAction::AssignPersonalPlan {
            user_id: bob,
            task_id: shared_task_id,
            planning: PlanningBucket::Someday,
            evening_intent: false,
            today_order: FieldPatch::Unchanged,
        },
    );
    let (st, _, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&bob_pat),
            Some(serde_json::json!({ "ops": [op_bob_plan] })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Bob pulls from seq 0: MUST see shared CreateTask + Bob's own plan, NEVER Alice's plan/order!
    let (st, body, _) = h
        .send_json(
            Method::GET,
            "/api/v1/sync/pull?since=0&limit=500",
            Some(&bob_pat),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let bob_pull: PullResponse = serde_json::from_value(body).unwrap();
    let bob_op_ids: Vec<OpId> = bob_pull.ops.iter().map(|r| r.envelope.op_id).collect();
    assert!(bob_op_ids.contains(&op_create.op_id));
    assert!(bob_op_ids.contains(&op_bob_plan.op_id));
    assert!(
        !bob_op_ids.contains(&op_alice_plan.op_id),
        "Alice's UserTaskPlan leaked to Bob on /pull!"
    );
    assert!(
        !bob_op_ids.contains(&op_alice_order.op_id),
        "Alice's PersonalToday order leaked to Bob on /pull!"
    );

    // Bob's snapshot: MUST contain the shared task & ONLY Bob's UserTaskPlan (never Alice's)!
    let (st, body, _) = h
        .send_json(Method::GET, "/api/v1/sync/snapshot", Some(&bob_pat), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    let bob_snap: SyncSnapshotResponse = serde_json::from_value(body).unwrap();
    assert_eq!(bob_snap.entities.tasks.len(), 1);
    assert_eq!(bob_snap.entities.tasks[0].id, shared_task_id);
    assert_eq!(bob_snap.user_task_plans.len(), 1);
    assert_eq!(bob_snap.user_task_plans[0].user_id, bob);
    assert_eq!(
        bob_snap.user_task_plans[0].planning,
        PlanningBucket::Someday
    );
    assert!(
        bob_snap
            .order_entries
            .iter()
            .all(|e| e.context != OrderContext::PersonalToday(alice)),
        "Alice's PersonalToday order entry leaked in Bob's snapshot!"
    );

    // Alice's snapshot: MUST contain ONLY Alice's UserTaskPlan (never Bob's)!
    let (st, body, _) = h
        .send_json(Method::GET, "/api/v1/sync/snapshot", Some(&alice_pat), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    let alice_snap: SyncSnapshotResponse = serde_json::from_value(body).unwrap();
    assert_eq!(alice_snap.user_task_plans.len(), 1);
    assert_eq!(alice_snap.user_task_plans[0].user_id, alice);
    assert!(alice_snap.user_task_plans[0].evening_intent);
}

#[tokio::test]
async fn scope_revoked_recorded_for_offline_pull_on_member_removal_and_project_area_move() {
    let h = TestHarness::new().await;
    let (alice, alice_pat) = h
        .create_user_with_pat("alice", &["sync", "write_tasks"])
        .await;
    let (bob, bob_pat) = h.create_user_with_pat("bob", &["sync"]).await;

    let now = now_timestamp();
    let area_id = AreaId::new();
    h.repo
        .upsert_area(
            alice,
            &Area {
                id: area_id,
                name: "Engineering".to_string(),
                tag_ids: Vec::new(),
                created_by: alice,
                updated_by: alice,
                created_at: now,
                updated_at: now,
            },
        )
        .await
        .unwrap();
    let project_id = ProjectId::new();
    h.repo
        .upsert_project(
            alice,
            &Project {
                id: project_id,
                title: "Backend".to_string(),
                notes: String::new(),
                area_id: Some(area_id),
                planning: PlanningBucket::Active,
                deadline: None,
                evening_intent: false,
                lifecycle: LifecycleState::Open,
                logged_at: None,
                trashed_at: None,
                tag_ids: Vec::new(),
                created_by: alice,
                updated_by: alice,
                created_at: now,
                updated_at: now,
            },
        )
        .await
        .unwrap();

    // Share the Area with Bob (inheriting Backend project access).
    let (st, _, _) = h
        .send_json(
            Method::POST,
            &format!("/api/v1/shares/area/{area_id}/invites"),
            Some(&alice_pat),
            Some(serde_json::json!({ "role": "editor", "username": "bob" })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);

    // 1. Alice moves the project OUT of the shared Area via /sync/push -> Bob gets ScopeRevoked for project.
    let op_move_out = make_envelope(
        alice,
        now.as_millis() + 1_000,
        1,
        DomainAction::UpdateProject {
            project_id,
            title: None,
            notes: None,
            area_id: FieldPatch::Clear,
            planning: None,
            deadline: FieldPatch::Unchanged,
            evening_intent: None,
        },
    );
    let (st, _, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({ "ops": [op_move_out] })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // 2. Alice removes Bob from the Area via DELETE /api/v1/shares/area/{id}/members/{bob}.
    let (st, _, _) = h
        .send_json(
            Method::DELETE,
            &format!("/api/v1/shares/area/{area_id}/members/{bob}"),
            Some(&alice_pat),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Offline Bob calls GET /api/v1/sync/pull and receives BOTH ScopeRevoked notices!
    let (st, body, _) = h
        .send_json(
            Method::GET,
            "/api/v1/sync/pull?since=0&limit=500",
            Some(&bob_pat),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let pull: PullResponse = serde_json::from_value(body).unwrap();
    assert_eq!(pull.revoked_scopes.len(), 2);
    assert_eq!(pull.revoked_scopes[0].resource_type, ResourceType::Project);
    assert_eq!(pull.revoked_scopes[0].resource_id, project_id.as_uuid());
    assert_eq!(
        pull.revoked_scopes[0].scope_key,
        project_scope_key(project_id)
    );
    assert_eq!(pull.revoked_scopes[1].resource_type, ResourceType::Area);
    assert_eq!(pull.revoked_scopes[1].resource_id, area_id.as_uuid());
    assert_eq!(pull.revoked_scopes[1].scope_key, area_scope_key(area_id));
}

#[tokio::test]
async fn healthz_request_id_cors_and_spa_fallback_exclude_api_paths() {
    let temp_dir = std::env::temp_dir().join(format!("opending-spa-test-{}", Uuid::now_v7()));
    std::fs::create_dir_all(&temp_dir).unwrap();
    std::fs::write(temp_dir.join("index.html"), "<html><body>SPA</body></html>").unwrap();

    let h = TestHarness::new().await;
    let app = build_app(h.state.clone().with_static_dir(Some(temp_dir.clone())));

    // GET /healthz returns 200 OK JSON + X-Request-Id + CORS header for allowed origin.
    let req = Request::builder()
        .method(Method::GET)
        .uri("/healthz")
        .header(ORIGIN, "https://app.example.com")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert!(resp.headers().contains_key(X_REQUEST_ID_HEADER));
    assert_eq!(
        resp.headers()
            .get(axum::http::header::ACCESS_CONTROL_ALLOW_ORIGIN)
            .and_then(|v| v.to_str().ok()),
        Some("https://app.example.com")
    );
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["status"], "ok");

    // Non-API route falls back to index.html.
    let req = Request::builder()
        .method(Method::GET)
        .uri("/today")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = String::from_utf8(
        resp.into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(body.contains("SPA"));

    // Unknown /api/* route MUST return 404 JSON, NEVER index.html!
    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/does-not-exist")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let err_json: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(err_json["code"], "not_found");

    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[tokio::test]
async fn push_enforces_field_level_lww_and_persists_purge_tombstone_protection() {
    let h = TestHarness::new().await;
    let (alice, alice_pat) = h.create_user_with_pat("alice", &["sync"]).await;

    let task_id = TaskId::new();
    let op_create = make_envelope(
        alice,
        1_800_000_000_000,
        1,
        create_task_action(task_id, "Initial Title", None),
    );
    let (st, _, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({ "ops": [op_create] })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Push a NEWER title update (t = +2000).
    let op_newer_title = make_envelope(
        alice,
        1_800_000_002_000,
        2,
        DomainAction::UpdateTaskContent {
            task_id,
            title: Some("Newer Title".to_string()),
            notes: None,
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );
    let (st, _, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({ "ops": [op_newer_title] })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Push an OLDER title update (t = +1000) AND an older deadline update (t = +1000, still > create).
    // LWW MUST keep "Newer Title" via persisted entity_field_clocks, while applying the deadline!
    let op_stale_title = make_envelope(
        alice,
        1_800_000_001_000,
        3,
        DomainAction::UpdateTaskContent {
            task_id,
            title: Some("Stale Title".to_string()),
            notes: None,
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );
    let target_deadline = CalendarDate::new(2026, 12, 15).unwrap();
    let op_deadline = make_envelope(
        alice,
        1_800_000_001_000,
        4,
        DomainAction::AssignDeadline {
            task_id,
            deadline: Some(target_deadline),
        },
    );
    let (st, _, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({ "ops": [op_stale_title, op_deadline] })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    let task = h.repo.get_task(task_id).await.unwrap().unwrap();
    assert_eq!(
        task.title, "Newer Title",
        "stale LWW title must not overwrite newer field clock"
    );
    assert_eq!(task.deadline, Some(target_deadline));

    // Trash and permanently purge the task.
    let op_trash = make_envelope(
        alice,
        1_800_000_003_000,
        5,
        DomainAction::TrashTask { task_id },
    );
    let op_purge = make_envelope(
        alice,
        1_800_000_004_000,
        6,
        DomainAction::PurgeTrashed {
            target: PurgeTarget::Task(task_id),
        },
    );
    let (st, _, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({ "ops": [op_trash, op_purge] })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(h.repo.get_task(task_id).await.unwrap().is_none());

    // Attempting to resurrect the permanently purged task is rejected with tombstone_conflict.
    let op_resurrect = make_envelope(
        alice,
        1_800_000_005_000,
        7,
        create_task_action(task_id, "Zombie Task", None),
    );
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({ "ops": [op_resurrect] })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let resp: PushResponse = serde_json::from_value(body).unwrap();
    assert!(resp.accepted_op_ids.is_empty());
    assert_eq!(resp.rejected.len(), 1);
    assert_eq!(resp.rejected[0].code, "tombstone_conflict");
}

#[tokio::test]
async fn cross_tenant_entity_id_hijack_rejected_for_checklist_heading_reminder_external_ref_and_convert()
 {
    let h = TestHarness::new().await;
    let (alice, alice_pat) = h.create_user_with_pat("alice", &["sync"]).await;
    let (bob, bob_pat) = h.create_user_with_pat("bob", &["sync"]).await;

    // Alice creates her own private Project, Heading, Task, ChecklistItem, Reminder, ExternalRef.
    let alice_project_id = ProjectId::new();
    let alice_heading_id = HeadingId::new();
    let alice_task_id = TaskId::new();
    let alice_item_id = ChecklistItemId::new();
    let alice_reminder_id = ReminderId::new();
    let alice_ext_id = ExternalRefId::new();

    let alice_ops = vec![
        make_envelope(
            alice,
            1_800_001_000_000,
            1,
            DomainAction::CreateProject {
                project_id: alice_project_id,
                title: "Alice Secret Project".to_string(),
                notes: String::new(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: Vec::new(),
            },
        ),
        make_envelope(
            alice,
            1_800_001_000_001,
            2,
            DomainAction::CreateHeading {
                heading_id: alice_heading_id,
                project_id: alice_project_id,
                title: "Alice Heading".to_string(),
            },
        ),
        make_envelope(
            alice,
            1_800_001_000_002,
            3,
            create_task_action(
                alice_task_id,
                "Alice Task",
                Some(TaskParent::Project {
                    project_id: alice_project_id,
                    heading_id: Some(alice_heading_id),
                }),
            ),
        ),
        make_envelope(
            alice,
            1_800_001_000_003,
            4,
            DomainAction::UpsertChecklistItem {
                item_id: alice_item_id,
                task_id: alice_task_id,
                text: "Alice Step".to_string(),
                completed: false,
            },
        ),
        make_envelope(
            alice,
            1_800_001_000_004,
            5,
            DomainAction::UpsertReminder {
                reminder_id: alice_reminder_id,
                task_id: alice_task_id,
                time: LocalWallTime::new(9, 0).unwrap(),
                timezone: IanaTz::new("UTC").unwrap(),
            },
        ),
        make_envelope(
            alice,
            1_800_001_000_005,
            6,
            DomainAction::UpsertExternalRef {
                external_ref_id: alice_ext_id,
                task_id: alice_task_id,
                provider: "github".to_string(),
                external_id: "alice/repo#1".to_string(),
                external_url: "https://github.com/alice/repo/issues/1".to_string(),
                remote_status: Some("open".to_string()),
                sync_mode: ExternalSyncMode::LinkOnly,
            },
        ),
    ];
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({ "ops": alice_ops })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let alice_resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(alice_resp.accepted_op_ids.len(), 6);

    // Bob creates his own legitimate Project and Task.
    let bob_project_id = ProjectId::new();
    let bob_task_id = TaskId::new();
    let (st, _, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&bob_pat),
            Some(serde_json::json!({
                "ops": [
                    make_envelope(
                        bob,
                        1_800_001_001_000,
                        1,
                        DomainAction::CreateProject {
                            project_id: bob_project_id,
                            title: "Bob Project".to_string(),
                            notes: String::new(),
                            area_id: None,
                            planning: PlanningBucket::Active,
                            deadline: None,
                            tag_ids: Vec::new(),
                        },
                    ),
                    make_envelope(
                        bob,
                        1_800_001_001_001,
                        2,
                        create_task_action(bob_task_id, "Bob Task", None),
                    ),
                ]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Bob tries to hijack Alice's entity IDs across all 5 vulnerable operations.
    let hijack_ops = vec![
        make_envelope(
            bob,
            1_800_001_002_000,
            3,
            DomainAction::CreateHeading {
                heading_id: alice_heading_id,
                project_id: bob_project_id,
                title: "Hijacked Heading".to_string(),
            },
        ),
        make_envelope(
            bob,
            1_800_001_002_001,
            4,
            DomainAction::UpsertChecklistItem {
                item_id: alice_item_id,
                task_id: bob_task_id,
                text: "Hijacked Step".to_string(),
                completed: true,
            },
        ),
        make_envelope(
            bob,
            1_800_001_002_002,
            5,
            DomainAction::UpsertReminder {
                reminder_id: alice_reminder_id,
                task_id: bob_task_id,
                time: LocalWallTime::new(10, 0).unwrap(),
                timezone: IanaTz::new("UTC").unwrap(),
            },
        ),
        make_envelope(
            bob,
            1_800_001_002_003,
            6,
            DomainAction::UpsertExternalRef {
                external_ref_id: alice_ext_id,
                task_id: bob_task_id,
                provider: "github".to_string(),
                external_id: "bob/evil#99".to_string(),
                external_url: "https://github.com/bob/evil/issues/99".to_string(),
                remote_status: None,
                sync_mode: ExternalSyncMode::LinkOnly,
            },
        ),
        make_envelope(
            bob,
            1_800_001_002_004,
            7,
            DomainAction::ConvertTaskToProject {
                task_id: bob_task_id,
                new_project_id: alice_project_id,
                area_id: None,
            },
        ),
    ];

    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&bob_pat),
            Some(serde_json::json!({ "ops": hijack_ops })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let resp: PushResponse = serde_json::from_value(body).unwrap();
    assert!(resp.accepted_op_ids.is_empty());
    assert_eq!(resp.rejected.len(), 5);
    assert!(resp.rejected.iter().all(|r| r.code == "permission_denied"));

    // Verify all of Alice's entities remain untouched.
    assert_eq!(
        h.repo
            .get_heading(alice_heading_id)
            .await
            .unwrap()
            .unwrap()
            .title,
        "Alice Heading"
    );
    assert_eq!(
        h.repo.list_checklist_items(alice_task_id).await.unwrap()[0].text,
        "Alice Step"
    );
    assert_eq!(
        h.repo
            .get_reminder(alice_reminder_id)
            .await
            .unwrap()
            .unwrap()
            .task_id,
        alice_task_id
    );
    assert_eq!(
        h.repo
            .list_external_refs_by_task(alice_task_id)
            .await
            .unwrap()[0]
            .external_id,
        "alice/repo#1"
    );
    assert_eq!(
        h.repo
            .get_project(alice_project_id)
            .await
            .unwrap()
            .unwrap()
            .title,
        "Alice Secret Project"
    );
}

#[tokio::test]
async fn reorder_checklist_item_succeeds_end_to_end_via_sync_push() {
    let h = TestHarness::new().await;
    let (alice, alice_pat) = h.create_user_with_pat("alice", &["sync"]).await;

    let task_id = TaskId::new();
    let item1 = ChecklistItemId::new();
    let item2 = ChecklistItemId::new();
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({
                "ops": [
                    make_envelope(alice, 1_800_002_000_000, 1, create_task_action(task_id, "Pack bag", None)),
                    make_envelope(
                        alice,
                        1_800_002_000_001,
                        2,
                        DomainAction::UpsertChecklistItem {
                            item_id: item1,
                            task_id,
                            text: "Passport".to_string(),
                            completed: false,
                        },
                    ),
                    make_envelope(
                        alice,
                        1_800_002_000_002,
                        3,
                        DomainAction::UpsertChecklistItem {
                            item_id: item2,
                            task_id,
                            text: "Charger".to_string(),
                            completed: false,
                        },
                    ),
                ]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let setup_resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(setup_resp.accepted_op_ids.len(), 3);

    // Push checklist reorder in a separate request (tests DB hydration of checklist_items).
    let op_reorder = make_envelope(
        alice,
        1_800_002_000_010,
        4,
        DomainAction::ReorderItem {
            context: OrderContext::Checklist(task_id),
            item_id: item2.as_uuid(),
            position: OrderKey::new("a0").unwrap(),
        },
    );
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({ "ops": [op_reorder] })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let reorder_resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(reorder_resp.accepted_op_ids, vec![op_reorder.op_id]);
    assert!(reorder_resp.rejected.is_empty());

    let entries = h
        .repo
        .list_order_entries(alice, OrderContext::Checklist(task_id))
        .await
        .unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].item_id, item2.as_uuid());
    assert_eq!(entries[0].position.as_str(), "a0");
}

#[tokio::test]
async fn snapshot_includes_direct_area_tasks_created_by_former_area_member() {
    let h = TestHarness::new().await;
    let (alice, alice_pat) = h
        .create_user_with_pat("alice", &["sync", "write_tasks"])
        .await;
    let (bob, bob_pat) = h.create_user_with_pat("bob", &["sync"]).await;

    let now = now_timestamp();
    let area_id = AreaId::new();
    h.repo
        .upsert_area(
            alice,
            &Area {
                id: area_id,
                name: "Ops".to_string(),
                tag_ids: Vec::new(),
                created_by: alice,
                updated_by: alice,
                created_at: now,
                updated_at: now,
            },
        )
        .await
        .unwrap();

    // Share Area with Bob as Editor.
    let (st, _, _) = h
        .send_json(
            Method::POST,
            &format!("/api/v1/shares/area/{area_id}/invites"),
            Some(&alice_pat),
            Some(serde_json::json!({ "role": "editor", "username": "bob" })),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);

    // Bob creates a direct Area-parented task.
    let bob_area_task_id = TaskId::new();
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&bob_pat),
            Some(serde_json::json!({
                "ops": [make_envelope(
                    bob,
                    now.as_millis() + 1_000,
                    1,
                    create_task_action(bob_area_task_id, "Former Member Area Task", Some(TaskParent::Area(area_id))),
                )]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let push_resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(push_resp.accepted_op_ids.len(), 1);

    // Alice removes Bob from the Area.
    let (st, _, _) = h
        .send_json(
            Method::DELETE,
            &format!("/api/v1/shares/area/{area_id}/members/{bob}"),
            Some(&alice_pat),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Alice's snapshot MUST still include the direct Area task created by former member Bob!
    let (st, body, _) = h
        .send_json(Method::GET, "/api/v1/sync/snapshot", Some(&alice_pat), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    let snap: SyncSnapshotResponse = serde_json::from_value(body).unwrap();
    assert!(
        snap.entities.tasks.iter().any(|t| t.id == bob_area_task_id),
        "Alice's snapshot must include direct Area tasks created by former collaborators"
    );
}

#[tokio::test]
async fn heading_trash_restore_purge_and_tombstone_anti_resurrection() {
    let h = TestHarness::new().await;
    let (alice, alice_pat) = h
        .create_user_with_pat("alice-heading-trash", &["sync", "write_tasks"])
        .await;
    let base_ts = now_timestamp().as_millis();

    let project_id = ProjectId::new();
    let heading_detach = HeadingId::new();
    let heading_cascade = HeadingId::new();
    let t_detach_open = TaskId::new();
    let t_detach_done = TaskId::new();
    let t_cascade_a = TaskId::new();
    let t_cascade_b = TaskId::new();
    let t_already_trashed = TaskId::new();

    // Seed project, two headings, and tasks under each.
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({
                "ops": [
                    make_envelope(
                        alice,
                        base_ts + 1,
                        1,
                        DomainAction::CreateProject {
                            project_id,
                            title: "Heading Sync Project".to_string(),
                            notes: String::new(),
                            area_id: None,
                            planning: PlanningBucket::Active,
                            deadline: None,
                            tag_ids: vec![],
                        },
                    ),
                    make_envelope(
                        alice,
                        base_ts + 2,
                        2,
                        DomainAction::CreateHeading {
                            heading_id: heading_detach,
                            project_id,
                            title: "Detach Heading".to_string(),
                        },
                    ),
                    make_envelope(
                        alice,
                        base_ts + 3,
                        3,
                        DomainAction::CreateHeading {
                            heading_id: heading_cascade,
                            project_id,
                            title: "Cascade Heading".to_string(),
                        },
                    ),
                    make_envelope(
                        alice,
                        base_ts + 4,
                        4,
                        create_task_action(
                            t_detach_open,
                            "Open under detach",
                            Some(TaskParent::Project {
                                project_id,
                                heading_id: Some(heading_detach),
                            }),
                        ),
                    ),
                    make_envelope(
                        alice,
                        base_ts + 5,
                        5,
                        create_task_action(
                            t_detach_done,
                            "Done under detach",
                            Some(TaskParent::Project {
                                project_id,
                                heading_id: Some(heading_detach),
                            }),
                        ),
                    ),
                    make_envelope(
                        alice,
                        base_ts + 6,
                        6,
                        DomainAction::CompleteTask {
                            task_id: t_detach_done,
                            completed_by: alice,
                        },
                    ),
                    make_envelope(
                        alice,
                        base_ts + 7,
                        7,
                        create_task_action(
                            t_cascade_a,
                            "Cascade A",
                            Some(TaskParent::Project {
                                project_id,
                                heading_id: Some(heading_cascade),
                            }),
                        ),
                    ),
                    make_envelope(
                        alice,
                        base_ts + 8,
                        8,
                        create_task_action(
                            t_cascade_b,
                            "Cascade B",
                            Some(TaskParent::Project {
                                project_id,
                                heading_id: Some(heading_cascade),
                            }),
                        ),
                    ),
                    make_envelope(
                        alice,
                        base_ts + 9,
                        9,
                        create_task_action(
                            t_already_trashed,
                            "Pre-trashed",
                            Some(TaskParent::Project {
                                project_id,
                                heading_id: Some(heading_cascade),
                            }),
                        ),
                    ),
                    make_envelope(
                        alice,
                        base_ts + 10,
                        10,
                        DomainAction::TrashTask {
                            task_id: t_already_trashed,
                        },
                    ),
                ]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let seed_resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(seed_resp.accepted_op_ids.len(), 10);

    // 1. TrashHeading with trash_open_tasks: false detaches open tasks to project root.
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({
                "ops": [make_envelope(
                    alice,
                    base_ts + 20,
                    11,
                    DomainAction::TrashHeading {
                        heading_id: heading_detach,
                        trash_open_tasks: false,
                    },
                )]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(resp.accepted_op_ids.len(), 1);

    let persisted_detach = h.repo.get_heading(heading_detach).await.unwrap().unwrap();
    assert_eq!(
        persisted_detach.trashed_at,
        Some(Timestamp::from_millis(base_ts + 20))
    );
    let persisted_open = h.repo.get_task(t_detach_open).await.unwrap().unwrap();
    assert_eq!(
        persisted_open.parent,
        Some(TaskParent::Project {
            project_id,
            heading_id: None,
        })
    );
    assert!(persisted_open.trashed_at.is_none());
    let persisted_done = h.repo.get_task(t_detach_done).await.unwrap().unwrap();
    assert_eq!(
        persisted_done.parent,
        Some(TaskParent::Project {
            project_id,
            heading_id: Some(heading_detach),
        })
    );
    assert!(
        h.repo
            .list_heading_trash_links(heading_detach)
            .await
            .unwrap()
            .is_empty()
    );

    // 2. TrashHeading with trash_open_tasks: true cascades to open tasks and persists heading_trash_links.
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({
                "ops": [make_envelope(
                    alice,
                    base_ts + 30,
                    12,
                    DomainAction::TrashHeading {
                        heading_id: heading_cascade,
                        trash_open_tasks: true,
                    },
                )]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(resp.accepted_op_ids.len(), 1);

    let persisted_cascade = h.repo.get_heading(heading_cascade).await.unwrap().unwrap();
    assert_eq!(
        persisted_cascade.trashed_at,
        Some(Timestamp::from_millis(base_ts + 30))
    );
    assert!(
        h.repo
            .get_task(t_cascade_a)
            .await
            .unwrap()
            .unwrap()
            .trashed_at
            .is_some()
    );
    assert!(
        h.repo
            .get_task(t_cascade_b)
            .await
            .unwrap()
            .unwrap()
            .trashed_at
            .is_some()
    );

    let mut expected_links = vec![t_cascade_a, t_cascade_b];
    expected_links.sort();
    assert_eq!(
        h.repo
            .list_heading_trash_links(heading_cascade)
            .await
            .unwrap(),
        expected_links
    );

    // Snapshot exposes heading.trashed_at and heading_trash_links.
    let (st, snap_body, _) = h
        .send_json(Method::GET, "/api/v1/sync/snapshot", Some(&alice_pat), None)
        .await;
    assert_eq!(st, StatusCode::OK);
    let snap: SyncSnapshotResponse = serde_json::from_value(snap_body).unwrap();
    assert_eq!(
        snap.heading_trash_links.get(&heading_cascade),
        Some(&expected_links)
    );
    assert!(
        snap.entities
            .headings
            .iter()
            .find(|hd| hd.id == heading_cascade)
            .unwrap()
            .trashed_at
            .is_some()
    );

    // 3. Individually restoring t_cascade_b removes it from heading_trash_links.
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({
                "ops": [make_envelope(
                    alice,
                    base_ts + 40,
                    13,
                    DomainAction::RestoreTask {
                        task_id: t_cascade_b,
                    },
                )]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(resp.accepted_op_ids.len(), 1);
    assert_eq!(
        h.repo
            .list_heading_trash_links(heading_cascade)
            .await
            .unwrap(),
        vec![t_cascade_a]
    );

    // 4. RestoreHeading cascades to remaining linked task (t_cascade_a), clears links,
    //    and leaves pre-trashed task trashed.
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({
                "ops": [make_envelope(
                    alice,
                    base_ts + 50,
                    14,
                    DomainAction::RestoreHeading {
                        heading_id: heading_cascade,
                    },
                )]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(resp.accepted_op_ids.len(), 1);

    assert!(
        h.repo
            .get_heading(heading_cascade)
            .await
            .unwrap()
            .unwrap()
            .trashed_at
            .is_none()
    );
    assert!(
        h.repo
            .get_task(t_cascade_a)
            .await
            .unwrap()
            .unwrap()
            .trashed_at
            .is_none()
    );
    assert!(
        h.repo
            .get_task(t_already_trashed)
            .await
            .unwrap()
            .unwrap()
            .trashed_at
            .is_some()
    );
    assert!(
        h.repo
            .list_heading_trash_links(heading_cascade)
            .await
            .unwrap()
            .is_empty()
    );

    // 5. PurgeTrashed::Heading permanently deletes heading_detach, detaches remaining child tasks,
    //    and persists tombstone preventing resurrection.
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({
                "ops": [make_envelope(
                    alice,
                    base_ts + 60,
                    15,
                    DomainAction::PurgeTrashed {
                        target: PurgeTarget::Heading(heading_detach),
                    },
                )]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(resp.accepted_op_ids.len(), 1);

    assert!(h.repo.get_heading(heading_detach).await.unwrap().is_none());
    let detached_done = h.repo.get_task(t_detach_done).await.unwrap().unwrap();
    assert_eq!(
        detached_done.parent,
        Some(TaskParent::Project {
            project_id,
            heading_id: None,
        })
    );

    // Anti-resurrection: RenameHeading / RestoreHeading / CreateHeading on purged heading MUST be rejected.
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({
                "ops": [
                    make_envelope(
                        alice,
                        base_ts + 70,
                        16,
                        DomainAction::RenameHeading {
                            heading_id: heading_detach,
                            title: "Zombie Rename".to_string(),
                        },
                    ),
                    make_envelope(
                        alice,
                        base_ts + 71,
                        17,
                        DomainAction::RestoreHeading {
                            heading_id: heading_detach,
                        },
                    ),
                    make_envelope(
                        alice,
                        base_ts + 72,
                        18,
                        DomainAction::CreateHeading {
                            heading_id: heading_detach,
                            project_id,
                            title: "Zombie Recreate".to_string(),
                        },
                    ),
                ]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let zombie_resp: PushResponse = serde_json::from_value(body).unwrap();
    assert!(zombie_resp.accepted_op_ids.is_empty());
    assert_eq!(zombie_resp.rejected.len(), 3);
    assert!(h.repo.get_heading(heading_detach).await.unwrap().is_none());
}

#[tokio::test]
async fn purge_heading_detaches_area_shared_member_and_area_owner_repeat_templates() {
    let h = TestHarness::new().await;
    let (alice, alice_pat) = h
        .create_user_with_pat("alice-area-owner", &["sync", "write_tasks"])
        .await;
    let (bob, bob_pat) = h
        .create_user_with_pat("bob-area-editor", &["sync", "write_tasks"])
        .await;
    let (carol, carol_pat) = h
        .create_user_with_pat("carol-area-editor", &["sync", "write_tasks"])
        .await;

    let base_ts = 1_772_100_000_000_i64;
    let now = Timestamp::from_millis(base_ts);
    let area_id = AreaId::new();
    let project_id = ProjectId::new();
    let heading_id = HeadingId::new();
    let alice_tpl_id = RepeatTemplateId::new();
    let carol_tpl_id = RepeatTemplateId::new();

    // Alice owns the Area and shares it with Bob and Carol as Editors (NO direct Project shares).
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&alice_pat),
            Some(serde_json::json!({
                "ops": [make_envelope(
                    alice,
                    base_ts,
                    1,
                    DomainAction::CreateArea {
                        area_id,
                        name: "Shared Engineering Area".to_string(),
                        tag_ids: vec![],
                    },
                )]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(resp.accepted_op_ids.len(), 1);

    for (uid, role) in [
        (alice, ShareRole::Owner),
        (bob, ShareRole::Editor),
        (carol, ShareRole::Editor),
    ] {
        h.repo
            .upsert_share(&ShareGrant {
                scope: ShareScope::Area(area_id),
                user_id: uid,
                role,
                granted_by: alice,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
    }

    // Bob (Area editor) creates a Project inside Alice's Area and a Heading inside that Project.
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&bob_pat),
            Some(serde_json::json!({
                "ops": [
                    make_envelope(
                        bob,
                        base_ts + 10,
                        1,
                        DomainAction::CreateProject {
                            project_id,
                            title: "Area Project".to_string(),
                            notes: String::new(),
                            area_id: Some(area_id),
                            planning: PlanningBucket::Active,
                            deadline: None,
                            tag_ids: vec![],
                        },
                    ),
                    make_envelope(
                        bob,
                        base_ts + 11,
                        2,
                        DomainAction::CreateHeading {
                            heading_id,
                            project_id,
                            title: "Recurring Section".to_string(),
                        },
                    ),
                ]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(resp.accepted_op_ids.len(), 2);

    // Alice (Area owner, not project creator) and Carol (Area-shared editor) each create a
    // RepeatTemplate targeting the heading inside the Area-inherited project.
    for (uid, pat, tpl_id, title, offset) in [
        (alice, &alice_pat, alice_tpl_id, "Alice Area Owner Tpl", 20),
        (carol, &carol_pat, carol_tpl_id, "Carol Area Member Tpl", 21),
    ] {
        let (st, body, _) = h
            .send_json(
                Method::POST,
                "/api/v1/sync/push",
                Some(pat),
                Some(serde_json::json!({
                    "ops": [make_envelope(
                        uid,
                        base_ts + offset,
                        1,
                        DomainAction::UpsertRepeatTemplate {
                            template_id: tpl_id,
                            target_kind: RepeatTargetKind::Task,
                            title: title.to_string(),
                            notes: String::new(),
                            parent: Some(TaskParent::Project {
                                project_id,
                                heading_id: Some(heading_id),
                            }),
                            mode: RepeatMode::FixedSchedule,
                            cadence: RepeatCadence::Daily { interval: 1 },
                            deadline_offset_days: None,
                            reminder_time: None,
                            end_date: None,
                        },
                    )]
                })),
            )
            .await;
        assert_eq!(st, StatusCode::OK);
        let resp: PushResponse = serde_json::from_value(body).unwrap();
        assert_eq!(resp.accepted_op_ids.len(), 1);
    }

    // Bob trashes and permanently purges the heading.
    let (st, body, _) = h
        .send_json(
            Method::POST,
            "/api/v1/sync/push",
            Some(&bob_pat),
            Some(serde_json::json!({
                "ops": [
                    make_envelope(
                        bob,
                        base_ts + 30,
                        3,
                        DomainAction::TrashHeading {
                            heading_id,
                            trash_open_tasks: false,
                        },
                    ),
                    make_envelope(
                        bob,
                        base_ts + 31,
                        4,
                        DomainAction::PurgeTrashed {
                            target: PurgeTarget::Heading(heading_id),
                        },
                    ),
                ]
            })),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let resp: PushResponse = serde_json::from_value(body).unwrap();
    assert_eq!(resp.accepted_op_ids.len(), 2);
    assert!(h.repo.get_heading(heading_id).await.unwrap().is_none());

    // BOTH Area owner (Alice) and Area-shared member (Carol) RepeatTemplates MUST be detached
    // (`heading_id: None`) while remaining attached to `project_id`.
    for tpl_id in [alice_tpl_id, carol_tpl_id] {
        let tpl = h.repo.get_repeat_template(tpl_id).await.unwrap().unwrap();
        assert_eq!(
            tpl.parent,
            Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }),
            "expected RepeatTemplate {tpl_id} to be detached from purged heading"
        );
    }
}
