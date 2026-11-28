use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::routing::post;
use http_body_util::BodyExt;
use opending_core::wire::{OpEnvelope, PROTOCOL_VERSION};
use opending_core::{
    ActorId, ActorType, DomainAction, FieldPatch, OpId, PlanningBucket, ProcessingState, ProjectId,
    ShareGrant, ShareRole, ShareScope, TaskId, Timestamp, UserId,
};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

use crate::app::{AppState, build_app};
use crate::auth::AuthConfig;
use crate::auth::crypto::now_timestamp;
use crate::auth::extractor::SESSION_COOKIE_NAME;
use crate::auth::scopes::{Scope, ScopeSet};
use crate::config::ServerConfig;
use crate::db::{Repository, SqliteRepository, User, UserRole, WebhookDeliveryStatus};
use crate::realtime::RealtimeHub;
use crate::reminders::channels::ssrf::SsrfPolicy;
use crate::sharing::{CreateInviteInput, CreateInviteResult};
use crate::sync::PushRequest;
use crate::webhooks::crypto::{
    HEADER_DELIVERY_ID, HEADER_EVENT, HEADER_SIGNATURE_256, HEADER_TIMESTAMP,
    MASKED_SECRET_DISPLAY, SECRET_KEY_ENV, SecretCipher, WEBHOOK_SECRET_PREFIX, WebhookCryptoError,
    aes256_gcm_decrypt, aes256_gcm_encrypt, generate_webhook_secret, sign_payload,
    verify_signature,
};
use crate::webhooks::events::{
    ALL_WEBHOOK_EVENTS, TEST_PING_EVENT, WebhookEventType, build_share_member_added_event,
    map_op_to_event, validate_subscribed_events,
};
use crate::webhooks::worker::{
    WebhookConfig, WebhookEndpointStatus, WebhookService, WebhookSummary,
};

#[derive(Debug, Clone)]
struct CapturedWebhookRequest {
    event: Option<String>,
    delivery_id: Option<String>,
    timestamp: Option<String>,
    signature: Option<String>,
    content_type: Option<String>,
    raw_body: String,
    received_at: Instant,
}

#[derive(Debug)]
struct MockReceiverState {
    captured: Mutex<Vec<CapturedWebhookRequest>>,
    fail_mode: AtomicBool,
    fail_status: AtomicUsize,
    delay_ms: AtomicUsize,
    hits: AtomicUsize,
}

impl MockReceiverState {
    fn new() -> Self {
        Self {
            captured: Mutex::new(Vec::new()),
            fail_mode: AtomicBool::new(false),
            fail_status: AtomicUsize::new(500),
            delay_ms: AtomicUsize::new(0),
            hits: AtomicUsize::new(0),
        }
    }
}

async fn mock_receiver_handler(
    State(state): State<Arc<MockReceiverState>>,
    headers: HeaderMap,
    body: String,
) -> (StatusCode, &'static str) {
    state.hits.fetch_add(1, Ordering::SeqCst);
    let delay = state.delay_ms.load(Ordering::SeqCst);
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay as u64)).await;
    }

    let get_header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(ToString::to_string)
    };

    state.captured.lock().await.push(CapturedWebhookRequest {
        event: get_header(HEADER_EVENT),
        delivery_id: get_header(HEADER_DELIVERY_ID),
        timestamp: get_header(HEADER_TIMESTAMP),
        signature: get_header(HEADER_SIGNATURE_256),
        content_type: get_header("content-type"),
        raw_body: body,
        received_at: Instant::now(),
    });

    if state.fail_mode.load(Ordering::SeqCst) {
        let code = state.fail_status.load(Ordering::SeqCst) as u16;
        return (
            StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            "downstream error",
        );
    }
    (StatusCode::OK, "received")
}

async fn spawn_mock_receiver() -> (String, Arc<MockReceiverState>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(MockReceiverState::new());
    let router = Router::new()
        .route("/hook", post(mock_receiver_handler))
        .with_state(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (
        format!("http://127.0.0.1:{}/hook", addr.port()),
        state,
        handle,
    )
}

async fn setup_app(webhook_config: WebhookConfig) -> (AppState, Router) {
    let repo: Arc<dyn Repository> = Arc::new(
        SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .unwrap(),
    );
    let server_config = ServerConfig::default();
    let auth_config = AuthConfig::from_server_config(&server_config);
    let state = AppState::new_with_webhook_config(
        server_config,
        repo,
        auth_config,
        RealtimeHub::default(),
        webhook_config,
    )
    .unwrap();
    let router = build_app(state.clone());
    (state, router)
}

async fn seed_user_and_pat(state: &AppState, username: &str, scopes: &[Scope]) -> (UserId, String) {
    let user_id = UserId::new();
    let now = now_timestamp();
    state
        .repo
        .create_user(&User {
            id: user_id,
            email: format!("{username}@example.com"),
            username: username.to_string(),
            display_name: username.to_string(),
            password_hash: None,
            role: UserRole::Member,
            disabled_at: None,
            created_at: now,
            updated_at: now,
        })
        .await
        .unwrap();

    let scope_set = ScopeSet::from_scopes(scopes.iter().copied());
    let generated = crate::auth::crypto::generate_pat();
    state
        .repo
        .create_pat(&crate::db::PersonalAccessToken {
            id: Uuid::now_v7(),
            user_id,
            name: format!("{username}-pat"),
            token_hash: generated.hash,
            token_prefix: generated.prefix,
            scopes: scope_set.to_strings(),
            expires_at: None,
            last_used_at: None,
            revoked_at: None,
            created_at: now,
        })
        .await
        .unwrap();
    (user_id, generated.plaintext)
}

async fn seed_session_cookie(state: &AppState, user_id: UserId) -> String {
    let session_tok = crate::auth::crypto::generate_session_token();
    let now = now_timestamp();
    state
        .repo
        .create_session(&crate::db::UserSession {
            id: Uuid::now_v7(),
            user_id,
            token_hash: session_tok.hash,
            user_agent: Some("test-agent".to_string()),
            ip_address: Some("127.0.0.1".to_string()),
            expires_at: Timestamp::from_millis(now.as_millis() + 3_600_000),
            last_used_at: now,
            revoked_at: None,
            created_at: now,
        })
        .await
        .unwrap();
    format!("{SESSION_COOKIE_NAME}={}", session_tok.plaintext)
}

async fn send_json(
    app: &Router,
    method: &str,
    uri: &str,
    bearer: Option<&str>,
    cookie: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    if let Some(tok) = bearer {
        builder = builder.header("Authorization", format!("Bearer {tok}"));
    }
    if let Some(c) = cookie {
        builder = builder
            .header("Cookie", c)
            .header("Origin", "http://localhost:8080");
    }
    let req = if let Some(json_body) = body {
        builder
            .header("Content-Type", "application/json")
            .body(Body::from(json_body.to_string()))
            .unwrap()
    } else {
        builder.body(Body::empty()).unwrap()
    };

    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let parsed: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or(Value::String(String::from_utf8_lossy(&bytes).to_string()))
    };
    (status, parsed)
}

fn fast_test_webhook_config(allow_private_lan: bool) -> WebhookConfig {
    WebhookConfig {
        http_timeout: Duration::from_secs(2),
        max_concurrency: 4,
        max_attempts: 4,
        retry_backoff: vec![
            Duration::from_millis(25),
            Duration::from_millis(50),
            Duration::from_millis(100),
            Duration::from_millis(200),
        ],
        circuit_breaker_threshold: 25,
        poll_interval: Duration::from_millis(50),
        ssrf_policy: SsrfPolicy { allow_private_lan },
        cipher: SecretCipher::from_passphrase_or_key("test-opending-secret-key-0123456789"),
    }
}

// ============================================================================
// 1. Crypto & NIST SP 800-38D AES-256-GCM + HMAC-SHA256 Verification
// ============================================================================

#[test]
fn aes256_gcm_matches_nist_sp_800_38d_test_case_14_and_16() {
    // NIST SP 800-38D Test Case 14 (256-bit key, 96-bit IV, 128-bit plaintext, empty AAD)
    let key: [u8; 32] = [0u8; 32];
    let iv: [u8; 12] = [0u8; 12];
    let pt: [u8; 16] = [0u8; 16];
    let out = aes256_gcm_encrypt(&key, &iv, &[], &pt);
    assert_eq!(hex::encode(&out[..16]), "cea7403d4d606b6e074ec5d3baf39d18");
    assert_eq!(hex::encode(&out[16..]), "d0d1c8a799996bf0265b98b5d48ab919");
    let decrypted = aes256_gcm_decrypt(&key, &iv, &[], &out).unwrap();
    assert_eq!(decrypted, pt);

    // NIST SP 800-38D Test Case 16 (256-bit key, 96-bit IV, non-empty plaintext + non-empty AAD)
    let key16: [u8; 32] =
        hex::decode("feffe9928665731c6d6a8f9467308308feffe9928665731c6d6a8f9467308308")
            .unwrap()
            .try_into()
            .unwrap();
    let iv16: [u8; 12] = hex::decode("cafebabefacedbaddecaf888")
        .unwrap()
        .try_into()
        .unwrap();
    let pt16 = hex::decode(
        "d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72\
         1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39",
    )
    .unwrap();
    let aad16 = hex::decode("feedfacedeadbeeffeedfacedeadbeefabaddad2").unwrap();
    let out16 = aes256_gcm_encrypt(&key16, &iv16, &aad16, &pt16);
    let expected_ct16 = "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa\
         8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662";
    let expected_tag16 = "76fc6ece0f4e1768cddf8853bb2d551b";
    assert_eq!(hex::encode(&out16[..pt16.len()]), expected_ct16);
    assert_eq!(hex::encode(&out16[pt16.len()..]), expected_tag16);

    let dec16 = aes256_gcm_decrypt(&key16, &iv16, &aad16, &out16).unwrap();
    assert_eq!(dec16, pt16);

    // Tampering tag or AAD fails authentication.
    let mut tampered = out16.clone();
    tampered[0] ^= 0x01;
    assert_eq!(
        aes256_gcm_decrypt(&key16, &iv16, &aad16, &tampered),
        Err(WebhookCryptoError::AuthenticationFailed)
    );
    assert_eq!(
        aes256_gcm_decrypt(&key16, &iv16, b"wrong-aad", &out16),
        Err(WebhookCryptoError::AuthenticationFailed)
    );
}

#[test]
fn secret_cipher_encrypts_with_random_nonces_and_verifies_hmac_sha256() {
    let cipher = SecretCipher::from_lookup(|k| {
        if k == SECRET_KEY_ENV {
            Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".to_string())
        } else {
            None
        }
    });
    let secret = generate_webhook_secret();
    assert!(secret.starts_with(WEBHOOK_SECRET_PREFIX));
    assert!(secret.len() >= WEBHOOK_SECRET_PREFIX.len() + 43);

    let aad = Uuid::now_v7().to_string();
    let enc1 = cipher.encrypt_secret(&secret, aad.as_bytes());
    let enc2 = cipher.encrypt_secret(&secret, aad.as_bytes());
    assert!(enc1.starts_with("enc:v1:"));
    assert_ne!(
        enc1, enc2,
        "fresh 96-bit random nonce must yield distinct ciphertexts"
    );
    assert!(!enc1.contains(&secret));
    assert_eq!(
        cipher.decrypt_secret(&enc1, aad.as_bytes()).unwrap(),
        secret
    );
    assert_eq!(
        cipher.decrypt_secret(&enc1, b"other-webhook-id"),
        Err(WebhookCryptoError::AuthenticationFailed)
    );

    let body = br#"{"id":"evt_1","event":"task.created"}"#;
    let ts = 1_760_000_000_i64;
    let sig = sign_payload(&secret, ts, body);
    assert!(sig.starts_with("sha256="));
    assert_eq!(sig.len(), 7 + 64);
    assert!(verify_signature(&secret, ts, body, &sig));
    assert!(!verify_signature(&secret, ts + 1, body, &sig));
    assert!(!verify_signature(&secret, ts, b"{}", &sig));
    assert!(!verify_signature("whsec_wrong", ts, body, &sig));
}

#[test]
fn event_mapper_covers_all_8_canonical_event_types() {
    assert_eq!(ALL_WEBHOOK_EVENTS.len(), 8);
    let valid = validate_subscribed_events(&[
        "task.created".to_string(),
        "task.updated".to_string(),
        "task.completed".to_string(),
        "task.reopened".to_string(),
        "task.trashed".to_string(),
        "project.created".to_string(),
        "project.completed".to_string(),
        "share.member_added".to_string(),
    ])
    .unwrap();
    assert_eq!(valid.len(), 8);
    assert!(validate_subscribed_events(&[]).is_err());
    assert!(validate_subscribed_events(&["task.deleted".to_string()]).is_err());

    let actor_id = ActorId::new();
    let user_id = UserId::from_uuid(actor_id.as_uuid());
    let now = now_timestamp();
    let make_env = |action: DomainAction| OpEnvelope {
        protocol_version: PROTOCOL_VERSION,
        op_id: OpId::new(),
        client_seq: 1,
        actor_id,
        actor_type: ActorType::Human,
        timestamp_ms: now,
        action,
    };

    let task_id = TaskId::new();
    let project_id = ProjectId::new();

    let cases: Vec<(DomainAction, WebhookEventType)> = vec![
        (
            DomainAction::CreateTask {
                task_id,
                title: "Buy milk".to_string(),
                notes: String::new(),
                processing: ProcessingState::Inbox,
                parent: None,
                deadline: None,
                effort_minutes: None,
                assignee_id: None,
                source_url: None,
                tag_ids: vec![],
            },
            WebhookEventType::TaskCreated,
        ),
        (
            DomainAction::UpdateTaskContent {
                task_id,
                title: Some("Buy oat milk".to_string()),
                notes: None,
                assignee_id: FieldPatch::Unchanged,
                source_url: FieldPatch::Unchanged,
            },
            WebhookEventType::TaskUpdated,
        ),
        (
            DomainAction::CompleteTask {
                task_id,
                completed_by: user_id,
            },
            WebhookEventType::TaskCompleted,
        ),
        (
            DomainAction::ReopenTask { task_id },
            WebhookEventType::TaskReopened,
        ),
        (
            DomainAction::TrashTask { task_id },
            WebhookEventType::TaskTrashed,
        ),
        (
            DomainAction::CreateProject {
                project_id,
                title: "Launch M4".to_string(),
                notes: String::new(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: vec![],
            },
            WebhookEventType::ProjectCreated,
        ),
        (
            DomainAction::CompleteProject { project_id },
            WebhookEventType::ProjectCompleted,
        ),
    ];

    for (action, expected_kind) in cases {
        let (kind, payload) = map_op_to_event(&make_env(action), now).unwrap();
        assert_eq!(kind, expected_kind);
        assert_eq!(payload.event, expected_kind.as_str());
        assert_eq!(payload.actor_id, actor_id);
        assert_eq!(payload.actor_type, ActorType::Human);
    }

    // ShareMemberAdded helper
    let grant = ShareGrant {
        scope: ShareScope::Project(project_id),
        user_id: UserId::new(),
        role: ShareRole::Editor,
        granted_by: user_id,
        created_at: now,
        updated_at: now,
    };
    let share_payload = build_share_member_added_event(user_id, ActorType::Human, &grant, now);
    assert_eq!(share_payload.event, "share.member_added");
    assert_eq!(share_payload.data["role"], "editor");
}

// ============================================================================
// 2. SSRF Rejection, Secret Encryption at Rest, Scope & Ownership Guards
// ============================================================================

#[tokio::test]
async fn ssrf_blocks_loopback_by_default_and_allows_when_opted_in() {
    let (mock_url, _mock, server_handle) = spawn_mock_receiver().await;

    // Default strict policy (allow_private_lan = false) rejects loopback
    let (strict_state, strict_app) = setup_app(fast_test_webhook_config(false)).await;
    let (_uid, pat) = seed_user_and_pat(&strict_state, "alice", &[Scope::Webhooks]).await;

    let (status, body) = send_json(
        &strict_app,
        "POST",
        "/api/v1/webhooks",
        Some(&pat),
        None,
        Some(json!({
            "url": mock_url,
            "events": ["task.created"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["code"], "ssrf_blocked");

    // Opt-in homelab policy (allow_private_lan = true) allows loopback, STILL blocks cloud metadata!
    let (lan_state, lan_app) = setup_app(fast_test_webhook_config(true)).await;
    let (_uid2, pat2) = seed_user_and_pat(&lan_state, "bob", &[Scope::Webhooks]).await;

    let (meta_status, meta_body) = send_json(
        &lan_app,
        "POST",
        "/api/v1/webhooks",
        Some(&pat2),
        None,
        Some(json!({
            "url": "http://169.254.169.254/latest/meta-data",
            "events": ["task.created"]
        })),
    )
    .await;
    assert_eq!(meta_status, StatusCode::BAD_REQUEST);
    assert_eq!(meta_body["code"], "ssrf_blocked");

    let (ok_status, ok_body) = send_json(
        &lan_app,
        "POST",
        "/api/v1/webhooks",
        Some(&pat2),
        None,
        Some(json!({
            "url": mock_url,
            "events": ["task.created"]
        })),
    )
    .await;
    assert_eq!(ok_status, StatusCode::CREATED);
    assert!(ok_body["secret"].as_str().unwrap().starts_with("whsec_"));

    server_handle.abort();
}

#[tokio::test]
async fn crud_encrypts_secret_at_rest_never_returns_on_get_and_enforces_scopes() {
    let (mock_url, mock, server_handle) = spawn_mock_receiver().await;
    let (state, app) = setup_app(fast_test_webhook_config(true)).await;

    let (alice_id, alice_read_pat) = seed_user_and_pat(&state, "alice", &[Scope::Read]).await;
    let alice_cookie = seed_session_cookie(&state, alice_id).await;
    let (_bob_id, bob_webhooks_pat) = seed_user_and_pat(&state, "bob", &[Scope::Webhooks]).await;

    // Read-only PAT is forbidden from webhook management
    let (forbidden_status, _) = send_json(
        &app,
        "GET",
        "/api/v1/webhooks",
        Some(&alice_read_pat),
        None,
        None,
    )
    .await;
    assert_eq!(forbidden_status, StatusCode::FORBIDDEN);

    // Human session cookie is allowed (ScopeSet::full_session includes Scope::Webhooks)
    let (create_status, created) = send_json(
        &app,
        "POST",
        "/api/v1/webhooks",
        None,
        Some(&alice_cookie),
        Some(json!({
            "url": mock_url,
            "events": ["task.created", "task.completed"]
        })),
    )
    .await;
    assert_eq!(create_status, StatusCode::CREATED);
    let webhook_id = Uuid::parse_str(created["webhook"]["id"].as_str().unwrap()).unwrap();
    let initial_secret = created["secret"].as_str().unwrap().to_string();
    assert!(initial_secret.starts_with(WEBHOOK_SECRET_PREFIX));

    // Verify DB row stores AES-256-GCM ciphertext, NOT plaintext!
    let stored = state.repo.get_webhook(webhook_id).await.unwrap().unwrap();
    assert!(stored.secret.starts_with("enc:v1:"));
    assert_ne!(stored.secret, initial_secret);
    assert!(!stored.secret.contains(&initial_secret));

    // GET /api/v1/webhooks NEVER returns plaintext or encrypted secret
    let (list_status, listed) = send_json(
        &app,
        "GET",
        "/api/v1/webhooks",
        None,
        Some(&alice_cookie),
        None,
    )
    .await;
    assert_eq!(list_status, StatusCode::OK);
    let raw_list = listed.to_string();
    assert!(!raw_list.contains(&initial_secret));
    assert!(!raw_list.contains(&stored.secret));
    assert!(!raw_list.contains("enc:v1:"));
    assert_eq!(
        listed["webhooks"][0]["secret_masked"],
        MASKED_SECRET_DISPLAY
    );
    assert_eq!(listed["available_events"].as_array().unwrap().len(), 8);

    // Cross-user access is denied with 404
    let (other_status, _) = send_json(
        &app,
        "DELETE",
        &format!("/api/v1/webhooks/{webhook_id}"),
        Some(&bob_webhooks_pat),
        None,
        None,
    )
    .await;
    assert_eq!(other_status, StatusCode::NOT_FOUND);

    // Rotate secret -> returns new plaintext once & subsequent test ping signs with new secret
    let (rot_status, rotated) = send_json(
        &app,
        "POST",
        &format!("/api/v1/webhooks/{webhook_id}/rotate-secret"),
        None,
        Some(&alice_cookie),
        None,
    )
    .await;
    assert_eq!(rot_status, StatusCode::OK);
    let rotated_secret = rotated["secret"].as_str().unwrap().to_string();
    assert!(rotated_secret.starts_with(WEBHOOK_SECRET_PREFIX));
    assert_ne!(rotated_secret, initial_secret);

    let (ping_status, ping_body) = send_json(
        &app,
        "POST",
        &format!("/api/v1/webhooks/{webhook_id}/test"),
        None,
        Some(&alice_cookie),
        None,
    )
    .await;
    assert_eq!(ping_status, StatusCode::OK);
    assert_eq!(ping_body["ok"], true);
    assert_eq!(ping_body["delivery"]["event_type"], TEST_PING_EVENT);
    assert_eq!(ping_body["delivery"]["response_status"], 200);
    assert!(ping_body["delivery"]["latency_ms"].as_u64().is_some());

    // Verify receiver got exact HMAC-SHA256 signature computed with rotated secret
    let captured = mock.captured.lock().await.clone();
    assert_eq!(captured.len(), 1);
    let req = &captured[0];
    assert_eq!(req.event.as_deref(), Some(TEST_PING_EVENT));
    assert_eq!(
        req.delivery_id.as_deref(),
        ping_body["delivery"]["id"].as_str()
    );
    assert_eq!(req.content_type.as_deref(), Some("application/json"));
    let ts: i64 = req.timestamp.as_deref().unwrap().parse().unwrap();
    let sig = req.signature.as_deref().unwrap();
    assert!(verify_signature(
        &rotated_secret,
        ts,
        req.raw_body.as_bytes(),
        sig
    ));
    assert!(!verify_signature(
        &initial_secret,
        ts,
        req.raw_body.as_bytes(),
        sig
    ));

    // Delete webhook
    let (del_status, del_body) = send_json(
        &app,
        "DELETE",
        &format!("/api/v1/webhooks/{webhook_id}"),
        None,
        Some(&alice_cookie),
        None,
    )
    .await;
    assert_eq!(del_status, StatusCode::OK);
    assert_eq!(del_body["deleted"], true);

    server_handle.abort();
}

// ============================================================================
// 3. Exponential Backoff Retry, Timeout, Deliveries & Redeliver
// ============================================================================

#[tokio::test]
async fn retries_on_500_with_backoff_then_redelivers_successfully() {
    let (mock_url, mock, server_handle) = spawn_mock_receiver().await;
    mock.fail_mode.store(true, Ordering::SeqCst);

    let cfg = WebhookConfig {
        max_attempts: 3,
        retry_backoff: vec![
            Duration::from_millis(30),
            Duration::from_millis(60),
            Duration::from_millis(120),
        ],
        ..fast_test_webhook_config(true)
    };
    let (state, app) = setup_app(cfg).await;
    let (user_id, pat) = seed_user_and_pat(&state, "retryuser", &[Scope::Webhooks]).await;

    let (status, created) = send_json(
        &app,
        "POST",
        "/api/v1/webhooks",
        Some(&pat),
        None,
        Some(json!({
            "url": mock_url,
            "events": ["task.created"]
        })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let webhook_id = Uuid::parse_str(created["webhook"]["id"].as_str().unwrap()).unwrap();
    let secret = created["secret"].as_str().unwrap().to_string();

    // Spawn background worker
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let worker_handle = state.webhooks.spawn_worker(shutdown_rx);

    // Enqueue 1 event directly
    let payload = crate::webhooks::WebhookEventPayload {
        id: Uuid::now_v7(),
        event: "task.created".to_string(),
        timestamp: now_timestamp(),
        actor_id: ActorId::from_uuid(user_id.as_uuid()),
        actor_type: ActorType::Human,
        data: json!({ "title": "Retry me" }),
    };
    let enqueued = state
        .webhooks
        .enqueue_event_for_users(&[user_id], WebhookEventType::TaskCreated, &payload)
        .await
        .unwrap();
    assert_eq!(enqueued, 1);

    // Wait for all 3 attempts to complete and transition to `failed`
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let list = state
            .webhooks
            .list_deliveries(user_id, webhook_id, 50)
            .await
            .unwrap();
        if list.len() == 1 && list[0].status == WebhookDeliveryStatus::Failed {
            assert_eq!(list[0].attempt_count, 3);
            assert_eq!(list[0].response_status, Some(500));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for retries to exhaust"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Verify exponential spacing between attempts (attempt 2 after ~30ms, attempt 3 after ~60ms)
    let captured = mock.captured.lock().await.clone();
    assert_eq!(captured.len(), 3);
    let gap1 = captured[1]
        .received_at
        .duration_since(captured[0].received_at);
    let gap2 = captured[2]
        .received_at
        .duration_since(captured[1].received_at);
    assert!(
        gap1 >= Duration::from_millis(20),
        "gap1 too short: {gap1:?}"
    );
    assert!(
        gap2 >= Duration::from_millis(45),
        "gap2 too short: {gap2:?}"
    );

    // Inspect GET /deliveries via HTTP API
    let (deliv_status, deliv_json) = send_json(
        &app,
        "GET",
        &format!("/api/v1/webhooks/{webhook_id}/deliveries"),
        Some(&pat),
        None,
        None,
    )
    .await;
    assert_eq!(deliv_status, StatusCode::OK);
    let failed_delivery_id = deliv_json["deliveries"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();

    // Receiver recovers -> POST /redeliver/{delivery_id} succeeds!
    mock.fail_mode.store(false, Ordering::SeqCst);
    let (redel_status, redel_json) = send_json(
        &app,
        "POST",
        &format!("/api/v1/webhooks/{webhook_id}/redeliver/{failed_delivery_id}"),
        Some(&pat),
        None,
        None,
    )
    .await;
    assert_eq!(redel_status, StatusCode::ACCEPTED);
    let new_delivery_id = Uuid::parse_str(redel_json["delivery"]["id"].as_str().unwrap()).unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let list = state
            .webhooks
            .list_deliveries(user_id, webhook_id, 50)
            .await
            .unwrap();
        if let Some(d) = list.iter().find(|d| d.id == new_delivery_id)
            && d.status == WebhookDeliveryStatus::Delivered
        {
            assert_eq!(d.response_status, Some(200));
            assert_eq!(d.attempt_count, 1);
            assert!(d.delivered_at.is_some());
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for redelivery"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Verify redelivered signature
    let final_req = mock.captured.lock().await.last().cloned().unwrap();
    let ts: i64 = final_req.timestamp.as_deref().unwrap().parse().unwrap();
    assert!(verify_signature(
        &secret,
        ts,
        final_req.raw_body.as_bytes(),
        final_req.signature.as_deref().unwrap(),
    ));

    let _ = shutdown_tx.send(true);
    let _ = worker_handle.await;
    server_handle.abort();
}

#[tokio::test]
async fn timeout_handling_records_timeout_failure() {
    let (mock_url, mock, server_handle) = spawn_mock_receiver().await;
    mock.delay_ms.store(350, Ordering::SeqCst);

    let cfg = WebhookConfig {
        http_timeout: Duration::from_millis(80),
        max_attempts: 1,
        ..fast_test_webhook_config(true)
    };
    let (state, app) = setup_app(cfg).await;
    let (_user_id, pat) = seed_user_and_pat(&state, "timeoutuser", &[Scope::Webhooks]).await;

    let (_, created) = send_json(
        &app,
        "POST",
        "/api/v1/webhooks",
        Some(&pat),
        None,
        Some(json!({
            "url": mock_url,
            "events": ["task.created"]
        })),
    )
    .await;
    let webhook_id = created["webhook"]["id"].as_str().unwrap();

    let (ping_status, ping_json) = send_json(
        &app,
        "POST",
        &format!("/api/v1/webhooks/{webhook_id}/test"),
        Some(&pat),
        None,
        None,
    )
    .await;
    assert_eq!(ping_status, StatusCode::OK);
    assert_eq!(ping_json["ok"], false);
    assert_eq!(ping_json["delivery"]["status"], "failed");
    assert!(ping_json["delivery"]["response_status"].is_null());
    assert!(
        ping_json["delivery"]["response_body"]
            .as_str()
            .unwrap_or("")
            .contains("timed out")
    );

    server_handle.abort();
}

// ============================================================================
// 4. Circuit Breaker Auto-Pause & Resume Reset
// ============================================================================

#[tokio::test]
async fn circuit_breaker_auto_pauses_after_threshold_and_patch_resumes() {
    let (mock_url, mock, server_handle) = spawn_mock_receiver().await;
    mock.fail_mode.store(true, Ordering::SeqCst);

    let cfg = WebhookConfig {
        max_attempts: 5,
        circuit_breaker_threshold: 3,
        retry_backoff: vec![Duration::from_millis(15); 5],
        ..fast_test_webhook_config(true)
    };
    let (state, app) = setup_app(cfg).await;
    let (user_id, pat) = seed_user_and_pat(&state, "cbuser", &[Scope::Webhooks]).await;

    let (_, created) = send_json(
        &app,
        "POST",
        "/api/v1/webhooks",
        Some(&pat),
        None,
        Some(json!({
            "url": mock_url,
            "events": ["task.created"]
        })),
    )
    .await;
    let webhook_id = Uuid::parse_str(created["webhook"]["id"].as_str().unwrap()).unwrap();

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let worker_handle = state.webhooks.spawn_worker(shutdown_rx);

    let payload = crate::webhooks::WebhookEventPayload {
        id: Uuid::now_v7(),
        event: "task.created".to_string(),
        timestamp: now_timestamp(),
        actor_id: ActorId::from_uuid(user_id.as_uuid()),
        actor_type: ActorType::Human,
        data: json!({ "title": "Will trip circuit breaker" }),
    };
    state
        .webhooks
        .enqueue_event_for_users(&[user_id], WebhookEventType::TaskCreated, &payload)
        .await
        .unwrap();

    // Wait until circuit breaker trips at 3 consecutive failures
    let deadline = Instant::now() + Duration::from_secs(3);
    let paused_summary: WebhookSummary = loop {
        let list = state.webhooks.list_webhooks(user_id).await.unwrap();
        if !list[0].enabled {
            break list[0].clone();
        }
        assert!(Instant::now() < deadline, "circuit breaker did not trip");
        tokio::time::sleep(Duration::from_millis(15)).await;
    };

    assert_eq!(paused_summary.status, WebhookEndpointStatus::Paused);
    assert_eq!(paused_summary.consecutive_failures, 3);
    assert!(
        paused_summary
            .paused_reason
            .as_deref()
            .unwrap_or("")
            .contains("3 consecutive")
    );
    // Persisted disabled in DB
    assert!(
        !state
            .repo
            .get_webhook(webhook_id)
            .await
            .unwrap()
            .unwrap()
            .enabled
    );

    // Subsequent events are NOT enqueued while paused
    let enqueued_while_paused = state
        .webhooks
        .enqueue_event_for_users(&[user_id], WebhookEventType::TaskCreated, &payload)
        .await
        .unwrap();
    assert_eq!(enqueued_while_paused, 0);

    // Resume via PATCH { enabled: true } -> resets consecutive_failures to 0 and clears paused_reason
    let (patch_status, patched) = send_json(
        &app,
        "PATCH",
        &format!("/api/v1/webhooks/{webhook_id}"),
        Some(&pat),
        None,
        Some(json!({ "enabled": true })),
    )
    .await;
    assert_eq!(patch_status, StatusCode::OK);
    assert_eq!(patched["webhook"]["enabled"], true);
    assert_eq!(patched["webhook"]["status"], "active");
    assert_eq!(patched["webhook"]["consecutive_failures"], 0);
    assert!(patched["webhook"]["paused_reason"].is_null());

    // Endpoint recovers and new events deliver normally!
    mock.fail_mode.store(false, Ordering::SeqCst);
    let enqueued_after_resume = state
        .webhooks
        .enqueue_event_for_users(&[user_id], WebhookEventType::TaskCreated, &payload)
        .await
        .unwrap();
    assert_eq!(enqueued_after_resume, 1);

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        let list = state
            .webhooks
            .list_deliveries(user_id, webhook_id, 50)
            .await
            .unwrap();
        if list
            .iter()
            .any(|d| d.status == WebhookDeliveryStatus::Delivered)
        {
            break;
        }
        assert!(Instant::now() < deadline, "resumed webhook did not deliver");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let _ = shutdown_tx.send(true);
    let _ = worker_handle.await;
    server_handle.abort();
}

// ============================================================================
// 5. Non-Blocking Post-Commit Hook from SyncService::push & share.member_added
// ============================================================================

#[tokio::test]
async fn sync_push_enqueues_non_blockingly_and_delivers_signed_event() {
    let (mock_url, mock, server_handle) = spawn_mock_receiver().await;
    // Receiver intentionally slow (450ms) to prove SyncService::push NEVER waits on HTTP delivery
    mock.delay_ms.store(450, Ordering::SeqCst);

    let (state, app) = setup_app(fast_test_webhook_config(true)).await;
    let (user_id, pat) =
        seed_user_and_pat(&state, "syncuser", &[Scope::Sync, Scope::Webhooks]).await;

    let (_, created) = send_json(
        &app,
        "POST",
        "/api/v1/webhooks",
        Some(&pat),
        None,
        Some(json!({
            "url": mock_url,
            "events": ["task.created"]
        })),
    )
    .await;
    let secret = created["secret"].as_str().unwrap().to_string();

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let worker_handle = state.webhooks.spawn_worker(shutdown_rx);

    let task_id = TaskId::new();
    let op = OpEnvelope {
        protocol_version: PROTOCOL_VERSION,
        op_id: OpId::new(),
        client_seq: 1,
        actor_id: ActorId::from_uuid(user_id.as_uuid()),
        actor_type: ActorType::Human,
        timestamp_ms: now_timestamp(),
        action: DomainAction::CreateTask {
            task_id,
            title: "Ship M4-5 webhooks".to_string(),
            notes: "With HMAC-SHA256".to_string(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: vec![],
        },
    };
    let push_req = PushRequest {
        protocol_version: PROTOCOL_VERSION,
        device_id: "test-device".to_string(),
        ops: vec![op],
    };

    let push_started = Instant::now();
    let (push_status, push_body) = send_json(
        &app,
        "POST",
        "/api/v1/sync/push",
        Some(&pat),
        None,
        Some(serde_json::to_value(&push_req).unwrap()),
    )
    .await;
    let push_elapsed = push_started.elapsed();
    assert_eq!(push_status, StatusCode::OK);
    assert_eq!(push_body["accepted_op_ids"].as_array().unwrap().len(), 1);
    assert!(
        push_elapsed < Duration::from_millis(250),
        "/sync/push must never block on slow 450ms webhook HTTP delivery (took {push_elapsed:?})"
    );

    // Wait for background worker to complete the slow 450ms delivery
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if !mock.captured.lock().await.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "background webhook delivery never arrived"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    let req = mock.captured.lock().await[0].clone();
    assert_eq!(req.event.as_deref(), Some("task.created"));
    let ts: i64 = req.timestamp.as_deref().unwrap().parse().unwrap();
    assert!(verify_signature(
        &secret,
        ts,
        req.raw_body.as_bytes(),
        req.signature.as_deref().unwrap(),
    ));
    let parsed_body: Value = serde_json::from_str(&req.raw_body).unwrap();
    assert_eq!(parsed_body["event"], "task.created");
    assert_eq!(parsed_body["data"]["title"], "Ship M4-5 webhooks");
    assert_eq!(parsed_body["data"]["task_id"], task_id.to_string());

    let _ = shutdown_tx.send(true);
    let _ = worker_handle.await;
    server_handle.abort();
}

#[tokio::test]
async fn share_invite_accept_emits_share_member_added_webhook() {
    let (mock_url, mock, server_handle) = spawn_mock_receiver().await;
    let (state, app) = setup_app(fast_test_webhook_config(true)).await;

    let (owner_id, owner_pat) = seed_user_and_pat(
        &state,
        "owner",
        &[Scope::Sync, Scope::WriteTasks, Scope::Webhooks],
    )
    .await;
    let (_member_id, member_pat) =
        seed_user_and_pat(&state, "member", &[Scope::Sync, Scope::WriteTasks]).await;

    // Owner creates a project via sync push
    let project_id = ProjectId::new();
    let create_proj_req = PushRequest {
        protocol_version: PROTOCOL_VERSION,
        device_id: "owner-dev".to_string(),
        ops: vec![OpEnvelope {
            protocol_version: PROTOCOL_VERSION,
            op_id: OpId::new(),
            client_seq: 1,
            actor_id: ActorId::from_uuid(owner_id.as_uuid()),
            actor_type: ActorType::Human,
            timestamp_ms: now_timestamp(),
            action: DomainAction::CreateProject {
                project_id,
                title: "Shared Project".to_string(),
                notes: String::new(),
                area_id: None,
                planning: PlanningBucket::Active,
                deadline: None,
                tag_ids: vec![],
            },
        }],
    };
    let (p_status, _) = send_json(
        &app,
        "POST",
        "/api/v1/sync/push",
        Some(&owner_pat),
        None,
        Some(serde_json::to_value(&create_proj_req).unwrap()),
    )
    .await;
    assert_eq!(p_status, StatusCode::OK);

    // Owner registers webhook subscribed to share.member_added
    let (w_status, created) = send_json(
        &app,
        "POST",
        "/api/v1/webhooks",
        Some(&owner_pat),
        None,
        Some(json!({
            "url": mock_url,
            "events": ["share.member_added"]
        })),
    )
    .await;
    assert_eq!(w_status, StatusCode::CREATED);
    let secret = created["secret"].as_str().unwrap().to_string();

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let worker_handle = state.webhooks.spawn_worker(shutdown_rx);

    // Owner creates invite, member accepts via HTTP route
    let invite = state
        .sharing
        .create_invite(
            owner_id,
            crate::sharing::ResourceType::Project,
            project_id.as_uuid(),
            CreateInviteInput {
                role: ShareRole::Editor,
                email: None,
                username: None,
                expires_in_secs: None,
                expires_at: None,
                max_uses: Some(1),
            },
        )
        .await
        .unwrap();
    let invite_token = match invite {
        CreateInviteResult::TokenInvite { token, .. } => token,
        CreateInviteResult::DirectGrant { .. } => panic!("expected token invite"),
    };

    let (accept_status, _) = send_json(
        &app,
        "POST",
        &format!("/api/v1/shares/invites/{invite_token}/accept"),
        Some(&member_pat),
        None,
        None,
    )
    .await;
    assert_eq!(accept_status, StatusCode::OK);

    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        if !mock.captured.lock().await.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "share.member_added webhook not delivered"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let req = mock.captured.lock().await[0].clone();
    assert_eq!(req.event.as_deref(), Some("share.member_added"));
    let ts: i64 = req.timestamp.as_deref().unwrap().parse().unwrap();
    assert!(verify_signature(
        &secret,
        ts,
        req.raw_body.as_bytes(),
        req.signature.as_deref().unwrap(),
    ));
    let parsed: Value = serde_json::from_str(&req.raw_body).unwrap();
    assert_eq!(parsed["event"], "share.member_added");
    assert_eq!(parsed["data"]["role"], "editor");

    let _ = shutdown_tx.send(true);
    let _ = worker_handle.await;
    server_handle.abort();
}

#[test]
fn webhook_service_debug_redacts_secrets() {
    let cipher = SecretCipher::from_passphrase_or_key("super-secret-master-key");
    let dbg = format!("{cipher:?}");
    assert!(!dbg.contains("super-secret-master-key"));
    assert!(dbg.contains("[REDACTED]"));

    let _ = WebhookService::from_env;
}

// ============================================================================
// 6. Reviewer Regression Tests (Persisted 0o600 Key, >100 Rows, Concurrent CB)
// ============================================================================

#[test]
fn persisted_fallback_key_file_0600_survives_restart_and_decrypts() {
    let base_dir = std::env::temp_dir().join(format!("opending-wh-key-test-{}", Uuid::now_v7()));
    let nested_dir = base_dir.join("data");
    assert!(!nested_dir.exists());

    // Process 1: OPENDING_SECRET_KEY unset -> creates 0o700 dir + 0o600 key file
    let cipher1 = SecretCipher::from_lookup_with_fallback_dir(|_| None, Some(&nested_dir));
    let key_file = nested_dir.join(crate::webhooks::FALLBACK_WEBHOOK_SECRET_KEY_FILENAME);
    assert!(key_file.exists());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let dir_mode = std::fs::metadata(&nested_dir).unwrap().permissions().mode() & 0o777;
        let file_mode = std::fs::metadata(&key_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            dir_mode, 0o700,
            "newly created key dir must have mode 0o700"
        );
        assert_eq!(file_mode, 0o600, "fallback key file must have mode 0o600");
    }

    let webhook_id = Uuid::now_v7().to_string();
    let secret = generate_webhook_secret();
    let encrypted = cipher1.encrypt_secret(&secret, webhook_id.as_bytes());

    // Process 2 (simulated server restart): loads exact same persisted key and decrypts cleanly
    let cipher2 = SecretCipher::from_lookup_with_fallback_dir(|_| None, Some(&nested_dir));
    assert_eq!(cipher1, cipher2);
    let decrypted = cipher2
        .decrypt_secret(&encrypted, webhook_id.as_bytes())
        .unwrap();
    assert_eq!(decrypted, secret);

    // ServerConfig helper returns None for in-memory SQLite and Some(parent) for file-backed SQLite
    let mem_cfg = ServerConfig::with_database_url("sqlite::memory:").unwrap();
    assert!(crate::webhooks::worker::fallback_key_dir_for_server(&mem_cfg).is_none());
    let file_cfg =
        ServerConfig::with_database_url(format!("sqlite://{}/opending.db", nested_dir.display()))
            .unwrap();
    assert_eq!(
        crate::webhooks::worker::fallback_key_dir_for_server(&file_cfg),
        Some(nested_dir.clone())
    );

    let _ = std::fs::remove_dir_all(&base_dir);
}

#[tokio::test]
async fn pending_delivery_beyond_100_history_rows_is_not_stranded() {
    let (mock_url, mock, server_handle) = spawn_mock_receiver().await;
    let (state, app) = setup_app(fast_test_webhook_config(true)).await;
    let (user_id, pat) = seed_user_and_pat(&state, "histuser", &[Scope::Webhooks]).await;

    let (_, created) = send_json(
        &app,
        "POST",
        "/api/v1/webhooks",
        Some(&pat),
        None,
        Some(json!({
            "url": mock_url,
            "events": ["task.created"]
        })),
    )
    .await;
    let webhook_id = Uuid::parse_str(created["webhook"]["id"].as_str().unwrap()).unwrap();

    // Insert 1 older pending delivery at t0
    let base_ms = now_timestamp().as_millis() - 500_000;
    let old_pending_id = Uuid::now_v7();
    state
        .repo
        .upsert_webhook_delivery(&crate::db::WebhookDelivery {
            id: old_pending_id,
            webhook_id,
            event_type: "task.created".to_string(),
            payload_json: json!({
                "id": Uuid::now_v7(),
                "event": "task.created",
                "timestamp": base_ms,
                "actor_id": ActorId::from_uuid(user_id.as_uuid()),
                "actor_type": ActorType::Human,
                "data": { "marker": "old-beyond-100" }
            })
            .to_string(),
            status: WebhookDeliveryStatus::Pending,
            attempt_count: 1,
            response_status: Some(500),
            response_body: Some("transient".to_string()),
            next_attempt_at: Some(Timestamp::from_millis(base_ms + 1_000)),
            delivered_at: None,
            created_at: Timestamp::from_millis(base_ms),
        })
        .await
        .unwrap();

    // Insert 125 newer already-delivered rows so `old_pending_id` sits outside the newest 100
    for i in 1..=125_i64 {
        let ts = Timestamp::from_millis(base_ms + i * 1_000);
        state
            .repo
            .upsert_webhook_delivery(&crate::db::WebhookDelivery {
                id: Uuid::now_v7(),
                webhook_id,
                event_type: "task.created".to_string(),
                payload_json: r#"{"event":"task.created"}"#.to_string(),
                status: WebhookDeliveryStatus::Delivered,
                attempt_count: 1,
                response_status: Some(200),
                response_body: Some("ok".to_string()),
                next_attempt_at: None,
                delivered_at: Some(ts),
                created_at: ts,
            })
            .await
            .unwrap();
    }

    let (processed, _) = state.webhooks.process_due_deliveries().await.unwrap();
    assert_eq!(
        processed, 1,
        "older pending delivery beyond 100 rows must be discovered and delivered"
    );

    let captured = mock.captured.lock().await.clone();
    assert_eq!(captured.len(), 1);
    assert_eq!(
        captured[0].delivery_id.as_deref(),
        Some(old_pending_id.to_string().as_str())
    );
    assert!(captured[0].raw_body.contains("old-beyond-100"));

    server_handle.abort();
}

#[tokio::test]
async fn concurrent_in_flight_deliveries_stop_immediately_when_circuit_breaker_trips() {
    let (mock_url, mock, server_handle) = spawn_mock_receiver().await;
    mock.fail_mode.store(true, Ordering::SeqCst);

    let cfg = WebhookConfig {
        max_concurrency: 2,
        max_attempts: 3,
        circuit_breaker_threshold: 2,
        retry_backoff: vec![Duration::from_secs(60); 3],
        ..fast_test_webhook_config(true)
    };
    let (state, app) = setup_app(cfg).await;
    let (user_id, pat) = seed_user_and_pat(&state, "conccb", &[Scope::Webhooks]).await;

    let (_, created) = send_json(
        &app,
        "POST",
        "/api/v1/webhooks",
        Some(&pat),
        None,
        Some(json!({
            "url": mock_url,
            "events": ["task.created"]
        })),
    )
    .await;
    let webhook_id = Uuid::parse_str(created["webhook"]["id"].as_str().unwrap()).unwrap();

    // Enqueue 8 independent due deliveries for the same webhook
    for i in 0..8 {
        let payload = crate::webhooks::WebhookEventPayload {
            id: Uuid::now_v7(),
            event: "task.created".to_string(),
            timestamp: now_timestamp(),
            actor_id: ActorId::from_uuid(user_id.as_uuid()),
            actor_type: ActorType::Human,
            data: json!({ "idx": i }),
        };
        state
            .webhooks
            .enqueue_event_for_users(&[user_id], WebhookEventType::TaskCreated, &payload)
            .await
            .unwrap();
    }

    let (processed, _) = state.webhooks.process_due_deliveries().await.unwrap();
    assert_eq!(processed, 8);

    // With max_concurrency=2 and circuit_breaker_threshold=2, only the first 2 concurrent
    // attempts should ever hit the downstream server; remaining 6 must be short-circuited!
    let hits = mock.hits.load(Ordering::SeqCst);
    assert_eq!(
        hits, 2,
        "remaining queued deliveries must stop immediately once circuit trips (got {hits} hits)"
    );

    let summary = state.webhooks.list_webhooks(user_id).await.unwrap();
    assert_eq!(summary[0].status, WebhookEndpointStatus::Paused);
    assert!(!summary[0].enabled);

    let deliveries = state
        .webhooks
        .list_deliveries(user_id, webhook_id, 50)
        .await
        .unwrap();
    let skipped = deliveries
        .iter()
        .filter(|d| {
            d.status == WebhookDeliveryStatus::Failed
                && d.response_body
                    .as_deref()
                    .unwrap_or("")
                    .contains("skipped: webhook is paused or disabled")
        })
        .count();
    assert_eq!(skipped, 6);

    server_handle.abort();
}
