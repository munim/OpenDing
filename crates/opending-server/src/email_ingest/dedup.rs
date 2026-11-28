//! Durable `Message-ID` SHA-256 deduplication (`email_ingested_ids`) and sidecar storage
//! for extended encrypted email inbox settings (`email_inbox_settings`).
//!
//! Supports both lightweight local SQLite persistence (WAL mode) and pure in-memory mode
//! for fast, deterministic unit tests.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

use opending_core::{TaskId, Timestamp, UserId};
use serde::{Deserialize, Serialize};
use sqlx::SqlitePool;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions};
use tokio::sync::{OnceCell, RwLock};
use uuid::Uuid;

use crate::auth::crypto::{now_timestamp, sha256_hex};
use crate::email_ingest::error::EmailIngestError;
use crate::email_ingest::parse::normalize_message_id;

/// Optional environment variable overriding the durable email-ingest SQLite file path.
pub const EMAIL_INGEST_DB_PATH_ENV: &str = "OPENDING_EMAIL_INGEST_DB_PATH";

/// Default durable sidecar SQLite file path used when the primary database is PostgreSQL.
pub const DEFAULT_EMAIL_INGEST_DB_PATH: &str = "./data/opending_email_ingest.db";

/// Outcome of attempting to claim a `(user_id, message_id)` key for ingestion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DedupOutcome {
    /// First time seeing this `(user_id, message_id)` — proceed with task creation.
    Accepted,
    /// Already ingested previously — return idempotent result without creating a duplicate task.
    Duplicate {
        /// Task identifier created when this message was first ingested.
        existing_task_id: TaskId,
    },
}

/// Encrypted IMAP mailbox polling / IDLE configuration persisted per email inbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredImapConfig {
    /// Whether the IMAP worker is enabled for this inbox.
    pub enabled: bool,
    /// IMAP server hostname (TLS required).
    pub host: String,
    /// IMAP TLS port (defaults to `993`).
    pub port: u16,
    /// IMAP login username.
    pub username: String,
    /// AES-256-GCM encrypted IMAP password (`v1:...`), NEVER returned in GET responses.
    pub password_enc: Option<String>,
    /// Source mailbox folder (defaults to `"INBOX"`).
    pub folder: String,
    /// Destination folder for archived emails after ingestion (`None` = mark Seen only).
    pub archive_folder: Option<String>,
    /// Optional recipient plus-address filter (e.g. `user+opending@example.com` or `+opending`).
    pub plus_address_filter: Option<String>,
    /// Polling interval in seconds when IDLE is unavailable or times out.
    pub poll_interval_secs: u64,
    /// Whether to use IMAP `IDLE` when supported.
    pub use_idle: bool,
}

impl Default for StoredImapConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            host: String::new(),
            port: 993,
            username: String::new(),
            password_enc: None,
            folder: "INBOX".to_string(),
            archive_folder: Some("Archive".to_string()),
            plus_address_filter: None,
            poll_interval_secs: 60,
            use_idle: true,
        }
    }
}

/// Extended per-inbox settings stored alongside `EmailInbox` rows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredEmailSettings {
    /// Owning user identifier.
    pub user_id: UserId,
    /// Safe masked preview of the active webhook secret slug (e.g. `od_eml_abcd••••wxyz`).
    pub masked_slug_preview: String,
    /// Optional AES-256-GCM encrypted HMAC-SHA256 webhook signing secret (`v1:...`).
    pub webhook_secret_enc: Option<String>,
    /// Case-insensitive allowed sender emails (`alice@example.com`) or domains (`@example.com`).
    pub sender_allowlist: Vec<String>,
    /// Strip leading `Re:` / `Fwd:` prefixes from email subjects.
    pub strip_reply_forward_prefixes: bool,
    /// Run `opending_core::parser::finalize_capture_tokens` on email subjects.
    pub parse_capture_tokens: bool,
    /// Optional IMAP TLS mailbox configuration.
    pub imap: Option<StoredImapConfig>,
}

impl StoredEmailSettings {
    /// Creates default extended settings for a freshly created/rotated inbox.
    #[must_use]
    pub fn new(user_id: UserId, masked_slug_preview: String) -> Self {
        Self {
            user_id,
            masked_slug_preview,
            webhook_secret_enc: None,
            sender_allowlist: Vec::new(),
            strip_reply_forward_prefixes: true,
            parse_capture_tokens: true,
            imap: None,
        }
    }
}

#[derive(Debug)]
enum StoreBackend {
    Memory {
        dedup: RwLock<HashMap<(UserId, String), (TaskId, Timestamp)>>,
        settings: RwLock<HashMap<Uuid, StoredEmailSettings>>,
    },
    Sqlite {
        database_url: String,
        pool: OnceCell<SqlitePool>,
    },
}

/// Durable `Message-ID` deduplication and extended email-inbox settings store.
#[derive(Debug)]
pub struct EmailIngestStore {
    backend: StoreBackend,
}

impl EmailIngestStore {
    /// Constructs a pure in-memory store (ideal for unit tests and ephemeral servers).
    #[must_use]
    pub fn in_memory() -> Self {
        Self {
            backend: StoreBackend::Memory {
                dedup: RwLock::new(HashMap::new()),
                settings: RwLock::new(HashMap::new()),
            },
        }
    }

    /// Constructs a lazily-initialized SQLite-backed store at `database_url`.
    ///
    /// Schema initialization (`email_ingested_ids` & `email_inbox_settings`) occurs automatically
    /// on first async operation so construction can be called from synchronous `AppState::new`.
    #[must_use]
    pub fn lazy_sqlite(database_url: impl Into<String>) -> Self {
        Self {
            backend: StoreBackend::Sqlite {
                database_url: database_url.into(),
                pool: OnceCell::new(),
            },
        }
    }

    /// Eagerly connects to a SQLite database file and initializes the schema.
    pub async fn connect_sqlite(database_url: &str) -> Result<Self, EmailIngestError> {
        let store = Self::lazy_sqlite(database_url.to_string());
        let _ = store.sqlite_pool().await?;
        Ok(store)
    }

    /// Derives a durable sidecar SQLite store from the server's `database_url` (or
    /// `OPENDING_EMAIL_INGEST_DB_PATH`).
    ///
    /// - File-backed `sqlite://...`: `<parent>/opending_email_ingest.db`
    /// - `postgres://` / `postgresql://`: durable `./data/opending_email_ingest.db` (or `OPENDING_EMAIL_INGEST_DB_PATH`)
    /// - `:memory:` / `mode=memory`: pure in-memory store (isolated for unit tests)
    #[must_use]
    pub fn from_server_database_url(database_url: &str) -> Self {
        let env_override = std::env::var(EMAIL_INGEST_DB_PATH_ENV)
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        Self::from_server_database_url_with_override(database_url, env_override.as_deref())
    }

    /// Deterministic constructor taking an explicit optional DB path override.
    #[must_use]
    pub fn from_server_database_url_with_override(
        database_url: &str,
        explicit_path: Option<&str>,
    ) -> Self {
        if let Some(path) = derive_sidecar_sqlite_path(database_url, explicit_path) {
            Self::lazy_sqlite(format!("sqlite://{}?mode=rwc", path.display()))
        } else {
            Self::in_memory()
        }
    }

    /// Returns the durable sidecar SQLite file path if this store is file-backed, or `None` for in-memory.
    #[must_use]
    pub fn file_path(&self) -> Option<PathBuf> {
        match &self.backend {
            StoreBackend::Memory { .. } => None,
            StoreBackend::Sqlite { database_url, .. } => extract_sqlite_file_path(database_url),
        }
    }

    async fn sqlite_pool(&self) -> Result<&SqlitePool, EmailIngestError> {
        let StoreBackend::Sqlite { database_url, pool } = &self.backend else {
            unreachable!("sqlite_pool only called for Sqlite backend");
        };
        pool.get_or_try_init(|| async {
            let db_file_path = extract_sqlite_file_path(database_url);
            if let Some(ref path) = db_file_path
                && let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
                && !parent.exists()
            {
                std::fs::create_dir_all(parent).map_err(|err| {
                    EmailIngestError::Storage(format!(
                        "failed to create email ingest dir '{}': {err}",
                        parent.display()
                    ))
                })?;
                set_restrictive_unix_permissions(parent, 0o700);
            }

            let options = SqliteConnectOptions::from_str(database_url)
                .map_err(|err| EmailIngestError::Storage(format!("invalid sqlite url: {err}")))?
                .create_if_missing(true)
                .journal_mode(SqliteJournalMode::Wal);

            let max_conns = if database_url.contains(":memory:") {
                1
            } else {
                4
            };
            let sqlite = SqlitePoolOptions::new()
                .max_connections(max_conns)
                .connect_with(options)
                .await
                .map_err(|err| {
                    EmailIngestError::Storage(format!(
                        "failed to connect email ingest sqlite: {err}"
                    ))
                })?;

            sqlx::query(
                "CREATE TABLE IF NOT EXISTS email_ingested_ids (
                    user_id TEXT NOT NULL,
                    message_id_hash TEXT NOT NULL,
                    task_id TEXT NOT NULL,
                    created_at INTEGER NOT NULL,
                    PRIMARY KEY (user_id, message_id_hash)
                )",
            )
            .execute(&sqlite)
            .await
            .map_err(|err| {
                EmailIngestError::Storage(format!("failed to create email_ingested_ids: {err}"))
            })?;

            sqlx::query(
                "CREATE TABLE IF NOT EXISTS email_inbox_settings (
                    inbox_id TEXT PRIMARY KEY NOT NULL,
                    user_id TEXT NOT NULL,
                    settings_json TEXT NOT NULL,
                    updated_at INTEGER NOT NULL
                )",
            )
            .execute(&sqlite)
            .await
            .map_err(|err| {
                EmailIngestError::Storage(format!("failed to create email_inbox_settings: {err}"))
            })?;

            if let Some(ref path) = db_file_path {
                harden_sqlite_files(path);
            }

            Ok(sqlite)
        })
        .await
    }

    /// Computes the canonical SHA-256 hex key for a `Message-ID`.
    #[must_use]
    pub fn hash_message_id(message_id: &str) -> String {
        let normalized = normalize_message_id(message_id);
        sha256_hex(normalized.as_bytes())
    }

    /// Atomically claims `(user_id, sha256(message_id))` -> `task_id`.
    ///
    /// Returns [`DedupOutcome::Accepted`] when newly claimed, or [`DedupOutcome::Duplicate`]
    /// with the originally created `TaskId` when already ingested.
    pub async fn try_claim_message_id(
        &self,
        user_id: UserId,
        message_id: &str,
        task_id: TaskId,
    ) -> Result<DedupOutcome, EmailIngestError> {
        let hash = Self::hash_message_id(message_id);
        let now = now_timestamp();

        match &self.backend {
            StoreBackend::Memory { dedup, .. } => {
                let mut guard = dedup.write().await;
                if let Some((existing_task_id, _)) = guard.get(&(user_id, hash.clone())) {
                    return Ok(DedupOutcome::Duplicate {
                        existing_task_id: *existing_task_id,
                    });
                }
                guard.insert((user_id, hash), (task_id, now));
                Ok(DedupOutcome::Accepted)
            }
            StoreBackend::Sqlite { .. } => {
                let pool = self.sqlite_pool().await?;
                let res = sqlx::query(
                    "INSERT OR IGNORE INTO email_ingested_ids
                     (user_id, message_id_hash, task_id, created_at)
                     VALUES (?, ?, ?, ?)",
                )
                .bind(user_id.to_string())
                .bind(&hash)
                .bind(task_id.to_string())
                .bind(now.as_millis())
                .execute(pool)
                .await
                .map_err(|err| EmailIngestError::Storage(err.to_string()))?;

                if res.rows_affected() > 0 {
                    return Ok(DedupOutcome::Accepted);
                }

                let (existing_str,): (String,) = sqlx::query_as(
                    "SELECT task_id FROM email_ingested_ids
                     WHERE user_id = ? AND message_id_hash = ?",
                )
                .bind(user_id.to_string())
                .bind(&hash)
                .fetch_one(pool)
                .await
                .map_err(|err| EmailIngestError::Storage(err.to_string()))?;

                let existing_uuid = Uuid::parse_str(&existing_str)
                    .map_err(|err| EmailIngestError::Storage(format!("corrupt task_id: {err}")))?;
                Ok(DedupOutcome::Duplicate {
                    existing_task_id: TaskId::from_uuid(existing_uuid),
                })
            }
        }
    }

    /// Releases a previously claimed `(user_id, message_id)` key if downstream task creation fails.
    pub async fn release_message_id(
        &self,
        user_id: UserId,
        message_id: &str,
    ) -> Result<(), EmailIngestError> {
        let hash = Self::hash_message_id(message_id);
        match &self.backend {
            StoreBackend::Memory { dedup, .. } => {
                dedup.write().await.remove(&(user_id, hash));
                Ok(())
            }
            StoreBackend::Sqlite { .. } => {
                let pool = self.sqlite_pool().await?;
                sqlx::query(
                    "DELETE FROM email_ingested_ids WHERE user_id = ? AND message_id_hash = ?",
                )
                .bind(user_id.to_string())
                .bind(&hash)
                .execute(pool)
                .await
                .map_err(|err| EmailIngestError::Storage(err.to_string()))?;
                Ok(())
            }
        }
    }

    /// Checks whether `(user_id, message_id)` has already been ingested.
    pub async fn get_ingested_task_id(
        &self,
        user_id: UserId,
        message_id: &str,
    ) -> Result<Option<TaskId>, EmailIngestError> {
        let hash = Self::hash_message_id(message_id);
        match &self.backend {
            StoreBackend::Memory { dedup, .. } => Ok(dedup
                .read()
                .await
                .get(&(user_id, hash))
                .map(|(tid, _)| *tid)),
            StoreBackend::Sqlite { .. } => {
                let pool = self.sqlite_pool().await?;
                let row: Option<(String,)> = sqlx::query_as(
                    "SELECT task_id FROM email_ingested_ids
                     WHERE user_id = ? AND message_id_hash = ?",
                )
                .bind(user_id.to_string())
                .bind(&hash)
                .fetch_optional(pool)
                .await
                .map_err(|err| EmailIngestError::Storage(err.to_string()))?;

                match row {
                    Some((s,)) => {
                        let uuid = Uuid::parse_str(&s).map_err(|err| {
                            EmailIngestError::Storage(format!("corrupt task_id: {err}"))
                        })?;
                        Ok(Some(TaskId::from_uuid(uuid)))
                    }
                    None => Ok(None),
                }
            }
        }
    }

    /// Fetches extended settings for an `EmailInbox` record, if stored.
    pub async fn get_settings(
        &self,
        inbox_id: Uuid,
    ) -> Result<Option<StoredEmailSettings>, EmailIngestError> {
        match &self.backend {
            StoreBackend::Memory { settings, .. } => {
                Ok(settings.read().await.get(&inbox_id).cloned())
            }
            StoreBackend::Sqlite { .. } => {
                let pool = self.sqlite_pool().await?;
                let row: Option<(String,)> = sqlx::query_as(
                    "SELECT settings_json FROM email_inbox_settings WHERE inbox_id = ?",
                )
                .bind(inbox_id.to_string())
                .fetch_optional(pool)
                .await
                .map_err(|err| EmailIngestError::Storage(err.to_string()))?;

                match row {
                    Some((json,)) => {
                        let parsed = serde_json::from_str(&json).map_err(|err| {
                            EmailIngestError::Storage(format!("corrupt settings_json: {err}"))
                        })?;
                        Ok(Some(parsed))
                    }
                    None => Ok(None),
                }
            }
        }
    }

    /// Inserts or replaces extended settings for an `EmailInbox` record.
    pub async fn upsert_settings(
        &self,
        inbox_id: Uuid,
        value: &StoredEmailSettings,
    ) -> Result<(), EmailIngestError> {
        match &self.backend {
            StoreBackend::Memory { settings, .. } => {
                settings.write().await.insert(inbox_id, value.clone());
                Ok(())
            }
            StoreBackend::Sqlite { .. } => {
                let pool = self.sqlite_pool().await?;
                let json = serde_json::to_string(value)
                    .map_err(|err| EmailIngestError::Storage(err.to_string()))?;
                let now = now_timestamp();
                sqlx::query(
                    "INSERT INTO email_inbox_settings
                     (inbox_id, user_id, settings_json, updated_at)
                     VALUES (?, ?, ?, ?)
                     ON CONFLICT(inbox_id) DO UPDATE SET
                         user_id = excluded.user_id,
                         settings_json = excluded.settings_json,
                         updated_at = excluded.updated_at",
                )
                .bind(inbox_id.to_string())
                .bind(value.user_id.to_string())
                .bind(json)
                .bind(now.as_millis())
                .execute(pool)
                .await
                .map_err(|err| EmailIngestError::Storage(err.to_string()))?;
                Ok(())
            }
        }
    }

    /// Removes extended settings for a deleted `EmailInbox` record.
    pub async fn delete_settings(&self, inbox_id: Uuid) -> Result<(), EmailIngestError> {
        match &self.backend {
            StoreBackend::Memory { settings, .. } => {
                settings.write().await.remove(&inbox_id);
                Ok(())
            }
            StoreBackend::Sqlite { .. } => {
                let pool = self.sqlite_pool().await?;
                sqlx::query("DELETE FROM email_inbox_settings WHERE inbox_id = ?")
                    .bind(inbox_id.to_string())
                    .execute(pool)
                    .await
                    .map_err(|err| EmailIngestError::Storage(err.to_string()))?;
                Ok(())
            }
        }
    }

    /// Lists all stored inbox settings where IMAP polling is enabled.
    pub async fn list_imap_enabled(
        &self,
    ) -> Result<Vec<(Uuid, StoredEmailSettings)>, EmailIngestError> {
        match &self.backend {
            StoreBackend::Memory { settings, .. } => Ok(settings
                .read()
                .await
                .iter()
                .filter(|(_, cfg)| cfg.imap.as_ref().is_some_and(|imap| imap.enabled))
                .map(|(id, cfg)| (*id, cfg.clone()))
                .collect()),
            StoreBackend::Sqlite { .. } => {
                let pool = self.sqlite_pool().await?;
                let rows: Vec<(String, String)> =
                    sqlx::query_as("SELECT inbox_id, settings_json FROM email_inbox_settings")
                        .fetch_all(pool)
                        .await
                        .map_err(|err| EmailIngestError::Storage(err.to_string()))?;

                let mut out = Vec::new();
                for (id_str, json) in rows {
                    let id = Uuid::parse_str(&id_str).map_err(|err| {
                        EmailIngestError::Storage(format!("corrupt inbox_id: {err}"))
                    })?;
                    let parsed: StoredEmailSettings =
                        serde_json::from_str(&json).map_err(|err| {
                            EmailIngestError::Storage(format!("corrupt settings_json: {err}"))
                        })?;
                    if parsed.imap.as_ref().is_some_and(|imap| imap.enabled) {
                        out.push((id, parsed));
                    }
                }
                Ok(out)
            }
        }
    }
}

/// Derives the sidecar SQLite file path for a server database URL (plus optional env override).
///
/// Returns `None` only when explicitly in-memory (`:memory:` / `mode=memory`).
#[must_use]
pub fn derive_sidecar_sqlite_path(
    database_url: &str,
    explicit_path: Option<&str>,
) -> Option<PathBuf> {
    if let Some(raw) = explicit_path.map(str::trim).filter(|s| !s.is_empty()) {
        let lower = raw.to_ascii_lowercase();
        if lower.contains(":memory:") || lower.contains("mode=memory") {
            return None;
        }
        return Some(PathBuf::from(raw));
    }

    let trimmed = database_url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains(":memory:") || lower.contains("mode=memory") {
        return None;
    }

    if lower.starts_with("sqlite:") {
        let without_scheme = trimmed
            .strip_prefix("sqlite://")
            .or_else(|| trimmed.strip_prefix("sqlite:"))?;
        let path_part = without_scheme.split('?').next().unwrap_or("");
        if path_part.is_empty() {
            return None;
        }
        let db_path = Path::new(path_part);
        let parent = db_path.parent().unwrap_or_else(|| Path::new("."));
        return Some(parent.join("opending_email_ingest.db"));
    }

    if lower.starts_with("postgres://") || lower.starts_with("postgresql://") {
        return Some(PathBuf::from(DEFAULT_EMAIL_INGEST_DB_PATH));
    }

    None
}

fn extract_sqlite_file_path(database_url: &str) -> Option<PathBuf> {
    let trimmed = database_url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains(":memory:") || lower.contains("mode=memory") {
        return None;
    }
    let without_scheme = trimmed
        .strip_prefix("sqlite://")
        .or_else(|| trimmed.strip_prefix("sqlite:"))
        .unwrap_or(trimmed);
    let path_part = without_scheme.split('?').next().unwrap_or("");
    if path_part.is_empty() {
        return None;
    }
    Some(PathBuf::from(path_part))
}

/// Applies restrictive Unix file/directory permissions (`0o600` for files, `0o700` for dirs).
#[cfg(unix)]
pub(crate) fn set_restrictive_unix_permissions(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    if let Err(err) = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)) {
        tracing::warn!(
            path = %path.display(),
            mode = format!("{mode:#o}"),
            error = %err,
            "failed to apply restrictive Unix permissions"
        );
    }
}

/// No-op permission helper on non-Unix platforms.
#[cfg(not(unix))]
pub(crate) fn set_restrictive_unix_permissions(_path: &Path, _mode: u32) {}

fn harden_sqlite_files(db_path: &Path) {
    set_restrictive_unix_permissions(db_path, 0o600);
    let mut wal = db_path.as_os_str().to_os_string();
    wal.push("-wal");
    let wal_path = PathBuf::from(wal);
    if wal_path.exists() {
        set_restrictive_unix_permissions(&wal_path, 0o600);
    }
    let mut shm = db_path.as_os_str().to_os_string();
    shm.push("-shm");
    let shm_path = PathBuf::from(shm);
    if shm_path.exists() {
        set_restrictive_unix_permissions(&shm_path, 0o600);
    }
}
