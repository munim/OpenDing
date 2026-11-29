//! Unit and real-TCP integration tests for `RealtimeHub`, WebSocket (`/api/v1/realtime/ws`),
//! SSE (`/api/v1/realtime/sse`), `ScopeRevoked` live delivery, heartbeat, and zero
//! `UserTaskPlan` cross-user leakage.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use opending_core::wire::{OpEnvelope, PROTOCOL_VERSION, ServerOpRecord};
use opending_core::{
    ActorId, ActorType, CalendarDate, DomainAction, FieldPatch, LifecycleState, OpId, OrderContext,
    OrderKey, PlanningBucket, ProcessingState, Project, ProjectId, ShareGrant, ShareRole,
    ShareScope, Task, TaskId, TaskParent, Timestamp, UserId,
};
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use uuid::Uuid;

use crate::app::{AppState, build_app};
use crate::auth::AuthConfig;
use crate::auth::crypto::{generate_pat, now_timestamp};
use crate::config::ServerConfig;
use crate::db::{PersonalAccessToken, Repository, SqliteRepository, User, UserRole};
use crate::realtime::{
    DEFAULT_PRESENCE_TTL, LiveDeltaEvent, PresenceEntityKind, RealtimeConfig, RealtimeHub,
};
use crate::sharing::{ResourceType, project_scope_key, user_scope_key};

fn shared_http_client() -> reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .no_proxy()
                .build()
                .expect("test http client")
        })
        .clone()
}

struct LiveServer {
    addr: SocketAddr,
    state: AppState,
    repo: Arc<dyn Repository>,
    client: reqwest::Client,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
}

impl LiveServer {
    async fn start(heartbeat_interval: Duration) -> Self {
        Self::start_with_presence_ttl(heartbeat_interval, DEFAULT_PRESENCE_TTL).await
    }

    async fn start_with_presence_ttl(heartbeat_interval: Duration, presence_ttl: Duration) -> Self {
        let sqlite = SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .expect("in-memory sqlite");
        let repo: Arc<dyn Repository> = Arc::new(sqlite);
        let config = ServerConfig::with_database_url("sqlite::memory:").unwrap();
        let auth_config = AuthConfig::from_server_config(&config);
        let hub = RealtimeHub::new(RealtimeConfig {
            heartbeat_interval,
            presence_ttl,
            ..RealtimeConfig::default()
        });
        let state = AppState::new(config, Arc::clone(&repo), auth_config, hub).expect("state");
        let app = build_app(state.clone());

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

        tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
            })
            .await;
        });

        Self {
            addr,
            state,
            repo,
            client: shared_http_client(),
            shutdown_tx: Some(shutdown_tx),
        }
    }

    fn http_url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    fn ws_url(&self, path: &str) -> String {
        format!("ws://{}{}", self.addr, path)
    }

    async fn create_user_with_pat(&self, name: &str, scopes: &[&str]) -> (UserId, String) {
        let now = now_timestamp();
        let uid = UserId::new();
        self.repo
            .create_user(&User {
                id: uid,
                email: format!("{name}@example.com"),
                username: name.to_string(),
                display_name: name.to_string(),
                password_hash: None,
                role: UserRole::Member,
                disabled_at: None,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
        let generated = generate_pat();
        self.repo
            .create_pat(&PersonalAccessToken {
                id: Uuid::now_v7(),
                user_id: uid,
                name: "rt-pat".to_string(),
                token_prefix: generated.prefix,
                token_hash: generated.hash,
                scopes: scopes.iter().map(|s| (*s).to_string()).collect(),
                expires_at: None,
                revoked_at: None,
                last_used_at: None,
                created_at: now,
            })
            .await
            .unwrap();
        (uid, generated.plaintext)
    }

    async fn seed_shared_project(&self, owner: UserId, collaborator: UserId) -> ProjectId {
        let now = now_timestamp();
        let project_id = ProjectId::new();
        self.repo
            .upsert_project(
                owner,
                &Project {
                    id: project_id,
                    title: "Live Shared Project".to_string(),
                    notes: String::new(),
                    area_id: None,
                    planning: PlanningBucket::Active,
                    deadline: None,
                    evening_intent: false,
                    lifecycle: LifecycleState::Open,
                    logged_at: None,
                    trashed_at: None,
                    tag_ids: Vec::new(),
                    created_by: owner,
                    updated_by: owner,
                    created_at: now,
                    updated_at: now,
                },
            )
            .await
            .unwrap();
        for (uid, role) in [(owner, ShareRole::Owner), (collaborator, ShareRole::Editor)] {
            self.repo
                .upsert_share(&ShareGrant {
                    scope: ShareScope::Project(project_id),
                    user_id: uid,
                    role,
                    granted_by: owner,
                    created_at: now,
                    updated_at: now,
                })
                .await
                .unwrap();
        }
        project_id
    }

    async fn grant_project_role(
        &self,
        owner: UserId,
        project_id: ProjectId,
        user_id: UserId,
        role: ShareRole,
    ) {
        let now = now_timestamp();
        self.repo
            .upsert_share(&ShareGrant {
                scope: ShareScope::Project(project_id),
                user_id,
                role,
                granted_by: owner,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
    }

    async fn seed_task(&self, owner: UserId, parent: Option<TaskParent>, title: &str) -> TaskId {
        let now = now_timestamp();
        let task_id = TaskId::new();
        self.repo
            .upsert_task(
                owner,
                &Task {
                    id: task_id,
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
                    lifecycle: LifecycleState::Open,
                    logged_at: None,
                    trashed_at: None,
                    assignee_id: None,
                    created_by: owner,
                    updated_by: owner,
                    completed_by: None,
                    repeat_occurrence: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                    created_at: now,
                    updated_at: now,
                },
            )
            .await
            .unwrap();
        task_id
    }
}

impl Drop for LiveServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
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

async fn next_ws_delta(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> LiveDeltaEvent {
    timeout(Duration::from_secs(3), async {
        loop {
            match ws.next().await {
                Some(Ok(Message::Text(text))) => {
                    return serde_json::from_str::<LiveDeltaEvent>(&text)
                        .expect("valid LiveDeltaEvent JSON");
                }
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                other => panic!("unexpected ws message while waiting for delta: {other:?}"),
            }
        }
    })
    .await
    .expect("timed out waiting for WS delta event")
}

#[tokio::test]
async fn hub_prunes_empty_scopes_on_drop_and_enforces_user_task_plan_isolation() {
    let hub = RealtimeHub::default();
    let alice = UserId::new();
    let bob = UserId::new();
    let project_id = ProjectId::new();
    let pscope = project_scope_key(project_id);

    {
        let mut bob_stream = hub.subscribe_user_scopes(bob, [user_scope_key(bob), pscope.clone()]);
        assert_eq!(hub.active_scope_count(), 2);
        assert_eq!(hub.subscriber_count(&pscope), 1);

        // Even if someone attempts to publish Alice's AssignPersonalPlan to `project:{id}`,
        // the hub strictly refuses to broadcast it over `project:{id}`!
        let plan_op = make_envelope(
            alice,
            1_764_201_600_000,
            1,
            DomainAction::AssignPersonalPlan {
                user_id: alice,
                task_id: TaskId::new(),
                planning: PlanningBucket::Scheduled(CalendarDate::new(2026, 11, 28).unwrap()),
                evening_intent: false,
                today_order: FieldPatch::Unchanged,
            },
        );
        let delivered = hub.publish_to_scopes(
            &[pscope.clone(), user_scope_key(alice)],
            LiveDeltaEvent::OpsAvailable {
                latest_seq: 1,
                ops: vec![ServerOpRecord {
                    server_seq: 1,
                    received_at_ms: now_timestamp(),
                    envelope: plan_op,
                }],
            },
        );
        assert_eq!(
            delivered, 0,
            "Alice's UserTaskPlan must NEVER deliver to Bob's project scope"
        );

        // Verify Bob receives nothing.
        assert!(
            timeout(Duration::from_millis(40), bob_stream.next_event())
                .await
                .is_err()
        );
    }

    // Dropping `bob_stream` automatically prunes all empty scope channels!
    assert_eq!(hub.active_scope_count(), 0);
    assert_eq!(hub.subscriber_count(&pscope), 0);
}

#[tokio::test]
async fn ws_two_concurrent_connections_live_delivery_and_zero_user_task_plan_leakage() {
    let server = LiveServer::start(Duration::from_secs(30)).await;
    let (alice, alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (bob, bob_pat) = server.create_user_with_pat("bob", &["sync"]).await;
    let project_id = server.seed_shared_project(alice, bob).await;

    // Unauthenticated WS connect is rejected (401).
    let unauth_res = connect_async(server.ws_url("/api/v1/realtime/ws")).await;
    assert!(unauth_res.is_err());

    // PAT without `sync` scope is rejected (403).
    let (_charlie, read_only_pat) = server.create_user_with_pat("charlie", &["read"]).await;
    let mut ro_req = server
        .ws_url("/api/v1/realtime/ws")
        .into_client_request()
        .unwrap();
    ro_req.headers_mut().insert(
        "Authorization",
        format!("Bearer {read_only_pat}").parse().unwrap(),
    );
    assert!(connect_async(ro_req).await.is_err());

    // Connect Alice via Authorization header and Bob via ?token= query param.
    let mut alice_req = server
        .ws_url("/api/v1/realtime/ws")
        .into_client_request()
        .unwrap();
    alice_req.headers_mut().insert(
        "Authorization",
        format!("Bearer {alice_pat}").parse().unwrap(),
    );
    let (mut alice_ws, _) = connect_async(alice_req).await.expect("alice ws connected");

    let (mut bob_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={bob_pat}")))
            .await
            .expect("bob ws connected");

    // 1. Alice pushes a shared task creation -> BOTH concurrent WS connections receive it live!
    let task_id = TaskId::new();
    let op_create = make_envelope(
        alice,
        1_764_201_700_000,
        1,
        DomainAction::CreateTask {
            task_id,
            title: "Realtime Shared Task".to_string(),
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
            tag_ids: Vec::new(),
        },
    );

    let push_resp = server
        .client
        .post(server.http_url("/api/v1/sync/push"))
        .bearer_auth(&alice_pat)
        .json(&serde_json::json!({ "ops": [op_create] }))
        .send()
        .await
        .unwrap();
    assert_eq!(push_resp.status(), reqwest::StatusCode::OK);

    let alice_ev = next_ws_delta(&mut alice_ws).await;
    let bob_ev = next_ws_delta(&mut bob_ws).await;
    match (&alice_ev, &bob_ev) {
        (
            LiveDeltaEvent::OpsAvailable {
                latest_seq: s1,
                ops: o1,
            },
            LiveDeltaEvent::OpsAvailable {
                latest_seq: s2,
                ops: o2,
            },
        ) => {
            assert_eq!(*s1, 1);
            assert_eq!(*s2, 1);
            assert_eq!(o1.len(), 1);
            assert_eq!(o2.len(), 1);
            assert_eq!(o1[0].envelope.op_id, op_create.op_id);
            assert_eq!(o2[0].envelope.op_id, op_create.op_id);
        }
        other => panic!("expected OpsAvailable on both connections, got {other:?}"),
    }

    // 2. Alice pushes UserTaskPlan + PersonalToday reorder on the shared task.
    //    Alice MUST receive both on WS; Bob MUST receive ZERO!
    let op_alice_plan = make_envelope(
        alice,
        1_764_201_700_001,
        2,
        DomainAction::AssignPersonalPlan {
            user_id: alice,
            task_id,
            planning: PlanningBucket::Scheduled(CalendarDate::new(2026, 11, 28).unwrap()),
            evening_intent: true,
            today_order: FieldPatch::Set(OrderKey::new("a0").unwrap()),
        },
    );
    let op_alice_order = make_envelope(
        alice,
        1_764_201_700_002,
        3,
        DomainAction::ReorderItem {
            context: OrderContext::PersonalToday(alice),
            item_id: task_id.as_uuid(),
            position: OrderKey::new("a2").unwrap(),
        },
    );
    let push_resp = server
        .client
        .post(server.http_url("/api/v1/sync/push"))
        .bearer_auth(&alice_pat)
        .json(&serde_json::json!({ "ops": [op_alice_plan, op_alice_order] }))
        .send()
        .await
        .unwrap();
    assert_eq!(push_resp.status(), reqwest::StatusCode::OK);

    // Alice receives both personal plan ops on her own WS.
    let ev_a1 = next_ws_delta(&mut alice_ws).await;
    let ev_a2 = next_ws_delta(&mut alice_ws).await;
    assert!(matches!(ev_a1, LiveDeltaEvent::OpsAvailable { .. }));
    assert!(matches!(ev_a2, LiveDeltaEvent::OpsAvailable { .. }));

    // Now Alice pushes a follow-up shared edit so we can prove Bob's NEXT frame is the shared edit
    // (confirming ZERO personal plan frames were delivered to Bob in between!).
    let op_shared_edit = make_envelope(
        alice,
        1_764_201_700_003,
        4,
        DomainAction::UpdateTaskContent {
            task_id,
            title: Some("Updated Title".to_string()),
            notes: None,
            assignee_id: FieldPatch::Unchanged,
            source_url: FieldPatch::Unchanged,
        },
    );
    let push_resp = server
        .client
        .post(server.http_url("/api/v1/sync/push"))
        .bearer_auth(&alice_pat)
        .json(&serde_json::json!({ "ops": [op_shared_edit] }))
        .send()
        .await
        .unwrap();
    assert_eq!(push_resp.status(), reqwest::StatusCode::OK);

    let bob_next = next_ws_delta(&mut bob_ws).await;
    match bob_next {
        LiveDeltaEvent::OpsAvailable { ops, .. } => {
            assert_eq!(ops.len(), 1);
            assert_eq!(
                ops[0].envelope.op_id, op_shared_edit.op_id,
                "Bob MUST receive ONLY the shared edit and NEVER Alice's UserTaskPlan!"
            );
        }
        other => panic!("expected shared edit OpsAvailable, got {other:?}"),
    }

    // Disconnect both clients and verify automatic hub pruning.
    let _ = alice_ws.close(None).await;
    let _ = bob_ws.close(None).await;
    drop(alice_ws);
    drop(bob_ws);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(server.state.realtime.active_scope_count(), 0);
}

#[tokio::test]
async fn ws_receives_scope_revoked_on_member_removal_and_stops_receiving_future_ops() {
    let server = LiveServer::start(Duration::from_secs(30)).await;
    let (alice, alice_pat) = server
        .create_user_with_pat("alice", &["sync", "write_tasks"])
        .await;
    let (bob, bob_pat) = server.create_user_with_pat("bob", &["sync"]).await;
    let project_id = server.seed_shared_project(alice, bob).await;

    let (mut bob_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={bob_pat}")))
            .await
            .expect("bob ws connected");

    // Alice removes Bob from the shared Project via HTTP sharing endpoint.
    let del_resp = server
        .client
        .delete(server.http_url(&format!(
            "/api/v1/shares/project/{project_id}/members/{bob}"
        )))
        .bearer_auth(&alice_pat)
        .send()
        .await
        .unwrap();
    assert_eq!(del_resp.status(), reqwest::StatusCode::OK);

    // Bob's live WS immediately receives ScopeRevoked!
    let ev = next_ws_delta(&mut bob_ws).await;
    assert_eq!(
        ev,
        LiveDeltaEvent::ScopeRevoked {
            resource_type: ResourceType::Project,
            resource_id: project_id.as_uuid(),
        }
    );

    // Subsequent ops pushed by Alice to that project MUST NOT reach Bob's still-open WS!
    let secret_op = make_envelope(
        alice,
        1_764_201_800_000,
        1,
        DomainAction::CreateTask {
            task_id: TaskId::new(),
            title: "Post-Revocation Secret".to_string(),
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
            tag_ids: Vec::new(),
        },
    );
    let push_resp = server
        .client
        .post(server.http_url("/api/v1/sync/push"))
        .bearer_auth(&alice_pat)
        .json(&serde_json::json!({ "ops": [secret_op] }))
        .send()
        .await
        .unwrap();
    assert_eq!(push_resp.status(), reqwest::StatusCode::OK);

    let leaked = timeout(Duration::from_millis(80), bob_ws.next()).await;
    assert!(
        leaked.is_err(),
        "Bob received a frame on a revoked project scope: {leaked:?}"
    );
}

#[tokio::test]
async fn sse_streams_live_delta_json_and_keepalive_comments() {
    let server = LiveServer::start(Duration::from_millis(80)).await;
    let (alice, alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (bob, bob_pat) = server.create_user_with_pat("bob", &["sync"]).await;
    let project_id = server.seed_shared_project(alice, bob).await;

    let mut sse_resp = server
        .client
        .get(server.http_url("/api/v1/realtime/sse"))
        .bearer_auth(&bob_pat)
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), reqwest::StatusCode::OK);
    let content_type = sse_resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert!(content_type.starts_with("text/event-stream"));

    // Push a shared task op via Alice.
    let task_id = TaskId::new();
    let op = make_envelope(
        alice,
        1_764_201_900_000,
        1,
        DomainAction::CreateTask {
            task_id,
            title: "SSE Live Task".to_string(),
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
            tag_ids: Vec::new(),
        },
    );
    let push_resp = server
        .client
        .post(server.http_url("/api/v1/sync/push"))
        .bearer_auth(&alice_pat)
        .json(&serde_json::json!({ "ops": [op] }))
        .send()
        .await
        .unwrap();
    assert_eq!(push_resp.status(), reqwest::StatusCode::OK);

    // Read SSE chunks until we observe both the LiveDeltaEvent JSON frame and a keepalive comment.
    let mut saw_ops_event = false;
    let mut saw_keepalive = false;
    let mut buf = String::new();

    timeout(Duration::from_secs(3), async {
        while !(saw_ops_event && saw_keepalive) {
            let chunk = sse_resp
                .chunk()
                .await
                .expect("sse chunk")
                .expect("sse stream ended prematurely");
            buf.push_str(&String::from_utf8_lossy(&chunk));

            while let Some(idx) = buf.find('\n') {
                let line = buf[..idx].trim_end_matches('\r').to_string();
                buf.drain(..=idx);

                if line.starts_with(": keepalive") || line.starts_with(":keepalive") {
                    saw_keepalive = true;
                } else if let Some(json_str) = line.strip_prefix("data:") {
                    let parsed: LiveDeltaEvent =
                        serde_json::from_str(json_str.trim()).expect("valid SSE LiveDeltaEvent");
                    if let LiveDeltaEvent::OpsAvailable { ops, .. } = parsed
                        && ops.iter().any(|r| r.envelope.op_id == op.op_id)
                    {
                        saw_ops_event = true;
                    }
                }
            }
        }
    })
    .await
    .expect("timed out waiting for SSE live delta + keepalive");

    assert!(saw_ops_event);
    assert!(saw_keepalive);
}

#[tokio::test]
async fn ws_emits_configurable_heartbeat() {
    let server = LiveServer::start(Duration::from_millis(50)).await;
    let (_alice, alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;

    let (mut ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={alice_pat}")))
            .await
            .expect("ws connected");

    let ev = next_ws_delta(&mut ws).await;
    assert!(
        matches!(ev, LiveDeltaEvent::Heartbeat { .. }),
        "expected Heartbeat frame, got {ev:?}"
    );
}

#[tokio::test]
async fn ws_authenticates_via_session_cookie_and_delivers_live_ops() {
    use crate::auth::SESSION_COOKIE_NAME;

    let server = LiveServer::start(Duration::from_secs(30)).await;
    let (alice, alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (session_token, _session) = server
        .state
        .auth
        .rotate_session(alice, None, None, None)
        .await
        .unwrap();

    let mut req = server
        .ws_url("/api/v1/realtime/ws")
        .into_client_request()
        .unwrap();
    req.headers_mut().insert(
        "Cookie",
        format!("{SESSION_COOKIE_NAME}={session_token}")
            .parse()
            .unwrap(),
    );
    let (mut ws, _) = connect_async(req)
        .await
        .expect("ws authenticated via session cookie");

    let op = make_envelope(
        alice,
        1_800_000_100_000,
        1,
        DomainAction::CreateTask {
            task_id: TaskId::new(),
            title: "Cookie WS Task".to_string(),
            notes: String::new(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: Vec::new(),
        },
    );
    let push_resp = server
        .client
        .post(server.http_url("/api/v1/sync/push"))
        .bearer_auth(&alice_pat)
        .json(&serde_json::json!({ "ops": [op] }))
        .send()
        .await
        .unwrap();
    assert_eq!(push_resp.status(), reqwest::StatusCode::OK);

    let ev = next_ws_delta(&mut ws).await;
    match ev {
        LiveDeltaEvent::OpsAvailable { ops, .. } => {
            assert_eq!(ops.len(), 1);
            assert_eq!(ops[0].envelope.op_id, op.op_id);
        }
        other => panic!("expected OpsAvailable, got {other:?}"),
    }
}

#[tokio::test]
async fn ws_blocks_cross_origin_cookie_cswsh_and_allows_unrelated_cookie_with_query_token() {
    use crate::auth::SESSION_COOKIE_NAME;

    let server = LiveServer::start(Duration::from_secs(30)).await;
    let (alice, alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (session_token, _session) = server
        .state
        .auth
        .rotate_session(alice, None, None, None)
        .await
        .unwrap();

    // 1. Cross-origin WebSocket upgrade with session cookie MUST be rejected (CSWSH guard).
    let mut evil_req = server
        .ws_url("/api/v1/realtime/ws")
        .into_client_request()
        .unwrap();
    evil_req.headers_mut().insert(
        "Cookie",
        format!("{SESSION_COOKIE_NAME}={session_token}")
            .parse()
            .unwrap(),
    );
    evil_req
        .headers_mut()
        .insert("Origin", "https://evil.example.com".parse().unwrap());
    let evil_res = connect_async(evil_req).await;
    assert!(
        evil_res.is_err(),
        "cross-origin cookie WS upgrade must be rejected by CSRF Origin check"
    );

    // 2. Same-origin WebSocket upgrade with session cookie succeeds.
    let mut allowed_req = server
        .ws_url("/api/v1/realtime/ws")
        .into_client_request()
        .unwrap();
    allowed_req.headers_mut().insert(
        "Cookie",
        format!("{SESSION_COOKIE_NAME}={session_token}")
            .parse()
            .unwrap(),
    );
    allowed_req
        .headers_mut()
        .insert("Origin", "http://localhost:8080".parse().unwrap());
    let (mut allowed_ws, _) = connect_async(allowed_req)
        .await
        .expect("same-origin cookie WS upgrade should succeed");
    let _ = allowed_ws.close(None).await;

    // 3. Unrelated browser Cookie header alongside `?token=<pat>` falls back to PAT auth cleanly.
    let mut unrelated_cookie_req = server
        .ws_url(&format!("/api/v1/realtime/ws?token={alice_pat}"))
        .into_client_request()
        .unwrap();
    unrelated_cookie_req
        .headers_mut()
        .insert("Cookie", "theme=dark; locale=en-US".parse().unwrap());
    let (mut pat_ws, _) = connect_async(unrelated_cookie_req)
        .await
        .expect("unrelated cookie must not block ?token= PAT fallback");
    let _ = pat_ws.close(None).await;
}

#[tokio::test]
async fn hub_presence_upsert_clear_ttl_expiry_and_snapshot_filtering() {
    let hub = RealtimeHub::with_presence_ttl(Duration::from_millis(200));
    let alice = UserId::new();
    let bob = UserId::new();
    let project_id = ProjectId::new();
    let shared_task_id = TaskId::new().to_string();
    let private_task_id = TaskId::new().to_string();
    let pscope = project_scope_key(project_id);

    let mut bob_stream = hub.subscribe_user_scopes(bob, [user_scope_key(bob), pscope.clone()]);

    let t0 = Timestamp::from_millis(1_764_201_600_000);
    hub.upsert_presence(
        PresenceEntityKind::Task,
        shared_task_id.clone(),
        alice,
        "Alice".to_string(),
        "dev-a:tab-1".to_string(),
        Some("title".to_string()),
        vec![pscope.clone(), user_scope_key(alice)],
        Some(1),
        None,
        t0,
    );

    // Same user on a second device/tab is tracked distinctly by `client_id`.
    hub.upsert_presence(
        PresenceEntityKind::Task,
        shared_task_id.clone(),
        alice,
        "Alice".to_string(),
        "dev-b:tab-2".to_string(),
        None,
        vec![pscope.clone(), user_scope_key(alice)],
        Some(2),
        None,
        Timestamp::from_millis(t0.0 + 50),
    );

    // Private Inbox task only scoped to Alice's user channel.
    hub.upsert_presence(
        PresenceEntityKind::Task,
        private_task_id.clone(),
        alice,
        "Alice".to_string(),
        "dev-a:tab-1".to_string(),
        None,
        vec![user_scope_key(alice)],
        Some(1),
        None,
        t0,
    );

    // Bob's snapshot sees only the shared task entries, never Alice's private task.
    let (bob_snap, snap_rev) =
        hub.snapshot_presence_for_scopes(&[user_scope_key(bob), pscope.clone()], t0);
    assert_eq!(bob_snap.len(), 2);
    assert!(snap_rev >= 2);
    assert!(bob_snap.iter().all(|r| r.entity_id == shared_task_id));

    // Drain the two upsert broadcasts on Bob's stream.
    let ev1 = timeout(Duration::from_secs(1), bob_stream.next_event())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        ev1,
        LiveDeltaEvent::PresenceUpdate { ref editors, .. } if editors.len() == 1
    ));
    let ev2 = timeout(Duration::from_secs(1), bob_stream.next_event())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        ev2,
        LiveDeltaEvent::PresenceUpdate { ref editors, .. } if editors.len() == 2
    ));

    // At t0 + 210ms, dev-a:tab-1 (expires t0+200) expires while dev-b:tab-2 (expires t0+250) stays.
    let pruned = hub.prune_expired_presence(Timestamp::from_millis(t0.0 + 210));
    assert_eq!(pruned, 2); // shared_task dev-a + private_task dev-a
    let ev3 = timeout(Duration::from_secs(1), bob_stream.next_event())
        .await
        .unwrap()
        .unwrap();
    match ev3 {
        LiveDeltaEvent::PresenceUpdate {
            entity_id, editors, ..
        } => {
            assert_eq!(entity_id, shared_task_id);
            assert_eq!(editors.len(), 1);
            assert_eq!(editors[0].client_id, "dev-b:tab-2");
        }
        other => panic!("expected PresenceUpdate after partial TTL expiry, got {other:?}"),
    }

    // Explicit clear removes the remaining entry and broadcasts empty editors.
    assert!(hub.clear_presence_entry(
        PresenceEntityKind::Task,
        &shared_task_id,
        alice,
        "dev-b:tab-2",
        None,
        Timestamp::from_millis(t0.0 + 220),
    ));
    let ev4 = timeout(Duration::from_secs(1), bob_stream.next_event())
        .await
        .unwrap()
        .unwrap();
    match ev4 {
        LiveDeltaEvent::PresenceUpdate {
            entity_id, editors, ..
        } => {
            assert_eq!(entity_id, shared_task_id);
            assert!(editors.is_empty());
        }
        other => panic!("expected empty PresenceUpdate after clear, got {other:?}"),
    }
}

#[tokio::test]
async fn ws_presence_heartbeat_clear_disconnect_same_user_devices_and_late_join_snapshot() {
    let server = LiveServer::start(Duration::from_secs(30)).await;
    let (alice, alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (bob, bob_pat) = server.create_user_with_pat("bob", &["sync"]).await;
    let (carol, carol_pat) = server.create_user_with_pat("carol", &["sync"]).await;
    let project_id = server.seed_shared_project(alice, bob).await;
    server
        .grant_project_role(alice, project_id, carol, ShareRole::Editor)
        .await;
    let task_id = server
        .seed_task(
            alice,
            Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }),
            "Collaborative Task",
        )
        .await;

    let (mut alice_ws1, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={alice_pat}")))
            .await
            .unwrap();
    let (mut bob_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={bob_pat}")))
            .await
            .unwrap();

    // Backward compatibility: no PresenceSnapshot frame emitted when no presence is active.
    assert!(
        timeout(Duration::from_millis(60), bob_ws.next())
            .await
            .is_err(),
        "empty presence state must not send PresenceSnapshot on connect"
    );

    // Plain "ping" continues to work unchanged.
    alice_ws1
        .send(Message::Text("ping".to_string().into()))
        .await
        .unwrap();
    assert!(matches!(
        next_ws_delta(&mut alice_ws1).await,
        LiveDeltaEvent::Heartbeat { .. }
    ));

    // Alice device 1 starts editing the task.
    let hb1 = serde_json::json!({
        "type": "presence_heartbeat",
        "entity_kind": "task",
        "entity_id": task_id.to_string(),
        "client_id": "alice-laptop:tab1",
        "field": "title",
    });
    alice_ws1
        .send(Message::Text(hb1.to_string().into()))
        .await
        .unwrap();

    match next_ws_delta(&mut bob_ws).await {
        LiveDeltaEvent::PresenceUpdate {
            entity_kind,
            entity_id,
            editors,
            ..
        } => {
            assert_eq!(entity_kind, PresenceEntityKind::Task);
            assert_eq!(entity_id, task_id.to_string());
            assert_eq!(editors.len(), 1);
            assert_eq!(editors[0].user_id, alice);
            assert_eq!(editors[0].display_name, "alice");
            assert_eq!(editors[0].client_id, "alice-laptop:tab1");
            assert_eq!(editors[0].field.as_deref(), Some("title"));
        }
        other => panic!("expected PresenceUpdate for Bob, got {other:?}"),
    }

    // Late joiner Carol connects via WS -> receives PresenceSnapshot as first frame.
    let (mut carol_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={carol_pat}")))
            .await
            .unwrap();
    match next_ws_delta(&mut carol_ws).await {
        LiveDeltaEvent::PresenceSnapshot { entries, .. } => {
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].entity_id, task_id.to_string());
            assert_eq!(entries[0].client_id, "alice-laptop:tab1");
        }
        other => panic!("expected PresenceSnapshot for late-joining Carol, got {other:?}"),
    }

    // Same user Alice connects on a second device/tab -> receives PresenceSnapshot and edits too.
    let (mut alice_ws2, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={alice_pat}")))
            .await
            .unwrap();
    match next_ws_delta(&mut alice_ws2).await {
        LiveDeltaEvent::PresenceSnapshot { entries, .. } => {
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].client_id, "alice-laptop:tab1");
        }
        other => panic!("expected PresenceSnapshot for Alice device 2, got {other:?}"),
    }

    let hb2 = serde_json::json!({
        "type": "presence_heartbeat",
        "entity_kind": "task",
        "entity_id": task_id.to_string(),
        "client_id": "alice-phone:tab2",
        "field": "notes",
    });
    alice_ws2
        .send(Message::Text(hb2.to_string().into()))
        .await
        .unwrap();

    match next_ws_delta(&mut bob_ws).await {
        LiveDeltaEvent::PresenceUpdate { editors, .. } => {
            assert_eq!(editors.len(), 2);
            let client_ids: Vec<&str> = editors.iter().map(|e| e.client_id.as_str()).collect();
            assert_eq!(client_ids, vec!["alice-laptop:tab1", "alice-phone:tab2"]);
        }
        other => panic!("expected 2 Alice devices in PresenceUpdate, got {other:?}"),
    }

    // Alice device 1 disconnects abruptly -> server immediately removes only device 1's entry.
    drop(alice_ws1);
    match next_ws_delta(&mut bob_ws).await {
        LiveDeltaEvent::PresenceUpdate { editors, .. } => {
            assert_eq!(editors.len(), 1);
            assert_eq!(editors[0].client_id, "alice-phone:tab2");
        }
        other => panic!("expected disconnect cleanup PresenceUpdate, got {other:?}"),
    }

    // Alice device 2 sends wildcard presence_clear (entity omitted) -> clears remaining entry.
    let clear_all = serde_json::json!({
        "type": "presence_clear",
        "client_id": "alice-phone:tab2",
    });
    alice_ws2
        .send(Message::Text(clear_all.to_string().into()))
        .await
        .unwrap();
    match next_ws_delta(&mut bob_ws).await {
        LiveDeltaEvent::PresenceUpdate { editors, .. } => {
            assert!(editors.is_empty());
        }
        other => panic!("expected empty PresenceUpdate after presence_clear, got {other:?}"),
    }

    let _ = alice_ws2.close(None).await;
    let _ = bob_ws.close(None).await;
    let _ = carol_ws.close(None).await;
}

#[tokio::test]
async fn ws_and_http_presence_enforce_acl_csrf_and_reject_viewers_without_uuid_leak() {
    use crate::auth::SESSION_COOKIE_NAME;

    let server = LiveServer::start(Duration::from_secs(30)).await;
    let (alice, _alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (vicky, vicky_pat) = server.create_user_with_pat("vicky", &["sync"]).await;
    let (mallory, mallory_pat) = server.create_user_with_pat("mallory", &["sync"]).await;

    let project_id = server.seed_shared_project(alice, vicky).await;
    // Downgrade Vicky to Viewer.
    server
        .grant_project_role(alice, project_id, vicky, ShareRole::Viewer)
        .await;
    let shared_task_id = server
        .seed_task(
            alice,
            Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }),
            "Shared Task",
        )
        .await;
    let foreign_task_id = server.seed_task(alice, None, "Alice Secret Inbox").await;

    // 1. Viewer cannot publish presence via HTTP -> 403 Forbidden.
    let viewer_resp = server
        .client
        .post(server.http_url("/api/v1/realtime/presence"))
        .bearer_auth(&vicky_pat)
        .json(&serde_json::json!({
            "action": "heartbeat",
            "entity_kind": "task",
            "entity_id": shared_task_id.to_string(),
            "client_id": "vicky-dev:tab1",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(viewer_resp.status(), reqwest::StatusCode::FORBIDDEN);

    // 2. Non-member gets 404 for both Alice's foreign task and a random nonexistent UUID (no leak).
    for target_id in [
        shared_task_id.to_string(),
        foreign_task_id.to_string(),
        Uuid::now_v7().to_string(),
    ] {
        let resp = server
            .client
            .post(server.http_url("/api/v1/realtime/presence"))
            .bearer_auth(&mallory_pat)
            .json(&serde_json::json!({
                "action": "heartbeat",
                "entity_kind": "task",
                "entity_id": target_id,
                "client_id": "mallory-dev:tab1",
            }))
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), reqwest::StatusCode::NOT_FOUND);
    }

    // 3. Viewer & non-member WS heartbeats are silently ignored.
    let (mut vicky_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={vicky_pat}")))
            .await
            .unwrap();
    vicky_ws
        .send(Message::Text(
            serde_json::json!({
                "type": "presence_heartbeat",
                "entity_kind": "task",
                "entity_id": shared_task_id.to_string(),
                "client_id": "vicky-ws:tab1",
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    // Follow up with a ping to guarantee the previous frame was processed.
    vicky_ws
        .send(Message::Text("ping".to_string().into()))
        .await
        .unwrap();
    assert!(matches!(
        next_ws_delta(&mut vicky_ws).await,
        LiveDeltaEvent::Heartbeat { .. }
    ));
    assert!(
        server
            .state
            .realtime
            .active_presence_for_entity(
                PresenceEntityKind::Task,
                &shared_task_id.to_string(),
                now_timestamp(),
            )
            .is_empty(),
        "viewer WS heartbeat must be silently ignored"
    );

    // 4. Cookie-authenticated HTTP POST enforces CSRF Origin validation.
    let (session_token, _session) = server
        .state
        .auth
        .rotate_session(alice, None, None, None)
        .await
        .unwrap();
    let csrf_bad = server
        .client
        .post(server.http_url("/api/v1/realtime/presence"))
        .header("Cookie", format!("{SESSION_COOKIE_NAME}={session_token}"))
        .header("Origin", "https://evil.example.com")
        .json(&serde_json::json!({
            "action": "heartbeat",
            "entity_kind": "project",
            "entity_id": project_id.to_string(),
            "client_id": "alice-web:tab1",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(csrf_bad.status(), reqwest::StatusCode::FORBIDDEN);

    let csrf_ok = server
        .client
        .post(server.http_url("/api/v1/realtime/presence"))
        .header("Cookie", format!("{SESSION_COOKIE_NAME}={session_token}"))
        .header("Origin", "http://localhost:8080")
        .json(&serde_json::json!({
            "action": "heartbeat",
            "entity_kind": "project",
            "entity_id": project_id.to_string(),
            "client_id": "alice-web:tab1",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(csrf_ok.status(), reqwest::StatusCode::NO_CONTENT);

    // Viewer Vicky CAN observe Alice's presence over WS even though Vicky cannot set it.
    match next_ws_delta(&mut vicky_ws).await {
        LiveDeltaEvent::PresenceUpdate {
            entity_kind,
            entity_id,
            editors,
            ..
        } => {
            assert_eq!(entity_kind, PresenceEntityKind::Project);
            assert_eq!(entity_id, project_id.to_string());
            assert_eq!(editors.len(), 1);
            assert_eq!(editors[0].user_id, alice);
        }
        other => panic!("expected viewer to observe owner PresenceUpdate, got {other:?}"),
    }

    let _ = mallory;
    let _ = vicky_ws.close(None).await;
}

#[tokio::test]
async fn http_presence_fallback_sse_delivery_late_snapshot_and_ttl_expiry() {
    let server =
        LiveServer::start_with_presence_ttl(Duration::from_secs(30), Duration::from_millis(120))
            .await;
    let (alice, alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (bob, bob_pat) = server.create_user_with_pat("bob", &["sync"]).await;
    let project_id = server.seed_shared_project(alice, bob).await;

    // Bob subscribes over SSE.
    let sse_resp = server
        .client
        .get(server.http_url("/api/v1/realtime/sse"))
        .bearer_auth(&bob_pat)
        .send()
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), reqwest::StatusCode::OK);
    let mut sse_stream = sse_resp.bytes_stream();

    // Helper to read next SSE `data:` JSON event.
    async fn next_sse_event<S, B, E>(stream: &mut S, buf: &mut String) -> LiveDeltaEvent
    where
        S: futures_util::Stream<Item = Result<B, E>> + Unpin,
        B: AsRef<[u8]>,
        E: std::fmt::Debug,
    {
        timeout(Duration::from_secs(3), async {
            loop {
                while let Some(pos) = buf.find('\n') {
                    let line = buf[..pos].trim_end_matches('\r').to_string();
                    buf.drain(..=pos);
                    if let Some(json_str) = line.strip_prefix("data:") {
                        let trimmed = json_str.trim();
                        if !trimmed.is_empty() {
                            return serde_json::from_str::<LiveDeltaEvent>(trimmed)
                                .expect("valid SSE LiveDeltaEvent JSON");
                        }
                    }
                }
                let chunk = stream
                    .next()
                    .await
                    .expect("SSE stream ended unexpectedly")
                    .expect("SSE chunk error");
                buf.push_str(&String::from_utf8_lossy(chunk.as_ref()));
            }
        })
        .await
        .expect("timed out waiting for SSE event")
    }

    // Alice publishes editing presence via HTTP fallback.
    let hb_resp = server
        .client
        .post(server.http_url("/api/v1/realtime/presence"))
        .bearer_auth(&alice_pat)
        .json(&serde_json::json!({
            "action": "heartbeat",
            "entity_kind": "project",
            "entity_id": project_id.to_string(),
            "client_id": "alice-sse:tab1",
            "field": "notes",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(hb_resp.status(), reqwest::StatusCode::NO_CONTENT);

    let mut bob_buf = String::new();
    match next_sse_event(&mut sse_stream, &mut bob_buf).await {
        LiveDeltaEvent::PresenceUpdate {
            entity_kind,
            entity_id,
            editors,
            ..
        } => {
            assert_eq!(entity_kind, PresenceEntityKind::Project);
            assert_eq!(entity_id, project_id.to_string());
            assert_eq!(editors.len(), 1);
            assert_eq!(editors[0].client_id, "alice-sse:tab1");
            assert_eq!(editors[0].field.as_deref(), Some("notes"));
        }
        other => panic!("expected SSE PresenceUpdate, got {other:?}"),
    }

    // Late-joining SSE connection receives PresenceSnapshot immediately.
    let late_sse = server
        .client
        .get(server.http_url("/api/v1/realtime/sse"))
        .bearer_auth(&bob_pat)
        .send()
        .await
        .unwrap();
    let mut late_stream = late_sse.bytes_stream();
    let mut late_buf = String::new();
    match next_sse_event(&mut late_stream, &mut late_buf).await {
        LiveDeltaEvent::PresenceSnapshot { entries, .. } => {
            assert_eq!(entries.len(), 1);
            assert_eq!(entries[0].entity_id, project_id.to_string());
        }
        other => panic!("expected SSE PresenceSnapshot on late join, got {other:?}"),
    }

    // Wait for TTL expiry (120ms) + lightweight sweep -> Bob receives empty PresenceUpdate automatically!
    match next_sse_event(&mut sse_stream, &mut bob_buf).await {
        LiveDeltaEvent::PresenceUpdate {
            entity_id, editors, ..
        } => {
            assert_eq!(entity_id, project_id.to_string());
            assert!(
                editors.is_empty(),
                "expired presence should clear via sweep and broadcast empty editors"
            );
        }
        other => panic!("expected TTL expiry PresenceUpdate over SSE, got {other:?}"),
    }

    // Also verify explicit HTTP `action: "clear"` returns 204 and immediately clears presence.
    let hb2 = server
        .client
        .post(server.http_url("/api/v1/realtime/presence"))
        .bearer_auth(&alice_pat)
        .json(&serde_json::json!({
            "action": "heartbeat",
            "entity_kind": "project",
            "entity_id": project_id.to_string(),
            "client_id": "alice-sse:tab2",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(hb2.status(), reqwest::StatusCode::NO_CONTENT);
    assert!(matches!(
        next_sse_event(&mut sse_stream, &mut bob_buf).await,
        LiveDeltaEvent::PresenceUpdate { ref editors, .. } if editors.len() == 1
    ));

    let clear_resp = server
        .client
        .post(server.http_url("/api/v1/realtime/presence"))
        .bearer_auth(&alice_pat)
        .json(&serde_json::json!({
            "action": "clear",
            "entity_kind": "project",
            "entity_id": project_id.to_string(),
            "client_id": "alice-sse:tab2",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(clear_resp.status(), reqwest::StatusCode::NO_CONTENT);
    assert!(matches!(
        next_sse_event(&mut sse_stream, &mut bob_buf).await,
        LiveDeltaEvent::PresenceUpdate { ref editors, .. } if editors.is_empty()
    ));
}

#[tokio::test]
async fn presence_move_invalidates_old_scope_and_rechecks_snapshot_acl() {
    let server = LiveServer::start(Duration::from_secs(30)).await;
    let (alice, alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (bob, bob_pat) = server.create_user_with_pat("bob", &["sync"]).await;
    let (carol, carol_pat) = server.create_user_with_pat("carol", &["sync"]).await;

    // Project A shared with Bob; Project B shared with Carol (NOT Bob).
    let project_a = server.seed_shared_project(alice, bob).await;
    let project_b = server.seed_shared_project(alice, carol).await;
    let task_id = server
        .seed_task(
            alice,
            Some(TaskParent::Project {
                project_id: project_a,
                heading_id: None,
            }),
            "Movable Task",
        )
        .await;

    let (mut alice_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={alice_pat}")))
            .await
            .unwrap();
    let (mut bob_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={bob_pat}")))
            .await
            .unwrap();
    let (mut carol_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={carol_pat}")))
            .await
            .unwrap();

    // Alice edits task while it is in Project A -> Bob sees Alice.
    alice_ws
        .send(Message::Text(
            serde_json::json!({
                "type": "presence_heartbeat",
                "entity_kind": "task",
                "entity_id": task_id.to_string(),
                "client_id": "alice-dev:tab1",
                "field": "title",
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    match next_ws_delta(&mut bob_ws).await {
        LiveDeltaEvent::PresenceUpdate { editors, .. } => {
            assert_eq!(editors.len(), 1);
            assert_eq!(editors[0].user_id, alice);
        }
        other => panic!("expected Bob to see initial PresenceUpdate, got {other:?}"),
    }

    // Move task from Project A to Project B in the repository.
    let mut moved = server.repo.get_task(task_id).await.unwrap().unwrap();
    moved.parent = Some(TaskParent::Project {
        project_id: project_b,
        heading_id: None,
    });
    server.repo.upsert_task(alice, &moved).await.unwrap();

    // 1. Even BEFORE any new heartbeat updates cached scopes, a fresh WS connection for Bob
    //    MUST NOT receive the moved task in `PresenceSnapshot` (live ACL re-check).
    let (mut bob_ws2, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={bob_pat}")))
            .await
            .unwrap();
    assert!(
        timeout(Duration::from_millis(80), bob_ws2.next())
            .await
            .is_err(),
        "Bob must not receive stale PresenceSnapshot for a task moved out of Project A"
    );

    // 2. Alice heartbeats the moved task with a new field ->
    //    Project A (Bob) gets ONLY an empty invalidation `editors: []` (ZERO live editor info!),
    //    while Project B (Carol) gets Alice's live presence.
    alice_ws
        .send(Message::Text(
            serde_json::json!({
                "type": "presence_heartbeat",
                "entity_kind": "task",
                "entity_id": task_id.to_string(),
                "client_id": "alice-dev:tab1",
                "field": "secret_notes",
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    match next_ws_delta(&mut bob_ws).await {
        LiveDeltaEvent::PresenceUpdate {
            entity_id, editors, ..
        } => {
            assert_eq!(entity_id, task_id.to_string());
            assert!(
                editors.is_empty(),
                "old scope must only receive empty invalidation after move, got {editors:?}"
            );
        }
        other => panic!("expected empty invalidation on old scope, got {other:?}"),
    }

    match next_ws_delta(&mut carol_ws).await {
        LiveDeltaEvent::PresenceUpdate {
            entity_id, editors, ..
        } => {
            assert_eq!(entity_id, task_id.to_string());
            assert_eq!(editors.len(), 1);
            assert_eq!(editors[0].user_id, alice);
            assert_eq!(editors[0].field.as_deref(), Some("secret_notes"));
        }
        other => panic!("expected Carol on destination scope to see live presence, got {other:?}"),
    }

    // Bob receives NO subsequent live editor frame after the empty invalidation.
    assert!(
        timeout(Duration::from_millis(60), bob_ws.next())
            .await
            .is_err()
    );

    let _ = alice_ws.close(None).await;
    let _ = bob_ws.close(None).await;
    let _ = bob_ws2.close(None).await;
    let _ = carol_ws.close(None).await;
}

#[tokio::test]
async fn ws_closes_and_clears_presence_when_pat_is_revoked() {
    let server = LiveServer::start(Duration::from_secs(30)).await;
    let (alice, alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (bob, bob_pat) = server.create_user_with_pat("bob", &["sync"]).await;
    let project_id = server.seed_shared_project(alice, bob).await;
    let task_id = server
        .seed_task(
            alice,
            Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }),
            "Auth Revoke Task",
        )
        .await;

    let (mut alice_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={alice_pat}")))
            .await
            .unwrap();
    let (mut bob_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={bob_pat}")))
            .await
            .unwrap();

    // Alice publishes presence while PAT is valid.
    alice_ws
        .send(Message::Text(
            serde_json::json!({
                "type": "presence_heartbeat",
                "entity_kind": "task",
                "entity_id": task_id.to_string(),
                "client_id": "alice-dev:tab1",
                "field": "title",
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    assert!(matches!(
        next_ws_delta(&mut bob_ws).await,
        LiveDeltaEvent::PresenceUpdate { ref editors, .. } if editors.len() == 1
    ));

    // Revoke Alice's PAT while WS is still open.
    let pats = server.repo.list_pats(alice).await.unwrap();
    assert_eq!(pats.len(), 1);
    server
        .repo
        .revoke_pat(pats[0].id, now_timestamp())
        .await
        .unwrap();

    // Alice attempts another WS presence heartbeat -> server closes socket and clears presence!
    alice_ws
        .send(Message::Text(
            serde_json::json!({
                "type": "presence_heartbeat",
                "entity_kind": "task",
                "entity_id": task_id.to_string(),
                "client_id": "alice-dev:tab1",
                "field": "notes",
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    // Bob immediately receives empty editors when Alice's WS closes and guard drops.
    match next_ws_delta(&mut bob_ws).await {
        LiveDeltaEvent::PresenceUpdate { editors, .. } => {
            assert!(editors.is_empty());
        }
        other => panic!("expected empty PresenceUpdate after revoked WS closed, got {other:?}"),
    }

    // Alice's socket receives Close or EOF.
    let closed = timeout(Duration::from_secs(2), async {
        loop {
            match alice_ws.next().await {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return true,
                Some(Ok(_)) => continue,
            }
        }
    })
    .await
    .expect("timed out waiting for revoked WS close");
    assert!(closed);

    let _ = bob_ws.close(None).await;
}

#[tokio::test]
async fn hub_presence_caps_throttling_revisions_post_expiry_clear_and_background_sweeper() {
    use crate::realtime::{
        MAX_PRESENCE_LEASES_PER_USER, MAX_PRESENCE_LEASES_PER_USER_ENTITY, PresenceUpsertOutcome,
    };

    let hub = RealtimeHub::with_presence_ttl(Duration::from_secs(30));
    let alice = UserId::new();
    let bob = UserId::new();
    let project_id = ProjectId::new();
    let pscope = project_scope_key(project_id);
    let task_id = TaskId::new().to_string();

    let mut bob_stream = hub.subscribe_user_scopes(bob, [pscope.clone()]);
    let t0 = Timestamp::from_millis(2_000_000_000);

    // 1. Per-(user, entity) lease cap enforced at MAX_PRESENCE_LEASES_PER_USER_ENTITY (8).
    let mut last_rev = 0u64;
    for idx in 0..MAX_PRESENCE_LEASES_PER_USER_ENTITY {
        let rec = hub.upsert_presence(
            PresenceEntityKind::Task,
            task_id.clone(),
            alice,
            "Alice".to_string(),
            format!("client-{idx}"),
            Some("title".to_string()),
            vec![pscope.clone()],
            None,
            None,
            Timestamp::from_millis(t0.0 + idx as i64),
        );
        assert!(matches!(rec, PresenceUpsertOutcome::Accepted(_)));
        let ev = timeout(Duration::from_secs(1), bob_stream.next_event())
            .await
            .unwrap()
            .unwrap();
        match ev {
            LiveDeltaEvent::PresenceUpdate { revision, .. } => {
                assert!(revision > last_rev, "revisions must strictly increase");
                last_rev = revision;
            }
            other => panic!("expected PresenceUpdate, got {other:?}"),
        }
    }
    // 9th distinct client_id on the same entity is rejected.
    assert_eq!(
        hub.upsert_presence(
            PresenceEntityKind::Task,
            task_id.clone(),
            alice,
            "Alice".to_string(),
            "client-overflow".to_string(),
            None,
            vec![pscope.clone()],
            None,
            None,
            Timestamp::from_millis(t0.0 + 100),
        ),
        PresenceUpsertOutcome::LimitExceeded,
    );

    // 2. Even a CHANGED-field heartbeat within min_heartbeat_interval (250ms) is rate-limited
    //    and emits NO broadcast.
    let changed_fast = hub.upsert_presence(
        PresenceEntityKind::Task,
        task_id.clone(),
        alice,
        "Alice".to_string(),
        "client-0".to_string(),
        Some("notes_flood".to_string()),
        vec![pscope.clone()],
        None,
        None,
        Timestamp::from_millis(t0.0 + 100),
    );
    assert!(matches!(changed_fast, PresenceUpsertOutcome::Throttled(_)));
    assert!(
        timeout(Duration::from_millis(40), bob_stream.next_event())
            .await
            .is_err(),
        "rapid changed-field heartbeat within min interval must be rate-limited"
    );

    // 3. Targeted clear right AFTER expiry still broadcasts empty PresenceUpdate.
    let expired_t = Timestamp::from_millis(t0.0 + 40_000);
    assert!(!hub.clear_presence_entry(
        PresenceEntityKind::Task,
        &task_id,
        alice,
        "client-0",
        None,
        expired_t,
    ));
    match timeout(Duration::from_secs(1), bob_stream.next_event())
        .await
        .unwrap()
        .unwrap()
    {
        LiveDeltaEvent::PresenceUpdate {
            entity_id,
            editors,
            revision,
            ..
        } => {
            assert_eq!(entity_id, task_id);
            assert!(editors.is_empty());
            assert!(revision > last_rev);
        }
        other => panic!("expected expiry broadcast on post-expiry clear, got {other:?}"),
    }

    // 4. Per-user global cap enforced across multiple entities at MAX_PRESENCE_LEASES_PER_USER (64).
    //    Spread timestamps by 20ms per lease (1.28s total) to stay under the 60/sec per-user rate limit.
    for idx in 0..MAX_PRESENCE_LEASES_PER_USER {
        let tid = TaskId::new().to_string();
        let ts = Timestamp::from_millis(expired_t.0 + (idx as i64) * 20);
        assert!(matches!(
            hub.upsert_presence(
                PresenceEntityKind::Task,
                tid,
                alice,
                "Alice".to_string(),
                format!("global-{idx}"),
                None,
                vec![pscope.clone()],
                None,
                None,
                ts,
            ),
            PresenceUpsertOutcome::Accepted(_)
        ));
    }
    let overflow_ts = Timestamp::from_millis(expired_t.0 + 3_000);
    assert_eq!(
        hub.upsert_presence(
            PresenceEntityKind::Task,
            TaskId::new().to_string(),
            alice,
            "Alice".to_string(),
            "global-overflow".to_string(),
            None,
            vec![pscope.clone()],
            None,
            Some(999),
            overflow_ts,
        ),
        PresenceUpsertOutcome::LimitExceeded,
    );
    // Over-cap rejection must NOT allocate a `client_seq` tombstone.
    assert_eq!(hub.client_seq_tombstone_count(), 0);

    // 5. Hub-owned background sweeper clears expired HTTP-only leases even with ZERO streams connected.
    let sweep_hub = RealtimeHub::with_presence_ttl(Duration::from_millis(80));
    assert!(matches!(
        sweep_hub.upsert_presence(
            PresenceEntityKind::Project,
            project_id.to_string(),
            alice,
            "Alice".to_string(),
            "http-only:tab1".to_string(),
            None,
            vec![pscope],
            None,
            None,
            now_timestamp(),
        ),
        PresenceUpsertOutcome::Accepted(_)
    ));
    assert_eq!(sweep_hub.active_presence_count(), 1);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        sweep_hub.active_presence_count(),
        0,
        "hub-owned sweeper must prune expired leases even with zero active streams"
    );
}

#[tokio::test]
async fn live_delivery_acl_blocks_post_move_disconnect_leak_and_move_op_invalidates_presence() {
    let server = LiveServer::start(Duration::from_secs(30)).await;
    let (alice, alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (bob, bob_pat) = server.create_user_with_pat("bob", &["sync"]).await;
    let (carol, carol_pat) = server.create_user_with_pat("carol", &["sync"]).await;

    // Project A shared with Bob + Carol; Project B shared ONLY with Carol.
    let project_a = server.seed_shared_project(alice, bob).await;
    server
        .grant_project_role(alice, project_a, carol, ShareRole::Editor)
        .await;
    let project_b = server.seed_shared_project(alice, carol).await;

    let task_id = server
        .seed_task(
            alice,
            Some(TaskParent::Project {
                project_id: project_a,
                heading_id: None,
            }),
            "Disconnect Leak Test Task",
        )
        .await;

    let (mut alice_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={alice_pat}")))
            .await
            .unwrap();
    let (mut carol_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={carol_pat}")))
            .await
            .unwrap();
    let (mut bob_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={bob_pat}")))
            .await
            .unwrap();

    // Both Alice and Carol edit the task while it lives in Project A.
    alice_ws
        .send(Message::Text(
            serde_json::json!({
                "type": "presence_heartbeat",
                "entity_kind": "task",
                "entity_id": task_id.to_string(),
                "client_id": "alice:t1",
                "field": "title",
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    assert!(matches!(
        next_ws_delta(&mut bob_ws).await,
        LiveDeltaEvent::PresenceUpdate { ref editors, .. } if editors.len() == 1
    ));

    carol_ws
        .send(Message::Text(
            serde_json::json!({
                "type": "presence_heartbeat",
                "entity_kind": "task",
                "entity_id": task_id.to_string(),
                "client_id": "carol:t1",
                "field": "secret_notes",
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    assert!(matches!(
        next_ws_delta(&mut bob_ws).await,
        LiveDeltaEvent::PresenceUpdate { ref editors, .. } if editors.len() == 2
    ));

    // Move task to Project B directly in repo (simulating move BEFORE any new heartbeat or move op).
    let mut moved = server.repo.get_task(task_id).await.unwrap().unwrap();
    moved.parent = Some(TaskParent::Project {
        project_id: project_b,
        heading_id: None,
    });
    server.repo.upsert_task(alice, &moved).await.unwrap();

    // Now Alice disconnects! The hub broadcasts remaining editor (Carol) to cached scope Project A,
    // BUT live delivery ACL filtering in `routes.rs` MUST rewrite Bob's frame to `editors: []`
    // so Carol's identity/field is NEVER leaked to Bob!
    drop(alice_ws);
    match next_ws_delta(&mut bob_ws).await {
        LiveDeltaEvent::PresenceUpdate {
            entity_id, editors, ..
        } => {
            assert_eq!(entity_id, task_id.to_string());
            assert!(
                editors.is_empty(),
                "live delivery ACL check must strip remaining editors after move, got {editors:?}"
            );
        }
        other => panic!("expected sanitized empty PresenceUpdate for Bob, got {other:?}"),
    }

    // Also verify publishing a `MoveTask` op via hub immediately invalidates cached presence.
    let move_op = make_envelope(
        alice,
        now_timestamp().0,
        1,
        DomainAction::MoveTask {
            task_id,
            parent: Some(TaskParent::Project {
                project_id: project_b,
                heading_id: None,
            }),
            processing: ProcessingState::Processed,
        },
    );
    server.state.realtime.publish_to_scopes(
        &[project_scope_key(project_a), project_scope_key(project_b)],
        LiveDeltaEvent::OpsAvailable {
            latest_seq: 1,
            ops: vec![ServerOpRecord {
                server_seq: 1,
                received_at_ms: now_timestamp(),
                envelope: move_op,
            }],
        },
    );
    assert!(
        server
            .state
            .realtime
            .active_presence_for_entity(
                PresenceEntityKind::Task,
                &task_id.to_string(),
                now_timestamp()
            )
            .is_empty(),
        "publishing MoveTask op must invalidate cached presence immediately"
    );

    let _ = carol_ws.close(None).await;
    let _ = bob_ws.close(None).await;
}

#[tokio::test]
async fn presence_channel_isolation_prevents_durable_sync_resync_required() {
    // Tiny capacity=2 ring buffer so presence flood immediately overflows presence ring.
    let hub = RealtimeHub::new(RealtimeConfig {
        channel_capacity: 2,
        heartbeat_interval: Duration::from_secs(30),
        presence_ttl: Duration::from_secs(30),
        presence_min_heartbeat_interval: Duration::ZERO,
        presence_user_rate_limit_per_sec: 0,
    });
    let alice = UserId::new();
    let bob = UserId::new();
    let project_id = ProjectId::new();
    let pscope = project_scope_key(project_id);

    let mut bob_stream = hub.subscribe_user_scopes(bob, [pscope.clone()]);

    // Publish 1 durable sync op on `pscope`.
    let durable_op = make_envelope(
        alice,
        1_764_201_600_000,
        1,
        DomainAction::CompleteTask {
            task_id: TaskId::new(),
            completed_by: alice,
        },
    );
    hub.publish(
        &pscope,
        LiveDeltaEvent::OpsAvailable {
            latest_seq: 42,
            ops: vec![ServerOpRecord {
                server_seq: 42,
                received_at_ms: now_timestamp(),
                envelope: durable_op,
            }],
        },
    );

    // Flood 20 presence updates on the exact same scope (10x ring buffer capacity!).
    let t0 = Timestamp::from_millis(1_764_201_600_000);
    for idx in 0..20u64 {
        hub.upsert_presence(
            PresenceEntityKind::Task,
            TaskId::new().to_string(),
            alice,
            "Alice".to_string(),
            format!("flood-{idx}"),
            None,
            vec![pscope.clone()],
            None,
            None,
            Timestamp::from_millis(t0.0 + idx as i64),
        );
    }

    // Durable sync op arrives intact first (prioritized, zero ResyncRequired!).
    let first = timeout(Duration::from_secs(1), bob_stream.next_event())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(first, LiveDeltaEvent::OpsAvailable { latest_seq: 42, .. }),
        "durable sync op must never be dropped by presence flood, got {first:?}"
    );

    // Subsequent presence events arrive without EVER emitting ResyncRequired!
    let next = timeout(Duration::from_secs(1), bob_stream.next_event())
        .await
        .unwrap()
        .unwrap();
    assert!(
        matches!(next, LiveDeltaEvent::PresenceUpdate { .. }),
        "presence ring lag must not emit ResyncRequired, got {next:?}"
    );
}

#[tokio::test]
async fn snapshot_revision_drops_stale_pre_snapshot_updates_when_empty_snapshot_omitted() {
    let server = LiveServer::start(Duration::from_secs(30)).await;
    let (alice, alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (bob, bob_pat) = server.create_user_with_pat("bob", &["sync"]).await;
    let project_id = server.seed_shared_project(alice, bob).await;
    let task_id = server
        .seed_task(
            alice,
            Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }),
            "Snapshot Rev Floor Task",
        )
        .await;

    // Advance hub presence revision by creating & clearing a lease so hub revision >= 2
    // while active presence is now empty.
    let now = now_timestamp();
    server.state.realtime.upsert_presence(
        PresenceEntityKind::Task,
        task_id.to_string(),
        alice,
        "alice".to_string(),
        "alice:pre".to_string(),
        None,
        vec![project_scope_key(project_id)],
        None,
        Some(1),
        now,
    );
    server.state.realtime.clear_presence_entry(
        PresenceEntityKind::Task,
        &task_id.to_string(),
        alice,
        "alice:pre",
        Some(2),
        now,
    );

    // Bob connects when presence is empty (server omits PresenceSnapshot, but captures snapshot_rev >= 2).
    let (mut bob_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={bob_pat}")))
            .await
            .unwrap();

    // Inject a delayed pre-snapshot PresenceUpdate with revision=1 (<= snapshot_rev).
    server.state.realtime.publish(
        &project_scope_key(project_id),
        LiveDeltaEvent::PresenceUpdate {
            entity_kind: PresenceEntityKind::Task,
            entity_id: task_id.to_string(),
            editors: vec![crate::realtime::EditingPresenceRecord {
                entity_kind: PresenceEntityKind::Task,
                entity_id: task_id.to_string(),
                user_id: alice,
                display_name: "alice".to_string(),
                client_id: "alice:stale".to_string(),
                field: None,
                expires_at_ms: Timestamp::from_millis(now.0 + 30_000),
            }],
            revision: 1,
            server_time_ms: now,
        },
    );

    // Stale pre-snapshot frame MUST be dropped even though empty snapshot was omitted!
    assert!(
        timeout(Duration::from_millis(80), bob_ws.next())
            .await
            .is_err(),
        "stale pre-snapshot PresenceUpdate must be dropped when revision <= snapshot_rev"
    );

    // Newer presence mutation (revision > snapshot_rev) flows through normally.
    let resp = server
        .client
        .post(server.http_url("/api/v1/realtime/presence"))
        .bearer_auth(&alice_pat)
        .json(&serde_json::json!({
            "action": "heartbeat",
            "entity_kind": "task",
            "entity_id": task_id.to_string(),
            "client_id": "alice:fresh",
            "client_seq": 10,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), reqwest::StatusCode::NO_CONTENT);
    match next_ws_delta(&mut bob_ws).await {
        LiveDeltaEvent::PresenceUpdate { editors, .. } => {
            assert_eq!(editors.len(), 1);
            assert_eq!(editors[0].client_id, "alice:fresh");
        }
        other => panic!("expected post-snapshot PresenceUpdate, got {other:?}"),
    }

    let _ = bob_ws.close(None).await;
}

#[tokio::test]
async fn server_client_seq_orders_ws_and_http_presence_mutations() {
    let server = LiveServer::start(Duration::from_secs(30)).await;
    let (alice, alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (bob, _bob_pat) = server.create_user_with_pat("bob", &["sync"]).await;
    let project_id = server.seed_shared_project(alice, bob).await;
    let task_id = server
        .seed_task(
            alice,
            Some(TaskParent::Project {
                project_id,
                heading_id: None,
            }),
            "Client Seq Ordering Task",
        )
        .await;

    let (mut alice_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={alice_pat}")))
            .await
            .unwrap();

    // 1. Newer HTTP fallback heartbeat arrives with client_seq=2.
    let hb_resp = server
        .client
        .post(server.http_url("/api/v1/realtime/presence"))
        .bearer_auth(&alice_pat)
        .json(&serde_json::json!({
            "action": "heartbeat",
            "entity_kind": "task",
            "entity_id": task_id.to_string(),
            "client_id": "alice-dual:tab1",
            "field": "notes",
            "client_seq": 2,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(hb_resp.status(), reqwest::StatusCode::NO_CONTENT);
    // Drain the PresenceUpdate broadcast from step 1 on Alice's WS.
    assert!(matches!(
        next_ws_delta(&mut alice_ws).await,
        LiveDeltaEvent::PresenceUpdate { ref editors, .. } if editors.len() == 1
    ));

    // 2. Older WS clear with client_seq=1 arrives late -> MUST NOT delete newer HTTP lease!
    alice_ws
        .send(Message::Text(
            serde_json::json!({
                "type": "presence_clear",
                "entity_kind": "task",
                "entity_id": task_id.to_string(),
                "client_id": "alice-dual:tab1",
                "client_seq": 1,
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
    alice_ws
        .send(Message::Text("ping".to_string().into()))
        .await
        .unwrap();
    assert!(matches!(
        next_ws_delta(&mut alice_ws).await,
        LiveDeltaEvent::Heartbeat { .. }
    ));

    let active = server.state.realtime.active_presence_for_entity(
        PresenceEntityKind::Task,
        &task_id.to_string(),
        now_timestamp(),
    );
    assert_eq!(
        active.len(),
        1,
        "stale WS clear (client_seq=1) must not delete newer HTTP lease (client_seq=2)"
    );

    // 3. Newer HTTP clear with client_seq=3 clears the lease.
    let clear_resp = server
        .client
        .post(server.http_url("/api/v1/realtime/presence"))
        .bearer_auth(&alice_pat)
        .json(&serde_json::json!({
            "action": "clear",
            "entity_kind": "task",
            "entity_id": task_id.to_string(),
            "client_id": "alice-dual:tab1",
            "client_seq": 3,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(clear_resp.status(), reqwest::StatusCode::NO_CONTENT);
    assert!(
        server
            .state
            .realtime
            .active_presence_for_entity(
                PresenceEntityKind::Task,
                &task_id.to_string(),
                now_timestamp()
            )
            .is_empty()
    );

    // 4. Stale HTTP heartbeat with client_seq=2 arrives late -> MUST NOT resurrect cleared lease!
    let stale_hb = server
        .client
        .post(server.http_url("/api/v1/realtime/presence"))
        .bearer_auth(&alice_pat)
        .json(&serde_json::json!({
            "action": "heartbeat",
            "entity_kind": "task",
            "entity_id": task_id.to_string(),
            "client_id": "alice-dual:tab1",
            "client_seq": 2,
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(stale_hb.status(), reqwest::StatusCode::NO_CONTENT);
    assert!(
        server
            .state
            .realtime
            .active_presence_for_entity(
                PresenceEntityKind::Task,
                &task_id.to_string(),
                now_timestamp()
            )
            .is_empty(),
        "stale HTTP heartbeat (client_seq=2) must not resurrect lease cleared at client_seq=3"
    );

    let _ = alice_ws.close(None).await;
}

#[tokio::test]
async fn bounded_client_seq_tombstones_sweeper_start_epoch_handoff_wildcard_seq_and_user_rate_limit()
 {
    use crate::realtime::{MAX_PRESENCE_CLIENT_SEQ_PER_USER, PresenceUpsertOutcome};

    let alice = UserId::new();
    let project_id = ProjectId::new();
    let pscope = project_scope_key(project_id);

    // 1. Clear-only traffic starts the sweeper and bounds `client_seq` tombstones per user.
    let clear_hub = RealtimeHub::new(RealtimeConfig {
        presence_ttl: Duration::from_secs(30),
        presence_user_rate_limit_per_sec: 0, // unlimited for tombstone cap stress test
        ..RealtimeConfig::default()
    });
    assert!(!clear_hub.is_presence_sweeper_running());
    let t0 = now_timestamp();
    for idx in 0..(MAX_PRESENCE_CLIENT_SEQ_PER_USER + 40) {
        let tid = TaskId::new().to_string();
        clear_hub.clear_presence_entry(
            PresenceEntityKind::Task,
            &tid,
            alice,
            &format!("c-{idx}"),
            Some(1),
            Timestamp::from_millis(t0.0 + idx as i64),
        );
    }
    assert!(
        clear_hub.is_presence_sweeper_running(),
        "clear-only tombstone insertion must start the expiry sweeper"
    );
    assert_eq!(
        clear_hub.client_seq_tombstone_count(),
        MAX_PRESENCE_CLIENT_SEQ_PER_USER,
        "client_seq tombstones per user must stay strictly bounded"
    );

    // 2. Move-epoch race guard: `invalidate_entity_presence` bumps epoch so a stale
    //    pre-move authorization returns `StaleEpoch` instead of recreating the lease.
    let epoch_hub = RealtimeHub::with_presence_ttl(Duration::from_secs(30));
    let task_id = TaskId::new().to_string();
    let epoch_before_move = epoch_hub.invalidation_epoch();
    epoch_hub.invalidate_entity_presence(PresenceEntityKind::Task, &task_id, t0);
    assert!(epoch_hub.invalidation_epoch() > epoch_before_move);
    assert_eq!(
        epoch_hub.upsert_presence_with_epoch(
            PresenceEntityKind::Task,
            task_id.clone(),
            alice,
            "Alice".to_string(),
            "alice:tab1".to_string(),
            None,
            vec![pscope.clone()],
            None,
            Some(1),
            Some(epoch_before_move),
            t0,
        ),
        PresenceUpsertOutcome::StaleEpoch,
    );
    assert_eq!(epoch_hub.active_presence_count(), 0);

    // 3. Throttled transport handoff updates `connection_id` so old connection disconnect
    //    does NOT delete the lease now owned by the new connection.
    let handoff_hub = RealtimeHub::with_presence_ttl(Duration::from_secs(30));
    let h_task = TaskId::new().to_string();
    assert!(matches!(
        handoff_hub.upsert_presence(
            PresenceEntityKind::Task,
            h_task.clone(),
            alice,
            "Alice".to_string(),
            "alice:tab1".to_string(),
            Some("title".to_string()),
            vec![pscope.clone()],
            Some(101),
            Some(1),
            t0,
        ),
        PresenceUpsertOutcome::Accepted(_)
    ));
    // Reconnect handoff to conn 202 within throttle window (50ms later).
    assert!(matches!(
        handoff_hub.upsert_presence(
            PresenceEntityKind::Task,
            h_task.clone(),
            alice,
            "Alice".to_string(),
            "alice:tab1".to_string(),
            Some("title".to_string()),
            vec![pscope.clone()],
            Some(202),
            Some(2),
            Timestamp::from_millis(t0.0 + 50),
        ),
        PresenceUpsertOutcome::Throttled(_)
    ));
    // Old conn 101 disconnects -> lease MUST survive because conn 202 now owns it!
    assert_eq!(
        handoff_hub.clear_connection_presence(101, Timestamp::from_millis(t0.0 + 60)),
        0
    );
    assert_eq!(handoff_hub.active_presence_count(), 1);
    // New conn 202 disconnects -> lease clears!
    assert_eq!(
        handoff_hub.clear_connection_presence(202, Timestamp::from_millis(t0.0 + 70)),
        1
    );
    assert_eq!(handoff_hub.active_presence_count(), 0);

    // 4. Wildcard WS clear respects `client_seq` and does NOT delete a newer HTTP lease.
    let wc_hub = RealtimeHub::with_presence_ttl(Duration::from_secs(30));
    let wc_task = TaskId::new().to_string();
    assert!(matches!(
        wc_hub.upsert_presence(
            PresenceEntityKind::Task,
            wc_task.clone(),
            alice,
            "Alice".to_string(),
            "alice:dual".to_string(),
            None,
            vec![pscope.clone()],
            None,
            Some(5),
            t0,
        ),
        PresenceUpsertOutcome::Accepted(_)
    ));
    // Delayed wildcard clear with client_seq=4 must skip the newer lease (client_seq=5).
    assert_eq!(
        wc_hub.clear_connection_and_client_presence(
            999,
            alice,
            Some("alice:dual"),
            Some(4),
            Timestamp::from_millis(t0.0 + 10),
        ),
        0
    );
    assert_eq!(wc_hub.active_presence_count(), 1);
    // Newer wildcard clear with client_seq=6 clears it cleanly.
    assert_eq!(
        wc_hub.clear_connection_and_client_presence(
            999,
            alice,
            Some("alice:dual"),
            Some(6),
            Timestamp::from_millis(t0.0 + 20),
        ),
        1
    );
    assert_eq!(wc_hub.active_presence_count(), 0);

    // 5. Per-user mutation rate limit caps churn (new leases + clears) per 1s window.
    let rl_hub = RealtimeHub::new(RealtimeConfig {
        presence_ttl: Duration::from_secs(30),
        presence_user_rate_limit_per_sec: 3,
        ..RealtimeConfig::default()
    });
    for idx in 0..3 {
        assert!(matches!(
            rl_hub.upsert_presence(
                PresenceEntityKind::Task,
                TaskId::new().to_string(),
                alice,
                "Alice".to_string(),
                format!("rl-{idx}"),
                None,
                vec![pscope.clone()],
                None,
                None,
                t0,
            ),
            PresenceUpsertOutcome::Accepted(_)
        ));
    }
    assert!(rl_hub.is_user_presence_rate_limited(alice, t0));
    assert_eq!(
        rl_hub.upsert_presence(
            PresenceEntityKind::Task,
            TaskId::new().to_string(),
            alice,
            "Alice".to_string(),
            "rl-4".to_string(),
            None,
            vec![pscope.clone()],
            None,
            None,
            t0,
        ),
        PresenceUpsertOutcome::RateLimited,
    );
    // Next 1-second window resets cleanly.
    let next_sec = Timestamp::from_millis(t0.0 + 1_001);
    assert!(!rl_hub.is_user_presence_rate_limited(alice, next_sec));
    assert!(matches!(
        rl_hub.upsert_presence(
            PresenceEntityKind::Task,
            TaskId::new().to_string(),
            alice,
            "Alice".to_string(),
            "rl-next".to_string(),
            None,
            vec![pscope],
            None,
            None,
            next_sec,
        ),
        PresenceUpsertOutcome::Accepted(_)
    ));
}

#[tokio::test]
async fn shown_entities_suppresses_unseen_empty_and_acl_denied_presence_updates() {
    let server = LiveServer::start(Duration::from_secs(30)).await;
    let (alice, _alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (bob, bob_pat) = server.create_user_with_pat("bob", &["sync"]).await;

    let project_a = server.seed_shared_project(alice, bob).await;
    // Private task owned by Alice (Bob has NO read access and NEVER saw it on his WS).
    let secret_task = server.seed_task(alice, None, "Alice Secret Task").await;

    let (mut bob_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={bob_pat}")))
            .await
            .unwrap();

    let now = now_timestamp();
    // 1. Broadcast an ACL-denied non-empty update on Bob's scope for an entity Bob never saw ->
    //    MUST be dropped silently (neither live editors nor empty UUID disclosure!).
    server.state.realtime.publish(
        &project_scope_key(project_a),
        LiveDeltaEvent::PresenceUpdate {
            entity_kind: PresenceEntityKind::Task,
            entity_id: secret_task.to_string(),
            editors: vec![crate::realtime::EditingPresenceRecord {
                entity_kind: PresenceEntityKind::Task,
                entity_id: secret_task.to_string(),
                user_id: alice,
                display_name: "alice".to_string(),
                client_id: "alice:t1".to_string(),
                field: Some("secret".to_string()),
                expires_at_ms: Timestamp::from_millis(now.0 + 30_000),
            }],
            revision: 100,
            server_time_ms: now,
        },
    );

    // 2. Broadcast an empty clear update for another unseen entity -> MUST also be dropped silently!
    server.state.realtime.publish(
        &project_scope_key(project_a),
        LiveDeltaEvent::PresenceUpdate {
            entity_kind: PresenceEntityKind::Task,
            entity_id: TaskId::new().to_string(),
            editors: Vec::new(),
            revision: 101,
            server_time_ms: now,
        },
    );

    assert!(
        timeout(Duration::from_millis(80), bob_ws.next())
            .await
            .is_err(),
        "unseen empty and ACL-denied PresenceUpdate frames must be dropped silently"
    );

    // 3. Out-of-order stale empty clear (`rev=200`) after a newer visible update (`rev=201`)
    //    MUST be dropped BEFORE erasing visibility, so the later real clear (`rev=202`) delivers!
    let visible_task = server
        .seed_task(
            alice,
            Some(TaskParent::Project {
                project_id: project_a,
                heading_id: None,
            }),
            "Visible Task",
        )
        .await;
    server.state.realtime.publish(
        &project_scope_key(project_a),
        LiveDeltaEvent::PresenceUpdate {
            entity_kind: PresenceEntityKind::Task,
            entity_id: visible_task.to_string(),
            editors: vec![crate::realtime::EditingPresenceRecord {
                entity_kind: PresenceEntityKind::Task,
                entity_id: visible_task.to_string(),
                user_id: alice,
                display_name: "alice".to_string(),
                client_id: "alice:t1".to_string(),
                field: None,
                expires_at_ms: Timestamp::from_millis(now.0 + 30_000),
            }],
            revision: 201,
            server_time_ms: now,
        },
    );
    assert!(matches!(
        next_ws_delta(&mut bob_ws).await,
        LiveDeltaEvent::PresenceUpdate {
            revision: 201,
            ref editors,
            ..
        } if editors.len() == 1
    ));

    // Stale clear rev=200 arrives late -> dropped without erasing visibility!
    server.state.realtime.publish(
        &project_scope_key(project_a),
        LiveDeltaEvent::PresenceUpdate {
            entity_kind: PresenceEntityKind::Task,
            entity_id: visible_task.to_string(),
            editors: Vec::new(),
            revision: 200,
            server_time_ms: now,
        },
    );
    // Real clear rev=202 arrives -> MUST be forwarded!
    server.state.realtime.publish(
        &project_scope_key(project_a),
        LiveDeltaEvent::PresenceUpdate {
            entity_kind: PresenceEntityKind::Task,
            entity_id: visible_task.to_string(),
            editors: Vec::new(),
            revision: 202,
            server_time_ms: now,
        },
    );
    assert!(matches!(
        next_ws_delta(&mut bob_ws).await,
        LiveDeltaEvent::PresenceUpdate {
            revision: 202,
            ref editors,
            ..
        } if editors.is_empty()
    ));

    let _ = bob_ws.close(None).await;
}

#[tokio::test]
async fn ws_connected_before_project_and_task_creation_receives_live_presence_without_reconnect() {
    let server = LiveServer::start(Duration::from_secs(30)).await;
    let (alice, alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (bob, bob_pat) = server.create_user_with_pat("bob", &["sync"]).await;

    // Connect Alice (device 1 + device 2) and Bob BEFORE any project or task exists.
    let (mut alice_ws1, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={alice_pat}")))
            .await
            .unwrap();
    let (mut alice_ws2, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={alice_pat}")))
            .await
            .unwrap();
    let (mut bob_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={bob_pat}")))
            .await
            .unwrap();

    // Create a new shared project and a new task inside it AFTER the WS sessions connected.
    let new_project = server.seed_shared_project(alice, bob).await;
    let new_task = server
        .seed_task(
            alice,
            Some(TaskParent::Project {
                project_id: new_project,
                heading_id: None,
            }),
            "Brand New Task",
        )
        .await;

    // 1. Alice edits the brand-new project -> both Alice device 2 and Bob receive PresenceUpdate
    //    immediately without reconnecting.
    alice_ws1
        .send(Message::Text(
            serde_json::json!({
                "type": "presence_heartbeat",
                "entity_kind": "project",
                "entity_id": new_project.to_string(),
                "client_id": "alice:dev1",
                "field": "notes",
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    for ws in [&mut alice_ws2, &mut bob_ws] {
        match next_ws_delta(ws).await {
            LiveDeltaEvent::PresenceUpdate {
                entity_kind,
                entity_id,
                editors,
                ..
            } => {
                assert_eq!(entity_kind, PresenceEntityKind::Project);
                assert_eq!(entity_id, new_project.to_string());
                assert_eq!(editors.len(), 1);
                assert_eq!(editors[0].user_id, alice);
                assert_eq!(editors[0].client_id, "alice:dev1");
            }
            other => panic!("expected PresenceUpdate for newly created project, got {other:?}"),
        }
    }

    // Clear project presence -> both receive empty editors.
    alice_ws1
        .send(Message::Text(
            serde_json::json!({
                "type": "presence_clear",
                "entity_kind": "project",
                "entity_id": new_project.to_string(),
                "client_id": "alice:dev1",
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    for ws in [&mut alice_ws2, &mut bob_ws] {
        assert!(matches!(
            next_ws_delta(ws).await,
            LiveDeltaEvent::PresenceUpdate {
                entity_kind: PresenceEntityKind::Project,
                ref entity_id,
                ref editors,
                ..
            } if entity_id == &new_project.to_string() && editors.is_empty()
        ));
    }

    // 2. Alice edits the brand-new task inside the new project -> both receive PresenceUpdate,
    //    and Alice disconnecting clears it cleanly for both.
    alice_ws1
        .send(Message::Text(
            serde_json::json!({
                "type": "presence_heartbeat",
                "entity_kind": "task",
                "entity_id": new_task.to_string(),
                "client_id": "alice:dev1",
                "field": "title",
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

    for ws in [&mut alice_ws2, &mut bob_ws] {
        match next_ws_delta(ws).await {
            LiveDeltaEvent::PresenceUpdate {
                entity_kind,
                entity_id,
                editors,
                ..
            } => {
                assert_eq!(entity_kind, PresenceEntityKind::Task);
                assert_eq!(entity_id, new_task.to_string());
                assert_eq!(editors.len(), 1);
                assert_eq!(editors[0].user_id, alice);
            }
            other => panic!("expected PresenceUpdate for newly created task, got {other:?}"),
        }
    }

    let _ = alice_ws1.close(None).await;
    drop(alice_ws1);

    for ws in [&mut alice_ws2, &mut bob_ws] {
        assert!(matches!(
            next_ws_delta(ws).await,
            LiveDeltaEvent::PresenceUpdate {
                entity_kind: PresenceEntityKind::Task,
                ref entity_id,
                ref editors,
                ..
            } if entity_id == &new_task.to_string() && editors.is_empty()
        ));
    }

    let _ = alice_ws2.close(None).await;
    let _ = bob_ws.close(None).await;
}

#[tokio::test]
async fn revoked_pat_on_open_ws_and_sse_blocks_outgoing_presence_and_closes_streams() {
    let server = LiveServer::start(Duration::from_secs(30)).await;
    let (alice, alice_pat) = server.create_user_with_pat("alice", &["sync"]).await;
    let (bob, bob_pat) = server.create_user_with_pat("bob", &["sync"]).await;
    let project_id = server.seed_shared_project(alice, bob).await;

    // Open both a WS and an SSE stream for Bob while his PAT is valid.
    let (mut bob_ws, _) =
        connect_async(server.ws_url(&format!("/api/v1/realtime/ws?token={bob_pat}")))
            .await
            .unwrap();
    let bob_sse_resp = server
        .client
        .get(server.http_url(&format!("/api/v1/realtime/sse?token={bob_pat}")))
        .send()
        .await
        .unwrap();
    assert_eq!(bob_sse_resp.status(), reqwest::StatusCode::OK);
    let mut bob_sse = bob_sse_resp.bytes_stream();

    // Revoke Bob's PAT while both streams remain open.
    let pats = server.repo.list_pats(bob).await.unwrap();
    assert_eq!(pats.len(), 1);
    assert!(
        server
            .repo
            .revoke_pat(pats[0].id, now_timestamp())
            .await
            .unwrap()
    );

    // Alice publishes presence on the shared project -> Bob's revoked WS and SSE MUST NOT
    // receive any PresenceUpdate and MUST close cleanly!
    let hb_resp = server
        .client
        .post(server.http_url("/api/v1/realtime/presence"))
        .bearer_auth(&alice_pat)
        .json(&serde_json::json!({
            "action": "heartbeat",
            "entity_kind": "project",
            "entity_id": project_id.to_string(),
            "client_id": "alice:tab1",
            "field": "notes",
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(hb_resp.status(), reqwest::StatusCode::NO_CONTENT);

    // WS must close without delivering any PresenceUpdate text frame.
    let ws_next = timeout(Duration::from_secs(2), bob_ws.next())
        .await
        .expect("revoked WS should close promptly");
    match ws_next {
        None | Some(Ok(Message::Close(_))) | Some(Err(_)) => {}
        Some(Ok(other)) => {
            panic!("revoked WS must close without delivering presence, got {other:?}")
        }
    }

    // SSE stream must reach EOF without emitting any presence_update data line.
    let mut sse_body = String::new();
    while let Ok(Some(chunk)) = timeout(Duration::from_secs(2), bob_sse.next()).await {
        let bytes = chunk.unwrap();
        sse_body.push_str(&String::from_utf8_lossy(&bytes));
    }
    assert!(
        !sse_body.contains("presence_update"),
        "revoked SSE must not deliver PresenceUpdate, got: {sse_body}"
    );
}
