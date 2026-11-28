//! Unit and integration tests for the built-in scoped MCP server (`/mcp`):
//! Streamable HTTP/SSE transport, dynamic scope-filtered tools & resources,
//! `ActorType::Agent` attribution + live WebSocket fan-out, and hard-delete/admin guardrails.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::http::header::{ACCEPT, ALLOW, AUTHORIZATION, CONTENT_TYPE, COOKIE};
use axum::http::{Method, Request, StatusCode};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use opending_core::{
    ActorType, DomainAction, LifecycleState, PurgeTarget, Tag, TagId, TaskId, Timestamp, UserId,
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
use crate::auth::crypto::{generate_pat, generate_session_token, now_timestamp};
use crate::auth::extractor::SESSION_COOKIE_NAME;
use crate::config::ServerConfig;
use crate::db::{PersonalAccessToken, Repository, SqliteRepository, User, UserRole, UserSession};
use crate::mcp::protocol::{
    JSONRPC_FORBIDDEN, JSONRPC_INVALID_PARAMS, JSONRPC_INVALID_REQUEST, JSONRPC_METHOD_NOT_FOUND,
    JSONRPC_PARSE_ERROR, MCP_PROTOCOL_VERSION, MCP_SERVER_NAME,
};
use crate::mcp::resources::{
    RESOURCE_PROJECTS, RESOURCE_TAGS, RESOURCE_VIEWS_INBOX, RESOURCE_VIEWS_TODAY,
};
use crate::mcp::tools::assert_agent_safe_action;
use crate::realtime::{LiveDeltaEvent, RealtimeHub};

struct McpHarness {
    app: Router,
    repo: Arc<dyn Repository>,
}

impl McpHarness {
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
            RealtimeHub::with_heartbeat_interval(Duration::from_secs(30)),
        )
        .expect("app state");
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
                password_hash: None,
                role: UserRole::Member,
                disabled_at: None,
                created_at: now,
                updated_at: now,
            })
            .await
            .unwrap();
        uid
    }

    async fn mint_pat(&self, user_id: UserId, scopes: &[&str]) -> String {
        let now = now_timestamp();
        let generated = generate_pat();
        self.repo
            .create_pat(&PersonalAccessToken {
                id: Uuid::now_v7(),
                user_id,
                name: "mcp-test-pat".to_string(),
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
        generated.plaintext
    }

    async fn mint_session_cookie(&self, user_id: UserId) -> String {
        let now = now_timestamp();
        let generated = generate_session_token();
        self.repo
            .create_session(&UserSession {
                id: Uuid::now_v7(),
                user_id,
                token_hash: generated.hash,
                user_agent: Some("test-agent".to_string()),
                ip_address: None,
                expires_at: Timestamp::from_millis(now.as_millis() + 3_600_000),
                last_used_at: now,
                revoked_at: None,
                created_at: now,
            })
            .await
            .unwrap();
        generated.plaintext
    }

    async fn post_rpc(&self, token: Option<&str>, body: Value) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri("/mcp")
            .header(CONTENT_TYPE, "application/json");
        if let Some(tok) = token {
            builder = builder.header(AUTHORIZATION, format!("Bearer {tok}"));
        }
        let req = builder
            .body(Body::from(serde_json::to_vec(&body).unwrap()))
            .unwrap();
        let resp = self.app.clone().oneshot(req).await.unwrap();
        let status = resp.status();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let parsed = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| json!({ "_raw": String::from_utf8_lossy(&bytes).to_string() }))
        };
        (status, parsed)
    }

    async fn call_tool(&self, token: &str, name: &str, arguments: Value) -> (StatusCode, Value) {
        self.post_rpc(
            Some(token),
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": name,
                    "arguments": arguments,
                }
            }),
        )
        .await
    }
}

fn tool_names_from_list(body: &Value) -> BTreeSet<String> {
    body["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .map(|t| t["name"].as_str().expect("tool name").to_string())
        .collect()
}

fn parse_tool_payload(rpc_body: &Value) -> Value {
    let text = rpc_body["result"]["content"][0]["text"]
        .as_str()
        .expect("tool content text");
    serde_json::from_str(text).expect("tool JSON text")
}

#[tokio::test]
async fn mcp_authentication_rejects_unauthenticated_cookies_and_non_mcp_pats() {
    let h = McpHarness::new().await;
    let uid = h.create_user("alice").await;
    let read_only_pat = h.mint_pat(uid, &["read", "write_tasks"]).await;
    let cookie = h.mint_session_cookie(uid).await;

    // 1. Unauthenticated POST /mcp -> 401
    let (status, _) = h
        .post_rpc(None, json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }))
        .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // 2. Unauthenticated GET /mcp -> 401
    let resp = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/mcp")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // 3. PAT lacking `Scope::Mcp` -> 403
    let (status, body) = h
        .post_rpc(
            Some(&read_only_pat),
            json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["code"], "insufficient_scope");

    // 4. Browser session cookie on /mcp -> 403 (Bearer PAT strictly required)
    let cookie_req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(CONTENT_TYPE, "application/json")
        .header(COOKIE, format!("{SESSION_COOKIE_NAME}={cookie}"))
        .header("origin", "http://localhost:8080")
        .body(Body::from(
            serde_json::to_vec(&json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" })).unwrap(),
        ))
        .unwrap();
    let cookie_resp = h.app.clone().oneshot(cookie_req).await.unwrap();
    assert_eq!(cookie_resp.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn mcp_protocol_handshake_sse_and_error_handling() {
    let h = McpHarness::new().await;
    let uid = h.create_user("bob").await;
    let token = h.mint_pat(uid, &["mcp", "read"]).await;

    // 1. initialize
    let (status, init) = h
        .post_rpc(
            Some(&token),
            json!({
                "jsonrpc": "2.0",
                "id": "init-1",
                "method": "initialize",
                "params": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "test-client", "version": "1.0.0" }
                }
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(init["jsonrpc"], "2.0");
    assert_eq!(init["id"], "init-1");
    assert_eq!(init["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
    assert_eq!(init["result"]["serverInfo"]["name"], MCP_SERVER_NAME);
    assert!(init["result"]["capabilities"]["tools"].is_object());
    assert!(init["result"]["capabilities"]["resources"].is_object());

    // 2. notifications/initialized (no id -> 202 Accepted)
    let (status, body) = h
        .post_rpc(
            Some(&token),
            json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(body, Value::Null);

    // 3. ping
    let (status, ping) = h
        .post_rpc(
            Some(&token),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(ping["result"], json!({}));

    // 4. POST /mcp with Accept: text/event-stream returns SSE-framed JSON-RPC response
    let sse_post_req = Request::builder()
        .method(Method::POST)
        .uri("/mcp")
        .header(AUTHORIZATION, format!("Bearer {token}"))
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "text/event-stream")
        .body(Body::from(
            serde_json::to_vec(&json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" })).unwrap(),
        ))
        .unwrap();
    let sse_post_resp = h.app.clone().oneshot(sse_post_req).await.unwrap();
    assert_eq!(sse_post_resp.status(), StatusCode::OK);
    assert!(
        sse_post_resp
            .headers()
            .get(CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("text/event-stream")
    );
    let sse_text = String::from_utf8(
        sse_post_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();
    assert!(sse_text.contains("event: message"));
    assert!(sse_text.contains(r#""id":3"#));

    // 5. GET /mcp without Accept: text/event-stream -> 405 Method Not Allowed with Allow: POST
    let get_405 = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/mcp")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_405.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(get_405.headers().get(ALLOW).unwrap(), "POST");

    // 6. GET /mcp with Accept: text/event-stream -> 200 OK text/event-stream
    let get_sse = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/mcp")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(ACCEPT, "text/event-stream")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(get_sse.status(), StatusCode::OK);
    assert!(
        get_sse
            .headers()
            .get(CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("text/event-stream")
    );

    // 7. Parse error, invalid jsonrpc version, unknown method
    let bad_json_resp = h
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/mcp")
                .header(AUTHORIZATION, format!("Bearer {token}"))
                .header(CONTENT_TYPE, "application/json")
                .body(Body::from("{broken json"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_json_resp.status(), StatusCode::BAD_REQUEST);
    let bad_json: Value = serde_json::from_slice(
        &bad_json_resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes(),
    )
    .unwrap();
    assert_eq!(bad_json["error"]["code"], JSONRPC_PARSE_ERROR);

    let (status, bad_ver) = h
        .post_rpc(
            Some(&token),
            json!({ "jsonrpc": "1.0", "id": 9, "method": "ping" }),
        )
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(bad_ver["error"]["code"], JSONRPC_INVALID_REQUEST);

    let (status, unknown) = h
        .post_rpc(
            Some(&token),
            json!({ "jsonrpc": "2.0", "id": 10, "method": "does/not_exist" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(unknown["error"]["code"], JSONRPC_METHOD_NOT_FOUND);
}

#[tokio::test]
async fn dynamic_tools_list_across_all_four_scope_combinations() {
    let h = McpHarness::new().await;
    let uid = h.create_user("carol").await;

    let tok_mcp_only = h.mint_pat(uid, &["mcp"]).await;
    let tok_read = h.mint_pat(uid, &["mcp", "read"]).await;
    let tok_capture = h.mint_pat(uid, &["mcp", "capture_inbox"]).await;
    let tok_read_capture = h.mint_pat(uid, &["mcp", "read", "capture_inbox"]).await;
    let tok_full = h
        .mint_pat(uid, &["mcp", "read", "capture_inbox", "write_tasks"])
        .await;

    let list_req = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });

    // mcp alone -> 0 tools
    let (status, body) = h.post_rpc(Some(&tok_mcp_only), list_req.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert!(tool_names_from_list(&body).is_empty());

    // 1. mcp + read -> ONLY read tools
    let (status, body) = h.post_rpc(Some(&tok_read), list_req.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        tool_names_from_list(&body),
        BTreeSet::from([
            "get_task".to_string(),
            "list_projects_and_areas".to_string(),
            "list_view".to_string(),
            "search_tasks".to_string(),
        ])
    );

    // 2. mcp + capture_inbox -> ONLY capture_to_inbox
    let (status, body) = h.post_rpc(Some(&tok_capture), list_req.clone()).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        tool_names_from_list(&body),
        BTreeSet::from(["capture_to_inbox".to_string()])
    );

    // 3. mcp + read + capture_inbox -> read + capture_to_inbox, ZERO write_tasks tools
    let (status, body) = h.post_rpc(Some(&tok_read_capture), list_req.clone()).await;
    assert_eq!(status, StatusCode::OK);
    let read_capture_names = tool_names_from_list(&body);
    assert_eq!(
        read_capture_names,
        BTreeSet::from([
            "capture_to_inbox".to_string(),
            "get_task".to_string(),
            "list_projects_and_areas".to_string(),
            "list_view".to_string(),
            "search_tasks".to_string(),
        ])
    );
    assert!(!read_capture_names.contains("complete_task"));
    assert!(!read_capture_names.contains("update_task"));
    assert!(!read_capture_names.contains("trash_task"));

    // 4. mcp + read + capture_inbox + write_tasks -> all 12 tools, NEVER purge/admin
    let (status, body) = h.post_rpc(Some(&tok_full), list_req).await;
    assert_eq!(status, StatusCode::OK);
    let full_names = tool_names_from_list(&body);
    assert_eq!(
        full_names,
        BTreeSet::from([
            "capture_to_inbox".to_string(),
            "complete_task".to_string(),
            "create_project".to_string(),
            "get_task".to_string(),
            "list_projects_and_areas".to_string(),
            "list_view".to_string(),
            "manage_checklist".to_string(),
            "move_task".to_string(),
            "schedule_task".to_string(),
            "search_tasks".to_string(),
            "trash_task".to_string(),
            "update_task".to_string(),
        ])
    );
}

#[tokio::test]
async fn capture_inbox_only_pat_rejected_on_read_and_write_tools() {
    let h = McpHarness::new().await;
    let uid = h.create_user("dave").await;
    let capture_tok = h.mint_pat(uid, &["mcp", "capture_inbox"]).await;

    // Capture works
    let (status, cap_resp) = h
        .call_tool(
            &capture_tok,
            "capture_to_inbox",
            json!({ "title": "Buy espresso beans" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let task_id = parse_tool_payload(&cap_resp)["task_id"]
        .as_str()
        .unwrap()
        .to_string();

    // list_view rejected with HTTP 403 + JSON-RPC -32003
    let (status, list_err) = h
        .call_tool(&capture_tok, "list_view", json!({ "view": "inbox" }))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(list_err["error"]["code"], JSONRPC_FORBIDDEN);
    assert_eq!(list_err["error"]["data"]["code"], "insufficient_scope");

    // complete_task rejected with HTTP 403 + JSON-RPC -32003
    let (status, complete_err) = h
        .call_tool(&capture_tok, "complete_task", json!({ "task_id": task_id }))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(complete_err["error"]["code"], JSONRPC_FORBIDDEN);
    assert_eq!(complete_err["error"]["data"]["code"], "insufficient_scope");

    // resources/list is empty and resources/read is rejected with HTTP 403
    let (status, res_list) = h
        .post_rpc(
            Some(&capture_tok),
            json!({ "jsonrpc": "2.0", "id": 5, "method": "resources/list" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(res_list["result"]["resources"].as_array().unwrap().len(), 0);

    let (status, res_read_err) = h
        .post_rpc(
            Some(&capture_tok),
            json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "resources/read",
                "params": { "uri": RESOURCE_VIEWS_INBOX }
            }),
        )
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(res_read_err["error"]["code"], JSONRPC_FORBIDDEN);
}

#[tokio::test]
async fn hard_delete_and_admin_tools_are_explicitly_denied() {
    let h = McpHarness::new().await;
    let uid = h.create_user("eve").await;
    let full_tok = h
        .mint_pat(uid, &["mcp", "read", "capture_inbox", "write_tasks"])
        .await;

    for hard_delete_tool in [
        "purge_trashed",
        "empty_trash",
        "hard_delete",
        "delete_permanently",
        "purge_task",
    ] {
        let (status, body) = h.call_tool(&full_tok, hard_delete_tool, json!({})).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "expected 403 for {hard_delete_tool}"
        );
        assert_eq!(body["error"]["code"], JSONRPC_FORBIDDEN);
        assert_eq!(body["error"]["data"]["code"], "hard_delete_forbidden");
    }

    for admin_tool in [
        "create_token",
        "revoke_token",
        "share_project",
        "add_member",
        "remove_member",
        "delete_user",
        "admin_wipe",
    ] {
        let (status, body) = h.call_tool(&full_tok, admin_tool, json!({})).await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "expected 403 for {admin_tool}"
        );
        assert_eq!(body["error"]["code"], JSONRPC_FORBIDDEN);
        assert_eq!(body["error"]["data"]["code"], "admin_operation_forbidden");
    }

    // Direct guardrail invariant on DomainAction::PurgeTrashed for ActorType::Agent
    let err = assert_agent_safe_action(
        ActorType::Agent,
        true,
        &DomainAction::PurgeTrashed {
            target: PurgeTarget::Task(TaskId::new()),
        },
    )
    .expect_err("PurgeTrashed must be rejected for ActorType::Agent");
    assert_eq!(err.http_status, StatusCode::FORBIDDEN);
    assert_eq!(err.error_code, "hard_delete_forbidden");
}

#[tokio::test]
async fn full_crud_search_resources_and_cross_user_isolation() {
    let h = McpHarness::new().await;
    let alice = h.create_user("alice_full").await;
    let bob = h.create_user("bob_other").await;

    let alice_tok = h
        .mint_pat(alice, &["mcp", "read", "capture_inbox", "write_tasks"])
        .await;
    let bob_tok = h
        .mint_pat(bob, &["mcp", "read", "capture_inbox", "write_tasks"])
        .await;

    // Seed a tag for Alice
    let now = now_timestamp();
    let tag_id = TagId::new();
    h.repo
        .upsert_tag(
            alice,
            &Tag {
                id: tag_id,
                name: "Launch".to_string(),
                parent_id: None,
                shortcut_slot: Some(1),
                created_at: now,
                updated_at: now,
            },
        )
        .await
        .unwrap();

    // 1. capture_to_inbox with parse_tokens + checklist + source_url
    let (status, cap) = h
        .call_tool(
            &alice_tok,
            "capture_to_inbox",
            json!({
                "title": "Ship MCP server #Launch ~45m !2026-12-15",
                "notes": "Remember unique-note-keyword-42 for deep search.",
                "checklist": ["Write protocol tests", "Verify WS fanout"],
                "source_url": "https://example.com/pr/38",
                "parse_tokens": true,
                "today": "2026-11-28"
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let cap_payload = parse_tool_payload(&cap);
    let task_id_str = cap_payload["task_id"].as_str().unwrap().to_string();
    let first_item_id = cap_payload["checklist_item_ids"][0]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(cap_payload["title"], "Ship MCP server");
    assert_eq!(cap_payload["actor_type"], "agent");

    // 2. get_task verifies parsed fields + checklist
    let (status, got) = h
        .call_tool(&alice_tok, "get_task", json!({ "task_id": task_id_str }))
        .await;
    assert_eq!(status, StatusCode::OK);
    let got_payload = parse_tool_payload(&got);
    assert_eq!(got_payload["task"]["title"], "Ship MCP server");
    assert_eq!(got_payload["task"]["effort_minutes"], 45);
    assert_eq!(got_payload["task"]["deadline"], "2026-12-15");
    assert_eq!(got_payload["checklist_items"].as_array().unwrap().len(), 2);

    // 3. Cross-user isolation: Bob cannot get or mutate Alice's private task
    let (status, bob_get) = h
        .call_tool(&bob_tok, "get_task", json!({ "task_id": task_id_str }))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(bob_get["error"]["code"], JSONRPC_FORBIDDEN);

    let (status, bob_complete) = h
        .call_tool(&bob_tok, "complete_task", json!({ "task_id": task_id_str }))
        .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(bob_complete["error"]["code"], JSONRPC_FORBIDDEN);

    // 4. create_project + move_task + update_task + schedule_task + manage_checklist
    let (status, proj) = h
        .call_tool(
            &alice_tok,
            "create_project",
            json!({ "title": "Milestone 4", "notes": "Integrations" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let project_id_str = parse_tool_payload(&proj)["project_id"]
        .as_str()
        .unwrap()
        .to_string();

    let (status, _) = h
        .call_tool(
            &alice_tok,
            "move_task",
            json!({
                "task_id": task_id_str,
                "project_id": project_id_str,
                "processing": "processed"
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = h
        .call_tool(
            &alice_tok,
            "update_task",
            json!({
                "task_id": task_id_str,
                "effort_minutes": 60
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = h
        .call_tool(
            &alice_tok,
            "schedule_task",
            json!({
                "task_id": task_id_str,
                "planning": "scheduled",
                "date": "2026-11-28",
                "evening_intent": true
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let (status, _) = h
        .call_tool(
            &alice_tok,
            "manage_checklist",
            json!({
                "task_id": task_id_str,
                "operation": "toggle",
                "item_id": first_item_id,
                "completed": true
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    // 5. list_view(today) + list_projects_and_areas + search_tasks(deep=false vs deep=true)
    let (status, today_view) = h
        .call_tool(
            &alice_tok,
            "list_view",
            json!({ "view": "today", "today": "2026-11-28" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let today_payload = parse_tool_payload(&today_view);
    assert_eq!(
        today_payload["result"]["evening"][0]["task_id"],
        task_id_str
    );

    let (status, pa) = h
        .call_tool(&alice_tok, "list_projects_and_areas", json!({}))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parse_tool_payload(&pa)["projects"][0]["id"], project_id_str);

    let (status, shallow_search) = h
        .call_tool(
            &alice_tok,
            "search_tasks",
            json!({ "query": "unique-note-keyword-42", "deep": false }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        parse_tool_payload(&shallow_search)["hits"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let (status, deep_search) = h
        .call_tool(
            &alice_tok,
            "search_tasks",
            json!({ "query": "unique-note-keyword-42", "deep": true }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        parse_tool_payload(&deep_search)["tasks"][0]["id"],
        task_id_str
    );

    // 6. resources/list & resources/read for all 4 URIs
    let (status, res_list) = h
        .post_rpc(
            Some(&alice_tok),
            json!({ "jsonrpc": "2.0", "id": 20, "method": "resources/list" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let uris: BTreeSet<String> = res_list["result"]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["uri"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        uris,
        BTreeSet::from([
            RESOURCE_VIEWS_TODAY.to_string(),
            RESOURCE_VIEWS_INBOX.to_string(),
            RESOURCE_PROJECTS.to_string(),
            RESOURCE_TAGS.to_string(),
        ])
    );

    for uri in [
        RESOURCE_VIEWS_TODAY,
        RESOURCE_VIEWS_INBOX,
        RESOURCE_PROJECTS,
        RESOURCE_TAGS,
    ] {
        let (status, res_read) = h
            .post_rpc(
                Some(&alice_tok),
                json!({
                    "jsonrpc": "2.0",
                    "id": 21,
                    "method": "resources/read",
                    "params": { "uri": uri }
                }),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        let content = &res_read["result"]["contents"][0];
        assert_eq!(content["uri"], uri);
        assert_eq!(content["mimeType"], "application/json");
        let parsed: Value = serde_json::from_str(content["text"].as_str().unwrap()).unwrap();
        assert_eq!(parsed["uri"], uri);
    }

    // 7. complete_task + trash_task (soft delete only, recoverable!)
    let (status, _) = h
        .call_tool(
            &alice_tok,
            "complete_task",
            json!({ "task_id": task_id_str }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);

    let tid: TaskId = task_id_str.parse().unwrap();
    let completed = h.repo.get_task(tid).await.unwrap().unwrap();
    assert!(matches!(
        completed.lifecycle,
        LifecycleState::Completed { .. }
    ));

    let (status, trash_resp) = h
        .call_tool(&alice_tok, "trash_task", json!({ "task_id": task_id_str }))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(parse_tool_payload(&trash_resp)["recoverable"], true);

    let trashed = h.repo.get_task(tid).await.unwrap().unwrap();
    assert!(trashed.trashed_at.is_some());

    // Restore from Trash succeeds because it was only soft-deleted!
    let (status, _) = h
        .call_tool(
            &alice_tok,
            "trash_task",
            json!({ "task_id": task_id_str, "restore": true }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let restored = h.repo.get_task(tid).await.unwrap().unwrap();
    assert!(restored.trashed_at.is_none());
}

#[tokio::test]
async fn capture_and_schedule_stamp_agent_actor_and_fan_out_live_ws_deltas() {
    let sqlite = SqliteRepository::connect("sqlite::memory:", 1)
        .await
        .expect("in-memory sqlite");
    let repo: Arc<dyn Repository> = Arc::new(sqlite);
    let config = ServerConfig::with_database_url("sqlite::memory:").unwrap();
    let auth_config = AuthConfig::from_server_config(&config);
    let hub = RealtimeHub::with_heartbeat_interval(Duration::from_secs(30));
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

    // Provision user + Sync PAT (for Desktop/Web WS client) + MCP PATs
    let now = now_timestamp();
    let uid = UserId::new();
    repo.create_user(&User {
        id: uid,
        email: "ws-agent@example.com".to_string(),
        username: "ws_agent".to_string(),
        display_name: "WS Agent User".to_string(),
        password_hash: None,
        role: UserRole::Member,
        disabled_at: None,
        created_at: now,
        updated_at: now,
    })
    .await
    .unwrap();

    let mint = |scopes: &[&str]| {
        let repo = Arc::clone(&repo);
        let scope_vec: Vec<String> = scopes.iter().map(|s| (*s).to_string()).collect();
        async move {
            let generated = generate_pat();
            repo.create_pat(&PersonalAccessToken {
                id: Uuid::now_v7(),
                user_id: uid,
                name: "ws-test-pat".to_string(),
                token_prefix: generated.prefix,
                token_hash: generated.hash,
                scopes: scope_vec,
                expires_at: None,
                revoked_at: None,
                last_used_at: None,
                created_at: now,
            })
            .await
            .unwrap();
            generated.plaintext
        }
    };

    let sync_pat = mint(&["sync", "read", "write_tasks"]).await;
    let capture_mcp_pat = mint(&["mcp", "capture_inbox"]).await;
    let full_mcp_pat = mint(&["mcp", "read", "capture_inbox", "write_tasks"]).await;

    // Connect live WebSocket subscriber simulating open Desktop/Web client
    let ws_url = format!("ws://{addr}/api/v1/realtime/ws");
    let mut ws_req = ws_url.into_client_request().unwrap();
    ws_req
        .headers_mut()
        .insert(AUTHORIZATION, format!("Bearer {sync_pat}").parse().unwrap());
    let (mut ws_stream, _) = connect_async(ws_req).await.expect("WS connect");

    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let mcp_url = format!("http://{addr}/mcp");

    // 1. Agent calls `capture_to_inbox` using capture_inbox-only MCP PAT
    let cap_http_resp = http
        .post(&mcp_url)
        .bearer_auth(&capture_mcp_pat)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "capture_to_inbox",
                "arguments": {
                    "title": "Agent captured item"
                }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(cap_http_resp.status(), StatusCode::OK);
    let cap_json: Value = cap_http_resp.json().await.unwrap();
    let task_id = parse_tool_payload(&cap_json)["task_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Receive live WebSocket delta for capture_to_inbox and assert ActorType::Agent
    let first_ws_msg = timeout(Duration::from_secs(3), ws_stream.next())
        .await
        .expect("WS delta timeout for capture_to_inbox")
        .expect("WS stream open")
        .expect("WS frame ok");
    let Message::Text(first_text) = first_ws_msg else {
        panic!("expected text WS frame, got {first_ws_msg:?}");
    };
    let first_delta: LiveDeltaEvent = serde_json::from_str(&first_text).unwrap();
    match first_delta {
        LiveDeltaEvent::OpsAvailable { ops, .. } => {
            assert_eq!(ops.len(), 1);
            assert_eq!(ops[0].envelope.actor_type, ActorType::Agent);
            assert!(matches!(
                ops[0].envelope.action,
                DomainAction::CreateTask { .. }
            ));
        }
        other => panic!("expected OpsAvailable, got {other:?}"),
    }

    // 2. Agent calls `schedule_task` using full MCP PAT
    let sched_http_resp = http
        .post(&mcp_url)
        .bearer_auth(&full_mcp_pat)
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "schedule_task",
                "arguments": {
                    "task_id": task_id,
                    "planning": "today",
                    "date": "2026-11-28",
                    "evening_intent": false
                }
            }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(sched_http_resp.status(), StatusCode::OK);

    // Receive live WebSocket delta for schedule_task and assert ActorType::Agent
    let second_ws_msg = timeout(Duration::from_secs(3), ws_stream.next())
        .await
        .expect("WS delta timeout for schedule_task")
        .expect("WS stream open")
        .expect("WS frame ok");
    let Message::Text(second_text) = second_ws_msg else {
        panic!("expected text WS frame, got {second_ws_msg:?}");
    };
    let second_delta: LiveDeltaEvent = serde_json::from_str(&second_text).unwrap();
    match second_delta {
        LiveDeltaEvent::OpsAvailable { ops, .. } => {
            assert_eq!(ops.len(), 1);
            assert_eq!(ops[0].envelope.actor_type, ActorType::Agent);
            assert!(matches!(
                ops[0].envelope.action,
                DomainAction::AssignPersonalPlan { .. }
            ));
        }
        other => panic!("expected OpsAvailable, got {other:?}"),
    }

    let _ = shutdown_tx.send(());
}

#[tokio::test]
async fn unauthorized_manage_checklist_does_not_leak_item_existence() {
    let h = McpHarness::new().await;
    let alice = h.create_user("alice_cl").await;
    let bob = h.create_user("bob_cl").await;

    let alice_tok = h
        .mint_pat(alice, &["mcp", "read", "capture_inbox", "write_tasks"])
        .await;
    let bob_tok = h
        .mint_pat(bob, &["mcp", "read", "capture_inbox", "write_tasks"])
        .await;

    let (status, cap) = h
        .call_tool(
            &alice_tok,
            "capture_to_inbox",
            json!({
                "title": "Private checklist task",
                "checklist": ["Secret step"]
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let payload = parse_tool_payload(&cap);
    let task_id = payload["task_id"].as_str().unwrap().to_string();
    let real_item_id = payload["checklist_item_ids"][0]
        .as_str()
        .unwrap()
        .to_string();
    let fake_item_id = Uuid::now_v7().to_string();
    let nonexistent_task_id = TaskId::new().to_string();

    // Unauthorized caller receives identical 403 permission_denied whether item_id exists,
    // does not exist, or task_id itself does not exist — zero existence oracle.
    for (target_task, op, item_id) in [
        (task_id.as_str(), "update", real_item_id.as_str()),
        (task_id.as_str(), "update", fake_item_id.as_str()),
        (task_id.as_str(), "toggle", real_item_id.as_str()),
        (task_id.as_str(), "toggle", fake_item_id.as_str()),
        (task_id.as_str(), "delete", real_item_id.as_str()),
        (task_id.as_str(), "delete", fake_item_id.as_str()),
        (
            nonexistent_task_id.as_str(),
            "toggle",
            fake_item_id.as_str(),
        ),
    ] {
        let (resp_status, body) = h
            .call_tool(
                &bob_tok,
                "manage_checklist",
                json!({
                    "task_id": target_task,
                    "operation": op,
                    "item_id": item_id,
                    "text": "Tampered",
                    "completed": true
                }),
            )
            .await;
        assert_eq!(
            resp_status,
            StatusCode::FORBIDDEN,
            "expected 403 for op={op} item={item_id}"
        );
        assert_eq!(body["error"]["code"], JSONRPC_FORBIDDEN);
        assert_eq!(body["error"]["data"]["code"], "permission_denied");
    }

    // Verify Alice's checklist item was never modified.
    let tid: TaskId = task_id.parse().unwrap();
    let items = h.repo.list_checklist_items(tid).await.unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].text, "Secret step");
    assert!(!items[0].completed);
}

#[tokio::test]
async fn update_task_invalid_assignee_does_not_partially_apply_other_fields() {
    let h = McpHarness::new().await;
    let alice = h.create_user("alice_atom").await;
    let outsider = h.create_user("outsider_atom").await;

    let alice_tok = h
        .mint_pat(alice, &["mcp", "read", "capture_inbox", "write_tasks"])
        .await;

    let now = now_timestamp();
    let tag_id = TagId::new();
    h.repo
        .upsert_tag(
            alice,
            &Tag {
                id: tag_id,
                name: "Atomic".to_string(),
                parent_id: None,
                shortcut_slot: None,
                created_at: now,
                updated_at: now,
            },
        )
        .await
        .unwrap();

    let (status, cap) = h
        .call_tool(
            &alice_tok,
            "capture_to_inbox",
            json!({ "title": "Original title" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let task_id_str = parse_tool_payload(&cap)["task_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Passing an invalid assignee alongside deadline, effort_minutes, and tag_ids must
    // fail upfront before pushing ANY ops in the batch.
    let (status, body) = h
        .call_tool(
            &alice_tok,
            "update_task",
            json!({
                "task_id": task_id_str,
                "title": "Mutated title",
                "assignee_id": outsider.to_string(),
                "deadline": "2026-12-31",
                "effort_minutes": 90,
                "tag_ids": [tag_id.to_string()]
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["error"]["code"], JSONRPC_INVALID_PARAMS);
    assert_eq!(body["error"]["data"]["code"], "invalid_assignee");

    // Confirm zero partial commits landed in the repository.
    let tid: TaskId = task_id_str.parse().unwrap();
    let task = h.repo.get_task(tid).await.unwrap().unwrap();
    assert_eq!(task.title, "Original title");
    assert_eq!(task.assignee_id, None);
    assert_eq!(task.deadline, None);
    assert_eq!(task.effort_minutes, None);
    assert!(task.tag_ids.is_empty());
}
