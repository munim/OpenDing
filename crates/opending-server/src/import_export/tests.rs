//! Integration tests for `/api/v1/import/preview`, `/api/v1/import/commit`,
//! `/api/v1/export/json`, `/api/v1/export/markdown`, scope guards, atomic
//! rejection on malformed payloads, and live WebSocket sync propagation.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{Method, Request, StatusCode};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use opending_core::UserId;
use opending_core::import_export::{
    ImportFormat, ImportMode, PORTABLE_BACKUP_FORMAT, PORTABLE_BACKUP_SCHEMA_VERSION,
    PortableBackupV1,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;
use uuid::Uuid;

use crate::app::{AppState, build_app};
use crate::auth::AuthConfig;
use crate::auth::crypto::{generate_pat, now_timestamp};
use crate::config::ServerConfig;
use crate::db::{PersonalAccessToken, Repository, SqliteRepository, User, UserRole};
use crate::import_export::{ImportCommitResponse, ImportPreviewResponse};
use crate::realtime::{LiveDeltaEvent, RealtimeHub};
use crate::sync::SyncSnapshotResponse;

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
        let config = ServerConfig::with_database_url("sqlite::memory:").unwrap();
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
        let generated = generate_pat();
        let pat = PersonalAccessToken {
            id: Uuid::now_v7(),
            user_id: uid,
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
        (uid, generated.plaintext)
    }

    async fn send_raw(
        &self,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (StatusCode, String, axum::http::HeaderMap) {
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
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        (status, text, headers)
    }
}

#[tokio::test]
async fn preview_returns_counts_without_mutating_state() {
    let h = TestHarness::new().await;
    let (_uid, token) = h
        .create_user_with_pat("alice", &["read", "write_tasks", "sync"])
        .await;

    let md = "# Work\n\n## Q4 Launch\n\n### Checklist\n\n- [ ] Ship importers #m4\n  - [ ] Preview\n  - [x] Export\n";
    let (status, body, _) = h
        .send_raw(
            Method::POST,
            "/api/v1/import/preview",
            Some(&token),
            Some(json!({
                "format": "markdown",
                "mode": "merge",
                "content": md
            })),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "body: {body}");

    let preview: ImportPreviewResponse = serde_json::from_str(&body).unwrap();
    assert_eq!(preview.format, ImportFormat::Markdown);
    assert_eq!(preview.mode, ImportMode::Merge);
    assert_eq!(preview.preview.areas, 1);
    assert_eq!(preview.preview.projects, 1);
    assert_eq!(preview.preview.headings, 1);
    assert_eq!(preview.preview.tasks, 1);
    assert_eq!(preview.preview.checklist_items, 2);
    assert_eq!(preview.preview.tags, 1);

    // Verify ZERO state was mutated by preview.
    let (snap_status, snap_body, _) = h
        .send_raw(Method::GET, "/api/v1/sync/snapshot", Some(&token), None)
        .await;
    assert_eq!(snap_status, StatusCode::OK);
    let snap: SyncSnapshotResponse = serde_json::from_str(&snap_body).unwrap();
    assert!(snap.entities.areas.is_empty());
    assert!(snap.entities.projects.is_empty());
    assert!(snap.entities.tasks.is_empty());
    assert_eq!(snap.latest_seq, 0);
}

#[tokio::test]
async fn commit_atomically_rejects_malformed_input_without_partial_writes() {
    let h = TestHarness::new().await;
    let (_uid, token) = h
        .create_user_with_pat("bob", &["read", "write_tasks", "sync"])
        .await;

    // 1. Malformed JSON backup (wrong format tag + dangling reference).
    let (status, body, _) = h
        .send_raw(
            Method::POST,
            "/api/v1/import/commit",
            Some(&token),
            Some(json!({
                "format": "opending_json",
                "mode": "merge",
                "content": "{\"format\":\"wrong-format\",\"schema_version\":1,\"exported_at\":0}"
            })),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST, "body: {body}");

    // 2. Malformed CSV (missing required headers).
    let (csv_status, _, _) = h
        .send_raw(
            Method::POST,
            "/api/v1/import/commit",
            Some(&token),
            Some(json!({
                "format": "todoist_csv",
                "mode": "merge",
                "content": "COL_A,COL_B\nfoo,bar\n"
            })),
        )
        .await;
    assert_eq!(csv_status, StatusCode::BAD_REQUEST);

    // Confirm workspace remains completely untouched.
    let (_, snap_body, _) = h
        .send_raw(Method::GET, "/api/v1/sync/snapshot", Some(&token), None)
        .await;
    let snap: SyncSnapshotResponse = serde_json::from_str(&snap_body).unwrap();
    assert!(snap.entities.tasks.is_empty());
    assert_eq!(snap.latest_seq, 0);
}

#[tokio::test]
async fn commit_persists_and_propagates_live_over_ws_and_exports_losslessly() {
    let h = TestHarness::new().await;
    let (_alice_id, alice_token) = h
        .create_user_with_pat("alice_ws", &["read", "write_tasks", "sync"])
        .await;
    let (_bob_id, bob_token) = h
        .create_user_with_pat("bob_isolated", &["read", "write_tasks", "sync"])
        .await;

    // Spin up real TCP listener so we can connect a live WebSocket client before commit.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = build_app(h.state.clone());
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

    // Connect Alice's WebSocket client to `/api/v1/realtime/ws`.
    let ws_url = format!("ws://{addr}/api/v1/realtime/ws");
    let mut ws_req = ws_url.into_client_request().unwrap();
    ws_req.headers_mut().insert(
        AUTHORIZATION,
        format!("Bearer {alice_token}").parse().unwrap(),
    );
    let (mut ws_stream, _) = connect_async(ws_req).await.expect("ws connect");

    // Commit a Todoist CSV import via HTTP.
    let csv = concat!(
        "TYPE,CONTENT,DESCRIPTION,PRIORITY,INDENT,AUTHOR,RESPONSIBLE,DATE,DATE_LANG,TIMEZONE\n",
        "section,Backend,,,,,,,,,,\n",
        "task,Import over live WS @sync,Detailed notes,1,1,,,2026-12-01,en,UTC\n",
        "task,Verify broadcast,,4,2,,,,,\n",
    );
    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let commit_http = client
        .post(format!("http://{addr}/api/v1/import/commit"))
        .bearer_auth(&alice_token)
        .json(&json!({
            "format": "todoist_csv",
            "mode": "merge",
            "content": csv
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(commit_http.status(), StatusCode::OK);
    let commit: ImportCommitResponse = commit_http.json().await.unwrap();
    assert_eq!(commit.preview.projects, 1);
    assert_eq!(commit.preview.headings, 1);
    assert_eq!(commit.preview.tasks, 1);
    assert_eq!(commit.preview.checklist_items, 1);
    assert!(commit.applied_ops >= 5);
    assert!(commit.latest_seq >= 5);

    // Receive live WebSocket op frames propagated by SyncService::push!
    let mut received_ops = 0usize;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while received_ops < commit.applied_ops && tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match timeout(remaining, ws_stream.next()).await {
            Ok(Some(Ok(Message::Text(txt)))) => {
                if let Ok(LiveDeltaEvent::OpsAvailable { ops, .. }) =
                    serde_json::from_str::<LiveDeltaEvent>(&txt)
                {
                    received_ops += ops.len();
                }
            }
            _ => break,
        }
    }
    assert_eq!(
        received_ops, commit.applied_ops,
        "expected every imported op to propagate live over WebSocket"
    );

    // Export lossless PortableBackupV1 JSON for Alice.
    let (json_status, json_body, json_headers) = h
        .send_raw(Method::GET, "/api/v1/export/json", Some(&alice_token), None)
        .await;
    assert_eq!(json_status, StatusCode::OK);
    assert!(
        json_headers
            .get(CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("application/json")
    );
    assert!(
        json_headers
            .get(CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("attachment; filename=\"opending-backup-")
    );

    let backup = PortableBackupV1::from_json_str(&json_body).expect("valid lossless backup");
    assert_eq!(backup.format, PORTABLE_BACKUP_FORMAT);
    assert_eq!(backup.schema_version, PORTABLE_BACKUP_SCHEMA_VERSION);
    assert_eq!(backup.projects.len(), 1);
    assert_eq!(backup.headings.len(), 1);
    assert_eq!(backup.tasks.len(), 1);
    assert_eq!(backup.tasks[0].title, "Import over live WS");
    assert_eq!(backup.checklist_items.len(), 1);

    // Export Markdown tree for Alice.
    let (md_status, md_body, md_headers) = h
        .send_raw(
            Method::GET,
            "/api/v1/export/markdown",
            Some(&alice_token),
            None,
        )
        .await;
    assert_eq!(md_status, StatusCode::OK);
    assert_eq!(
        md_headers.get(CONTENT_TYPE).unwrap().to_str().unwrap(),
        "text/markdown; charset=utf-8"
    );
    assert!(
        md_headers
            .get(CONTENT_DISPOSITION)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("attachment; filename=\"opending-export-")
    );
    assert!(md_body.contains("## Todoist Import"));
    assert!(md_body.contains("### Backend"));
    assert!(md_body.contains("- [ ] Import over live WS"));
    assert!(md_body.contains("  - [ ] Verify broadcast"));

    // Verify strict tenant isolation: Bob's export contains ZERO of Alice's data.
    let (bob_status, bob_body, _) = h
        .send_raw(Method::GET, "/api/v1/export/json", Some(&bob_token), None)
        .await;
    assert_eq!(bob_status, StatusCode::OK);
    let bob_backup = PortableBackupV1::from_json_str(&bob_body).unwrap();
    assert!(bob_backup.tasks.is_empty());
    assert!(bob_backup.projects.is_empty());

    let _ = shutdown_tx.send(());
}

#[tokio::test]
async fn endpoints_enforce_read_and_write_tasks_scopes() {
    let h = TestHarness::new().await;
    let (_r_uid, read_only_token) = h.create_user_with_pat("reader", &["read"]).await;
    let (_w_uid, write_only_token) = h.create_user_with_pat("writer", &["write_tasks"]).await;

    // Unauthenticated -> 401.
    let (unauth, _, _) = h
        .send_raw(Method::GET, "/api/v1/export/json", None, None)
        .await;
    assert_eq!(unauth, StatusCode::UNAUTHORIZED);

    // Read-only PAT rejected on import preview & commit -> 403.
    let payload = json!({
        "format": "markdown",
        "mode": "merge",
        "content": "- [ ] Task"
    });
    let (preview_forbidden, _, _) = h
        .send_raw(
            Method::POST,
            "/api/v1/import/preview",
            Some(&read_only_token),
            Some(payload.clone()),
        )
        .await;
    assert_eq!(preview_forbidden, StatusCode::FORBIDDEN);

    let (commit_forbidden, _, _) = h
        .send_raw(
            Method::POST,
            "/api/v1/import/commit",
            Some(&read_only_token),
            Some(payload.clone()),
        )
        .await;
    assert_eq!(commit_forbidden, StatusCode::FORBIDDEN);

    // Write-only PAT rejected on exports -> 403, allowed on import preview & commit -> 200!
    let (export_forbidden, _, _) = h
        .send_raw(
            Method::GET,
            "/api/v1/export/markdown",
            Some(&write_only_token),
            None,
        )
        .await;
    assert_eq!(export_forbidden, StatusCode::FORBIDDEN);

    let (commit_ok, _, _) = h
        .send_raw(
            Method::POST,
            "/api/v1/import/commit",
            Some(&write_only_token),
            Some(payload),
        )
        .await;
    assert_eq!(commit_ok, StatusCode::OK);
}

#[tokio::test]
async fn replace_mode_protects_shared_tasks_and_preflights_rbac_atomically() {
    use opending_core::{
        LifecycleState, PlanningBucket, ProcessingState, Project, ProjectId, ShareGrant, ShareRole,
        ShareScope, Snapshot, Task, TaskId, TaskParent,
    };

    let h = TestHarness::new().await;
    let (alice_id, _alice_token) = h
        .create_user_with_pat("alice_owner", &["read", "write_tasks", "sync"])
        .await;
    // Bob has write_tasks ONLY (no read scope) AND is Editor on Alice's shared project.
    let (bob_id, bob_write_only_token) =
        h.create_user_with_pat("bob_editor", &["write_tasks"]).await;
    // Carol is Viewer on Alice's shared project.
    let (carol_id, carol_token) = h
        .create_user_with_pat("carol_viewer", &["read", "write_tasks", "sync"])
        .await;

    let now = now_timestamp();
    let shared_project_id = ProjectId::new();
    let alice_shared_task_id = TaskId::new();
    let bob_personal_task_id = TaskId::new();

    // Seed Alice's shared project + shared task + Editor/Viewer grants.
    let shared_project = Project {
        id: shared_project_id,
        title: "Alice Shared Project".to_string(),
        notes: String::new(),
        area_id: None,
        planning: PlanningBucket::Active,
        deadline: None,
        evening_intent: false,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        tag_ids: vec![],
        created_by: alice_id,
        updated_by: alice_id,
        created_at: now,
        updated_at: now,
    };
    h.repo
        .upsert_project(alice_id, &shared_project)
        .await
        .unwrap();
    h.repo
        .upsert_share(&ShareGrant {
            scope: ShareScope::Project(shared_project_id),
            user_id: alice_id,
            role: ShareRole::Owner,
            granted_by: alice_id,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    h.repo
        .upsert_share(&ShareGrant {
            scope: ShareScope::Project(shared_project_id),
            user_id: bob_id,
            role: ShareRole::Editor,
            granted_by: alice_id,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();
    h.repo
        .upsert_share(&ShareGrant {
            scope: ShareScope::Project(shared_project_id),
            user_id: carol_id,
            role: ShareRole::Viewer,
            granted_by: alice_id,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let alice_shared_task = Task {
        id: alice_shared_task_id,
        title: "Alice Shared Task".to_string(),
        notes: String::new(),
        processing: ProcessingState::Processed,
        parent: Some(TaskParent::Project {
            project_id: shared_project_id,
            heading_id: None,
        }),
        deadline: None,
        effort_minutes: None,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        assignee_id: None,
        created_by: alice_id,
        updated_by: alice_id,
        completed_by: None,
        repeat_occurrence: None,
        source_url: None,
        tag_ids: vec![],
        created_at: now,
        updated_at: now,
    };
    h.repo
        .upsert_task(alice_id, &alice_shared_task)
        .await
        .unwrap();

    // Seed Bob's personal task.
    let bob_personal_task = Task {
        id: bob_personal_task_id,
        title: "Bob Old Personal Task".to_string(),
        notes: String::new(),
        processing: ProcessingState::Inbox,
        parent: None,
        deadline: None,
        effort_minutes: None,
        lifecycle: LifecycleState::Open,
        logged_at: None,
        trashed_at: None,
        assignee_id: None,
        created_by: bob_id,
        updated_by: bob_id,
        completed_by: None,
        repeat_occurrence: None,
        source_url: None,
        tag_ids: vec![],
        created_at: now,
        updated_at: now,
    };
    h.repo
        .upsert_task(bob_id, &bob_personal_task)
        .await
        .unwrap();

    // 1. Bob (Editor on Alice's project, write_tasks-only PAT) commits Replace with Markdown.
    let (bob_status, bob_body, _) = h
        .send_raw(
            Method::POST,
            "/api/v1/import/commit",
            Some(&bob_write_only_token),
            Some(json!({
                "format": "markdown",
                "mode": "replace",
                "content": "- [ ] Bob Fresh Personal Task\n"
            })),
        )
        .await;
    assert_eq!(bob_status, StatusCode::OK, "body: {bob_body}");

    // Bob's old personal task was soft-trashed, while Alice's shared task is completely untouched!
    let bob_old = h
        .repo
        .get_task(bob_personal_task_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        bob_old.is_trashed(),
        "Bob's omitted personal task should be trashed"
    );
    let alice_task_after_bob = h
        .repo
        .get_task(alice_shared_task_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !alice_task_after_bob.is_trashed(),
        "Editor Replace must NEVER trash another user's shared task"
    );

    // 2. Carol (Viewer on Alice's project) commits Replace with Markdown — succeeds cleanly!
    let (carol_status, carol_body, _) = h
        .send_raw(
            Method::POST,
            "/api/v1/import/commit",
            Some(&carol_token),
            Some(json!({
                "format": "markdown",
                "mode": "replace",
                "content": "- [ ] Carol Personal Task\n"
            })),
        )
        .await;
    assert_eq!(carol_status, StatusCode::OK, "body: {carol_body}");
    let alice_task_after_carol = h
        .repo
        .get_task(alice_shared_task_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        !alice_task_after_carol.is_trashed(),
        "Viewer Replace must NEVER touch or fail on another user's shared task"
    );

    // 3. Carol attempts a crafted Replace backup targeting a new personal task PLUS
    // Alice's shared task ID — must be rejected ATOMICALLY with 403 Forbidden and ZERO writes!
    let carol_tasks_before = h
        .repo
        .list_tasks_by_owner(carol_id, true)
        .await
        .unwrap()
        .len();
    let crafted = PortableBackupV1::from_snapshot(
        &Snapshot {
            tasks: vec![
                Task {
                    id: TaskId::new(),
                    title: "Should NOT be partially committed".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: None,
                    effort_minutes: None,
                    lifecycle: LifecycleState::Open,
                    logged_at: None,
                    trashed_at: None,
                    assignee_id: None,
                    created_by: carol_id,
                    updated_by: carol_id,
                    completed_by: None,
                    repeat_occurrence: None,
                    source_url: None,
                    tag_ids: vec![],
                    created_at: now,
                    updated_at: now,
                },
                Task {
                    id: alice_shared_task_id,
                    title: "Attempted hijack".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: None,
                    effort_minutes: None,
                    lifecycle: LifecycleState::Open,
                    logged_at: None,
                    trashed_at: None,
                    assignee_id: None,
                    created_by: carol_id,
                    updated_by: carol_id,
                    completed_by: None,
                    repeat_occurrence: None,
                    source_url: None,
                    tag_ids: vec![],
                    created_at: now,
                    updated_at: now,
                },
            ],
            ..Snapshot::default()
        },
        now,
    )
    .to_json_pretty()
    .unwrap();

    let (hijack_status, hijack_body, _) = h
        .send_raw(
            Method::POST,
            "/api/v1/import/commit",
            Some(&carol_token),
            Some(json!({
                "format": "opending_json",
                "mode": "replace",
                "content": crafted
            })),
        )
        .await;
    assert_eq!(
        hijack_status,
        StatusCode::FORBIDDEN,
        "expected atomic 403 Forbidden, got {hijack_status}: {hijack_body}"
    );
    let carol_tasks_after = h
        .repo
        .list_tasks_by_owner(carol_id, true)
        .await
        .unwrap()
        .len();
    assert_eq!(
        carol_tasks_after, carol_tasks_before,
        "atomic pre-flight must prevent partial writes before rejected op"
    );
    assert_eq!(
        h.repo
            .get_task(alice_shared_task_id)
            .await
            .unwrap()
            .unwrap()
            .title,
        "Alice Shared Task"
    );
}
