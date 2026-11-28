//! Unit and integration tests for structured logging, redaction, probes, and Prometheus metrics.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::header::{AUTHORIZATION, CONTENT_TYPE, COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, Uri};
use http_body_util::BodyExt;
use serde_json::Value;
use tower::ServiceExt;
use uuid::Uuid;

use opending_core::wire::{OpEnvelope, PROTOCOL_VERSION};
use opending_core::{ActorId, ActorType, DomainAction, OpId, ProcessingState, TaskId};

use crate::admin_cli::admin_create_user;
use crate::app::{AppState, build_app};
use crate::auth::AuthConfig;
use crate::auth::crypto::{generate_pat, now_timestamp};
use crate::config::ServerConfig;
use crate::db::{PersonalAccessToken, Repository, SqliteRepository, UserRole};
use crate::observability::{
    LogFormat, LoggingConfig, MetricsConfig, ObservabilityState, PROMETHEUS_CONTENT_TYPE, REDACTED,
    SERVER_VERSION, authorize_metrics_bearer, build_dedicated_metrics_router, normalize_route_path,
    redact_headers, redact_sensitive_text, redact_uri,
};
use crate::realtime::RealtimeHub;
use crate::sync::PushRequest;

async fn build_state_with_metrics(
    repo: Arc<dyn Repository>,
    metrics_config: MetricsConfig,
) -> AppState {
    let config = ServerConfig::with_database_url("sqlite::memory:").unwrap();
    let auth_cfg = AuthConfig::from_server_config(&config);
    AppState::new(config, repo, auth_cfg, RealtimeHub::default())
        .unwrap()
        .with_metrics_config(metrics_config)
}

#[tokio::test]
async fn healthz_returns_200_with_status_version_and_uptime() {
    let repo: Arc<dyn Repository> = Arc::new(
        SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .unwrap(),
    );
    let state = build_state_with_metrics(repo, MetricsConfig::default()).await;
    let app = build_app(state);

    let req = Request::builder()
        .method(Method::GET)
        .uri("/healthz")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["status"], "ok");
    assert_eq!(body["version"], SERVER_VERSION);
    assert!(body["uptime_s"].is_u64());
}

#[tokio::test]
async fn readyz_returns_200_on_healthy_db_and_503_on_broken_db_or_missing_schema() {
    // 1. Healthy DB -> 200 OK
    let healthy_repo = SqliteRepository::connect("sqlite::memory:", 1)
        .await
        .unwrap();
    let state =
        build_state_with_metrics(Arc::new(healthy_repo.clone()), MetricsConfig::default()).await;
    let app = build_app(state);

    let req = Request::builder()
        .method(Method::GET)
        .uri("/readyz")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["status"], "ready");
    assert_eq!(body["database"], "ok");
    assert_eq!(body["version"], SERVER_VERSION);

    // 2. Broken schema (missing migrated table) -> 503 Service Unavailable
    sqlx::query("DROP TABLE sync_ops")
        .execute(healthy_repo.writer_pool())
        .await
        .unwrap();
    let req = Request::builder()
        .method(Method::GET)
        .uri("/readyz")
        .body(Body::empty())
        .unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["status"], "not_ready");
    assert_eq!(body["database"], "error");
    assert!(body["error"].as_str().is_some_and(|s| !s.is_empty()));

    // 3. Closed / unreachable DB pool -> 503 Service Unavailable
    healthy_repo.writer_pool().close().await;
    healthy_repo.reader_pool().close().await;
    let req = Request::builder()
        .method(Method::GET)
        .uri("/readyz")
        .body(Body::empty())
        .unwrap();
    let resp = app.oneshot(req).await.unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let body: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(body["status"], "not_ready");
    assert_eq!(body["database"], "error");
    assert!(body["error"].as_str().is_some_and(|s| !s.is_empty()));
}

#[tokio::test]
async fn metrics_access_control_404_when_unconfigured_401_on_bad_token_200_on_valid_token() {
    let repo: Arc<dyn Repository> = Arc::new(
        SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .unwrap(),
    );

    // Case A: Neither OPENDING_METRICS_TOKEN nor OPENDING_METRICS_BIND configured -> 404.
    let unconfigured_state =
        build_state_with_metrics(Arc::clone(&repo), MetricsConfig::default()).await;
    let unconfigured_app = build_app(unconfigured_state);
    let resp = unconfigured_app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/metrics")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // Case B: Only OPENDING_METRICS_BIND set -> 404 on public app, 200 on dedicated router.
    let bind_only_cfg = MetricsConfig {
        token: None,
        bind_addr: Some("127.0.0.1:9090".parse::<SocketAddr>().unwrap()),
    };
    let bind_only_state = build_state_with_metrics(Arc::clone(&repo), bind_only_cfg).await;
    let dedicated_router = build_dedicated_metrics_router(bind_only_state.observability.clone());
    let public_app = build_app(bind_only_state);

    let pub_resp = public_app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/metrics")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pub_resp.status(), StatusCode::NOT_FOUND);

    let ded_resp = dedicated_router
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/metrics")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ded_resp.status(), StatusCode::OK);
    assert_eq!(
        ded_resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some(PROMETHEUS_CONTENT_TYPE)
    );

    // Case C: OPENDING_METRICS_TOKEN configured -> 401 when missing/wrong, 200 when valid.
    let token_cfg = MetricsConfig {
        token: Some("scrape-secret-token-42".to_string()),
        bind_addr: None,
    };
    let state = build_state_with_metrics(repo, token_cfg).await;
    // Populate domain metrics to verify every required metric family renders cleanly.
    state.observability.metrics.inc_sync_push_ops("applied", 3);
    state.observability.metrics.set_active_ws_connections(2);
    state
        .observability
        .metrics
        .inc_reminders_dispatched("web_push", "delivered");
    state.observability.metrics.inc_webhooks_failed(1);
    state.observability.metrics.set_db_pool_connections(5);
    state
        .observability
        .metrics
        .record_backup_success(1_732_000_000);
    state.observability.metrics.inc_backup_failures(1);
    let app = build_app(state);

    // Trigger a normal route so HTTP request counters and histograms have observations.
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/healthz")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    // Missing token -> 401.
    let resp_missing = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/metrics")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_missing.status(), StatusCode::UNAUTHORIZED);

    // Wrong token -> 401.
    let resp_wrong = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/metrics")
                .header(AUTHORIZATION, "Bearer wrong-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_wrong.status(), StatusCode::UNAUTHORIZED);

    // Valid Bearer token -> 200 with Prometheus 0.0.4 text format and all required metrics.
    let resp_ok = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/metrics")
                .header(AUTHORIZATION, "Bearer scrape-secret-token-42")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp_ok.status(), StatusCode::OK);
    assert_eq!(
        resp_ok
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok()),
        Some(PROMETHEUS_CONTENT_TYPE)
    );

    let text = String::from_utf8(
        resp_ok
            .into_body()
            .collect()
            .await
            .unwrap()
            .to_bytes()
            .to_vec(),
    )
    .unwrap();

    for required_metric in [
        "opending_http_requests_total",
        "opending_http_request_duration_seconds",
        "opending_sync_push_ops_total",
        "opending_active_ws_connections",
        "opending_reminders_dispatched_total",
        "opending_webhooks_failed_total",
        "opending_db_pool_connections",
        "opending_backup_last_success_timestamp",
        "opending_backup_failures_total",
    ] {
        assert!(
            text.contains(required_metric),
            "expected /metrics output to contain '{required_metric}', got:\n{text}"
        );
    }
    assert!(text.contains(
        "opending_http_requests_total{method=\"GET\",route=\"/healthz\",status=\"200\"} 1"
    ));
    assert!(text.contains("opending_sync_push_ops_total{outcome=\"applied\"} 3"));
    assert!(text.contains("opending_active_ws_connections 2"));
    assert!(text.contains(
        "opending_reminders_dispatched_total{channel=\"web_push\",outcome=\"delivered\"} 1"
    ));
    assert!(text.contains("opending_webhooks_failed_total 1"));
    assert!(text.contains("opending_db_pool_connections 5"));
    assert!(text.contains("opending_backup_last_success_timestamp 1732000000"));
    assert!(text.contains("opending_backup_failures_total 1"));
}

#[tokio::test]
async fn metrics_route_labels_never_leak_uuids_emails_titles_or_pats() {
    let repo: Arc<dyn Repository> = Arc::new(
        SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .unwrap(),
    );
    let token_cfg = MetricsConfig {
        token: Some("metrics-check-token".to_string()),
        bind_addr: None,
    };
    let state = build_state_with_metrics(repo, token_cfg).await;
    let app = build_app(state);

    let secret_uuid = Uuid::now_v7().to_string();
    let secret_email = "private.user@example.com";
    let secret_title = "BuySecretBirthdayGift";
    let secret_pat = "od_pat_NeverAppearInMetrics987654321";

    // Matched route with UUID path param -> must normalize to `/api/v1/tasks/{id}`.
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!("/api/v1/tasks/{secret_uuid}"))
                .header(AUTHORIZATION, format!("Bearer {secret_pat}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    // Unmatched route containing UUID, email, task title, and PAT -> must collapse to `/unmatched`.
    let _ = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri(format!(
                    "/api/v1/unknown/{secret_uuid}/{secret_email}/{secret_title}/{secret_pat}?token={secret_pat}"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();

    let resp = app
        .oneshot(
            Request::builder()
                .method(Method::GET)
                .uri("/metrics")
                .header(AUTHORIZATION, "Bearer metrics-check-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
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

    assert!(
        body.contains("route=\"/api/v1/tasks/{id}\""),
        "expected normalized matched route label in metrics:\n{body}"
    );
    assert!(
        body.contains("route=\"/unmatched\""),
        "expected /unmatched label for 404 fallback:\n{body}"
    );

    for forbidden in [secret_uuid.as_str(), secret_email, secret_title, secret_pat] {
        assert!(
            !body.contains(forbidden),
            "forbidden high-cardinality/sensitive value '{forbidden}' leaked into /metrics:\n{body}"
        );
    }

    // Direct unit check on `normalize_route_path`.
    assert_eq!(
        normalize_route_path(&format!("/api/v1/tasks/{secret_uuid}")),
        "/api/v1/tasks/{id}"
    );
    assert_eq!(
        normalize_route_path(&format!("/api/v1/users/{secret_email}/tokens/{secret_pat}")),
        "/api/v1/users/{id}/tokens/{id}"
    );
    assert_eq!(
        normalize_route_path(&format!("/api/v1/tasks/{secret_title}?token={secret_pat}")),
        "/api/v1/tasks/{id}"
    );
}

#[test]
fn log_redaction_scrubs_pats_auth_headers_cookies_signatures_passwords_and_query_tokens() {
    let raw = concat!(
        "Authorization: Bearer super_secret_jwt_12345\n",
        "Cookie: opending_session=cookie_secret_999; theme=dark\n",
        "Set-Cookie: opending_session=new_cookie_888; HttpOnly; Secure\n",
        "X-OpenDing-Signature-256: sha256=deadbeefcafebabe1234\n",
        "GET /api/v1/ws?token=ws_secret_token_777&scope=all\n",
        "pat=od_pat_AbCdEfGhIjKlMnOpQrStUvWxYz012345\n",
        "{\"email\":\"alice@example.com\",\"password\":\"MyUltraSecretPass!\"}\n",
        "db_url=postgres://opending:DbSecretPass99@localhost:5432/opending\n"
    );

    let scrubbed = redact_sensitive_text(raw);

    for leaked in [
        "super_secret_jwt_12345",
        "cookie_secret_999",
        "new_cookie_888",
        "deadbeefcafebabe1234",
        "ws_secret_token_777",
        "od_pat_AbCdEfGhIjKlMnOpQrStUvWxYz012345",
        "MyUltraSecretPass!",
        "DbSecretPass99",
    ] {
        assert!(
            !scrubbed.contains(leaked),
            "secret '{leaked}' was NOT redacted from:\n{scrubbed}"
        );
    }

    // Non-sensitive structure and parameters remain intact.
    assert!(scrubbed.contains("GET /api/v1/ws?token=[REDACTED]&scope=all"));
    assert!(scrubbed.contains("\"email\":\"alice@example.com\""));
    assert!(scrubbed.contains("\"password\":\"[REDACTED]\""));
    assert!(scrubbed.contains("postgres://opending:[REDACTED]@localhost:5432/opending"));

    // HeaderMap redaction helper.
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer secret-xyz"));
    headers.insert(COOKIE, HeaderValue::from_static("opending_session=secret"));
    headers.insert(
        SET_COOKIE,
        HeaderValue::from_static("opending_session=secret; HttpOnly"),
    );
    headers.insert(
        HeaderName::from_static("x-opending-signature-256"),
        HeaderValue::from_static("sha256=abc123"),
    );
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));

    let redacted_hdrs = redact_headers(&headers);
    for (name, value) in &redacted_hdrs {
        match name.as_str() {
            "authorization" | "cookie" | "set-cookie" | "x-opending-signature-256" => {
                assert_eq!(value, REDACTED, "header {name} must be redacted");
            }
            "content-type" => assert_eq!(value, "application/json"),
            _ => {}
        }
    }

    // URI redaction helper.
    let uri: Uri = "/api/v1/events?token=secret_sse_token&since=10"
        .parse()
        .unwrap();
    let redacted_uri = redact_uri(&uri);
    assert_eq!(redacted_uri, "/api/v1/events?token=[REDACTED]&since=10");
}

#[test]
fn logging_and_metrics_config_parse_env_and_redact_debug() {
    let default_log = LoggingConfig::from_lookup(|_| None).unwrap();
    assert_eq!(default_log.format, LogFormat::Pretty);

    let json_log = LoggingConfig::from_lookup(|key| match key {
        "OPENDING_LOG_FORMAT" => Some("json".to_string()),
        "OPENDING_LOG_LEVEL" => Some("opending_server=debug".to_string()),
        "RUST_LOG" => Some("warn".to_string()),
        _ => None,
    })
    .unwrap();
    assert_eq!(json_log.format, LogFormat::Json);
    assert_eq!(json_log.filter, "opending_server=debug");

    let rust_log_fallback = LoggingConfig::from_lookup(|key| match key {
        "RUST_LOG" => Some("opending_server=trace".to_string()),
        _ => None,
    })
    .unwrap();
    assert_eq!(rust_log_fallback.filter, "opending_server=trace");

    assert!(
        LoggingConfig::from_lookup(|key| match key {
            "OPENDING_LOG_FORMAT" => Some("xml".to_string()),
            _ => None,
        })
        .is_err()
    );

    let metrics_cfg = MetricsConfig::from_lookup(|key| match key {
        "OPENDING_METRICS_TOKEN" => Some("top-secret-metrics-token".to_string()),
        "OPENDING_METRICS_BIND" => Some("127.0.0.1:9090".to_string()),
        _ => None,
    })
    .unwrap();
    assert!(metrics_cfg.is_public_metrics_enabled());
    assert_eq!(
        metrics_cfg.bind_addr,
        Some("127.0.0.1:9090".parse::<SocketAddr>().unwrap())
    );
    let dbg = format!("{metrics_cfg:?}");
    assert!(!dbg.contains("top-secret-metrics-token"));
    assert!(dbg.contains("[REDACTED]"));

    let obs = ObservabilityState::new(metrics_cfg);
    obs.metrics
        .record_http_request("GET", "/healthz", 200, Duration::from_millis(12));
    assert!(obs.metrics.render_prometheus().contains(
        "opending_http_request_duration_seconds_count{method=\"GET\",route=\"/healthz\"} 1"
    ));
    obs.metrics.set_backup_metrics(1_733_000_000, 2);
    let rendered = obs.metrics.render_prometheus();
    assert!(rendered.contains("opending_backup_last_success_timestamp 1733000000"));
    assert!(rendered.contains("opending_backup_failures_total 2"));
}

#[test]
fn authorize_metrics_bearer_handles_non_ascii_headers_without_panic() {
    for raw in [
        "🚀token",
        "ééééééé",
        "Bearer 🚀",
        "Bearer ééééééé",
        "éBearer secret",
        "",
        "Bearer ",
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_bytes(raw.as_bytes()).unwrap(),
        );
        assert!(
            !authorize_metrics_bearer("secret", &headers),
            "unexpectedly authorized header: {raw:?}"
        );
    }

    let mut valid_headers = HeaderMap::new();
    valid_headers.insert(AUTHORIZATION, HeaderValue::from_static("Bearer secret"));
    assert!(authorize_metrics_bearer("secret", &valid_headers));
}

#[tokio::test]
async fn live_sync_push_and_ws_connect_disconnect_update_prometheus_metrics() {
    let repo: Arc<dyn Repository> = Arc::new(
        SqliteRepository::connect("sqlite::memory:", 1)
            .await
            .unwrap(),
    );
    let user = admin_create_user(
        repo.as_ref(),
        "metrics-live@example.com",
        "Metrics Live",
        "StrongMetricsPass123!",
        UserRole::Admin,
    )
    .await
    .unwrap();
    let pat_gen = generate_pat();
    let now = now_timestamp();
    repo.create_pat(&PersonalAccessToken {
        id: Uuid::now_v7(),
        user_id: user.id,
        name: "live-metrics-pat".to_string(),
        token_prefix: pat_gen.prefix,
        token_hash: pat_gen.hash,
        scopes: vec![
            "sync".to_string(),
            "read".to_string(),
            "write_tasks".to_string(),
        ],
        expires_at: None,
        revoked_at: None,
        last_used_at: None,
        created_at: now,
    })
    .await
    .unwrap();

    let metrics_token = "live-scrape-token-99";
    let state = build_state_with_metrics(
        repo,
        MetricsConfig {
            token: Some(metrics_token.to_string()),
            bind_addr: None,
        },
    )
    .await;
    let app = build_app(state);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server_handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let client = reqwest::Client::new();

    // 1. Live POST /api/v1/sync/push increments opending_sync_push_ops_total{outcome="applied"}.
    let envelope = OpEnvelope {
        protocol_version: PROTOCOL_VERSION,
        op_id: OpId::new(),
        actor_id: ActorId::from_uuid(user.id.as_uuid()),
        actor_type: ActorType::Human,
        timestamp_ms: now,
        client_seq: 1,
        action: DomainAction::CreateTask {
            task_id: TaskId::new(),
            title: "Live metrics task".to_string(),
            notes: String::new(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: None,
            assignee_id: None,
            source_url: None,
            tag_ids: Vec::new(),
        },
    };
    let push_resp = client
        .post(format!("http://{addr}/api/v1/sync/push"))
        .header(AUTHORIZATION, format!("Bearer {}", pat_gen.plaintext))
        .json(&PushRequest {
            protocol_version: PROTOCOL_VERSION,
            device_id: "metrics-test-device".to_string(),
            ops: vec![envelope],
        })
        .send()
        .await
        .unwrap();
    assert_eq!(push_resp.status(), reqwest::StatusCode::OK);

    // 2. Connect real WebSocket -> opending_active_ws_connections increments to 1.
    let ws_url = format!("ws://{addr}/api/v1/realtime/ws?token={}", pat_gen.plaintext);
    let (mut ws_stream, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    let mut saw_ws_one = false;
    let mut metrics_text = String::new();
    for _ in 0..20 {
        metrics_text = client
            .get(format!("http://{addr}/metrics"))
            .header(AUTHORIZATION, format!("Bearer {metrics_token}"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        if metrics_text.contains("opending_active_ws_connections 1") {
            saw_ws_one = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        saw_ws_one,
        "expected opending_active_ws_connections 1 while WS connected:\n{metrics_text}"
    );
    assert!(
        metrics_text.contains("opending_sync_push_ops_total{outcome=\"applied\"} 1"),
        "expected live sync push metric on /metrics:\n{metrics_text}"
    );

    // 3. Disconnect WebSocket -> RAII guard decrements opending_active_ws_connections back to 0.
    let _ = ws_stream.close(None).await;
    drop(ws_stream);

    let mut saw_ws_zero = false;
    for _ in 0..40 {
        metrics_text = client
            .get(format!("http://{addr}/metrics"))
            .header(AUTHORIZATION, format!("Bearer {metrics_token}"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        if metrics_text.contains("opending_active_ws_connections 0") {
            saw_ws_zero = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        saw_ws_zero,
        "expected opending_active_ws_connections 0 after WS disconnect:\n{metrics_text}"
    );

    server_handle.abort();
}
