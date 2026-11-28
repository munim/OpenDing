//! Persistent outbound webhook delivery queue, background retry worker,
//! bounded concurrency, DNS-pinned SSRF HTTP delivery, and circuit breaker.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::{Duration, Instant};

use opending_core::wire::ServerOpRecord;
use opending_core::{ActorType, ShareGrant, ShareScope, Timestamp, UserId};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::{Notify, Semaphore, watch};
use tokio::task::{JoinHandle, JoinSet};
use uuid::Uuid;

use crate::auth::crypto::now_timestamp;
use crate::config::{DatabaseBackend, ServerConfig, is_sqlite_in_memory, sqlite_file_path};
use crate::db::{DbError, Repository, Webhook, WebhookDelivery, WebhookDeliveryStatus};
use crate::reminders::channels::build_http_client;
use crate::reminders::channels::ssrf::{SsrfError, SsrfPolicy};
use crate::sync::PostCommitHook;
use crate::webhooks::crypto::{
    HEADER_DELIVERY_ID, HEADER_EVENT, HEADER_SIGNATURE_256, HEADER_TIMESTAMP,
    MASKED_SECRET_DISPLAY, SecretCipher, WebhookCryptoError, generate_webhook_secret, sign_payload,
};
use crate::webhooks::events::{
    WebhookEventPayload, WebhookEventType, build_share_member_added_event, build_test_ping_event,
    map_op_to_event, validate_subscribed_events,
};

/// Default outbound HTTP request timeout for webhook deliveries (10 seconds).
pub const DEFAULT_WEBHOOK_TIMEOUT: Duration = Duration::from_secs(10);

/// Default maximum concurrent outbound webhook HTTP deliveries.
pub const DEFAULT_MAX_CONCURRENCY: usize = 8;

/// Default maximum delivery attempts before marking a delivery permanently failed.
pub const DEFAULT_MAX_ATTEMPTS: u32 = 5;

/// Default consecutive failure threshold that trips the per-endpoint circuit breaker.
pub const DEFAULT_CIRCUIT_BREAKER_THRESHOLD: u32 = 25;

/// Default background worker sweep interval.
pub const DEFAULT_WORKER_POLL_INTERVAL: Duration = Duration::from_secs(2);

/// Default exponential backoff schedule: 30s, 2m, 10m, 1h, 4h.
pub const DEFAULT_RETRY_BACKOFF_SECS: [u64; 5] = [30, 120, 600, 3_600, 14_400];

/// Maximum number of response body bytes persisted on `webhook_deliveries.response_body`.
const MAX_RESPONSE_BODY_BYTES: usize = 1024;

/// Maximum number of recent delivery latencies retained in memory.
const MAX_LATENCY_CACHE_ENTRIES: usize = 10_000;

/// Initial per-webhook delivery scan window when polling for due retries.
const INITIAL_DELIVERY_SCAN_LIMIT: u32 = 100;

/// Hard upper bound for dynamically expanding per-webhook delivery scans.
const MAX_DELIVERY_SCAN_LIMIT: u32 = 100_000;

/// Errors returned by [`WebhookService`].
#[derive(Debug, Error)]
pub enum WebhookError {
    /// Underlying database storage error.
    #[error("repository error: {0}")]
    Repo(#[from] DbError),
    /// SSRF URL validation failure.
    #[error("SSRF validation failed: {0}")]
    Ssrf(#[from] SsrfError),
    /// Secret encryption/decryption failure.
    #[error("webhook secret crypto error: {0}")]
    Crypto(#[from] WebhookCryptoError),
    /// Client request validation error.
    #[error("bad request: {0}")]
    BadRequest(String),
    /// Resource not found or not owned by authenticated user.
    #[error("not found: {0}")]
    NotFound(String),
    /// Operation conflicts with current webhook state (e.g. redeliver while paused).
    #[error("conflict: {0}")]
    Conflict(String),
}

/// Runtime configuration for [`WebhookService`] and its background delivery worker.
#[derive(Debug, Clone)]
pub struct WebhookConfig {
    /// Per-attempt outbound HTTP timeout (default 10s).
    pub http_timeout: Duration,
    /// Maximum concurrent outbound HTTP deliveries (default 8).
    pub max_concurrency: usize,
    /// Maximum delivery attempts per event before marking permanently failed (default 5).
    pub max_attempts: u32,
    /// Exponential backoff delays between retry attempts (`[30s, 2m, 10m, 1h, 4h]`).
    pub retry_backoff: Vec<Duration>,
    /// Number of consecutive delivery failures before auto-pausing an endpoint (default 25).
    pub circuit_breaker_threshold: u32,
    /// Fallback DB sweep interval for the background worker loop.
    pub poll_interval: Duration,
    /// DNS-pinned SSRF protection policy (`OPENDING_ALLOW_PRIVATE_WEBHOOKS`).
    pub ssrf_policy: SsrfPolicy,
    /// AES-256-GCM master cipher (`OPENDING_SECRET_KEY`).
    pub cipher: SecretCipher,
}

impl Default for WebhookConfig {
    fn default() -> Self {
        Self {
            http_timeout: DEFAULT_WEBHOOK_TIMEOUT,
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
            max_attempts: DEFAULT_MAX_ATTEMPTS,
            retry_backoff: DEFAULT_RETRY_BACKOFF_SECS
                .iter()
                .map(|&secs| Duration::from_secs(secs))
                .collect(),
            circuit_breaker_threshold: DEFAULT_CIRCUIT_BREAKER_THRESHOLD,
            poll_interval: DEFAULT_WORKER_POLL_INTERVAL,
            ssrf_policy: SsrfPolicy::default(),
            cipher: SecretCipher::from_env(),
        }
    }
}

impl WebhookConfig {
    /// Loads [`WebhookConfig`] from process environment variables
    /// (`OPENDING_SECRET_KEY`, `OPENDING_ALLOW_PRIVATE_WEBHOOKS`).
    #[must_use]
    pub fn from_env() -> Self {
        Self {
            ssrf_policy: SsrfPolicy::from_env(),
            cipher: SecretCipher::from_env(),
            ..Self::default()
        }
    }

    /// Loads [`WebhookConfig`] from [`ServerConfig`] and environment variables.
    ///
    /// When `OPENDING_SECRET_KEY` is unset and the server uses a persistent (non-in-memory)
    /// database, persists/loads a `0o600` fallback key file alongside the data directory so
    /// encrypted webhook secrets survive restarts.
    #[must_use]
    pub fn from_server_config(server: &ServerConfig) -> Self {
        let fallback_dir = fallback_key_dir_for_server(server);
        Self {
            ssrf_policy: SsrfPolicy::from_env(),
            cipher: SecretCipher::from_env_with_fallback_dir(fallback_dir.as_deref()),
            ..Self::default()
        }
    }
}

/// Computes the persistent fallback key directory for `server`, returning `None` strictly for
/// in-memory SQLite databases (tests).
#[must_use]
pub fn fallback_key_dir_for_server(server: &ServerConfig) -> Option<PathBuf> {
    match server.database_backend {
        DatabaseBackend::Sqlite => {
            if is_sqlite_in_memory(&server.database_url) {
                return None;
            }
            let file_path = sqlite_file_path(&server.database_url)?;
            match file_path.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => Some(parent.to_path_buf()),
                _ => Some(PathBuf::from(".")),
            }
        }
        DatabaseBackend::Postgres => Some(PathBuf::from("./data")),
    }
}

/// Endpoint status exposed by webhook management APIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WebhookEndpointStatus {
    /// Enabled and actively delivering events.
    Active,
    /// Auto-paused by the circuit breaker after consecutive failures.
    Paused,
    /// Manually disabled by the user.
    Disabled,
}

/// Safe public representation of a registered webhook (never exposes plaintext or ciphertext secret).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookSummary {
    /// Unique webhook identifier.
    pub id: Uuid,
    /// Target HTTP(S) delivery URL.
    pub url: String,
    /// Always-masked secret placeholder (`whsec_••••••••`).
    pub secret_masked: String,
    /// Subscribed event types.
    pub events: Vec<String>,
    /// Whether deliveries are currently enabled.
    pub enabled: bool,
    /// Derived operational status (`active`, `paused`, or `disabled`).
    pub status: WebhookEndpointStatus,
    /// Number of consecutive failed delivery attempts since last success or resume.
    pub consecutive_failures: u32,
    /// Human-readable reason when auto-paused by the circuit breaker.
    pub paused_reason: Option<String>,
    /// Creation timestamp (UTC epoch ms).
    pub created_at: Timestamp,
    /// Last modification timestamp (UTC epoch ms).
    pub updated_at: Timestamp,
}

/// One-time creation or secret-rotation response containing the plaintext `whsec_...` secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookWithSecret {
    /// Safe webhook summary metadata.
    pub webhook: WebhookSummary,
    /// Plaintext signing secret returned ONCE on creation or rotation.
    pub secret: String,
}

impl fmt::Debug for WebhookWithSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookWithSecret")
            .field("webhook", &self.webhook)
            .field("secret", &"[REDACTED]")
            .finish()
    }
}

/// Delivery attempt representation returned by `GET /deliveries`, `POST /test`, and `POST /redeliver`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebhookDeliverySummary {
    /// Unique delivery identifier (`X-OpenDing-Delivery-Id`).
    pub id: Uuid,
    /// Owning webhook identifier.
    pub webhook_id: Uuid,
    /// Event name (`task.created`, ..., or `webhook.test`).
    pub event_type: String,
    /// Current delivery lifecycle state (`pending`, `delivered`, `failed`).
    pub status: WebhookDeliveryStatus,
    /// Number of HTTP attempts made so far.
    pub attempt_count: u32,
    /// Last HTTP response status code, if received.
    pub response_status: Option<u16>,
    /// Truncated last response body or transport error detail.
    pub response_body: Option<String>,
    /// Measured HTTP round-trip latency in milliseconds for the latest attempt.
    pub latency_ms: Option<u64>,
    /// Scheduled timestamp for the next retry attempt, if pending (UTC epoch ms).
    pub next_attempt_at: Option<Timestamp>,
    /// Timestamp when delivery succeeded (UTC epoch ms).
    pub delivered_at: Option<Timestamp>,
    /// Timestamp when the delivery was first enqueued (UTC epoch ms).
    pub created_at: Timestamp,
}

/// Immediate diagnostic result returned by `POST /api/v1/webhooks/{id}/test`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestPingResult {
    /// `true` if the target endpoint responded with HTTP 2xx.
    pub ok: bool,
    /// Persisted delivery summary including HTTP status and latency_ms.
    pub delivery: WebhookDeliverySummary,
}

/// Input payload for creating a webhook.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct CreateWebhookInput {
    /// Target HTTP(S) endpoint URL.
    pub url: String,
    /// Subscribed event names (non-empty subset of the 8 canonical events).
    pub events: Vec<String>,
    /// Whether the webhook starts enabled (defaults to `true`).
    #[serde(default = "default_true")]
    pub enabled: bool,
}

const fn default_true() -> bool {
    true
}

/// Input payload for patching an existing webhook.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct UpdateWebhookInput {
    /// Optional replacement target URL.
    #[serde(default)]
    pub url: Option<String>,
    /// Optional replacement event subscriptions.
    #[serde(default)]
    pub events: Option<Vec<String>>,
    /// Optional enabled toggle (`true` also resumes a circuit-breaker-paused endpoint and resets failures).
    #[serde(default)]
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Default)]
struct EndpointHealth {
    consecutive_failures: u32,
    paused_reason: Option<String>,
}

#[derive(Debug, Default)]
struct LatencyCache {
    map: HashMap<Uuid, u64>,
    order: VecDeque<Uuid>,
}

impl LatencyCache {
    fn get(&self, id: Uuid) -> Option<u64> {
        self.map.get(&id).copied()
    }

    fn insert(&mut self, id: Uuid, latency_ms: u64) {
        if self.map.insert(id, latency_ms).is_none() {
            self.order.push_back(id);
            while self.map.len() > MAX_LATENCY_CACHE_ENTRIES {
                let Some(oldest) = self.order.pop_front() else {
                    break;
                };
                self.map.remove(&oldest);
            }
        }
    }
}

/// Core outbound webhook management, signing, persistent delivery queue, and retry worker service.
pub struct WebhookService {
    repo: Arc<dyn Repository>,
    config: WebhookConfig,
    http_client: Client,
    concurrency: Arc<Semaphore>,
    notify: Arc<Notify>,
    health: RwLock<HashMap<Uuid, EndpointHealth>>,
    latencies: StdMutex<LatencyCache>,
    in_flight: StdMutex<HashSet<Uuid>>,
    metrics: Option<Arc<crate::observability::MetricsRegistry>>,
}

impl fmt::Debug for WebhookService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WebhookService")
            .field("config", &self.config)
            .finish()
    }
}

impl WebhookService {
    /// Constructs a new [`WebhookService`] with explicit [`WebhookConfig`].
    #[must_use]
    pub fn new(repo: Arc<dyn Repository>, config: WebhookConfig) -> Self {
        let http_client = build_http_client(config.http_timeout, config.ssrf_policy);
        let max_concurrency = config.max_concurrency.max(1);
        Self {
            repo,
            config,
            http_client,
            concurrency: Arc::new(Semaphore::new(max_concurrency)),
            notify: Arc::new(Notify::new()),
            health: RwLock::new(HashMap::new()),
            latencies: StdMutex::new(LatencyCache::default()),
            in_flight: StdMutex::new(HashSet::new()),
            metrics: None,
        }
    }

    /// Attaches an optional Prometheus [`crate::observability::MetricsRegistry`] to track failed webhook deliveries.
    #[must_use]
    pub fn with_metrics(mut self, metrics: Arc<crate::observability::MetricsRegistry>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    fn record_failed_delivery_metric(&self) {
        if let Some(metrics) = &self.metrics {
            metrics.inc_webhooks_failed(1);
        }
    }

    /// Constructs a [`WebhookService`] using environment configuration.
    #[must_use]
    pub fn from_env(repo: Arc<dyn Repository>) -> Self {
        Self::new(repo, WebhookConfig::from_env())
    }

    /// Returns the active [`WebhookConfig`].
    #[must_use]
    pub fn config(&self) -> &WebhookConfig {
        &self.config
    }

    /// Lists all webhooks owned by `user_id` with masked secrets and circuit-breaker health.
    pub async fn list_webhooks(
        &self,
        user_id: UserId,
    ) -> Result<Vec<WebhookSummary>, WebhookError> {
        let webhooks = self.repo.list_webhooks(user_id).await?;
        Ok(webhooks.into_iter().map(|w| self.summarize(&w)).collect())
    }

    /// Registers a new webhook endpoint, encrypting its generated `whsec_...` secret at rest
    /// and returning the plaintext secret ONCE.
    pub async fn create_webhook(
        &self,
        user_id: UserId,
        input: CreateWebhookInput,
    ) -> Result<WebhookWithSecret, WebhookError> {
        let normalized_url = self.config.ssrf_policy.validate_url(&input.url).await?;
        let events = validate_subscribed_events(&input.events).map_err(WebhookError::BadRequest)?;

        let id = Uuid::now_v7();
        let now = now_timestamp();
        let plaintext_secret = generate_webhook_secret();
        let aad = id.to_string();
        let encrypted_secret = self
            .config
            .cipher
            .encrypt_secret(&plaintext_secret, aad.as_bytes());

        let webhook = Webhook {
            id,
            user_id,
            url: normalized_url.to_string(),
            secret: encrypted_secret,
            events,
            enabled: input.enabled,
            created_at: now,
            updated_at: now,
        };
        self.repo.upsert_webhook(&webhook).await?;

        Ok(WebhookWithSecret {
            webhook: self.summarize(&webhook),
            secret: plaintext_secret,
        })
    }

    /// Updates a webhook's URL, subscribed events, or enabled state.
    ///
    /// Setting `enabled = true` unpauses a circuit-breaker-paused endpoint and resets its
    /// consecutive failure counter to `0`.
    pub async fn update_webhook(
        &self,
        user_id: UserId,
        webhook_id: Uuid,
        input: UpdateWebhookInput,
    ) -> Result<WebhookSummary, WebhookError> {
        let mut webhook = self.load_owned_webhook(user_id, webhook_id).await?;

        if let Some(raw_url) = input.url {
            let parsed = self.config.ssrf_policy.validate_url(&raw_url).await?;
            webhook.url = parsed.to_string();
        }
        if let Some(raw_events) = input.events {
            webhook.events =
                validate_subscribed_events(&raw_events).map_err(WebhookError::BadRequest)?;
        }
        if let Some(enabled) = input.enabled {
            webhook.enabled = enabled;
            let mut map = self
                .health
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let entry = map.entry(webhook.id).or_default();
            if enabled {
                entry.consecutive_failures = 0;
                entry.paused_reason = None;
            } else {
                // Manual disable clears automatic circuit-breaker pause reason.
                entry.paused_reason = None;
            }
        }

        webhook.updated_at = now_timestamp();
        self.repo.upsert_webhook(&webhook).await?;
        Ok(self.summarize(&webhook))
    }

    /// Rotates a webhook's signing secret, encrypting the new secret at rest and returning
    /// the new plaintext `whsec_...` secret ONCE.
    pub async fn rotate_secret(
        &self,
        user_id: UserId,
        webhook_id: Uuid,
    ) -> Result<WebhookWithSecret, WebhookError> {
        let mut webhook = self.load_owned_webhook(user_id, webhook_id).await?;
        let plaintext_secret = generate_webhook_secret();
        let aad = webhook.id.to_string();
        webhook.secret = self
            .config
            .cipher
            .encrypt_secret(&plaintext_secret, aad.as_bytes());
        webhook.updated_at = now_timestamp();
        self.repo.upsert_webhook(&webhook).await?;

        Ok(WebhookWithSecret {
            webhook: self.summarize(&webhook),
            secret: plaintext_secret,
        })
    }

    /// Deletes a webhook owned by `user_id`.
    pub async fn delete_webhook(
        &self,
        user_id: UserId,
        webhook_id: Uuid,
    ) -> Result<(), WebhookError> {
        let _webhook = self.load_owned_webhook(user_id, webhook_id).await?;
        self.repo.delete_webhook(webhook_id).await?;
        self.health
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&webhook_id);
        Ok(())
    }

    /// Lists the last `limit` (capped at 50) delivery attempts for a webhook owned by `user_id`.
    pub async fn list_deliveries(
        &self,
        user_id: UserId,
        webhook_id: Uuid,
        limit: u32,
    ) -> Result<Vec<WebhookDeliverySummary>, WebhookError> {
        let _webhook = self.load_owned_webhook(user_id, webhook_id).await?;
        let effective_limit = limit.clamp(1, 50);
        let deliveries = self
            .repo
            .list_webhook_deliveries(webhook_id, effective_limit)
            .await?;
        Ok(deliveries
            .into_iter()
            .map(|d| self.summarize_delivery(&d))
            .collect())
    }

    /// Enqueues and immediately delivers a signed `webhook.test` ping, returning the delivery
    /// result, HTTP status code, and measured round-trip latency.
    pub async fn send_test_ping(
        &self,
        user_id: UserId,
        actor_type: ActorType,
        webhook_id: Uuid,
    ) -> Result<TestPingResult, WebhookError> {
        let webhook = self.load_owned_webhook(user_id, webhook_id).await?;
        let now = now_timestamp();
        let event_payload = build_test_ping_event(webhook.id, user_id, actor_type, now);
        let payload_json = serde_json::to_string(&event_payload)
            .map_err(|err| WebhookError::BadRequest(format!("serialization error: {err}")))?;

        let mut delivery = WebhookDelivery {
            id: Uuid::now_v7(),
            webhook_id: webhook.id,
            event_type: event_payload.event,
            payload_json,
            status: WebhookDeliveryStatus::Pending,
            attempt_count: 0,
            response_status: None,
            response_body: None,
            next_attempt_at: Some(now),
            delivered_at: None,
            created_at: now,
        };
        self.repo.upsert_webhook_delivery(&delivery).await?;

        let outcome = self.execute_http_attempt(&webhook, &delivery).await;
        self.record_latency(delivery.id, outcome.latency_ms);
        delivery.attempt_count = 1;
        delivery.response_status = outcome.status_code;
        delivery.response_body = outcome.response_body;
        delivery.next_attempt_at = None;
        if outcome.ok {
            delivery.status = WebhookDeliveryStatus::Delivered;
            delivery.delivered_at = Some(now_timestamp());
        } else {
            delivery.status = WebhookDeliveryStatus::Failed;
            self.record_failed_delivery_metric();
        }
        self.repo.upsert_webhook_delivery(&delivery).await?;

        Ok(TestPingResult {
            ok: outcome.ok,
            delivery: self.summarize_delivery(&delivery),
        })
    }

    /// Immediately re-enqueues a previous delivery for an enabled webhook owned by `user_id`.
    pub async fn redeliver(
        &self,
        user_id: UserId,
        webhook_id: Uuid,
        delivery_id: Uuid,
    ) -> Result<WebhookDeliverySummary, WebhookError> {
        let webhook = self.load_owned_webhook(user_id, webhook_id).await?;
        if !webhook.enabled {
            return Err(WebhookError::Conflict(
                "webhook is disabled or paused; enable/resume it before redelivering".to_string(),
            ));
        }

        let recent = self.scan_all_webhook_deliveries(webhook_id).await?;
        let original = recent
            .into_iter()
            .find(|d| d.id == delivery_id)
            .ok_or_else(|| WebhookError::NotFound(format!("delivery '{delivery_id}' not found")))?;

        let now = now_timestamp();
        let queued = WebhookDelivery {
            id: Uuid::now_v7(),
            webhook_id: webhook.id,
            event_type: original.event_type,
            payload_json: original.payload_json,
            status: WebhookDeliveryStatus::Pending,
            attempt_count: 0,
            response_status: None,
            response_body: None,
            next_attempt_at: Some(now),
            delivered_at: None,
            created_at: now,
        };
        self.repo.upsert_webhook_delivery(&queued).await?;
        self.notify.notify_one();

        Ok(self.summarize_delivery(&queued))
    }

    /// Enqueues persistent `webhook_deliveries` rows for every enabled webhook owned by any user
    /// in `user_ids` that subscribes to `event_type`, then wakes the background worker.
    pub async fn enqueue_event_for_users(
        &self,
        user_ids: &[UserId],
        event_type: WebhookEventType,
        payload: &WebhookEventPayload,
    ) -> Result<usize, WebhookError> {
        if user_ids.is_empty() {
            return Ok(0);
        }
        let payload_json = serde_json::to_string(payload)
            .map_err(|err| WebhookError::BadRequest(format!("serialization error: {err}")))?;
        let event_name = event_type.as_str();
        let now = now_timestamp();
        let mut enqueued = 0usize;

        let unique_users: BTreeSet<UserId> = user_ids.iter().copied().collect();
        for user_id in unique_users {
            let webhooks = self.repo.list_webhooks(user_id).await?;
            for webhook in webhooks {
                if !webhook.enabled || !webhook.events.iter().any(|e| e == event_name) {
                    continue;
                }
                let delivery = WebhookDelivery {
                    id: Uuid::now_v7(),
                    webhook_id: webhook.id,
                    event_type: event_name.to_string(),
                    payload_json: payload_json.clone(),
                    status: WebhookDeliveryStatus::Pending,
                    attempt_count: 0,
                    response_status: None,
                    response_body: None,
                    next_attempt_at: Some(now),
                    delivered_at: None,
                    created_at: now,
                };
                self.repo.upsert_webhook_delivery(&delivery).await?;
                enqueued += 1;
            }
        }

        if enqueued > 0 {
            self.notify.notify_one();
        }
        Ok(enqueued)
    }

    /// Non-blocking helper invoked by sharing routes when a collaborator accepts a share invite.
    pub fn notify_share_member_added(
        self: &Arc<Self>,
        actor_id: UserId,
        actor_type: ActorType,
        grant: ShareGrant,
    ) {
        let svc = Arc::clone(self);
        tokio::spawn(async move {
            let mut target_users: BTreeSet<UserId> = BTreeSet::new();
            target_users.insert(grant.user_id);
            target_users.insert(grant.granted_by);

            match grant.scope {
                ShareScope::Area(area_id) => {
                    if let Ok(Some(area)) = svc.repo.get_area(area_id).await {
                        target_users.insert(area.created_by);
                    }
                    if let Ok(grants) = svc.repo.list_resource_shares(grant.scope).await {
                        for g in grants {
                            target_users.insert(g.user_id);
                        }
                    }
                }
                ShareScope::Project(project_id) => {
                    if let Ok(Some(project)) = svc.repo.get_project(project_id).await {
                        target_users.insert(project.created_by);
                        if let Some(area_id) = project.area_id {
                            if let Ok(Some(area)) = svc.repo.get_area(area_id).await {
                                target_users.insert(area.created_by);
                            }
                            if let Ok(grants) = svc
                                .repo
                                .list_resource_shares(ShareScope::Area(area_id))
                                .await
                            {
                                for g in grants {
                                    target_users.insert(g.user_id);
                                }
                            }
                        }
                    }
                    if let Ok(grants) = svc.repo.list_resource_shares(grant.scope).await {
                        for g in grants {
                            target_users.insert(g.user_id);
                        }
                    }
                }
            }

            let users: Vec<UserId> = target_users.into_iter().collect();
            let payload =
                build_share_member_added_event(actor_id, actor_type, &grant, now_timestamp());
            if let Err(err) = svc
                .enqueue_event_for_users(&users, WebhookEventType::ShareMemberAdded, &payload)
                .await
            {
                tracing::warn!(error = %err, "failed to enqueue share.member_added webhook event");
            }
        });
    }

    /// Processes all due pending webhook deliveries once with bounded concurrency.
    ///
    /// Returns `(processed_count, earliest_future_attempt_ms)`.
    pub async fn process_due_deliveries(
        self: &Arc<Self>,
    ) -> Result<(usize, Option<Timestamp>), WebhookError> {
        let now = now_timestamp();
        let users = self.repo.list_users().await?;
        let mut due_jobs: Vec<(Webhook, WebhookDelivery)> = Vec::new();
        let mut next_future_ms: Option<i64> = None;

        for user in users {
            let webhooks = self.repo.list_webhooks(user.id).await?;
            for webhook in webhooks {
                let deliveries = self.scan_all_webhook_deliveries(webhook.id).await?;
                for delivery in deliveries {
                    if delivery.status != WebhookDeliveryStatus::Pending {
                        continue;
                    }
                    let due_at = delivery.next_attempt_at.unwrap_or(delivery.created_at);
                    if due_at.as_millis() <= now.as_millis() {
                        let claimed = {
                            let mut set = self
                                .in_flight
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner());
                            set.insert(delivery.id)
                        };
                        if claimed {
                            due_jobs.push((webhook.clone(), delivery));
                        }
                    } else {
                        next_future_ms = Some(match next_future_ms {
                            Some(prev) => prev.min(due_at.as_millis()),
                            None => due_at.as_millis(),
                        });
                    }
                }
            }
        }

        if due_jobs.is_empty() {
            return Ok((0, next_future_ms.map(Timestamp::from_millis)));
        }

        // Process oldest deliveries first so retry ordering and circuit-breaker progression are deterministic.
        due_jobs.sort_by_key(|(_, d)| (d.created_at.as_millis(), d.id));

        let mut join_set = JoinSet::new();
        for (webhook, delivery) in due_jobs {
            let svc = Arc::clone(self);
            let permit = match Arc::clone(&self.concurrency).acquire_owned().await {
                Ok(permit) => permit,
                Err(_) => break,
            };
            join_set.spawn(async move {
                let _permit = permit;
                let delivery_id = delivery.id;
                let next_retry = svc.deliver_queued_once(webhook, delivery).await;
                svc.in_flight
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&delivery_id);
                next_retry
            });
        }

        let mut processed = 0usize;
        while let Some(joined) = join_set.join_next().await {
            processed += 1;
            if let Ok(Some(next_at)) = joined {
                next_future_ms = Some(match next_future_ms {
                    Some(prev) => prev.min(next_at.as_millis()),
                    None => next_at.as_millis(),
                });
            }
        }

        Ok((processed, next_future_ms.map(Timestamp::from_millis)))
    }

    /// Spawns the background webhook delivery worker loop until `shutdown` signals `true`.
    #[must_use]
    pub fn spawn_worker(self: &Arc<Self>, mut shutdown: watch::Receiver<bool>) -> JoinHandle<()> {
        let svc = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                if *shutdown.borrow() {
                    break;
                }

                let sleep_duration = match svc.process_due_deliveries().await {
                    Ok((processed, next_due)) => {
                        if processed > 0 {
                            // Immediately check if more deliveries became ready.
                            Duration::from_millis(5)
                        } else if let Some(next_at) = next_due {
                            let now_ms = now_timestamp().as_millis();
                            let delta_ms = next_at.as_millis().saturating_sub(now_ms).max(1) as u64;
                            Duration::from_millis(delta_ms).min(svc.config.poll_interval)
                        } else {
                            svc.config.poll_interval
                        }
                    }
                    Err(err) => {
                        tracing::warn!(error = %err, "webhook worker sweep failed");
                        svc.config.poll_interval
                    }
                };

                tokio::select! {
                    changed = shutdown.changed() => {
                        if changed.is_err() || *shutdown.borrow() {
                            break;
                        }
                    }
                    () = svc.notify.notified() => {}
                    () = tokio::time::sleep(sleep_duration) => {}
                }
            }
        })
    }

    async fn deliver_queued_once(
        &self,
        _snapshot_webhook: Webhook,
        mut delivery: WebhookDelivery,
    ) -> Option<Timestamp> {
        // Fast in-memory circuit-breaker guard before DB/network I/O.
        if self.is_circuit_tripped(delivery.webhook_id) {
            delivery.status = WebhookDeliveryStatus::Failed;
            delivery.response_body = Some("skipped: webhook is paused or disabled".to_string());
            delivery.next_attempt_at = None;
            let _ = self.repo.upsert_webhook_delivery(&delivery).await;
            return None;
        }

        // Reload authoritative webhook row so concurrent disable/pause/rotation takes effect immediately.
        let Some(mut webhook) = (match self.repo.get_webhook(delivery.webhook_id).await {
            Ok(w) => w,
            Err(err) => {
                tracing::warn!(error = %err, webhook_id = %delivery.webhook_id, "failed to load webhook for delivery");
                return None;
            }
        }) else {
            delivery.status = WebhookDeliveryStatus::Failed;
            delivery.response_body = Some("webhook deleted".to_string());
            delivery.next_attempt_at = None;
            let _ = self.repo.upsert_webhook_delivery(&delivery).await;
            return None;
        };

        if !webhook.enabled || self.is_circuit_tripped(webhook.id) {
            delivery.status = WebhookDeliveryStatus::Failed;
            delivery.response_body = Some("skipped: webhook is paused or disabled".to_string());
            delivery.next_attempt_at = None;
            let _ = self.repo.upsert_webhook_delivery(&delivery).await;
            return None;
        }

        let outcome = self.execute_http_attempt(&webhook, &delivery).await;
        self.record_latency(delivery.id, outcome.latency_ms);
        delivery.attempt_count = delivery.attempt_count.saturating_add(1);
        delivery.response_status = outcome.status_code;
        delivery.response_body = outcome.response_body;

        let now = now_timestamp();
        let mut scheduled_retry: Option<Timestamp> = None;

        if outcome.ok {
            delivery.status = WebhookDeliveryStatus::Delivered;
            delivery.next_attempt_at = None;
            delivery.delivered_at = Some(now);
            let mut map = self
                .health
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let entry = map.entry(webhook.id).or_default();
            entry.consecutive_failures = 0;
            entry.paused_reason = None;
        } else {
            let tripped_threshold = {
                let mut map = self
                    .health
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let entry = map.entry(webhook.id).or_default();
                entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
                if entry.consecutive_failures >= self.config.circuit_breaker_threshold {
                    entry.paused_reason = Some(format!(
                        "Auto-paused after {} consecutive delivery failures",
                        entry.consecutive_failures
                    ));
                    true
                } else {
                    false
                }
            };

            if tripped_threshold {
                webhook.enabled = false;
                webhook.updated_at = now;
                if let Err(err) = self.repo.upsert_webhook(&webhook).await {
                    tracing::warn!(
                        error = %err,
                        webhook_id = %webhook.id,
                        "failed to persist circuit-breaker auto-pause state"
                    );
                }
                delivery.status = WebhookDeliveryStatus::Failed;
                delivery.next_attempt_at = None;
                self.record_failed_delivery_metric();
            } else if delivery.attempt_count >= self.config.max_attempts.max(1) {
                delivery.status = WebhookDeliveryStatus::Failed;
                delivery.next_attempt_at = None;
                self.record_failed_delivery_metric();
            } else {
                let delay = self.backoff_for_attempt(delivery.attempt_count);
                let next_at = Timestamp::from_millis(
                    now.as_millis().saturating_add(delay.as_millis() as i64),
                );
                delivery.status = WebhookDeliveryStatus::Pending;
                delivery.next_attempt_at = Some(next_at);
                scheduled_retry = Some(next_at);
            }
        }

        if let Err(err) = self.repo.upsert_webhook_delivery(&delivery).await {
            tracing::warn!(
                error = %err,
                delivery_id = %delivery.id,
                "failed to persist webhook delivery attempt"
            );
        }

        scheduled_retry
    }

    async fn execute_http_attempt(
        &self,
        webhook: &Webhook,
        delivery: &WebhookDelivery,
    ) -> HttpAttemptOutcome {
        let started = Instant::now();

        if let Err(err) = self.config.ssrf_policy.validate_url_syntax(&webhook.url) {
            return HttpAttemptOutcome {
                ok: false,
                status_code: None,
                response_body: Some(truncate_utf8(&format!("SSRF blocked: {err}"))),
                latency_ms: started.elapsed().as_millis() as u64,
            };
        }

        let aad = webhook.id.to_string();
        let plaintext_secret = match self
            .config
            .cipher
            .decrypt_secret(&webhook.secret, aad.as_bytes())
        {
            Ok(secret) => secret,
            Err(err) => {
                return HttpAttemptOutcome {
                    ok: false,
                    status_code: None,
                    response_body: Some(truncate_utf8(&format!("secret decryption error: {err}"))),
                    latency_ms: started.elapsed().as_millis() as u64,
                };
            }
        };

        let timestamp_secs = now_timestamp().as_millis() / 1000;
        let signature = sign_payload(
            &plaintext_secret,
            timestamp_secs,
            delivery.payload_json.as_bytes(),
        );

        let result = self
            .http_client
            .post(&webhook.url)
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .header(HEADER_EVENT, &delivery.event_type)
            .header(HEADER_DELIVERY_ID, delivery.id.to_string())
            .header(HEADER_TIMESTAMP, timestamp_secs.to_string())
            .header(HEADER_SIGNATURE_256, signature)
            .body(delivery.payload_json.clone())
            .send()
            .await;

        let latency_ms = started.elapsed().as_millis() as u64;

        match result {
            Ok(response) => {
                let status = response.status();
                let code = status.as_u16();
                let body_text = response.text().await.ok().map(|s| truncate_utf8(&s));
                HttpAttemptOutcome {
                    ok: status.is_success(),
                    status_code: Some(code),
                    response_body: body_text,
                    latency_ms,
                }
            }
            Err(err) => {
                let detail = if err.is_timeout() {
                    format!("request timed out after {:?}", self.config.http_timeout)
                } else {
                    err.to_string()
                };
                HttpAttemptOutcome {
                    ok: false,
                    status_code: None,
                    response_body: Some(truncate_utf8(&detail)),
                    latency_ms,
                }
            }
        }
    }

    fn backoff_for_attempt(&self, completed_attempt_count: u32) -> Duration {
        if self.config.retry_backoff.is_empty() {
            return Duration::from_secs(30);
        }
        let idx = completed_attempt_count.saturating_sub(1) as usize;
        self.config
            .retry_backoff
            .get(idx)
            .copied()
            .unwrap_or_else(|| *self.config.retry_backoff.last().unwrap())
    }

    async fn load_owned_webhook(
        &self,
        user_id: UserId,
        webhook_id: Uuid,
    ) -> Result<Webhook, WebhookError> {
        let webhook =
            self.repo.get_webhook(webhook_id).await?.ok_or_else(|| {
                WebhookError::NotFound(format!("webhook '{webhook_id}' not found"))
            })?;
        if webhook.user_id != user_id {
            return Err(WebhookError::NotFound(format!(
                "webhook '{webhook_id}' not found"
            )));
        }
        Ok(webhook)
    }

    fn summarize(&self, webhook: &Webhook) -> WebhookSummary {
        let health = self
            .health
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&webhook.id)
            .cloned()
            .unwrap_or_default();

        let status = if webhook.enabled {
            WebhookEndpointStatus::Active
        } else if health.paused_reason.is_some() {
            WebhookEndpointStatus::Paused
        } else {
            WebhookEndpointStatus::Disabled
        };

        WebhookSummary {
            id: webhook.id,
            url: webhook.url.clone(),
            secret_masked: MASKED_SECRET_DISPLAY.to_string(),
            events: webhook.events.clone(),
            enabled: webhook.enabled,
            status,
            consecutive_failures: health.consecutive_failures,
            paused_reason: health.paused_reason,
            created_at: webhook.created_at,
            updated_at: webhook.updated_at,
        }
    }

    fn summarize_delivery(&self, delivery: &WebhookDelivery) -> WebhookDeliverySummary {
        let latency_ms = self
            .latencies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(delivery.id);
        WebhookDeliverySummary {
            id: delivery.id,
            webhook_id: delivery.webhook_id,
            event_type: delivery.event_type.clone(),
            status: delivery.status,
            attempt_count: delivery.attempt_count,
            response_status: delivery.response_status,
            response_body: delivery.response_body.clone(),
            latency_ms,
            next_attempt_at: delivery.next_attempt_at,
            delivered_at: delivery.delivered_at,
            created_at: delivery.created_at,
        }
    }

    fn record_latency(&self, delivery_id: Uuid, latency_ms: u64) {
        self.latencies
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(delivery_id, latency_ms);
    }

    fn is_circuit_tripped(&self, webhook_id: Uuid) -> bool {
        self.health
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(&webhook_id)
            .is_some_and(|entry| {
                entry.paused_reason.is_some()
                    || entry.consecutive_failures >= self.config.circuit_breaker_threshold
            })
    }

    /// Scans deliveries for `webhook_id`, expanding the query window dynamically whenever the
    /// current window is full so older `Pending` retries beyond the newest 100 rows are never stranded.
    async fn scan_all_webhook_deliveries(
        &self,
        webhook_id: Uuid,
    ) -> Result<Vec<WebhookDelivery>, WebhookError> {
        let mut limit = INITIAL_DELIVERY_SCAN_LIMIT;
        loop {
            let rows = self.repo.list_webhook_deliveries(webhook_id, limit).await?;
            if rows.len() < limit as usize || limit >= MAX_DELIVERY_SCAN_LIMIT {
                return Ok(rows);
            }
            limit = limit.saturating_mul(4).min(MAX_DELIVERY_SCAN_LIMIT);
        }
    }
}

impl PostCommitHook for WebhookService {
    fn on_committed(self: Arc<Self>, scopes: Vec<String>, record: ServerOpRecord) {
        let Some((event_type, payload)) = map_op_to_event(&record.envelope, record.received_at_ms)
        else {
            return;
        };

        let mut user_ids: Vec<UserId> = scopes
            .iter()
            .filter_map(|scope| scope.strip_prefix("user:"))
            .filter_map(|raw| UserId::from_str(raw).ok())
            .collect();
        if user_ids.is_empty() {
            user_ids.push(UserId::from_uuid(record.envelope.actor_id.as_uuid()));
        }

        // Non-blocking background enqueue: `/sync/push` and REST mutations NEVER wait on HTTP delivery.
        tokio::spawn(async move {
            if let Err(err) = self
                .enqueue_event_for_users(&user_ids, event_type, &payload)
                .await
            {
                tracing::warn!(
                    error = %err,
                    event = event_type.as_str(),
                    "failed to enqueue outbound webhook deliveries after sync commit"
                );
            }
        });
    }
}

struct HttpAttemptOutcome {
    ok: bool,
    status_code: Option<u16>,
    response_body: Option<String>,
    latency_ms: u64,
}

fn truncate_utf8(input: &str) -> String {
    if input.len() <= MAX_RESPONSE_BODY_BYTES {
        return input.to_string();
    }
    let mut end = MAX_RESPONSE_BODY_BYTES;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = input[..end].to_string();
    out.push('…');
    out
}
