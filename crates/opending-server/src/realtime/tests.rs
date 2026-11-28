//! Unit and real-TCP integration tests for `RealtimeHub`, WebSocket (`/api/v1/realtime/ws`),
//! SSE (`/api/v1/realtime/sse`), `ScopeRevoked` live delivery, heartbeat, and zero
//! `UserTaskPlan` cross-user leakage.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use opending_core::wire::{OpEnvelope, PROTOCOL_VERSION, ServerOpRecord};
use opending_core::{
    ActorId, ActorType, CalendarDate, DomainAction, FieldPatch, LifecycleState, OpId, OrderContext,
    OrderKey, PlanningBucket, ProcessingState, Project, ProjectId, ShareGrant, ShareRole,
    ShareScope, TaskId, TaskParent, Timestamp, UserId,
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
use crate::realtime::{LiveDeltaEvent, RealtimeHub};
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
        let sqlite = SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .expect("in-memory sqlite");
        let repo: Arc<dyn Repository> = Arc::new(sqlite);
        let config = ServerConfig::with_database_url("sqlite::memory:").unwrap();
        let auth_config = AuthConfig::from_server_config(&config);
        let hub = RealtimeHub::with_heartbeat_interval(heartbeat_interval);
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
