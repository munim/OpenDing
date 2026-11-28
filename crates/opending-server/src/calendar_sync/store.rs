//! Self-contained durable `0600` SQLite WAL / in-memory store for cached inbound calendar events,
//! feed metadata (kind, color, `Last-Modified`, encrypted CalDAV credentials), and outbound feed
//! preferences (`scope`, `include_notes`).

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use opending_core::{CalendarDate, Timestamp, UserId};
use serde::{Deserialize, Serialize};
use sqlx::Row;
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePool, SqlitePoolOptions, SqliteSynchronous,
};
use thiserror::Error;
use tokio::sync::OnceCell;
use uuid::Uuid;

use crate::auth::crypto::{generate_random_bytes, now_timestamp};
use crate::calendar_sync::ics_parse::ParsedCalendarEvent;
use crate::config::{DatabaseBackend, ServerConfig, is_sqlite_in_memory, sqlite_file_path};

/// Environment variable overriding the file path for the calendar sync SQLite WAL store.
pub const CALENDAR_DB_PATH_ENV: &str = "OPENDING_CALENDAR_DB_PATH";

/// Default durable SQLite WAL store path when running with a PostgreSQL primary database
/// and `OPENDING_CALENDAR_DB_PATH` is not explicitly set.
pub const DEFAULT_CALENDAR_DB_PATH: &str = "./data/opending-calendar.db";

/// Default display color for newly added inbound calendar feeds.
pub const DEFAULT_FEED_COLOR: &str = "#3b82f6";

/// Errors returned by [`CalendarStore`].
#[derive(Debug, Error)]
pub enum CalendarStoreError {
    /// Failed to initialize SQLite parent directory.
    #[error("failed to create calendar store directory '{path}': {source}")]
    CreateDir {
        /// Target parent directory.
        path: PathBuf,
        /// Underlying I/O error.
        #[source]
        source: std::io::Error,
    },
    /// Underlying SQLite/SQLx error.
    #[error("calendar store database error: {0}")]
    Sqlx(#[from] sqlx::Error),
    /// Invalid persisted or supplied data.
    #[error("invalid calendar store data: {0}")]
    InvalidData(String),
}

/// Supported inbound external calendar feed protocols (strictly read-only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InboundFeedKind {
    /// Plain HTTPS `.ics` subscription feed.
    #[default]
    Ics,
    /// Read-only CalDAV `REPORT calendar-query` collection.
    Caldav,
}

impl InboundFeedKind {
    /// Returns the canonical lowercase database/API string.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ics => "ics",
            Self::Caldav => "caldav",
        }
    }
}

impl FromStr for InboundFeedKind {
    type Err = CalendarStoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ics" => Ok(Self::Ics),
            "caldav" => Ok(Self::Caldav),
            other => Err(CalendarStoreError::InvalidData(format!(
                "unsupported inbound feed kind '{other}'"
            ))),
        }
    }
}

/// Scope of tasks exported in the outbound read-only `.ics` feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboundFeedScope {
    /// Export both scheduled tasks (Today/Upcoming) and task deadlines.
    #[default]
    ScheduledAndDeadlines,
    /// Export only task deadlines (`⚑ Deadline: <title>`).
    DeadlinesOnly,
}

impl OutboundFeedScope {
    /// Returns the canonical snake_case database/API identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ScheduledAndDeadlines => "scheduled_and_deadlines",
            Self::DeadlinesOnly => "deadlines_only",
        }
    }
}

impl FromStr for OutboundFeedScope {
    type Err = CalendarStoreError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "scheduled_and_deadlines" => Ok(Self::ScheduledAndDeadlines),
            "deadlines_only" => Ok(Self::DeadlinesOnly),
            other => Err(CalendarStoreError::InvalidData(format!(
                "unsupported outbound feed scope '{other}'"
            ))),
        }
    }
}

/// Extended per-feed metadata persisted alongside `crate::db::CalendarFeed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarFeedMeta {
    /// Matching `CalendarFeed.id`.
    pub feed_id: Uuid,
    /// Owning user identifier.
    pub user_id: UserId,
    /// Inbound protocol kind (`ics` or `caldav`).
    pub kind: InboundFeedKind,
    /// Display color hex (e.g. `#3b82f6`).
    pub color: String,
    /// Optional HTTP `Last-Modified` header for `If-Modified-Since` conditional GETs.
    pub last_modified: Option<String>,
    /// Optional CalDAV username.
    pub caldav_username: Option<String>,
    /// Optional AES-256-GCM encrypted CalDAV password envelope (never returned on GET).
    pub caldav_password_enc: Option<Vec<u8>>,
    /// Last sync error message (cleared on successful sync).
    pub last_error: Option<String>,
    /// Outbound feed export scope (used for outbound feed rows).
    pub outbound_scope: OutboundFeedScope,
    /// Whether outbound feed includes task `DESCRIPTION` notes (defaults to `false`).
    pub outbound_include_notes: bool,
    /// Optional AES-256-GCM encrypted copy of the outbound token so the authenticated owner can copy their URL.
    pub outbound_token_enc: Option<Vec<u8>>,
    /// Last update timestamp (UTC epoch ms).
    pub updated_at_ms: Timestamp,
}

/// Cached read-only external calendar event returned by `GET /api/v1/calendar/events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedCalendarEvent {
    /// Unique cached occurrence identifier.
    pub id: String,
    /// Source inbound feed ID.
    pub feed_id: Uuid,
    /// Original RFC 5545 `UID`.
    pub uid: String,
    /// Event title (`SUMMARY`).
    pub title: String,
    /// Inclusive start calendar date (`YYYY-MM-DD`).
    pub start_date: CalendarDate,
    /// Inclusive end calendar date (`YYYY-MM-DD`).
    pub end_date: CalendarDate,
    /// Start instant (UTC epoch ms).
    pub start_at_ms: Timestamp,
    /// End instant (UTC epoch ms).
    pub end_at_ms: Timestamp,
    /// Local wall-clock start time (`HH:MM`) for timed events (`None` for all-day).
    pub start_time_local: Option<String>,
    /// Local wall-clock end time (`HH:MM`) for timed events (`None` for all-day).
    pub end_time_local: Option<String>,
    /// `true` for all-day (`VALUE=DATE`) events.
    pub all_day: bool,
    /// Optional original IANA `TZID`.
    pub timezone: Option<String>,
    /// Optional event `LOCATION`.
    pub location: Option<String>,
    /// Optional event `STATUS`.
    pub status: Option<String>,
    /// Owning feed display name.
    pub calendar_name: String,
    /// Owning feed hex color.
    pub color: String,
}

#[derive(Debug, Clone)]
enum StoreLocation {
    InMemory,
    File(PathBuf),
}

#[derive(Debug)]
struct StoreInner {
    location: StoreLocation,
    pool: OnceCell<SqlitePool>,
}

/// Durable `0600` SQLite WAL / in-memory store for calendar sync metadata and cached events.
#[derive(Debug, Clone)]
pub struct CalendarStore {
    inner: Arc<StoreInner>,
}

impl CalendarStore {
    /// Creates an isolated in-memory store (ideal for unit & integration tests).
    #[must_use]
    pub fn in_memory() -> Self {
        Self {
            inner: Arc::new(StoreInner {
                location: StoreLocation::InMemory,
                pool: OnceCell::new(),
            }),
        }
    }

    /// Creates a durable file-backed SQLite WAL store at `path` with `0600` file permissions.
    #[must_use]
    pub fn from_file(path: impl Into<PathBuf>) -> Self {
        Self {
            inner: Arc::new(StoreInner {
                location: StoreLocation::File(path.into()),
                pool: OnceCell::new(),
            }),
        }
    }

    /// Derives a [`CalendarStore`] from [`ServerConfig`] without mutating `db/**`.
    ///
    /// - Uses `OPENDING_CALENDAR_DB_PATH` when set.
    /// - Uses a durable file (`./data/opending-calendar.db`) when backed by PostgreSQL so cached
    ///   events, feed metadata, and local fallback keys survive restarts.
    /// - Uses `StoreLocation::InMemory` ONLY when `is_sqlite_in_memory(&config.database_url)` is true.
    /// - Otherwise derives a sibling `<stem>-calendar.db` next to file-backed SQLite DBs.
    #[must_use]
    pub fn from_server_config(config: &ServerConfig) -> Self {
        let env_override = std::env::var(CALENDAR_DB_PATH_ENV).ok();
        Self::from_server_config_with_override(config, env_override.as_deref())
    }

    /// Deterministic variant of [`Self::from_server_config`] with an explicit path override.
    #[must_use]
    pub fn from_server_config_with_override(
        config: &ServerConfig,
        explicit_path_override: Option<&str>,
    ) -> Self {
        let location = if let Some(explicit) = explicit_path_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            StoreLocation::File(PathBuf::from(explicit))
        } else if config.database_backend == DatabaseBackend::Postgres {
            StoreLocation::File(PathBuf::from(DEFAULT_CALENDAR_DB_PATH))
        } else if is_sqlite_in_memory(&config.database_url) {
            StoreLocation::InMemory
        } else if let Some(main_db_path) = sqlite_file_path(&config.database_url) {
            StoreLocation::File(derive_sibling_db_path(&main_db_path))
        } else {
            StoreLocation::File(PathBuf::from(DEFAULT_CALENDAR_DB_PATH))
        };

        Self {
            inner: Arc::new(StoreInner {
                location,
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

    async fn pool(&self) -> Result<&SqlitePool, CalendarStoreError> {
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
                                CalendarStoreError::CreateDir {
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
                if let StoreLocation::File(path) = &self.inner.location {
                    set_restrictive_sqlite_file_permissions(path);
                }
                Ok(pool)
            })
            .await
    }

    /// Returns `explicit_key` if provided, otherwise loads or generates & persists a 32-byte key
    /// inside this `0600` store for zero-config self-hosted deployments.
    pub async fn get_or_init_encryption_key(
        &self,
        explicit_key: Option<[u8; 32]>,
    ) -> Result<[u8; 32], CalendarStoreError> {
        if let Some(key) = explicit_key {
            return Ok(key);
        }
        let pool = self.pool().await?;
        let existing: Option<Vec<u8>> =
            sqlx::query_scalar("SELECT value FROM calendar_store_meta WHERE key = 'local_aes_key'")
                .fetch_optional(pool)
                .await?;
        if let Some(bytes) = existing
            && bytes.len() == 32
        {
            let mut key = [0u8; 32];
            key.copy_from_slice(&bytes);
            return Ok(key);
        }

        let generated = generate_random_bytes::<32>();
        sqlx::query(
            r"
            INSERT OR IGNORE INTO calendar_store_meta (key, value)
            VALUES ('local_aes_key', ?1)
            ",
        )
        .bind(generated.as_slice())
        .execute(pool)
        .await?;

        let stored: Vec<u8> =
            sqlx::query_scalar("SELECT value FROM calendar_store_meta WHERE key = 'local_aes_key'")
                .fetch_one(pool)
                .await?;
        if stored.len() != 32 {
            return Err(CalendarStoreError::InvalidData(
                "persisted encryption key has invalid length".to_string(),
            ));
        }
        let mut key = [0u8; 32];
        key.copy_from_slice(&stored);
        Ok(key)
    }

    /// Upserts extended metadata for a calendar feed.
    pub async fn upsert_feed_meta(
        &self,
        meta: &CalendarFeedMeta,
    ) -> Result<(), CalendarStoreError> {
        let pool = self.pool().await?;
        sqlx::query(
            r"
            INSERT INTO calendar_feed_meta (
                feed_id, user_id, kind, color, last_modified,
                caldav_username, caldav_password_enc, last_error,
                outbound_scope, outbound_include_notes, outbound_token_enc, updated_at_ms
            )
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
            ON CONFLICT(feed_id) DO UPDATE SET
                kind = excluded.kind,
                color = excluded.color,
                last_modified = excluded.last_modified,
                caldav_username = excluded.caldav_username,
                caldav_password_enc = excluded.caldav_password_enc,
                last_error = excluded.last_error,
                outbound_scope = excluded.outbound_scope,
                outbound_include_notes = excluded.outbound_include_notes,
                outbound_token_enc = excluded.outbound_token_enc,
                updated_at_ms = excluded.updated_at_ms
            ",
        )
        .bind(meta.feed_id.to_string())
        .bind(meta.user_id.to_string())
        .bind(meta.kind.as_str())
        .bind(&meta.color)
        .bind(&meta.last_modified)
        .bind(&meta.caldav_username)
        .bind(&meta.caldav_password_enc)
        .bind(&meta.last_error)
        .bind(meta.outbound_scope.as_str())
        .bind(i32::from(meta.outbound_include_notes))
        .bind(&meta.outbound_token_enc)
        .bind(meta.updated_at_ms.0)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Fetches extended metadata for `feed_id`.
    pub async fn get_feed_meta(
        &self,
        feed_id: Uuid,
    ) -> Result<Option<CalendarFeedMeta>, CalendarStoreError> {
        let pool = self.pool().await?;
        let row = sqlx::query(
            r"
            SELECT feed_id, user_id, kind, color, last_modified,
                   caldav_username, caldav_password_enc, last_error,
                   outbound_scope, outbound_include_notes, outbound_token_enc, updated_at_ms
            FROM calendar_feed_meta
            WHERE feed_id = ?1
            ",
        )
        .bind(feed_id.to_string())
        .fetch_optional(pool)
        .await?;

        row.as_ref().map(parse_meta_row).transpose()
    }

    /// Lists all extended metadata records belonging to `user_id`.
    pub async fn list_feed_meta_by_user(
        &self,
        user_id: UserId,
    ) -> Result<Vec<CalendarFeedMeta>, CalendarStoreError> {
        let pool = self.pool().await?;
        let rows = sqlx::query(
            r"
            SELECT feed_id, user_id, kind, color, last_modified,
                   caldav_username, caldav_password_enc, last_error,
                   outbound_scope, outbound_include_notes, outbound_token_enc, updated_at_ms
            FROM calendar_feed_meta
            WHERE user_id = ?1
            ",
        )
        .bind(user_id.to_string())
        .fetch_all(pool)
        .await?;

        rows.iter().map(parse_meta_row).collect()
    }

    /// Deletes metadata and all cached events for `feed_id`.
    pub async fn delete_feed_data(&self, feed_id: Uuid) -> Result<(), CalendarStoreError> {
        let pool = self.pool().await?;
        let mut tx = pool.begin().await?;
        let id_str = feed_id.to_string();
        sqlx::query("DELETE FROM calendar_events WHERE feed_id = ?1")
            .bind(&id_str)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM calendar_feed_meta WHERE feed_id = ?1")
            .bind(&id_str)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Atomically replaces all cached events for `feed_id`.
    pub async fn replace_feed_events(
        &self,
        feed_id: Uuid,
        user_id: UserId,
        calendar_name: &str,
        color: &str,
        events: &[ParsedCalendarEvent],
    ) -> Result<usize, CalendarStoreError> {
        let pool = self.pool().await?;
        let mut tx = pool.begin().await?;
        let feed_id_str = feed_id.to_string();
        let user_id_str = user_id.to_string();

        sqlx::query("DELETE FROM calendar_events WHERE feed_id = ?1")
            .bind(&feed_id_str)
            .execute(&mut *tx)
            .await?;

        for (idx, ev) in events.iter().enumerate() {
            let row_id = format!("{feed_id_str}:{}:{idx}", ev.start_at_ms.0);
            sqlx::query(
                r"
                INSERT INTO calendar_events (
                    id, feed_id, user_id, uid, title,
                    start_date, end_date, start_at_ms, end_at_ms,
                    start_time_local, end_time_local, all_day,
                    timezone, location, status, calendar_name, color
                )
                VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
                ",
            )
            .bind(&row_id)
            .bind(&feed_id_str)
            .bind(&user_id_str)
            .bind(&ev.uid)
            .bind(&ev.title)
            .bind(ev.start_date.to_string())
            .bind(ev.end_date.to_string())
            .bind(ev.start_at_ms.0)
            .bind(ev.end_at_ms.0)
            .bind(&ev.start_time_local)
            .bind(&ev.end_time_local)
            .bind(i32::from(ev.all_day))
            .bind(&ev.timezone)
            .bind(&ev.location)
            .bind(&ev.status)
            .bind(calendar_name)
            .bind(color)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(events.len())
    }

    /// Updates the display name and color on cached events for `feed_id`.
    pub async fn update_feed_events_display(
        &self,
        feed_id: Uuid,
        calendar_name: &str,
        color: &str,
    ) -> Result<(), CalendarStoreError> {
        let pool = self.pool().await?;
        sqlx::query(
            r"
            UPDATE calendar_events
            SET calendar_name = ?2, color = ?3
            WHERE feed_id = ?1
            ",
        )
        .bind(feed_id.to_string())
        .bind(calendar_name)
        .bind(color)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// Queries cached read-only calendar events overlapping `[from ..= to]` for `user_id`
    /// restricted to currently enabled feeds.
    pub async fn query_events(
        &self,
        user_id: UserId,
        from: CalendarDate,
        to: CalendarDate,
        enabled_feed_ids: &[Uuid],
    ) -> Result<Vec<CachedCalendarEvent>, CalendarStoreError> {
        if enabled_feed_ids.is_empty() {
            return Ok(Vec::new());
        }
        let pool = self.pool().await?;
        let enabled_set: std::collections::HashSet<Uuid> =
            enabled_feed_ids.iter().copied().collect();

        let rows = sqlx::query(
            r"
            SELECT id, feed_id, uid, title,
                   start_date, end_date, start_at_ms, end_at_ms,
                   start_time_local, end_time_local, all_day,
                   timezone, location, status, calendar_name, color
            FROM calendar_events
            WHERE user_id = ?1
              AND start_date <= ?2
              AND end_date >= ?3
            ORDER BY start_date ASC, all_day DESC, start_at_ms ASC, title ASC
            ",
        )
        .bind(user_id.to_string())
        .bind(to.to_string())
        .bind(from.to_string())
        .fetch_all(pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let ev = parse_event_row(row)?;
            if enabled_set.contains(&ev.feed_id) {
                out.push(ev);
            }
        }
        Ok(out)
    }

    /// Records the last sync error (or clears it with `None`) on `feed_id`.
    pub async fn set_feed_error(
        &self,
        feed_id: Uuid,
        last_error: Option<&str>,
    ) -> Result<(), CalendarStoreError> {
        let pool = self.pool().await?;
        sqlx::query(
            r"
            UPDATE calendar_feed_meta
            SET last_error = ?2, updated_at_ms = ?3
            WHERE feed_id = ?1
            ",
        )
        .bind(feed_id.to_string())
        .bind(last_error)
        .bind(now_timestamp().0)
        .execute(pool)
        .await?;
        Ok(())
    }
}

async fn init_schema(pool: &SqlitePool) -> Result<(), CalendarStoreError> {
    sqlx::query(
        r"
        CREATE TABLE IF NOT EXISTS calendar_store_meta (
            key TEXT PRIMARY KEY,
            value BLOB NOT NULL
        );
        ",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r"
        CREATE TABLE IF NOT EXISTS calendar_feed_meta (
            feed_id TEXT PRIMARY KEY,
            user_id TEXT NOT NULL,
            kind TEXT NOT NULL DEFAULT 'ics',
            color TEXT NOT NULL DEFAULT '#3b82f6',
            last_modified TEXT,
            caldav_username TEXT,
            caldav_password_enc BLOB,
            last_error TEXT,
            outbound_scope TEXT NOT NULL DEFAULT 'scheduled_and_deadlines',
            outbound_include_notes INTEGER NOT NULL DEFAULT 0,
            outbound_token_enc BLOB,
            updated_at_ms INTEGER NOT NULL
        );
        ",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r"
        CREATE INDEX IF NOT EXISTS idx_calendar_feed_meta_user
            ON calendar_feed_meta (user_id);
        ",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r"
        CREATE TABLE IF NOT EXISTS calendar_events (
            id TEXT PRIMARY KEY,
            feed_id TEXT NOT NULL,
            user_id TEXT NOT NULL,
            uid TEXT NOT NULL,
            title TEXT NOT NULL,
            start_date TEXT NOT NULL,
            end_date TEXT NOT NULL,
            start_at_ms INTEGER NOT NULL,
            end_at_ms INTEGER NOT NULL,
            start_time_local TEXT,
            end_time_local TEXT,
            all_day INTEGER NOT NULL,
            timezone TEXT,
            location TEXT,
            status TEXT,
            calendar_name TEXT NOT NULL,
            color TEXT NOT NULL
        );
        ",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r"
        CREATE INDEX IF NOT EXISTS idx_calendar_events_user_range
            ON calendar_events (user_id, start_date, end_date);
        ",
    )
    .execute(pool)
    .await?;

    sqlx::query(
        r"
        CREATE INDEX IF NOT EXISTS idx_calendar_events_feed
            ON calendar_events (feed_id);
        ",
    )
    .execute(pool)
    .await?;

    Ok(())
}

fn parse_meta_row(row: &sqlx::sqlite::SqliteRow) -> Result<CalendarFeedMeta, CalendarStoreError> {
    let feed_id_str: String = row.try_get("feed_id")?;
    let user_id_str: String = row.try_get("user_id")?;
    let kind_str: String = row.try_get("kind")?;
    let scope_str: String = row.try_get("outbound_scope")?;
    let include_notes_int: i32 = row.try_get("outbound_include_notes")?;

    let feed_id = Uuid::parse_str(&feed_id_str)
        .map_err(|e| CalendarStoreError::InvalidData(format!("invalid feed_id: {e}")))?;
    let user_id = UserId::from_str(&user_id_str)
        .map_err(|e| CalendarStoreError::InvalidData(format!("invalid user_id: {e}")))?;

    Ok(CalendarFeedMeta {
        feed_id,
        user_id,
        kind: InboundFeedKind::from_str(&kind_str)?,
        color: row.try_get("color")?,
        last_modified: row.try_get("last_modified")?,
        caldav_username: row.try_get("caldav_username")?,
        caldav_password_enc: row.try_get("caldav_password_enc")?,
        last_error: row.try_get("last_error")?,
        outbound_scope: OutboundFeedScope::from_str(&scope_str)?,
        outbound_include_notes: include_notes_int != 0,
        outbound_token_enc: row.try_get("outbound_token_enc")?,
        updated_at_ms: Timestamp(row.try_get("updated_at_ms")?),
    })
}

fn parse_event_row(
    row: &sqlx::sqlite::SqliteRow,
) -> Result<CachedCalendarEvent, CalendarStoreError> {
    let feed_id_str: String = row.try_get("feed_id")?;
    let start_date_str: String = row.try_get("start_date")?;
    let end_date_str: String = row.try_get("end_date")?;
    let all_day_int: i32 = row.try_get("all_day")?;

    let feed_id = Uuid::parse_str(&feed_id_str)
        .map_err(|e| CalendarStoreError::InvalidData(format!("invalid feed_id: {e}")))?;
    let start_date = CalendarDate::from_str(&start_date_str)
        .map_err(|e| CalendarStoreError::InvalidData(format!("invalid start_date: {e}")))?;
    let end_date = CalendarDate::from_str(&end_date_str)
        .map_err(|e| CalendarStoreError::InvalidData(format!("invalid end_date: {e}")))?;

    Ok(CachedCalendarEvent {
        id: row.try_get("id")?,
        feed_id,
        uid: row.try_get("uid")?,
        title: row.try_get("title")?,
        start_date,
        end_date,
        start_at_ms: Timestamp(row.try_get("start_at_ms")?),
        end_at_ms: Timestamp(row.try_get("end_at_ms")?),
        start_time_local: row.try_get("start_time_local")?,
        end_time_local: row.try_get("end_time_local")?,
        all_day: all_day_int != 0,
        timezone: row.try_get("timezone")?,
        location: row.try_get("location")?,
        status: row.try_get("status")?,
        calendar_name: row.try_get("calendar_name")?,
        color: row.try_get("color")?,
    })
}

fn derive_sibling_db_path(main_db_path: &Path) -> PathBuf {
    let stem = main_db_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("opending");
    let filename = format!("{stem}-calendar.db");
    match main_db_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(filename),
        _ => PathBuf::from(filename),
    }
}

#[cfg(unix)]
fn set_restrictive_unix_permissions(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    if let Ok(meta) = std::fs::metadata(path) {
        let mut perms = meta.permissions();
        perms.set_mode(mode);
        let _ = std::fs::set_permissions(path, perms);
    }
}

#[cfg(not(unix))]
fn set_restrictive_unix_permissions(_path: &Path, _mode: u32) {}

fn set_restrictive_sqlite_file_permissions(db_path: &Path) {
    set_restrictive_unix_permissions(db_path, 0o600);
    let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
    let shm_path = PathBuf::from(format!("{}-shm", db_path.display()));
    set_restrictive_unix_permissions(&wal_path, 0o600);
    set_restrictive_unix_permissions(&shm_path, 0o600);
}
