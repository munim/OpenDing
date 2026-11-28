#![allow(dead_code)]

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use opending_core::wire::{OpEnvelope, PROTOCOL_VERSION};
use opending_core::{ActorId, ActorType, DomainAction, OpId, ShareRole, Timestamp, UserId};
use opending_server::app::{AppState, build_app};
use opending_server::auth::AuthConfig;
use opending_server::auth::crypto::Argon2Config;
use opending_server::auth::routes::{AuthSessionResponse, CreatedTokenResponse, RegisterRequest};
use opending_server::config::{ServerConfig, SignupPolicy};
use opending_server::db::{Repository, SqliteRepository};
use opending_server::realtime::{LiveDeltaEvent, RealtimeHub};
use opending_server::sharing::{CreateInviteInput, ResourceType};
use opending_server::sync::{PullResponse, PushRequest, PushResponse, SyncSnapshotResponse};
use reqwest::StatusCode;
use reqwest::header::{AUTHORIZATION, COOKIE, ORIGIN, SET_COOKIE};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use uuid::Uuid;

pub const WS_TIMEOUT: Duration = Duration::from_secs(5);

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("opending-{prefix}-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone)]
pub struct TestUser {
    pub id: UserId,
    pub email: String,
    pub username: String,
    pub password: String,
    pub session_cookie: String,
    pub pat: String,
}

pub struct WsClient {
    stream: WebSocketStream<MaybeTlsStream<TcpStream>>,
}

impl WsClient {
    pub async fn next_event(&mut self, dur: Duration) -> LiveDeltaEvent {
        let deadline = tokio::time::Instant::now() + dur;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for next WebSocket LiveDeltaEvent"
            );
            let frame = timeout(remaining, self.stream.next())
                .await
                .expect("timed out reading WebSocket stream")
                .expect("WebSocket stream closed unexpectedly")
                .expect("WebSocket protocol error");
            match frame {
                Message::Text(text) => {
                    return serde_json::from_str::<LiveDeltaEvent>(&text)
                        .expect("valid LiveDeltaEvent JSON frame");
                }
                Message::Ping(_) | Message::Pong(_) => continue,
                Message::Close(cf) => panic!("WebSocket closed unexpectedly: {cf:?}"),
                other => panic!("unexpected WebSocket frame: {other:?}"),
            }
        }
    }

    /// Reads events until `pred` matches, returning all events seen up to and including the match.
    pub async fn recv_until<F>(&mut self, dur: Duration, mut pred: F) -> Vec<LiveDeltaEvent>
    where
        F: FnMut(&LiveDeltaEvent) -> bool,
    {
        let deadline = tokio::time::Instant::now() + dur;
        let mut events = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for expected WebSocket event; received so far: {events:?}"
            );
            let ev = self.next_event(remaining).await;
            let matched = pred(&ev);
            events.push(ev);
            if matched {
                return events;
            }
        }
    }
}

#[cfg(feature = "postgres")]
struct PgSchemaGuard {
    admin_pool: Option<sqlx::PgPool>,
    schema: String,
}

#[cfg(feature = "postgres")]
impl Drop for PgSchemaGuard {
    fn drop(&mut self) {
        use sqlx::Executor;
        if let Some(pool) = self.admin_pool.take() {
            let schema = self.schema.clone();
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let _ = pool
                        .execute(format!("DROP SCHEMA IF EXISTS \"{schema}\" CASCADE").as_str())
                        .await;
                    pool.close().await;
                });
            }
        }
    }
}

#[cfg(not(feature = "postgres"))]
struct PgSchemaGuard;

pub struct TestServer {
    pub addr: SocketAddr,
    pub origin: String,
    pub state: AppState,
    pub repo: Arc<dyn Repository>,
    pub client: reqwest::Client,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    _temp_dir: Option<TempDirGuard>,
    _pg_schema: Option<PgSchemaGuard>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

impl TestServer {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind ephemeral port");
        let addr = listener.local_addr().expect("local_addr");
        let origin = format!("http://{addr}");

        let (repo, db_url, temp_dir, pg_schema) = Self::connect_test_repo().await;

        let mut config = ServerConfig::with_database_url(db_url).expect("valid server config");
        config.bind_addr = addr;
        config.public_url = origin.clone();
        config.signup_policy = SignupPolicy::Open;
        config.cors_allowed_origins = vec![origin.clone()];

        let mut auth_config = AuthConfig::from_server_config(&config);
        auth_config.argon2 = Argon2Config {
            memory_kib: 1024,
            time_cost: 1,
            parallelism: 1,
        };

        let hub = RealtimeHub::with_heartbeat_interval(Duration::from_secs(300));
        let state =
            AppState::new(config, Arc::clone(&repo), auth_config, hub).expect("construct AppState");
        let app = build_app(state.clone());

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

        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("reqwest test client");

        // Verify live listener is serving /healthz.
        let health = client
            .get(format!("{origin}/healthz"))
            .send()
            .await
            .expect("healthz request");
        assert_eq!(health.status(), StatusCode::OK);

        Self {
            addr,
            origin,
            state,
            repo,
            client,
            shutdown_tx: Some(shutdown_tx),
            _temp_dir: temp_dir,
            _pg_schema: pg_schema,
        }
    }

    async fn connect_test_repo() -> (
        Arc<dyn Repository>,
        String,
        Option<TempDirGuard>,
        Option<PgSchemaGuard>,
    ) {
        if let Ok(pg_url) = std::env::var("TEST_POSTGRES_URL") {
            let trimmed = pg_url.trim().to_string();
            if !trimmed.is_empty() {
                return Self::connect_isolated_postgres(&trimmed).await;
            }
        }

        let guard = TempDirGuard::new("m2-8-itest");
        let db_path = guard.path().join("opending.db");
        let db_url = format!("sqlite://{}?mode=rwc", db_path.display());
        let sqlite = SqliteRepository::connect(&db_url, 4)
            .await
            .expect("connect fresh temp SQLite WAL repository");
        (Arc::new(sqlite), db_url, Some(guard), None)
    }

    #[cfg(feature = "postgres")]
    async fn connect_isolated_postgres(
        base_url: &str,
    ) -> (
        Arc<dyn Repository>,
        String,
        Option<TempDirGuard>,
        Option<PgSchemaGuard>,
    ) {
        use opending_server::db::PostgresRepository;
        use sqlx::Executor;
        use sqlx::postgres::PgPoolOptions;

        let schema = format!("it_{}", Uuid::now_v7().simple());
        let admin_pool = PgPoolOptions::new()
            .max_connections(1)
            .connect(base_url)
            .await
            .expect("connect postgres admin pool");
        admin_pool
            .execute(format!("CREATE SCHEMA IF NOT EXISTS \"{schema}\"").as_str())
            .await
            .expect("create isolated test schema");

        let schema_for_hook = schema.clone();
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .after_connect(move |conn, _meta| {
                let s = schema_for_hook.clone();
                Box::pin(async move {
                    conn.execute(format!("SET search_path TO \"{s}\"").as_str())
                        .await?;
                    Ok(())
                })
            })
            .connect(base_url)
            .await
            .expect("connect isolated postgres test pool");

        let pg = PostgresRepository::from_pool(pool)
            .await
            .expect("migrate isolated postgres test schema");
        let pg_guard = PgSchemaGuard {
            admin_pool: Some(admin_pool),
            schema,
        };
        (Arc::new(pg), base_url.to_string(), None, Some(pg_guard))
    }

    #[cfg(not(feature = "postgres"))]
    async fn connect_isolated_postgres(
        _base_url: &str,
    ) -> (
        Arc<dyn Repository>,
        String,
        Option<TempDirGuard>,
        Option<PgSchemaGuard>,
    ) {
        panic!(
            "TEST_POSTGRES_URL is set, but opending-server was compiled without 'postgres' feature"
        );
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.origin, path)
    }

    pub fn ws_url(&self, path: &str) -> String {
        format!("ws://{}{}", self.addr, path)
    }

    pub async fn register_user(&self, prefix: &str) -> TestUser {
        let suffix = &Uuid::now_v7().simple().to_string()[..10];
        let email = format!("{prefix}-{suffix}@example.com");
        let username = format!("{prefix}_{suffix}");
        let password = format!("Password!{suffix}");

        let resp = self
            .client
            .post(self.url("/api/v1/auth/register"))
            .json(&json!({
                "email": email,
                "password": password,
                "username": username,
                "display_name": prefix,
            }))
            .send()
            .await
            .expect("register request");
        assert_eq!(
            resp.status(),
            StatusCode::CREATED,
            "register failed for {prefix}"
        );

        let session_cookie = extract_session_cookie(resp.headers())
            .expect("Set-Cookie header with opending_session");
        let body: AuthSessionResponse = resp.json().await.expect("parse AuthSessionResponse");

        let mut user = TestUser {
            id: body.user.id,
            email: body.user.email,
            username: body.user.username,
            password,
            session_cookie,
            pat: String::new(),
        };

        let created = self
            .create_pat(&user, "default-sync", &["read", "write_tasks", "sync"])
            .await;
        user.pat = created.token;
        user
    }

    pub async fn login_user(&self, email: &str, password: &str) -> (AuthSessionResponse, String) {
        let resp = self
            .client
            .post(self.url("/api/v1/auth/login"))
            .json(&json!({
                "email": email,
                "password": password,
            }))
            .send()
            .await
            .expect("login request");
        assert_eq!(resp.status(), StatusCode::OK, "login failed");
        let cookie = extract_session_cookie(resp.headers()).expect("session cookie on login");
        let body: AuthSessionResponse = resp.json().await.expect("AuthSessionResponse");
        (body, cookie)
    }

    pub async fn create_pat(
        &self,
        user: &TestUser,
        name: &str,
        scopes: &[&str],
    ) -> CreatedTokenResponse {
        let resp = self
            .client
            .post(self.url("/api/v1/tokens"))
            .header(COOKIE, &user.session_cookie)
            .header(ORIGIN, &self.origin)
            .json(&json!({
                "name": name,
                "scopes": scopes,
            }))
            .send()
            .await
            .expect("create PAT request");
        assert_eq!(resp.status(), StatusCode::CREATED, "create PAT failed");
        resp.json().await.expect("CreatedTokenResponse")
    }

    pub async fn push(&self, bearer: &str, device_id: &str, ops: Vec<OpEnvelope>) -> PushResponse {
        let req = PushRequest {
            protocol_version: PROTOCOL_VERSION,
            device_id: device_id.to_string(),
            ops,
        };
        let resp = self
            .client
            .post(self.url("/api/v1/sync/push"))
            .header(AUTHORIZATION, format!("Bearer {bearer}"))
            .json(&req)
            .send()
            .await
            .expect("push request");
        assert_eq!(resp.status(), StatusCode::OK, "push expected 200 OK");
        resp.json().await.expect("PushResponse")
    }

    pub async fn push_raw(&self, bearer: &str, ops: Vec<OpEnvelope>) -> (StatusCode, Value) {
        let req = PushRequest {
            protocol_version: PROTOCOL_VERSION,
            device_id: "raw-client".to_string(),
            ops,
        };
        let resp = self
            .client
            .post(self.url("/api/v1/sync/push"))
            .header(AUTHORIZATION, format!("Bearer {bearer}"))
            .json(&req)
            .send()
            .await
            .expect("raw push request");
        let status = resp.status();
        let body = resp.json::<Value>().await.unwrap_or(Value::Null);
        (status, body)
    }

    pub async fn pull(&self, bearer: &str, since: u64, limit: u32) -> PullResponse {
        let resp = self
            .client
            .get(self.url(&format!("/api/v1/sync/pull?since={since}&limit={limit}")))
            .header(AUTHORIZATION, format!("Bearer {bearer}"))
            .send()
            .await
            .expect("pull request");
        assert_eq!(resp.status(), StatusCode::OK, "pull expected 200 OK");
        resp.json().await.expect("PullResponse")
    }

    pub async fn pull_raw(&self, bearer: &str, since: u64, limit: u32) -> (StatusCode, Value) {
        let resp = self
            .client
            .get(self.url(&format!("/api/v1/sync/pull?since={since}&limit={limit}")))
            .header(AUTHORIZATION, format!("Bearer {bearer}"))
            .send()
            .await
            .expect("raw pull request");
        let status = resp.status();
        let body = resp.json::<Value>().await.unwrap_or(Value::Null);
        (status, body)
    }

    pub async fn snapshot(&self, bearer: &str) -> SyncSnapshotResponse {
        let resp = self
            .client
            .get(self.url("/api/v1/sync/snapshot"))
            .header(AUTHORIZATION, format!("Bearer {bearer}"))
            .send()
            .await
            .expect("snapshot request");
        assert_eq!(resp.status(), StatusCode::OK, "snapshot expected 200 OK");
        resp.json().await.expect("SyncSnapshotResponse")
    }

    pub async fn snapshot_raw(&self, bearer: &str) -> (StatusCode, Value) {
        let resp = self
            .client
            .get(self.url("/api/v1/sync/snapshot"))
            .header(AUTHORIZATION, format!("Bearer {bearer}"))
            .send()
            .await
            .expect("raw snapshot request");
        let status = resp.status();
        let body = resp.json::<Value>().await.unwrap_or(Value::Null);
        (status, body)
    }

    pub async fn create_invite(
        &self,
        bearer: &str,
        resource_type: ResourceType,
        resource_id: Uuid,
        input: CreateInviteInput,
    ) -> (StatusCode, Value) {
        let resp = self
            .client
            .post(self.url(&format!(
                "/api/v1/shares/{}/{}/invites",
                resource_type.as_str(),
                resource_id
            )))
            .header(AUTHORIZATION, format!("Bearer {bearer}"))
            .json(&input)
            .send()
            .await
            .expect("create invite request");
        let status = resp.status();
        let body = resp.json::<Value>().await.unwrap_or(Value::Null);
        (status, body)
    }

    pub async fn accept_invite(&self, bearer: &str, token: &str) -> (StatusCode, Value) {
        let resp = self
            .client
            .post(self.url(&format!("/api/v1/shares/invites/{token}/accept")))
            .header(AUTHORIZATION, format!("Bearer {bearer}"))
            .send()
            .await
            .expect("accept invite request");
        let status = resp.status();
        let body = resp.json::<Value>().await.unwrap_or(Value::Null);
        (status, body)
    }

    pub async fn list_members(
        &self,
        bearer: &str,
        resource_type: ResourceType,
        resource_id: Uuid,
    ) -> (StatusCode, Value) {
        let resp = self
            .client
            .get(self.url(&format!(
                "/api/v1/shares/{}/{}/members",
                resource_type.as_str(),
                resource_id
            )))
            .header(AUTHORIZATION, format!("Bearer {bearer}"))
            .send()
            .await
            .expect("list members request");
        let status = resp.status();
        let body = resp.json::<Value>().await.unwrap_or(Value::Null);
        (status, body)
    }

    pub async fn change_member_role(
        &self,
        bearer: &str,
        resource_type: ResourceType,
        resource_id: Uuid,
        target_user: UserId,
        role: ShareRole,
    ) -> (StatusCode, Value) {
        let resp = self
            .client
            .patch(self.url(&format!(
                "/api/v1/shares/{}/{}/members/{}",
                resource_type.as_str(),
                resource_id,
                target_user
            )))
            .header(AUTHORIZATION, format!("Bearer {bearer}"))
            .json(&json!({ "role": role }))
            .send()
            .await
            .expect("change member role request");
        let status = resp.status();
        let body = resp.json::<Value>().await.unwrap_or(Value::Null);
        (status, body)
    }

    pub async fn remove_member(
        &self,
        bearer: &str,
        resource_type: ResourceType,
        resource_id: Uuid,
        target_user: UserId,
    ) -> (StatusCode, Value) {
        let resp = self
            .client
            .delete(self.url(&format!(
                "/api/v1/shares/{}/{}/members/{}",
                resource_type.as_str(),
                resource_id,
                target_user
            )))
            .header(AUTHORIZATION, format!("Bearer {bearer}"))
            .send()
            .await
            .expect("remove member request");
        let status = resp.status();
        let body = resp.json::<Value>().await.unwrap_or(Value::Null);
        (status, body)
    }

    pub async fn connect_ws_bearer(&self, bearer: &str) -> WsClient {
        let mut req = self
            .ws_url("/api/v1/realtime/ws")
            .into_client_request()
            .expect("ws client request");
        req.headers_mut().insert(
            "Authorization",
            format!("Bearer {bearer}").parse().expect("header value"),
        );
        let (stream, resp) = timeout(WS_TIMEOUT, connect_async(req))
            .await
            .expect("timed out connecting WS")
            .expect("WS upgrade failed");
        assert_eq!(resp.status().as_u16(), 101);
        WsClient { stream }
    }

    pub async fn try_connect_ws_cookie(
        &self,
        cookie: &str,
        origin: Option<&str>,
    ) -> Result<WsClient, tokio_tungstenite::tungstenite::Error> {
        let mut req = self
            .ws_url("/api/v1/realtime/ws")
            .into_client_request()
            .expect("ws client request");
        req.headers_mut()
            .insert("Cookie", cookie.parse().expect("cookie header"));
        if let Some(orig) = origin {
            req.headers_mut()
                .insert("Origin", orig.parse().expect("origin header"));
        }
        let (stream, _) = timeout(WS_TIMEOUT, connect_async(req))
            .await
            .expect("timed out connecting cookie WS")?;
        Ok(WsClient { stream })
    }
}

pub fn make_op(actor: UserId, ts_ms: i64, client_seq: u64, action: DomainAction) -> OpEnvelope {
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

pub fn make_op_with_type(
    actor: UserId,
    actor_type: ActorType,
    ts_ms: i64,
    client_seq: u64,
    action: DomainAction,
) -> OpEnvelope {
    OpEnvelope {
        protocol_version: PROTOCOL_VERSION,
        op_id: OpId::new(),
        actor_id: ActorId::from_uuid(actor.as_uuid()),
        actor_type,
        timestamp_ms: Timestamp::from_millis(ts_ms),
        client_seq,
        action,
    }
}

fn extract_session_cookie(headers: &reqwest::header::HeaderMap) -> Option<String> {
    for value in headers.get_all(SET_COOKIE) {
        if let Ok(raw) = value.to_str()
            && let Some(first_pair) = raw.split(';').next()
            && first_pair.trim().starts_with("opending_session=")
        {
            return Some(first_pair.trim().to_string());
        }
    }
    None
}

// Keep RegisterRequest referenced if needed by callers.
pub type _RegisterReqCheck = RegisterRequest;
