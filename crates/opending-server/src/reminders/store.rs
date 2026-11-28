//! Self-contained durable SQLite WAL / in-memory store for reminder deliveries,
//! Web Push subscriptions, external notification channels, and VAPID keypairs.
//!
//! Kept isolated from `crate::db::Repository` so reminder persistence works cleanly
//! across both SQLite and PostgreSQL deployments without modifying core migrations.

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use opending_core::{ReminderId, TaskId, Timestamp, UserId};
use p256::SecretKey;
use p256::elliptic_curve::rand_core::OsRng;
use p256::elliptic_curve::sec1::ToEncodedPoint;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous,
};
use thiserror::Error;
use tokio::sync::OnceCell;
use uuid::Uuid;

use crate::auth::crypto::now_timestamp;
use crate::config::{ServerConfig, sqlite_file_path};

/// Environment variable overriding the file path for the reminders SQLite WAL store.
pub const REMINDERS_DB_PATH_ENV: &str = "OPENDING_REMINDERS_DB_PATH";

/// Optional environment variable providing a base64url-encoded 32-byte VAPID P-256 private key.
pub const VAPID_PRIVATE_KEY_ENV: &str = "OPENDING_VAPID_PRIVATE_KEY";

/// Optional environment variable providing the VAPID `sub` claim (e.g. `mailto:ops@example.com`).
pub const VAPID_SUBJECT_ENV: &str = "OPENDING_VAPID_SUBJECT";

/// Errors returned by [`ReminderStore`].
#[derive(Debug, Error)]
pub enum ReminderStoreError {
    /// Failed to initialize SQLite parent directory.
    #[error("failed to create reminders store directory '{path}': {source}")]
    CreateDir {
        /// Target parent directory.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// Underlying SQLite/SQLx error.
    #[error("reminder store database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    /// Invalid persisted or supplied data.
    #[error("invalid reminder store data: {0}")]
    InvalidData(String),
}

/// Supported self-hosted external notification channel kinds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotificationChannelKind {
    /// Self-hosted or public ntfy topic endpoint.
    Ntfy,
    /// Self-hosted Gotify server endpoint.
    Gotify,
    /// Self-hosted Apprise API endpoint.
    Apprise,
}

impl NotificationChannelKind {
    /// Returns the canonical lowercase string identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ntfy => "ntfy",
            Self::Gotify => "gotify",
            Self::Apprise => "apprise",
        }
    }
}

impl FromStr for NotificationChannelKind {
    type Err = ReminderStoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ntfy" => Ok(Self::Ntfy),
            "gotify" => Ok(Self::Gotify),
            "apprise" => Ok(Self::Apprise),
            other => Err(ReminderStoreError::InvalidData(format!(
                "unsupported notification channel kind '{other}'"
            ))),
        }
    }
}

/// Persisted browser Web Push subscription record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushSubscriptionRecord {
    /// Unique subscription identifier.
    pub id: Uuid,
    /// Owning user identifier.
    pub user_id: UserId,
    /// Push service endpoint URL.
    pub endpoint: String,
    /// Subscriber P-256 ECDH public key (base64url-encoded 65-byte uncompressed point).
    pub p256dh: String,
    /// Subscriber 16-byte authentication secret (base64url-encoded).
    pub auth: String,
    /// Optional client user-agent label.
    pub user_agent: Option<String>,
    /// Creation timestamp (UTC epoch ms).
    pub created_at_ms: Timestamp,
    /// Last update timestamp (UTC epoch ms).
    pub updated_at_ms: Timestamp,
}

/// Persisted per-user external notification channel (`ntfy`, `Gotify`, `Apprise`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationChannelRecord {
    /// Unique channel identifier.
    pub id: Uuid,
    /// Owning user identifier.
    pub user_id: UserId,
    /// Channel kind (`ntfy`, `gotify`, `apprise`).
    pub kind: NotificationChannelKind,
    /// User-facing channel label.
    pub name: String,
    /// Target HTTP(S) endpoint URL.
    pub url: String,
    /// Optional bearer token / Gotify app key / auth header secret.
    pub auth_token: Option<String>,
    /// Optional priority override (ntfy: 1..=5, Gotify: 0..=10).
    pub priority: Option<i32>,
    /// Whether this channel is enabled for scheduled reminder dispatches.
    pub enabled: bool,
    /// Creation timestamp (UTC epoch ms).
    pub created_at_ms: Timestamp,
    /// Last update timestamp (UTC epoch ms).
    pub updated_at_ms: Timestamp,
}

/// Public API view of a [`NotificationChannelRecord`] with secrets redacted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationChannelSummary {
    /// Unique channel identifier.
    pub id: Uuid,
    /// Channel kind (`ntfy`, `gotify`, `apprise`).
    pub kind: NotificationChannelKind,
    /// User-facing channel label.
    pub name: String,
    /// Target HTTP(S) endpoint URL.
    pub url: String,
    /// `true` when an authentication token/key is configured (plaintext never returned).
    pub has_auth_token: bool,
    /// Optional priority override.
    pub priority: Option<i32>,
    /// Whether this channel is enabled.
    pub enabled: bool,
    /// Creation timestamp (UTC epoch ms).
    pub created_at_ms: Timestamp,
    /// Last update timestamp (UTC epoch ms).
    pub updated_at_ms: Timestamp,
}

impl From<&NotificationChannelRecord> for NotificationChannelSummary {
    fn from(rec: &NotificationChannelRecord) -> Self {
        Self {
            id: rec.id,
            kind: rec.kind,
            name: rec.name.clone(),
            url: rec.url.clone(),
            has_auth_token: rec
                .auth_token
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty()),
            priority: rec.priority,
            enabled: rec.enabled,
            created_at_ms: rec.created_at_ms,
            updated_at_ms: rec.updated_at_ms,
        }
    }
}

/// Server VAPID P-256 keypair used to sign Web Push requests (RFC 8292).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VapidKeypair {
    /// Base64url (no-pad) 32-byte P-256 scalar private key.
    pub private_key_b64: String,
    /// Base64url (no-pad) 65-byte uncompressed P-256 public key (`0x04 || X || Y`).
    pub public_key_b64: String,
    /// VAPID `sub` claim (`mailto:...` or `https://...`).
    pub subject: String,
}

impl VapidKeypair {
    /// Generates a fresh random P-256 VAPID keypair.
    #[must_use]
    pub fn generate(subject: impl Into<String>) -> Self {
        let secret = SecretKey::random(&mut OsRng);
        Self::from_secret_key(&secret, subject)
    }

    /// Derives a [`VapidKeypair`] from a raw [`SecretKey`].
    #[must_use]
    pub fn from_secret_key(secret: &SecretKey, subject: impl Into<String>) -> Self {
        let priv_bytes = secret.to_bytes();
        let pub_point = secret.public_key().to_encoded_point(false);
        Self {
            private_key_b64: URL_SAFE_NO_PAD.encode(priv_bytes),
            public_key_b64: URL_SAFE_NO_PAD.encode(pub_point.as_bytes()),
            subject: subject.into(),
        }
    }

    /// Reconstructs the [`SecretKey`] from `private_key_b64`.
    pub fn secret_key(&self) -> Result<SecretKey, ReminderStoreError> {
        let raw = URL_SAFE_NO_PAD
            .decode(self.private_key_b64.trim())
            .map_err(|err| {
                ReminderStoreError::InvalidData(format!("invalid VAPID private key: {err}"))
            })?;
        SecretKey::from_slice(&raw)
            .map_err(|err| ReminderStoreError::InvalidData(format!("invalid P-256 scalar: {err}")))
    }
}

#[derive(Debug, Clone)]
enum StoreLocation {
    InMemory,
    File(PathBuf),
}

#[derive(Debug)]
struct StoreInner {
    location: StoreLocation,
    default_vapid_subject: String,
    pool: OnceCell<SqlitePool>,
}

/// Durable SQLite WAL / in-memory store for reminder deliveries, Web Push subscriptions,
/// external notification channels, and VAPID keys.
#[derive(Debug, Clone)]
pub struct ReminderStore {
    inner: Arc<StoreInner>,
}

impl ReminderStore {
    /// Creates an isolated in-memory store (ideal for unit & integration tests).
    #[must_use]
    pub fn in_memory() -> Self {
        Self {
            inner: Arc::new(StoreInner {
                location: StoreLocation::InMemory,
                default_vapid_subject: "mailto:notifications@localhost".to_string(),
                pool: OnceCell::new(),
            }),
        }
    }

    /// Creates a durable file-backed SQLite WAL store at `path`.
    #[must_use]
    pub fn from_file(path: impl Into<PathBuf>) -> Self {
        Self {
            inner: Arc::new(StoreInner {
                location: StoreLocation::File(path.into()),
                default_vapid_subject: "mailto:notifications@localhost".to_string(),
                pool: OnceCell::new(),
            }),
        }
    }

    /// Derives a [`ReminderStore`] from [`ServerConfig`] without mutating `db/**`.
    ///
    /// - Uses `OPENDING_REMINDERS_DB_PATH` when set.
    /// - Otherwise derives a sibling `<stem>-reminders.db` SQLite WAL file next to file-backed SQLite DBs.
    /// - Uses an isolated in-memory SQLite store for in-memory test configs.
    #[must_use]
    pub fn from_server_config(config: &ServerConfig) -> Self {
        let subject = derive_vapid_subject(&config.public_url);
        let location = if let Ok(explicit) = std::env::var(REMINDERS_DB_PATH_ENV)
            && !explicit.trim().is_empty()
        {
            StoreLocation::File(PathBuf::from(explicit.trim()))
        } else if let Some(main_db_path) = sqlite_file_path(&config.database_url) {
            StoreLocation::File(derive_sibling_db_path(&main_db_path))
        } else {
            StoreLocation::InMemory
        };

        Self {
            inner: Arc::new(StoreInner {
                location,
                default_vapid_subject: subject,
                pool: OnceCell::new(),
            }),
        }
    }

    /// Returns the file path if this store is file-backed.
    #[must_use]
    pub fn file_path(&self) -> Option<&Path> {
        match &self.inner.location {
            StoreLocation::File(p) => Some(p.as_path()),
            StoreLocation::InMemory => None,
        }
    }

    async fn pool(&self) -> Result<&SqlitePool, ReminderStoreError> {
        self.inner
            .pool
            .get_or_try_init(|| async {
                let pool = match &self.inner.location {
                    StoreLocation::InMemory => {
                        let opts = SqliteConnectOptions::new()
                            .filename(":memory:")
                            .busy_timeout(Duration::from_secs(5));
                        SqlitePoolOptions::new()
                            .max_connections(1)
                            .connect_with(opts)
                            .await?
                    }
                    StoreLocation::File(path) => {
                        if let Some(parent) = path.parent()
                            && !parent.as_os_str().is_empty()
                            && parent != Path::new(".")
                            && !parent.exists()
                        {
                            std::fs::create_dir_all(parent).map_err(|source| {
                                ReminderStoreError::CreateDir {
                                    path: parent.to_path_buf(),
                                    source,
                                }
                            })?;
                            set_restrictive_unix_permissions(parent, 0o700);
                        }
                        let opts = SqliteConnectOptions::new()
                            .filename(path)
                            .create_if_missing(true)
                            .journal_mode(SqliteJournalMode::Wal)
                            .synchronous(SqliteSynchronous::Normal)
                            .busy_timeout(Duration::from_secs(5));
                        let pool = SqlitePoolOptions::new()
                            .max_connections(4)
                            .connect_with(opts)
                            .await?;
                        set_restrictive_sqlite_file_permissions(path);
                        pool
                    }
                };
                init_schema(&pool).await?;
                Ok(pool)
            })
            .await
    }

    // ========================================================================
    // Durable At-Most-Once Reminder Deliveries
    // ========================================================================

    /// Atomically claims `(reminder_id, fire_at_utc_ms)` for at-most-once dispatch.
    ///
    /// Returns `Ok(true)` if newly claimed and safe to dispatch, or `Ok(false)` if this
    /// `(reminder_id, fire_at_utc_ms)` firing was already claimed/dispatched (including
    /// before a server restart).
    pub async fn claim_delivery(
        &self,
        reminder_id: ReminderId,
        fire_at_utc_ms: Timestamp,
        user_id: UserId,
        task_id: TaskId,
        now_ms: Timestamp,
    ) -> Result<bool, ReminderStoreError> {
        let pool = self.pool().await?;
        let res = sqlx::query(
            r"
            INSERT OR IGNORE INTO reminder_deliveries
                (reminder_id, fire_at_utc_ms, user_id, task_id, claimed_at_ms, delivered_at_ms, delivery_summary)
            VALUES (?1, ?2, ?3, ?4, ?5, NULL, '')
            ",
        )
        .bind(reminder_id.to_string())
        .bind(fire_at_utc_ms.0)
        .bind(user_id.to_string())
        .bind(task_id.to_string())
        .bind(now_ms.0)
        .execute(pool)
        .await?;
        Ok(res.rows_affected() == 1)
    }

    /// Updates a claimed delivery record with completion timestamp and summary.
    pub async fn record_delivery_result(
        &self,
        reminder_id: ReminderId,
        fire_at_utc_ms: Timestamp,
        delivered_at_ms: Timestamp,
        summary: &str,
    ) -> Result<(), ReminderStoreError> {
        let pool = self.pool().await?;
        sqlx::query(
            r"
            UPDATE reminder_deliveries
            SET delivered_at_ms = ?1, delivery_summary = ?2
            WHERE reminder_id = ?3 AND fire_at_utc_ms = ?4
            ",
        )
        .bind(delivered_at_ms.0)
        .bind(summary)
        .bind(reminder_id.to_string())
        .bind(fire_at_utc_ms.0)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Returns `true` when `(reminder_id, fire_at_utc_ms)` has already been claimed.
    pub async fn has_delivery(
        &self,
        reminder_id: ReminderId,
        fire_at_utc_ms: Timestamp,
    ) -> Result<bool, ReminderStoreError> {
        let pool = self.pool().await?;
        let row = sqlx::query(
            "SELECT 1 FROM reminder_deliveries WHERE reminder_id = ?1 AND fire_at_utc_ms = ?2",
        )
        .bind(reminder_id.to_string())
        .bind(fire_at_utc_ms.0)
        .fetch_optional(pool)
        .await?;
        Ok(row.is_some())
    }

    /// Counts total recorded deliveries for a reminder across all fire instants.
    pub async fn count_deliveries(
        &self,
        reminder_id: ReminderId,
    ) -> Result<u64, ReminderStoreError> {
        let pool = self.pool().await?;
        let count: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM reminder_deliveries WHERE reminder_id = ?1")
                .bind(reminder_id.to_string())
                .fetch_one(pool)
                .await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    // ========================================================================
    // VAPID Keypair Persistence
    // ========================================================================

    /// Returns the persisted (or environment-configured) server VAPID keypair, generating
    /// and storing a fresh P-256 keypair atomically on first access.
    pub async fn get_or_create_vapid_keypair(&self) -> Result<VapidKeypair, ReminderStoreError> {
        let env_subject = std::env::var(VAPID_SUBJECT_ENV)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        if let Ok(raw_priv) = std::env::var(VAPID_PRIVATE_KEY_ENV)
            && !raw_priv.trim().is_empty()
        {
            let decoded = URL_SAFE_NO_PAD.decode(raw_priv.trim()).map_err(|err| {
                ReminderStoreError::InvalidData(format!(
                    "invalid {VAPID_PRIVATE_KEY_ENV} base64url: {err}"
                ))
            })?;
            let secret = SecretKey::from_slice(&decoded).map_err(|err| {
                ReminderStoreError::InvalidData(format!("invalid P-256 secret key: {err}"))
            })?;
            let subject = env_subject.unwrap_or_else(|| self.inner.default_vapid_subject.clone());
            return Ok(VapidKeypair::from_secret_key(&secret, subject));
        }

        let pool = self.pool().await?;
        if let Some(existing) = load_vapid_keypair(pool).await? {
            return Ok(existing);
        }

        let subject = env_subject.unwrap_or_else(|| self.inner.default_vapid_subject.clone());
        let generated = VapidKeypair::generate(subject);
        let now = now_timestamp();
        sqlx::query(
            r"
            INSERT OR IGNORE INTO vapid_keys (id, private_key_b64, public_key_b64, subject, created_at_ms)
            VALUES (1, ?1, ?2, ?3, ?4)
            ",
        )
        .bind(&generated.private_key_b64)
        .bind(&generated.public_key_b64)
        .bind(&generated.subject)
        .bind(now.0)
        .execute(pool)
        .await?;

        load_vapid_keypair(pool).await?.ok_or_else(|| {
            ReminderStoreError::InvalidData("failed to load generated VAPID keypair".to_string())
        })
    }

    // ========================================================================
    // Web Push Subscriptions
    // ========================================================================

    /// Inserts or updates a browser Web Push subscription for `user_id`.
    pub async fn upsert_push_subscription(
        &self,
        user_id: UserId,
        endpoint: &str,
        p256dh: &str,
        auth: &str,
        user_agent: Option<&str>,
    ) -> Result<PushSubscriptionRecord, ReminderStoreError> {
        let pool = self.pool().await?;
        let now = now_timestamp();
        let new_id = Uuid::now_v7();

        sqlx::query(
            r"
            INSERT INTO push_subscriptions
                (id, user_id, endpoint, p256dh, auth, user_agent, created_at_ms, updated_at_ms)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
            ON CONFLICT(user_id, endpoint) DO UPDATE SET
                p256dh = excluded.p256dh,
                auth = excluded.auth,
                user_agent = excluded.user_agent,
                updated_at_ms = excluded.updated_at_ms
            ",
        )
        .bind(new_id.to_string())
        .bind(user_id.to_string())
        .bind(endpoint)
        .bind(p256dh)
        .bind(auth)
        .bind(user_agent)
        .bind(now.0)
        .bind(now.0)
        .execute(pool)
        .await?;

        let row = sqlx::query(
            r"
            SELECT id, user_id, endpoint, p256dh, auth, user_agent, created_at_ms, updated_at_ms
            FROM push_subscriptions
            WHERE user_id = ?1 AND endpoint = ?2
            ",
        )
        .bind(user_id.to_string())
        .bind(endpoint)
        .fetch_one(pool)
        .await?;

        parse_push_subscription_row(&row)
    }

    /// Lists all active Web Push subscriptions for `user_id`.
    pub async fn list_push_subscriptions(
        &self,
        user_id: UserId,
    ) -> Result<Vec<PushSubscriptionRecord>, ReminderStoreError> {
        let pool = self.pool().await?;
        let rows = sqlx::query(
            r"
            SELECT id, user_id, endpoint, p256dh, auth, user_agent, created_at_ms, updated_at_ms
            FROM push_subscriptions
            WHERE user_id = ?1
            ORDER BY created_at_ms ASC
            ",
        )
        .bind(user_id.to_string())
        .fetch_all(pool)
        .await?;

        rows.iter().map(parse_push_subscription_row).collect()
    }

    /// Removes a user's Web Push subscription matching `endpoint`.
    pub async fn delete_push_subscription_by_endpoint(
        &self,
        user_id: UserId,
        endpoint: &str,
    ) -> Result<bool, ReminderStoreError> {
        let pool = self.pool().await?;
        let res =
            sqlx::query("DELETE FROM push_subscriptions WHERE user_id = ?1 AND endpoint = ?2")
                .bind(user_id.to_string())
                .bind(endpoint)
                .execute(pool)
                .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Removes a dead Web Push subscription by primary ID (e.g. after `410 Gone` or `404`).
    pub async fn delete_push_subscription_by_id(
        &self,
        id: Uuid,
    ) -> Result<bool, ReminderStoreError> {
        let pool = self.pool().await?;
        let res = sqlx::query("DELETE FROM push_subscriptions WHERE id = ?1")
            .bind(id.to_string())
            .execute(pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    // ========================================================================
    // External Notification Channels (ntfy / Gotify / Apprise)
    // ========================================================================

    /// Creates a new external notification channel for `user_id`.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_channel(
        &self,
        user_id: UserId,
        kind: NotificationChannelKind,
        name: &str,
        url: &str,
        auth_token: Option<&str>,
        priority: Option<i32>,
        enabled: bool,
    ) -> Result<NotificationChannelRecord, ReminderStoreError> {
        let pool = self.pool().await?;
        let id = Uuid::now_v7();
        let now = now_timestamp();

        sqlx::query(
            r"
            INSERT INTO notification_channels
                (id, user_id, kind, name, url, auth_token, priority, enabled, created_at_ms, updated_at_ms)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
            ",
        )
        .bind(id.to_string())
        .bind(user_id.to_string())
        .bind(kind.as_str())
        .bind(name)
        .bind(url)
        .bind(auth_token)
        .bind(priority)
        .bind(i32::from(enabled))
        .bind(now.0)
        .bind(now.0)
        .execute(pool)
        .await?;

        Ok(NotificationChannelRecord {
            id,
            user_id,
            kind,
            name: name.to_string(),
            url: url.to_string(),
            auth_token: auth_token.map(ToString::to_string),
            priority,
            enabled,
            created_at_ms: now,
            updated_at_ms: now,
        })
    }

    /// Lists all configured external notification channels for `user_id`.
    pub async fn list_channels(
        &self,
        user_id: UserId,
    ) -> Result<Vec<NotificationChannelRecord>, ReminderStoreError> {
        let pool = self.pool().await?;
        let rows = sqlx::query(
            r"
            SELECT id, user_id, kind, name, url, auth_token, priority, enabled, created_at_ms, updated_at_ms
            FROM notification_channels
            WHERE user_id = ?1
            ORDER BY created_at_ms ASC
            ",
        )
        .bind(user_id.to_string())
        .fetch_all(pool)
        .await?;

        rows.iter().map(parse_channel_row).collect()
    }

    /// Fetches a single channel scoped to `user_id`.
    pub async fn get_channel(
        &self,
        user_id: UserId,
        channel_id: Uuid,
    ) -> Result<Option<NotificationChannelRecord>, ReminderStoreError> {
        let pool = self.pool().await?;
        let row = sqlx::query(
            r"
            SELECT id, user_id, kind, name, url, auth_token, priority, enabled, created_at_ms, updated_at_ms
            FROM notification_channels
            WHERE user_id = ?1 AND id = ?2
            ",
        )
        .bind(user_id.to_string())
        .bind(channel_id.to_string())
        .fetch_optional(pool)
        .await?;

        row.as_ref().map(parse_channel_row).transpose()
    }

    /// Deletes a channel owned by `user_id`. Returns `true` if a row was deleted.
    pub async fn delete_channel(
        &self,
        user_id: UserId,
        channel_id: Uuid,
    ) -> Result<bool, ReminderStoreError> {
        let pool = self.pool().await?;
        let res = sqlx::query("DELETE FROM notification_channels WHERE user_id = ?1 AND id = ?2")
            .bind(user_id.to_string())
            .bind(channel_id.to_string())
            .execute(pool)
            .await?;
        Ok(res.rows_affected() > 0)
    }
}

async fn init_schema(pool: &SqlitePool) -> Result<(), ReminderStoreError> {
    sqlx::query(
        r"
        CREATE TABLE IF NOT EXISTS reminder_deliveries (
            reminder_id TEXT NOT NULL,
            fire_at_utc_ms INTEGER NOT NULL,
            user_id TEXT NOT NULL,
            task_id TEXT NOT NULL,
            claimed_at_ms INTEGER NOT NULL,
            delivered_at_ms INTEGER,
            delivery_summary TEXT NOT NULL DEFAULT '',
            PRIMARY KEY (reminder_id, fire_at_utc_ms)
        );
        ",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r"
        CREATE TABLE IF NOT EXISTS push_subscriptions (
            id TEXT PRIMARY KEY,
            user_id TEXT NOT NULL,
            endpoint TEXT NOT NULL,
            p256dh TEXT NOT NULL,
            auth TEXT NOT NULL,
            user_agent TEXT,
            created_at_ms INTEGER NOT NULL,
            updated_at_ms INTEGER NOT NULL,
            UNIQUE(user_id, endpoint)
        );
        ",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_push_subscriptions_user_id ON push_subscriptions(user_id);",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r"
        CREATE TABLE IF NOT EXISTS notification_channels (
            id TEXT PRIMARY KEY,
            user_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            name TEXT NOT NULL,
            url TEXT NOT NULL,
            auth_token TEXT,
            priority INTEGER,
            enabled INTEGER NOT NULL DEFAULT 1,
            created_at_ms INTEGER NOT NULL,
            updated_at_ms INTEGER NOT NULL
        );
        ",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        "CREATE INDEX IF NOT EXISTS idx_notification_channels_user_id ON notification_channels(user_id);",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r"
        CREATE TABLE IF NOT EXISTS vapid_keys (
            id INTEGER PRIMARY KEY CHECK (id = 1),
            private_key_b64 TEXT NOT NULL,
            public_key_b64 TEXT NOT NULL,
            subject TEXT NOT NULL,
            created_at_ms INTEGER NOT NULL
        );
        ",
    )
    .execute(pool)
    .await?;

    Ok(())
}

async fn load_vapid_keypair(pool: &SqlitePool) -> Result<Option<VapidKeypair>, ReminderStoreError> {
    let row =
        sqlx::query("SELECT private_key_b64, public_key_b64, subject FROM vapid_keys WHERE id = 1")
            .fetch_optional(pool)
            .await?;
    Ok(row.map(|r| VapidKeypair {
        private_key_b64: r.get("private_key_b64"),
        public_key_b64: r.get("public_key_b64"),
        subject: r.get("subject"),
    }))
}

fn parse_push_subscription_row(
    row: &sqlx::sqlite::SqliteRow,
) -> Result<PushSubscriptionRecord, ReminderStoreError> {
    let id_str: String = row.get("id");
    let user_str: String = row.get("user_id");
    let id = Uuid::parse_str(&id_str).map_err(|err| {
        ReminderStoreError::InvalidData(format!("invalid subscription id: {err}"))
    })?;
    let user_id = UserId::from_uuid(
        Uuid::parse_str(&user_str)
            .map_err(|err| ReminderStoreError::InvalidData(format!("invalid user id: {err}")))?,
    );
    Ok(PushSubscriptionRecord {
        id,
        user_id,
        endpoint: row.get("endpoint"),
        p256dh: row.get("p256dh"),
        auth: row.get("auth"),
        user_agent: row.get("user_agent"),
        created_at_ms: Timestamp(row.get::<i64, _>("created_at_ms")),
        updated_at_ms: Timestamp(row.get::<i64, _>("updated_at_ms")),
    })
}

fn parse_channel_row(
    row: &sqlx::sqlite::SqliteRow,
) -> Result<NotificationChannelRecord, ReminderStoreError> {
    let id_str: String = row.get("id");
    let user_str: String = row.get("user_id");
    let kind_str: String = row.get("kind");
    let enabled_int: i32 = row.get("enabled");

    let id = Uuid::parse_str(&id_str)
        .map_err(|err| ReminderStoreError::InvalidData(format!("invalid channel id: {err}")))?;
    let user_id = UserId::from_uuid(
        Uuid::parse_str(&user_str)
            .map_err(|err| ReminderStoreError::InvalidData(format!("invalid user id: {err}")))?,
    );
    let kind = NotificationChannelKind::from_str(&kind_str)?;

    Ok(NotificationChannelRecord {
        id,
        user_id,
        kind,
        name: row.get("name"),
        url: row.get("url"),
        auth_token: row.get("auth_token"),
        priority: row.get("priority"),
        enabled: enabled_int != 0,
        created_at_ms: Timestamp(row.get::<i64, _>("created_at_ms")),
        updated_at_ms: Timestamp(row.get::<i64, _>("updated_at_ms")),
    })
}

fn derive_sibling_db_path(main_db_path: &Path) -> PathBuf {
    let stem = main_db_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("opending");
    let file_name = format!("{stem}-reminders.db");
    match main_db_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(file_name),
        _ => PathBuf::from(file_name),
    }
}

fn derive_vapid_subject(public_url: &str) -> String {
    if let Ok(parsed) = url::Url::parse(public_url)
        && parsed.scheme() == "https"
        && let Some(host) = parsed.host_str()
        && !host.is_empty()
    {
        return format!("https://{host}");
    }
    "mailto:notifications@localhost".to_string()
}

#[cfg(unix)]
fn set_restrictive_unix_permissions(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;

    if let Err(err) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)) {
        tracing::warn!(
            path = %path.display(),
            mode = format_args!("{mode:o}"),
            error = %err,
            "failed to apply restrictive permissions to reminders store path"
        );
    }
}

#[cfg(not(unix))]
fn set_restrictive_unix_permissions(_path: &Path, _mode: u32) {}

fn set_restrictive_sqlite_file_permissions(db_path: &Path) {
    set_restrictive_unix_permissions(db_path, 0o600);
    let mut wal_os = db_path.as_os_str().to_os_string();
    wal_os.push("-wal");
    let wal_path = PathBuf::from(wal_os);
    if wal_path.exists() {
        set_restrictive_unix_permissions(&wal_path, 0o600);
    }
    let mut shm_os = db_path.as_os_str().to_os_string();
    shm_os.push("-shm");
    let shm_path = PathBuf::from(shm_os);
    if shm_path.exists() {
        set_restrictive_unix_permissions(&shm_path, 0o600);
    }
}
