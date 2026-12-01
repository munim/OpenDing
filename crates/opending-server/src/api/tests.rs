//! Comprehensive unit and integration tests for `/api/v1/*` REST API, PAT scope matrix,
//! rate limiting, `Idempotency-Key` caching, OpenAPI contract parity, and live WS fan-out.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, RETRY_AFTER};
use axum::http::{Method, Request, StatusCode};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use opending_core::query::ViewResult;
use opending_core::search::SearchResults;
use opending_core::{
    Area, CalendarDate, DomainAction, Heading, LifecycleState, PlanningBucket, ProcessingState,
    Project, ShareGrant, ShareRole, ShareScope, Tag, Task, TaskId, TaskParent, UserId,
    UserTaskPlan,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;
use uuid::Uuid;

use crate::api::{
    ApiRateLimitConfig, ApiRateLimiter, CachedIdempotentResponse, IdempotencyScopeKey,
    IdempotencyStore, InboxCaptureResponse, ItemsResponse, RateLimitKey, X_RATELIMIT_LIMIT,
    X_RATELIMIT_REMAINING, X_RATELIMIT_RESET, api_docs_enabled_from_lookup,
};
use crate::app::{AppState, build_app};
use crate::auth::crypto::{generate_pat, now_timestamp};
use crate::auth::{AuthConfig, ClientIp};
use crate::config::ServerConfig;
use crate::db::{PersonalAccessToken, Repository, SqliteRepository, User, UserRole};
use crate::realtime::{LiveDeltaEvent, RealtimeHub};

struct TestHarness {
    app: Router,
    repo: Arc<dyn Repository>,
}

impl TestHarness {
    async fn new() -> Self {
        Self::with_custom(ApiRateLimitConfig::default(), true).await
    }

    async fn with_custom(rate_limit: ApiRateLimitConfig, enable_docs: bool) -> Self {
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
        .expect("app state")
        .with_api_rate_limit(rate_limit)
        .with_api_docs_enabled(enable_docs);
        let app = build_app(state);
        Self { app, repo }
    }

    async fn create_user(&self, name: &str) -> UserId {
        let now = now_timestamp();
        let uid = UserId::new();
        self.repo
            .create_user(&User {
                id: uid,
                email: format!("{name}@example.com"),
                username: name.to_string(),
                display_name: name.to_string(),
                password_hash: Some("hash".to_string()),
                role: UserRole::Member,
                disabled_at: None,
                created_at: now,
                updated_at: now,
            })
            .await
            .expect("create user");
        uid
    }

    async fn create_pat(&self, user_id: UserId, name: &str, scopes: &[&str]) -> (Uuid, String) {
        let now = now_timestamp();
        let generated = generate_pat();
        let pat_id = Uuid::now_v7();
        self.repo
            .create_pat(&PersonalAccessToken {
                id: pat_id,
                user_id,
                name: name.to_string(),
                token_prefix: generated.prefix,
                token_hash: generated.hash,
                scopes: scopes.iter().map(|s| (*s).to_string()).collect(),
                expires_at: None,
                last_used_at: None,
                revoked_at: None,
                created_at: now,
            })
            .await
            .expect("create pat");
        (pat_id, generated.plaintext)
    }

    async fn send(
        &self,
        method: Method,
        uri: &str,
        token: Option<&str>,
        body: Option<Value>,
        extra_headers: &[(&str, &str)],
        client_ip: Option<IpAddr>,
    ) -> (StatusCode, axum::http::HeaderMap, Vec<u8>) {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(tok) = token {
            builder = builder.header(AUTHORIZATION, format!("Bearer {tok}"));
        }
        for (k, v) in extra_headers {
            builder = builder.header(*k, *v);
        }
        let req_body = match body {
            Some(val) => {
                builder = builder.header(CONTENT_TYPE, "application/json");
                Body::from(serde_json::to_vec(&val).unwrap())
            }
            None => Body::empty(),
        };
        let mut req = builder.body(req_body).unwrap();
        if let Some(ip) = client_ip {
            req.extensions_mut().insert(ClientIp(ip));
        }

        let resp = self.app.clone().oneshot(req).await.expect("oneshot");
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp
            .into_body()
            .collect()
            .await
            .expect("collect body")
            .to_bytes()
            .to_vec();
        (status, headers, bytes)
    }
}

fn json_body<T: serde::de::DeserializeOwned>(bytes: &[u8]) -> T {
    serde_json::from_slice(bytes).unwrap_or_else(|err| {
        panic!(
            "failed to parse JSON ({err}): {}",
            String::from_utf8_lossy(bytes)
        )
    })
}

// ============================================================================
// Full CRUD, Soft-Trash Invariant, Views & Search
// ============================================================================

#[tokio::test]
async fn full_crud_across_tasks_projects_areas_headings_tags_and_soft_trash() {
    let h = TestHarness::new().await;
    let uid = h.create_user("alice").await;
    let (_, pat) = h
        .create_pat(
            uid,
            "full",
            &["read", "write_tasks", "capture_inbox", "sync"],
        )
        .await;

    // 1. Create, get, patch, list Area
    let (status, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/areas",
            Some(&pat),
            Some(json!({ "name": "Engineering" })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let area: Area = json_body(&bytes);
    assert_eq!(area.name, "Engineering");
    assert_eq!(area.created_by, uid);

    let (status, _, bytes) = h
        .send(
            Method::PATCH,
            &format!("/api/v1/areas/{}", area.id),
            Some(&pat),
            Some(json!({ "name": "Platform Engineering" })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let area: Area = json_body(&bytes);
    assert_eq!(area.name, "Platform Engineering");

    let (status, _, bytes) = h
        .send(
            Method::GET,
            &format!("/api/v1/areas/{}", area.id),
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let fetched_area: Area = json_body(&bytes);
    assert_eq!(fetched_area.id, area.id);

    // 2. Create, list, patch Tag
    let (status, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/tags",
            Some(&pat),
            Some(json!({ "name": "backend", "shortcut_slot": 1 })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let tag: Tag = json_body(&bytes);
    assert_eq!(tag.name, "backend");
    assert_eq!(tag.shortcut_slot, Some(1));

    let (status, _, bytes) = h
        .send(
            Method::PATCH,
            &format!("/api/v1/tags/{}", tag.id),
            Some(&pat),
            Some(json!({ "name": "rust-backend", "shortcut_slot": 2 })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let tag: Tag = json_body(&bytes);
    assert_eq!(tag.name, "rust-backend");
    assert_eq!(tag.shortcut_slot, Some(2));

    // 3. Create, get, patch Project inside Area
    let (status, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/projects",
            Some(&pat),
            Some(json!({
                "title": "Launch v1",
                "notes": "Ship REST API",
                "area_id": area.id,
                "tag_ids": [tag.id]
            })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let project: Project = json_body(&bytes);
    assert_eq!(project.area_id, Some(area.id));
    assert_eq!(project.tag_ids, vec![tag.id]);

    let (status, _, bytes) = h
        .send(
            Method::PATCH,
            &format!("/api/v1/projects/{}", project.id),
            Some(&pat),
            Some(json!({
                "title": "Launch OpenDing v1",
                "deadline": "2026-12-31"
            })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let project: Project = json_body(&bytes);
    assert_eq!(project.title, "Launch OpenDing v1");
    assert_eq!(
        project.deadline,
        Some(CalendarDate::new(2026, 12, 31).unwrap())
    );

    // 4. Create, list, patch, archive Heading
    let (status, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/headings",
            Some(&pat),
            Some(json!({ "project_id": project.id, "title": "Milestone 4" })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let heading: Heading = json_body(&bytes);
    assert_eq!(heading.project_id, project.id);

    let (status, _, bytes) = h
        .send(
            Method::GET,
            &format!("/api/v1/headings?project_id={}", project.id),
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let headings: ItemsResponse<Heading> = json_body(&bytes);
    assert_eq!(headings.items.len(), 1);

    let (status, _, bytes) = h
        .send(
            Method::PATCH,
            &format!("/api/v1/headings/{}", heading.id),
            Some(&pat),
            Some(json!({ "title": "M4 Public API" })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let heading: Heading = json_body(&bytes);
    assert_eq!(heading.title, "M4 Public API");

    // 5. Create, get, patch, move, complete, reopen, soft-trash Task
    let (status, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/tasks",
            Some(&pat),
            Some(json!({
                "title": "Write OpenAPI tests",
                "notes": "Ensure full parity",
                "effort_minutes": 45,
                "deadline": "2026-12-20",
                "tag_ids": [tag.id]
            })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let task: Task = json_body(&bytes);
    assert_eq!(task.processing, ProcessingState::Inbox);
    assert_eq!(task.effort_minutes, Some(45));

    // Move task into project + heading
    let (status, _, bytes) = h
        .send(
            Method::POST,
            &format!("/api/v1/tasks/{}/move", task.id),
            Some(&pat),
            Some(json!({
                "parent": { "project": { "project_id": project.id, "heading_id": heading.id } }
            })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let moved: Task = json_body(&bytes);
    assert_eq!(
        moved.parent,
        Some(TaskParent::Project {
            project_id: project.id,
            heading_id: Some(heading.id)
        })
    );
    assert_eq!(moved.processing, ProcessingState::Processed);

    // Patch task: clear deadline with null, update notes
    let (status, _, bytes) = h
        .send(
            Method::PATCH,
            &format!("/api/v1/tasks/{}", task.id),
            Some(&pat),
            Some(json!({ "notes": "Updated notes", "deadline": null })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let patched: Task = json_body(&bytes);
    assert_eq!(patched.notes, "Updated notes");
    assert_eq!(patched.deadline, None);

    // Complete & Reopen task
    let (status, _, bytes) = h
        .send(
            Method::POST,
            &format!("/api/v1/tasks/{}/complete", task.id),
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let completed: Task = json_body(&bytes);
    assert!(matches!(
        completed.lifecycle,
        LifecycleState::Completed { .. }
    ));
    assert_eq!(completed.completed_by, Some(uid));

    let (status, _, bytes) = h
        .send(
            Method::POST,
            &format!("/api/v1/tasks/{}/reopen", task.id),
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let reopened: Task = json_body(&bytes);
    assert_eq!(reopened.lifecycle, LifecycleState::Open);

    // Soft-Trash invariant on DELETE /api/v1/tasks/{id}
    let (status, _, _) = h
        .send(
            Method::DELETE,
            &format!("/api/v1/tasks/{}", task.id),
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // Task MUST still exist in repository with trashed_at set (NEVER hard-deleted!)
    let db_task = h
        .repo
        .get_task(task.id)
        .await
        .unwrap()
        .expect("soft-trashed task must remain in DB");
    assert!(
        db_task.is_trashed(),
        "DELETE /tasks/{{id}} must set trashed_at"
    );

    // Excluded from default GET /api/v1/tasks, visible in GET /api/v1/views/trash
    let (status, _, bytes) = h
        .send(Method::GET, "/api/v1/tasks", Some(&pat), None, &[], None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let listed: ItemsResponse<Task> = json_body(&bytes);
    assert!(listed.items.iter().all(|t| t.id != task.id));

    let (status, _, bytes) = h
        .send(
            Method::GET,
            "/api/v1/views/trash",
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let trash_view: ViewResult = json_body(&bytes);
    match trash_view {
        ViewResult::Trash(v) => assert!(v.tasks.iter().any(|t| t.task_id == task.id)),
        other => panic!("expected Trash view, got {other:?}"),
    }

    // Archive heading via DELETE
    let (status, _, _) = h
        .send(
            Method::DELETE,
            &format!("/api/v1/headings/{}", heading.id),
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let archived_heading = h.repo.get_heading(heading.id).await.unwrap().unwrap();
    assert!(archived_heading.archived_at.is_some());

    // Unarchive heading via PATCH {"archived_at": null}
    let (status, _, bytes) = h
        .send(
            Method::PATCH,
            &format!("/api/v1/headings/{}", heading.id),
            Some(&pat),
            Some(json!({ "archived_at": null })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let unarchived_heading: Heading = json_body(&bytes);
    assert!(unarchived_heading.archived_at.is_none());

    // Delete project (soft-trash), delete area, delete tag
    let (status, _, _) = h
        .send(
            Method::DELETE,
            &format!("/api/v1/projects/{}", project.id),
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(
        h.repo
            .get_project(project.id)
            .await
            .unwrap()
            .unwrap()
            .trashed_at
            .is_some()
    );

    let (status, _, _) = h
        .send(
            Method::DELETE,
            &format!("/api/v1/areas/{}", area.id),
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(h.repo.get_area(area.id).await.unwrap().is_none());

    let (status, _, _) = h
        .send(
            Method::DELETE,
            &format!("/api/v1/tags/{}", tag.id),
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(h.repo.get_tag(tag.id).await.unwrap().is_none());

    // Verify sync_ops op-log was written (all writes flowed through SyncService::push)
    assert!(h.repo.latest_server_seq().await.unwrap() >= 10);
}

#[tokio::test]
async fn inbox_capture_parses_tokens_checklist_external_ref_and_clipper_payload() {
    let h = TestHarness::new().await;
    let uid = h.create_user("bob").await;
    let (_, pat) = h
        .create_pat(uid, "rw", &["read", "write_tasks", "capture_inbox"])
        .await;

    // 1. Capture with parse_tokens=true (default), checklist, external_ref, source_url
    let (status, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/inbox/capture",
            Some(&pat),
            Some(json!({
                "title": "Renew passport tomorrow ~30m !2026-12-15 #life",
                "notes": "Bring two photos",
                "checklist": ["Find old passport", "Book appointment"],
                "source_url": "https://travel.state.gov/passport",
                "external_ref": {
                    "provider": "github",
                    "external_id": "issue-42",
                    "external_url": "https://github.com/org/repo/issues/42",
                    "remote_status": "open",
                    "sync_mode": "link_only"
                }
            })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let captured: InboxCaptureResponse = json_body(&bytes);
    assert_eq!(captured.task_id, captured.task.id);
    assert_eq!(captured.task.title, "Renew passport");
    assert_eq!(captured.task.notes, "Bring two photos");
    assert_eq!(captured.task.effort_minutes, Some(30));
    assert_eq!(
        captured.task.deadline,
        Some(CalendarDate::new(2026, 12, 15).unwrap())
    );
    assert_eq!(
        captured.task.source_url.as_deref(),
        Some("https://travel.state.gov/passport")
    );
    assert_eq!(captured.task.tag_ids.len(), 1);
    assert!(captured.op_ids.len() >= 5);
    assert!(captured.server_seq >= 1);

    let checklist = h.repo.list_checklist_items(captured.task.id).await.unwrap();
    assert_eq!(checklist.len(), 2);
    let ext_refs = h
        .repo
        .list_external_refs_by_task(captured.task.id)
        .await
        .unwrap();
    assert_eq!(ext_refs.len(), 1);
    assert_eq!(ext_refs[0].provider, "github");
    assert_eq!(ext_refs[0].external_id, "issue-42");

    let plan = h
        .repo
        .get_user_task_plan(uid, captured.task.id)
        .await
        .unwrap()
        .expect("tomorrow token should create UserTaskPlan");
    assert!(matches!(plan.planning, PlanningBucket::Scheduled(_)));

    // 2. Capture with parse_tokens=false preserves raw title verbatim
    let (status, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/inbox/capture",
            Some(&pat),
            Some(json!({
                "title": "Keep literal #hashtag tomorrow ~15m",
                "parse_tokens": false
            })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let literal: InboxCaptureResponse = json_body(&bytes);
    assert_eq!(literal.task.title, "Keep literal #hashtag tomorrow ~15m");
    assert!(literal.task.tag_ids.is_empty());
    assert_eq!(literal.task.effort_minutes, None);

    // 3. Clipper payload compatibility (`estimate_minutes`, `evening`, `source: "web-clipper"`)
    let (status, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/inbox/capture",
            Some(&pat),
            Some(json!({
                "title": "Read RFC",
                "notes": "Key quote",
                "source_url": "https://example.com/rfc",
                "when": "today",
                "evening": true,
                "estimate_minutes": 20,
                "tags": ["reading"],
                "source": "web-clipper"
            })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let clipped: InboxCaptureResponse = json_body(&bytes);
    assert_eq!(clipped.task.effort_minutes, Some(20));
    let clip_plan = h
        .repo
        .get_user_task_plan(uid, clipped.task.id)
        .await
        .unwrap()
        .unwrap();
    assert!(clip_plan.evening_intent);
}

#[tokio::test]
async fn views_and_two_stage_deep_search() {
    let h = TestHarness::new().await;
    let uid = h.create_user("carol").await;
    let (_, pat) = h
        .create_pat(uid, "rw", &["read", "write_tasks", "capture_inbox"])
        .await;

    let today_str = "2026-11-28";
    let tomorrow_str = "2026-11-29";

    // Inbox task (with searchable notes and checklist)
    let (status, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/inbox/capture",
            Some(&pat),
            Some(json!({
                "title": "Buy groceries",
                "notes": "Secret avocado guacamole recipe",
                "checklist": ["Cilantro bunch"]
            })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let inbox_task: InboxCaptureResponse = json_body(&bytes);

    // Today task
    let (status, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/tasks",
            Some(&pat),
            Some(json!({ "title": "Ship release" })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let today_task: Task = json_body(&bytes);
    let (status, _, _) = h
        .send(
            Method::PUT,
            &format!("/api/v1/tasks/{}/plan", today_task.id),
            Some(&pat),
            Some(json!({ "planning": { "scheduled": today_str }, "evening_intent": true })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    // Upcoming task
    let (_, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/tasks",
            Some(&pat),
            Some(json!({ "title": "Dentist appointment" })),
            &[],
            None,
        )
        .await;
    let upcoming_task: Task = json_body(&bytes);
    let (status, _, _) = h
        .send(
            Method::PUT,
            &format!("/api/v1/tasks/{}/plan", upcoming_task.id),
            Some(&pat),
            Some(json!({ "planning": { "scheduled": tomorrow_str } })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    // Someday task
    let (_, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/tasks",
            Some(&pat),
            Some(json!({ "title": "Learn cello" })),
            &[],
            None,
        )
        .await;
    let someday_task: Task = json_body(&bytes);
    let (status, _, _) = h
        .send(
            Method::PUT,
            &format!("/api/v1/tasks/{}/plan", someday_task.id),
            Some(&pat),
            Some(json!({ "planning": "someday" })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    // Verify all 7 smart views return 200 and accurate contents
    for (view, expected_id) in [
        ("inbox", Some(inbox_task.task.id)),
        ("today", Some(today_task.id)),
        ("upcoming", Some(upcoming_task.id)),
        ("anytime", Some(today_task.id)),
        ("someday", Some(someday_task.id)),
        ("logbook", None),
        ("trash", None),
    ] {
        let (status, _, bytes) = h
            .send(
                Method::GET,
                &format!("/api/v1/views/{view}?date={today_str}"),
                Some(&pat),
                None,
                &[],
                None,
            )
            .await;
        assert_eq!(status, StatusCode::OK, "view {view} failed");
        let parsed: ViewResult = json_body(&bytes);
        if let Some(tid) = expected_id {
            let found = match parsed {
                ViewResult::Inbox(v) => v.task_ids().contains(&tid),
                ViewResult::Today(v) => v.all_task_ids().contains(&tid),
                ViewResult::Upcoming(v) => v.scheduled_task_ids().contains(&tid),
                ViewResult::Anytime(v) => v.all_task_ids().contains(&tid),
                ViewResult::Someday(v) => v.task_ids().contains(&tid),
                _ => false,
            };
            assert!(found, "expected task {tid} in view {view}");
        }
    }

    // Invalid view -> 400
    let (status, _, _) = h
        .send(
            Method::GET,
            "/api/v1/views/nonexistent",
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // Stage 1 QuickFind (`deep=false`): matches title, does NOT match notes/checklist
    let (status, _, bytes) = h
        .send(
            Method::GET,
            "/api/v1/search?q=groceries&deep=false",
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let qf_title: SearchResults = json_body(&bytes);
    assert!(qf_title.matched_task_ids().contains(&inbox_task.task.id));
    assert!(qf_title.can_continue_search);

    let (status, _, bytes) = h
        .send(
            Method::GET,
            "/api/v1/search?q=guacamole&deep=false",
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let qf_notes: SearchResults = json_body(&bytes);
    assert!(qf_notes.matched_task_ids().is_empty());

    // Stage 2 DeepSearch (`deep=true`): matches notes and checklist items!
    let (status, _, bytes) = h
        .send(
            Method::GET,
            "/api/v1/search?q=guacamole&deep=true",
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let deep_notes: SearchResults = json_body(&bytes);
    assert!(deep_notes.matched_task_ids().contains(&inbox_task.task.id));

    let (status, _, bytes) = h
        .send(
            Method::GET,
            "/api/v1/search?q=Cilantro&deep=true",
            Some(&pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let deep_checklist: SearchResults = json_body(&bytes);
    assert!(
        deep_checklist
            .matched_task_ids()
            .contains(&inbox_task.task.id)
    );
}

// ============================================================================
// Viewer Personal Plan Overlay on Shared Tasks
// ============================================================================

#[tokio::test]
async fn viewer_can_put_personal_plan_on_shared_task_but_cannot_mutate_shared_fields() {
    let h = TestHarness::new().await;
    let owner = h.create_user("owner").await;
    let viewer = h.create_user("viewer").await;
    let (_, owner_pat) = h.create_pat(owner, "owner", &["read", "write_tasks"]).await;
    let (_, viewer_pat) = h
        .create_pat(viewer, "viewer", &["read", "write_tasks"])
        .await;

    // Owner creates project + task
    let (_, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/projects",
            Some(&owner_pat),
            Some(json!({ "title": "Shared Launch" })),
            &[],
            None,
        )
        .await;
    let project: Project = json_body(&bytes);

    let (_, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/tasks",
            Some(&owner_pat),
            Some(json!({
                "title": "Review docs",
                "parent": { "project": { "project_id": project.id, "heading_id": null } }
            })),
            &[],
            None,
        )
        .await;
    let task: Task = json_body(&bytes);

    // Grant Viewer role on the project
    let now = now_timestamp();
    h.repo
        .upsert_share(&ShareGrant {
            scope: ShareScope::Project(project.id),
            user_id: viewer,
            role: ShareRole::Viewer,
            granted_by: owner,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // Viewer CAN read the shared task
    let (status, _, _) = h
        .send(
            Method::GET,
            &format!("/api/v1/tasks/{}", task.id),
            Some(&viewer_pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    // Viewer CANNOT mutate shared task content or complete it (403 Forbidden)
    let (status, _, _) = h
        .send(
            Method::PATCH,
            &format!("/api/v1/tasks/{}", task.id),
            Some(&viewer_pat),
            Some(json!({ "title": "Hijacked" })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _, _) = h
        .send(
            Method::POST,
            &format!("/api/v1/tasks/{}/complete", task.id),
            Some(&viewer_pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    // Viewer CAN set their own personal Today/Evening overlay via PUT /api/v1/tasks/{id}/plan
    let (status, _, bytes) = h
        .send(
            Method::PUT,
            &format!("/api/v1/tasks/{}/plan", task.id),
            Some(&viewer_pat),
            Some(json!({
                "planning": { "scheduled": "2026-11-28" },
                "evening_intent": true
            })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let plan: UserTaskPlan = json_body(&bytes);
    assert_eq!(plan.user_id, viewer);
    assert_eq!(plan.task_id, task.id);
    assert!(plan.evening_intent);

    // Owner's personal plan remains completely unaffected
    assert!(
        h.repo
            .get_user_task_plan(owner, task.id)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn viewer_can_delete_own_tag_attached_to_shared_task_without_403() {
    let h = TestHarness::new().await;
    let owner = h.create_user("tag-owner").await;
    let collab = h.create_user("tag-viewer").await;
    let (_, owner_pat) = h.create_pat(owner, "owner", &["read", "write_tasks"]).await;
    let (_, collab_pat) = h
        .create_pat(collab, "collab", &["read", "write_tasks"])
        .await;

    // Collaborator creates their own tag
    let (status, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/tags",
            Some(&collab_pat),
            Some(json!({ "name": "collab-tag" })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let tag: Tag = json_body(&bytes);

    // Owner creates shared project + task and attaches collaborator's tag while collaborator is Editor
    let (_, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/projects",
            Some(&owner_pat),
            Some(json!({ "title": "Shared Tag Project" })),
            &[],
            None,
        )
        .await;
    let project: Project = json_body(&bytes);

    let (_, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/tasks",
            Some(&owner_pat),
            Some(json!({
                "title": "Shared tagged task",
                "parent": { "project": { "project_id": project.id, "heading_id": null } },
                "tag_ids": [tag.id]
            })),
            &[],
            None,
        )
        .await;
    let shared_task: Task = json_body(&bytes);
    assert_eq!(shared_task.tag_ids, vec![tag.id]);

    // Collaborator also attaches their tag to one of their own personal tasks
    let (_, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/tasks",
            Some(&collab_pat),
            Some(json!({ "title": "Personal tagged task", "tag_ids": [tag.id] })),
            &[],
            None,
        )
        .await;
    let own_task: Task = json_body(&bytes);

    // Grant Collaborator read-only Viewer access to the shared project
    let now = now_timestamp();
    h.repo
        .upsert_share(&ShareGrant {
            scope: ShareScope::Project(project.id),
            user_id: collab,
            role: ShareRole::Viewer,
            granted_by: owner,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    // Deleting collaborator's own tag must succeed (204), stripping writable items via sync
    // and letting DB cascade clean up read-only shared item_tags without 403!
    let (status, _, _) = h
        .send(
            Method::DELETE,
            &format!("/api/v1/tags/{}", tag.id),
            Some(&collab_pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(h.repo.get_tag(tag.id).await.unwrap().is_none());
    assert!(
        h.repo
            .get_task(own_task.id)
            .await
            .unwrap()
            .unwrap()
            .tag_ids
            .is_empty()
    );
    assert!(
        h.repo
            .get_task(shared_task.id)
            .await
            .unwrap()
            .unwrap()
            .tag_ids
            .is_empty()
    );
}

// ============================================================================
// PAT Scope Enforcement Matrix
// ============================================================================

#[tokio::test]
async fn pat_scope_matrix_enforces_read_and_capture_inbox_boundaries() {
    let h = TestHarness::new().await;
    let uid = h.create_user("scoped").await;
    let (_, read_pat) = h.create_pat(uid, "read-only", &["read"]).await;
    let (_, capture_pat) = h.create_pat(uid, "clipper", &["capture_inbox"]).await;
    let (_, write_pat) = h.create_pat(uid, "writer", &["write_tasks"]).await;

    // 1. `read` PAT: reads succeed (200), ALL writes return 403
    for path in [
        "/api/v1/tasks",
        "/api/v1/projects",
        "/api/v1/areas",
        "/api/v1/headings",
        "/api/v1/tags",
        "/api/v1/views/inbox",
        "/api/v1/search?q=test",
    ] {
        let (status, _, _) = h
            .send(Method::GET, path, Some(&read_pat), None, &[], None)
            .await;
        assert_eq!(status, StatusCode::OK, "read PAT should access {path}");
    }

    for (method, path, body) in [
        (Method::POST, "/api/v1/tasks", json!({ "title": "Nope" })),
        (
            Method::POST,
            "/api/v1/inbox/capture",
            json!({ "title": "Nope" }),
        ),
        (Method::POST, "/api/v1/projects", json!({ "title": "Nope" })),
        (Method::POST, "/api/v1/areas", json!({ "name": "Nope" })),
        (Method::POST, "/api/v1/tags", json!({ "name": "Nope" })),
    ] {
        let (status, _, _) = h
            .send(method, path, Some(&read_pat), Some(body), &[], None)
            .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "read PAT must get 403 on {path}"
        );
    }

    // 2. `capture_inbox` PAT: ONLY `/api/v1/inbox/capture` succeeds; everything else is 403
    let (status, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/inbox/capture",
            Some(&capture_pat),
            Some(json!({ "title": "Clipped item #web" })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let captured: InboxCaptureResponse = json_body(&bytes);
    assert_eq!(captured.task.title, "Clipped item");

    for (method, path, body) in [
        (Method::GET, "/api/v1/tasks", None),
        (
            Method::POST,
            "/api/v1/tasks",
            Some(json!({ "title": "Blocked" })),
        ),
        (Method::GET, "/api/v1/views/inbox", None),
        (Method::GET, "/api/v1/search?q=Clipped", None),
        (Method::GET, "/api/v1/sync/pull?since=0", None),
        (
            Method::POST,
            "/api/v1/sync/push",
            Some(json!({ "protocol_version": 1, "device_id": "x", "ops": [] })),
        ),
    ] {
        let (status, _, _) = h
            .send(method, path, Some(&capture_pat), body, &[], None)
            .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "capture_inbox PAT must get 403 on {path}"
        );
    }

    // 3. `write_tasks` PAT without `read` cannot read `/api/v1/tasks` (403) but CAN capture/write
    let (status, _, _) = h
        .send(
            Method::GET,
            "/api/v1/tasks",
            Some(&write_pat),
            None,
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);

    let (status, _, _) = h
        .send(
            Method::POST,
            "/api/v1/inbox/capture",
            Some(&write_pat),
            Some(json!({ "title": "Writer capture" })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
}

// ============================================================================
// Rate Limiting & Idempotency-Key Deduplication
// ============================================================================

#[tokio::test]
async fn rate_limiter_headers_429_and_per_pat_and_per_ip_isolation() {
    let h = TestHarness::with_custom(
        ApiRateLimitConfig {
            pat_limit: 3,
            pat_window_secs: 60,
            ip_limit: 2,
            ip_window_secs: 60,
            max_buckets: 16,
        },
        true,
    )
    .await;

    let uid = h.create_user("rl").await;
    let (_, pat_a) = h.create_pat(uid, "pat-a", &["read"]).await;
    let (_, pat_b) = h.create_pat(uid, "pat-b", &["read"]).await;

    // PAT A: 3 allowed requests with standard X-RateLimit-* headers
    for expected_remaining in ["2", "1", "0"] {
        let (status, headers, _) = h
            .send(Method::GET, "/api/v1/tasks", Some(&pat_a), None, &[], None)
            .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers.get(&X_RATELIMIT_LIMIT).unwrap(), "3");
        assert_eq!(
            headers.get(&X_RATELIMIT_REMAINING).unwrap(),
            expected_remaining
        );
        assert!(headers.get(&X_RATELIMIT_RESET).is_some());
    }

    // 4th request for PAT A -> 429 Too Many Requests with Retry-After + X-RateLimit-* headers
    let (status, headers, _) = h
        .send(Method::GET, "/api/v1/tasks", Some(&pat_a), None, &[], None)
        .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(headers.get(&X_RATELIMIT_LIMIT).unwrap(), "3");
    assert_eq!(headers.get(&X_RATELIMIT_REMAINING).unwrap(), "0");
    assert!(headers.get(&X_RATELIMIT_RESET).is_some());
    assert!(headers.get(RETRY_AFTER).is_some());

    // PAT B has an independent bucket -> succeeds immediately
    let (status, headers, _) = h
        .send(Method::GET, "/api/v1/tasks", Some(&pat_b), None, &[], None)
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers.get(&X_RATELIMIT_REMAINING).unwrap(), "2");

    // Per-IP limiting on unauthenticated endpoint (`/api/v1/openapi.json`)
    let ip1 = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1));
    let ip2 = IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2));

    let (s1, _, _) = h
        .send(
            Method::GET,
            "/api/v1/openapi.json",
            None,
            None,
            &[],
            Some(ip1),
        )
        .await;
    let (s2, _, _) = h
        .send(
            Method::GET,
            "/api/v1/openapi.json",
            None,
            None,
            &[],
            Some(ip1),
        )
        .await;
    let (s3, _, _) = h
        .send(
            Method::GET,
            "/api/v1/openapi.json",
            None,
            None,
            &[],
            Some(ip1),
        )
        .await;
    assert_eq!(s1, StatusCode::OK);
    assert_eq!(s2, StatusCode::OK);
    assert_eq!(s3, StatusCode::TOO_MANY_REQUESTS);

    // Different IP still succeeds
    let (s_other, _, _) = h
        .send(
            Method::GET,
            "/api/v1/openapi.json",
            None,
            None,
            &[],
            Some(ip2),
        )
        .await;
    assert_eq!(s_other, StatusCode::OK);
}

#[test]
fn rate_limiter_and_idempotency_store_have_strictly_bounded_memory() {
    let limiter = ApiRateLimiter::new(ApiRateLimitConfig {
        pat_limit: 5,
        pat_window_secs: 60,
        ip_limit: 5,
        ip_window_secs: 60,
        max_buckets: 4,
    });
    let base = Instant::now();
    for i in 0..20u64 {
        let key = RateLimitKey::Pat(Uuid::from_u128(u128::from(i) + 1));
        let _ = limiter.check_at(key, base + Duration::from_millis(i), 1_700_000_000 + i);
    }
    assert!(limiter.bucket_count() <= 4);

    let store = IdempotencyStore::new(3, Duration::from_secs(10));
    let uid = UserId::new();
    for i in 0..10u64 {
        let k = IdempotencyScopeKey::new(uid, "POST", "/api/v1/tasks", format!("k-{i}"));
        store.insert_at(
            k,
            CachedIdempotentResponse::json(StatusCode::CREATED, vec![i as u8]),
            base + Duration::from_secs(i),
        );
    }
    assert!(store.len() <= 3);

    // TTL expiration
    let k_exp = IdempotencyScopeKey::new(uid, "POST", "/api/v1/tasks", "k-9".to_string());
    assert!(
        store
            .get_at(&k_exp, base + Duration::from_secs(100))
            .is_none()
    );
}

#[tokio::test]
async fn idempotency_key_deduplicates_capture_and_create_task_per_user() {
    let h = TestHarness::new().await;
    let u1 = h.create_user("idem1").await;
    let u2 = h.create_user("idem2").await;
    let (_, pat1) = h
        .create_pat(u1, "p1", &["read", "write_tasks", "capture_inbox"])
        .await;
    let (_, pat2) = h
        .create_pat(u2, "p2", &["read", "write_tasks", "capture_inbox"])
        .await;

    let key_hdr = [("idempotency-key", "cap-retry-001")];
    let (s1, _, b1) = h
        .send(
            Method::POST,
            "/api/v1/inbox/capture",
            Some(&pat1),
            Some(json!({ "title": "Once only" })),
            &key_hdr,
            None,
        )
        .await;
    let (s2, _, b2) = h
        .send(
            Method::POST,
            "/api/v1/inbox/capture",
            Some(&pat1),
            Some(json!({ "title": "Once only" })),
            &key_hdr,
            None,
        )
        .await;
    assert_eq!(s1, StatusCode::CREATED);
    assert_eq!(s2, StatusCode::CREATED);
    assert_eq!(b1, b2, "idempotent retry must return exact cached 201 body");

    // Different user with same Idempotency-Key creates their own task
    let (s3, _, b3) = h
        .send(
            Method::POST,
            "/api/v1/inbox/capture",
            Some(&pat2),
            Some(json!({ "title": "User2 own task" })),
            &key_hdr,
            None,
        )
        .await;
    assert_eq!(s3, StatusCode::CREATED);
    let r1: InboxCaptureResponse = json_body(&b1);
    let r3: InboxCaptureResponse = json_body(&b3);
    assert_ne!(r1.task.id, r3.task.id);

    // POST /api/v1/tasks Idempotency-Key deduplication
    let task_key = [("idempotency-key", "task-retry-001")];
    let (ts1, _, tb1) = h
        .send(
            Method::POST,
            "/api/v1/tasks",
            Some(&pat1),
            Some(json!({ "title": "Deduped task" })),
            &task_key,
            None,
        )
        .await;
    let (ts2, _, tb2) = h
        .send(
            Method::POST,
            "/api/v1/tasks",
            Some(&pat1),
            Some(json!({ "title": "Deduped task" })),
            &task_key,
            None,
        )
        .await;
    assert_eq!(ts1, StatusCode::CREATED);
    assert_eq!(ts2, StatusCode::CREATED);
    assert_eq!(tb1, tb2);

    // User 1 should have exactly 2 tasks total (1 from capture, 1 from POST /tasks)
    let tasks = h.repo.list_tasks_by_owner(u1, true).await.unwrap();
    assert_eq!(tasks.len(), 2);
}

// ============================================================================
// OpenAPI 3.1 Contract Parity & Docs Toggle
// ============================================================================

#[tokio::test]
async fn openapi_json_matches_contracts_yaml_and_docs_toggle_works() {
    let h = TestHarness::new().await;
    let (status, _, bytes) = h
        .send(Method::GET, "/api/v1/openapi.json", None, None, &[], None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let spec: Value = json_body(&bytes);
    assert_eq!(spec["openapi"], "3.1.0");
    assert_eq!(spec["info"]["title"], "OpenDing v1 API");

    // Read canonical `contracts/openapi.yaml` and verify 100% path, method, securityScheme,
    // and component schema parity!
    let yaml_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("contracts/openapi.yaml");
    let yaml_text = std::fs::read_to_string(&yaml_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", yaml_path.display()));

    let (yaml_paths, yaml_schemas, yaml_schemes) = parse_openapi_yaml_inventory(&yaml_text);
    assert!(
        yaml_paths.len() >= 20,
        "expected >= 20 paths in openapi.yaml"
    );
    assert!(
        yaml_schemas.len() >= 40,
        "expected >= 40 schemas in openapi.yaml"
    );

    let json_paths = spec["paths"].as_object().expect("paths object");
    for (path, methods) in &yaml_paths {
        let entry = json_paths
            .get(path)
            .unwrap_or_else(|| panic!("missing contract path '{path}' in /api/v1/openapi.json"))
            .as_object()
            .unwrap();
        for method in methods {
            assert!(
                entry.contains_key(method),
                "missing method '{method}' for path '{path}' in /api/v1/openapi.json"
            );
        }
    }

    // Also verify new M4-2 endpoints are documented in /api/v1/openapi.json
    for new_path in [
        "/api/v1/inbox/capture",
        "/api/v1/views/{view}",
        "/api/v1/search",
        "/api/v1/tasks/{id}/complete",
        "/api/v1/tasks/{id}/reopen",
        "/api/v1/tasks/{id}/move",
        "/api/v1/tasks/{id}/plan",
        "/api/v1/openapi.json",
    ] {
        assert!(
            json_paths.contains_key(new_path),
            "missing M4-2 path '{new_path}' in /api/v1/openapi.json"
        );
    }

    let json_schemas = spec["components"]["schemas"]
        .as_object()
        .expect("components.schemas");
    for schema in &yaml_schemas {
        assert!(
            json_schemas.contains_key(schema),
            "missing contract schema '{schema}' in /api/v1/openapi.json"
        );
    }

    let json_schemes = spec["components"]["securitySchemes"]
        .as_object()
        .expect("components.securitySchemes");
    for scheme in &yaml_schemes {
        assert!(
            json_schemes.contains_key(scheme),
            "missing securityScheme '{scheme}' in /api/v1/openapi.json"
        );
    }

    // Docs enabled by default
    let (status, _, bytes) = h
        .send(Method::GET, "/api/v1/docs", None, None, &[], None)
        .await;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(bytes).unwrap();
    assert!(html.contains("/api/v1/openapi.json"));

    // Docs disabled when toggled off
    let h_disabled = TestHarness::with_custom(ApiRateLimitConfig::default(), false).await;
    let (status, _, _) = h_disabled
        .send(Method::GET, "/api/v1/docs", None, None, &[], None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    assert!(api_docs_enabled_from_lookup(|_| None));
    assert!(api_docs_enabled_from_lookup(|_| Some("true".into())));
    assert!(!api_docs_enabled_from_lookup(|_| Some("false".into())));
    assert!(!api_docs_enabled_from_lookup(|_| Some("0".into())));
}

#[tokio::test]
async fn patch_heading_archives_preserves_and_unarchives() {
    let h = TestHarness::new().await;
    let uid = h.create_user("heading-patcher").await;
    let (_, pat) = h.create_pat(uid, "rw", &["read", "write_tasks"]).await;

    let (status, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/projects",
            Some(&pat),
            Some(json!({ "title": "Heading Patch Project" })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let project: Project = json_body(&bytes);

    let (status, _, bytes) = h
        .send(
            Method::POST,
            "/api/v1/headings",
            Some(&pat),
            Some(json!({ "project_id": project.id, "title": "Phase 1" })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let heading: Heading = json_body(&bytes);
    assert!(heading.archived_at.is_none());

    // Archive via PATCH {"archived_at": <int>}
    let (status, _, bytes) = h
        .send(
            Method::PATCH,
            &format!("/api/v1/headings/{}", heading.id),
            Some(&pat),
            Some(json!({ "archived_at": 1_750_000_000_000_i64 })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let archived: Heading = json_body(&bytes);
    assert!(archived.archived_at.is_some());

    // Omitting `archived_at` preserves archived state while renaming.
    let (status, _, bytes) = h
        .send(
            Method::PATCH,
            &format!("/api/v1/headings/{}", heading.id),
            Some(&pat),
            Some(json!({ "title": "Phase 1 Archived" })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let renamed: Heading = json_body(&bytes);
    assert_eq!(renamed.title, "Phase 1 Archived");
    assert!(renamed.archived_at.is_some());

    // Unarchive via PATCH {"archived_at": null}
    let (status, _, bytes) = h
        .send(
            Method::PATCH,
            &format!("/api/v1/headings/{}", heading.id),
            Some(&pat),
            Some(json!({ "archived_at": null })),
            &[],
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let unarchived: Heading = json_body(&bytes);
    assert!(unarchived.archived_at.is_none());
    let persisted = h.repo.get_heading(heading.id).await.unwrap().unwrap();
    assert!(persisted.archived_at.is_none());
}

fn parse_openapi_yaml_inventory(
    yaml: &str,
) -> (
    BTreeMap<String, BTreeSet<String>>,
    BTreeSet<String>,
    BTreeSet<String>,
) {
    let mut paths: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut schemas: BTreeSet<String> = BTreeSet::new();
    let mut schemes: BTreeSet<String> = BTreeSet::new();

    #[derive(PartialEq, Eq)]
    enum Section {
        Other,
        Paths,
        SecuritySchemes,
        Schemas,
    }

    let mut section = Section::Other;
    let mut current_path: Option<String> = None;

    for line in yaml.lines() {
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let indent = line.len() - line.trim_start().len();
        let trimmed = line.trim();

        if indent == 0 {
            if trimmed == "paths:" {
                section = Section::Paths;
            } else {
                section = Section::Other;
            }
            current_path = None;
            continue;
        }

        if indent == 2 {
            if section == Section::Paths {
                if let Some(p) = trimmed.strip_suffix(':')
                    && p.starts_with('/')
                {
                    paths.entry(p.to_string()).or_default();
                    current_path = Some(p.to_string());
                }
            } else if trimmed == "securitySchemes:" {
                section = Section::SecuritySchemes;
            } else if trimmed == "schemas:" {
                section = Section::Schemas;
            } else if trimmed.ends_with(':')
                && matches!(section, Section::SecuritySchemes | Section::Schemas)
            {
                section = Section::Other;
            }
            continue;
        }

        if indent == 4 {
            match section {
                Section::Paths => {
                    if let Some(ref path) = current_path
                        && let Some(m) = trimmed.strip_suffix(':')
                        && matches!(m, "get" | "post" | "put" | "patch" | "delete")
                    {
                        paths.entry(path.clone()).or_default().insert(m.to_string());
                    }
                }
                Section::Schemas => {
                    if let Some(name) = trimmed.strip_suffix(':') {
                        schemas.insert(name.to_string());
                    }
                }
                Section::SecuritySchemes => {
                    if let Some(name) = trimmed.strip_suffix(':') {
                        schemes.insert(name.to_string());
                    }
                }
                Section::Other => {}
            }
        }
    }

    (paths, schemas, schemes)
}

// ============================================================================
// Live WebSocket Fan-Out from REST API Writes
// ============================================================================

#[tokio::test]
async fn rest_inbox_capture_and_complete_broadcast_instant_live_ws_deltas() {
    let h = TestHarness::new().await;
    let uid = h.create_user("wsuser").await;
    let (_, pat) = h
        .create_pat(
            uid,
            "ws-pat",
            &["read", "write_tasks", "capture_inbox", "sync"],
        )
        .await;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
    let app = h.app.clone();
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

    // Connect live WebSocket subscriber
    let ws_url = format!("ws://{addr}/api/v1/realtime/ws");
    let mut ws_req = ws_url.into_client_request().unwrap();
    ws_req
        .headers_mut()
        .insert(AUTHORIZATION, format!("Bearer {pat}").parse().unwrap());
    let (mut ws_stream, _) = connect_async(ws_req).await.expect("ws connect");

    // Trigger REST POST /api/v1/inbox/capture
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let cap_resp = http
        .post(format!("http://{addr}/api/v1/inbox/capture"))
        .bearer_auth(&pat)
        .json(&json!({ "title": "Live WS test" }))
        .send()
        .await
        .unwrap();
    assert_eq!(cap_resp.status(), StatusCode::CREATED);
    let captured: InboxCaptureResponse = cap_resp.json().await.unwrap();
    let task_id: TaskId = captured.task.id;

    // WebSocket client must immediately receive OpsAvailable containing CreateTask!
    let create_frame = timeout(Duration::from_secs(2), ws_stream.next())
        .await
        .expect("create delta timeout")
        .expect("ws frame")
        .expect("ws ok");
    let create_event: LiveDeltaEvent = match create_frame {
        Message::Text(txt) => serde_json::from_str(&txt).unwrap(),
        other => panic!("expected text frame, got {other:?}"),
    };
    match create_event {
        LiveDeltaEvent::OpsAvailable { ops, .. } => {
            assert!(ops.iter().any(|rec| matches!(
                rec.envelope.action,
                DomainAction::CreateTask { task_id: tid, .. } if tid == task_id
            )));
        }
        other => panic!("expected OpsAvailable for CreateTask, got {other:?}"),
    }

    // Trigger REST POST /api/v1/tasks/{id}/complete
    let done_resp = http
        .post(format!("http://{addr}/api/v1/tasks/{task_id}/complete"))
        .bearer_auth(&pat)
        .send()
        .await
        .unwrap();
    assert_eq!(done_resp.status(), StatusCode::OK);

    // WebSocket client must immediately receive OpsAvailable containing CompleteTask!
    let done_frame = timeout(Duration::from_secs(2), ws_stream.next())
        .await
        .expect("complete delta timeout")
        .expect("ws frame")
        .expect("ws ok");
    let done_event: LiveDeltaEvent = match done_frame {
        Message::Text(txt) => serde_json::from_str(&txt).unwrap(),
        other => panic!("expected text frame, got {other:?}"),
    };
    match done_event {
        LiveDeltaEvent::OpsAvailable { ops, .. } => {
            assert!(ops.iter().any(|rec| matches!(
                rec.envelope.action,
                DomainAction::CompleteTask { task_id: tid, .. } if tid == task_id
            )));
        }
        other => panic!("expected OpsAvailable for CompleteTask, got {other:?}"),
    }

    let _ = shutdown_tx.send(());
}
