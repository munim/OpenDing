//! Local SQLite WAL implementation of [`opending_core::StoragePort`] plus native
//! domain engine, per-field LWW clocks, sync metadata, and durable operation outbox.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{SystemTime, UNIX_EPOCH};

use directories::ProjectDirs;
use opending_core::parser::{ProjectRef, finalize_capture_tokens};
use opending_core::query::{
    ViewKind as CoreViewKind, ViewQuery as CoreViewQuery, ViewResult as CoreViewResult,
    evaluate_view, inspect_workspace,
};
use opending_core::reducer::{
    ActionContext, StateMutation, WorkspaceState, apply_action_with_context, apply_undo,
};
use opending_core::sync::{
    EntityKind, FieldKey, FieldStamp, HlcTimestamp, SyncApplyContext, SyncState, TombstoneRecord,
    apply_remote_op, order_entity_uuid,
};
use opending_core::wire::{
    OpEnvelope, PROTOCOL_VERSION, PushOpStatus, ServerOpRecord, TagSyncMetadata,
};
use opending_core::{
    ActionMetadata, ActorId, Area, AreaId, CalendarDate, ChecklistItem, ChecklistItemId,
    DomainAction, DomainError, ExternalRef, ExternalRefId, Heading, HeadingId, OpId, OpLogEntry,
    OrderContext, OrderEntry, PlanningBucket, Project, ProjectId, Reminder, ReminderId,
    RepeatTemplate, RepeatTemplateId, ShareGrant, ShareScope, Snapshot, StoragePort,
    StorageTransaction, Tag, TagId, Task, TaskId, Timestamp, UserId, UserTaskPlan,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use uuid::Uuid;

#[cfg(test)]
mod tag_delete_tests;
mod tag_metadata;

use tag_metadata::{TagParentSources, tag_parent_sources};

/// Current SQLite storage schema version (v4 adds `tag_parent_sources`).
pub const SCHEMA_VERSION: &str = "4";

const KIND_TASK: &str = "task";
const KIND_PROJECT: &str = "project";
const KIND_AREA: &str = "area";
const KIND_HEADING: &str = "heading";
const KIND_CHECKLIST_ITEM: &str = "checklist_item";
const KIND_TAG: &str = "tag";
const KIND_REMINDER: &str = "reminder";
const KIND_REPEAT_TEMPLATE: &str = "repeat_template";
const KIND_EXTERNAL_REF: &str = "external_ref";
const KIND_SHARE_GRANT: &str = "share_grant";

const META_CURSOR: &str = "cursor";
const META_DEVICE_ID: &str = "device_id";
const META_USER_ID: &str = "user_id";
const META_SERVER_URL: &str = "server_url";
const META_NEXT_CLIENT_SEQ: &str = "next_client_seq";
const META_LAST_SYNCED_AT: &str = "last_synced_at";
const META_TAG_SYNC: &str = "tag_sync_negotiation";

const INIT_PRAGMAS_AND_V1_SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;
PRAGMA foreign_keys = ON;
PRAGMA busy_timeout = 5000;

CREATE TABLE IF NOT EXISTS meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS entities (
    kind TEXT NOT NULL,
    id TEXT NOT NULL,
    scope_key TEXT NOT NULL DEFAULT '',
    payload TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (kind, id)
);

CREATE INDEX IF NOT EXISTS idx_entities_kind_scope
    ON entities (kind, scope_key);

CREATE TABLE IF NOT EXISTS user_plans (
    user_id TEXT NOT NULL,
    task_id TEXT NOT NULL,
    payload TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, task_id)
);

CREATE TABLE IF NOT EXISTS orders (
    context TEXT NOT NULL,
    item_id TEXT NOT NULL,
    position TEXT NOT NULL,
    payload TEXT NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (context, item_id)
);

CREATE INDEX IF NOT EXISTS idx_orders_context_pos
    ON orders (context, position, item_id);

CREATE TABLE IF NOT EXISTS op_log (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    op_id TEXT NOT NULL UNIQUE,
    payload TEXT NOT NULL,
    synced INTEGER NOT NULL DEFAULT 0
);
"#;

const MIGRATION_V2_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS field_clocks (
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    field_key TEXT NOT NULL,
    timestamp_ms INTEGER NOT NULL,
    logical INTEGER NOT NULL DEFAULT 0,
    node_id INTEGER NOT NULL DEFAULT 0,
    actor_id TEXT NOT NULL,
    op_id TEXT NOT NULL,
    PRIMARY KEY (entity_kind, entity_id, field_key)
);

CREATE TABLE IF NOT EXISTS tombstones (
    entity_kind TEXT NOT NULL,
    entity_id TEXT NOT NULL,
    trashed_at INTEGER,
    purged_at INTEGER,
    hlc_wall_ms INTEGER NOT NULL,
    hlc_logical INTEGER NOT NULL,
    hlc_node_id INTEGER NOT NULL,
    PRIMARY KEY (entity_kind, entity_id)
);

CREATE TABLE IF NOT EXISTS sync_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS op_outbox (
    op_id TEXT PRIMARY KEY,
    client_seq INTEGER NOT NULL UNIQUE,
    envelope_json TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    error_json TEXT,
    created_at INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_op_outbox_status_seq
    ON op_outbox (status, client_seq);
"#;

const MIGRATION_V3_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS heading_trash_links (
    heading_id TEXT PRIMARY KEY,
    task_ids_json TEXT NOT NULL
);
"#;

// No FK to entities: deleted and not-yet-seen tags can occur on either side.
// A NULL parent is an explicit root assignment, distinct from an absent source row.
const MIGRATION_V4_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS tag_parent_sources (
    tag_id TEXT PRIMARY KEY,
    parent_id TEXT
);
"#;

/// Resolves the platform-appropriate SQLite database path for OpenDing Desktop
/// (`~/.local/share/opending/local.db` / `~/Library/Application Support/OpenDing/local.db`
/// / `%APPDATA%\OpenDing\local.db`).
#[must_use]
pub fn default_db_path() -> PathBuf {
    if let Some(project_dirs) = ProjectDirs::from("dev", "opending", "OpenDing") {
        return project_dirs.data_local_dir().join("local.db");
    }
    std::env::temp_dir().join("opending").join("local.db")
}

/// Persistent sync metadata stored in the `sync_meta` SQLite table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncMeta {
    /// Highest server cursor acknowledged/applied locally.
    pub cursor: u64,
    /// Stable per-installation desktop device identifier.
    pub device_id: String,
    /// Local/authenticated user identifier.
    pub user_id: Option<UserId>,
    /// Configured remote OpenDing server base URL (auth token lives in OS `CredentialStore`).
    pub server_url: Option<String>,
    /// Next monotonic per-device `client_seq` to allocate.
    pub next_client_seq: u64,
    /// UTC epoch ms of the most recent successful server sync, if any.
    pub last_synced_at: Option<Timestamp>,
    #[serde(skip)]
    pub(crate) tag_sync: Option<TagSyncNegotiation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TagSyncNegotiation {
    // None means the snapshot endpoint responded without advertising support.
    pub(crate) owner_id: Option<UserId>,
    pub(crate) checked_at: Timestamp,
}

/// Outbox delivery state for a locally committed operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxStatus {
    /// Queued locally and waiting to be pushed to the server.
    Pending,
    /// Permanently rejected by the server (kept for diagnostics; not retried).
    Rejected,
}

impl OutboxStatus {
    fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Rejected => "rejected",
        }
    }

    fn from_db(raw: &str) -> Self {
        match raw {
            "rejected" => Self::Rejected,
            _ => Self::Pending,
        }
    }
}

/// Rejection metadata recorded when the server rejects a specific outbox operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedOpError {
    /// Stable machine-readable rejection code (e.g. `"permission_denied"`).
    pub code: String,
    /// Human-readable rejection reason.
    pub reason: String,
    /// UTC epoch ms when the rejection was recorded.
    pub rejected_at: Timestamp,
}

/// Durable operation queued in SQLite `op_outbox`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutboxEntry {
    /// Globally unique idempotency key.
    pub op_id: OpId,
    /// Monotonic local sequence number.
    pub client_seq: u64,
    /// Serialized wire envelope ready for `POST /api/v1/sync/push`.
    pub envelope: OpEnvelope,
    /// Current delivery state (`pending` or `rejected`).
    pub status: OutboxStatus,
    /// Rejection metadata when `status == OutboxStatus::Rejected`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RejectedOpError>,
    /// UTC epoch ms when the entry was enqueued locally.
    pub created_at: Timestamp,
}

/// Summary returned by [`SqliteStorage::apply_remote_records`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteApplySummary {
    /// Count of remote operations newly applied to local state.
    pub applied_count: usize,
    /// Count of remote operations deduplicated as already applied.
    pub duplicate_count: usize,
    /// Count of remote operations rejected by validation/tombstones.
    pub rejected_count: usize,
    /// Affected entity identifiers (when `applied_count > 0`).
    pub affected_ids: Vec<String>,
    /// Resulting durable sync cursor after applying the batch.
    pub cursor: u64,
}

// ============================================================================
// EngineClient-compatible DTOs (matching `apps/web/src/lib/engine/client.ts`)
// ============================================================================

/// Entity record matching the frontend `EngineClient` `EntityRecord` contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityRecord {
    /// Entity kind discriminator (`"task"`, `"project"`, `"area"`, `"tag"`, ...).
    pub kind: String,
    /// Stringified entity ID.
    pub id: String,
    /// Serialized entity JSON payload.
    pub data: Value,
}

/// Entity deletion key matching the frontend `EntityKey` contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityKey {
    /// Entity kind discriminator.
    pub kind: String,
    /// Stringified entity ID.
    pub id: String,
}

/// Composite deletion key for personal plans matching `UserPlanKey`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPlanKey {
    /// Owning user ID.
    pub user_id: UserId,
    /// Target task ID.
    pub task_id: TaskId,
}

/// Ordering context record matching `OrderContextRecord`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderContextRecord {
    /// Stable string key for [`OrderContext`].
    pub context_key: String,
    /// Structured ordering context.
    pub context: OrderContext,
    /// Entries currently present in this ordering context.
    pub entries: Vec<OrderEntry>,
}

/// Record representing cascading heading-trash recovery links for a trashed heading.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeadingTrashLinkRecord {
    /// Trashed heading identifier.
    pub heading_id: HeadingId,
    /// Child task identifiers cascaded into Trash alongside the heading.
    pub task_ids: Vec<TaskId>,
}

/// Entity, plan, and order deltas produced by a local mutation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EntityDeltas {
    /// Entities inserted or updated.
    pub upserted_entities: Vec<EntityRecord>,
    /// Entities deleted.
    pub deleted_entities: Vec<EntityKey>,
    /// Personal plans inserted or updated.
    pub upserted_user_plans: Vec<UserTaskPlan>,
    /// Personal plans deleted.
    pub deleted_user_plans: Vec<UserPlanKey>,
    /// Ordering context records updated.
    pub upserted_orders: Vec<OrderContextRecord>,
    /// Ordering context keys cleared.
    pub deleted_order_keys: Vec<String>,
    /// Cascading heading-trash recovery links inserted or updated.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub upserted_heading_trash_links: Vec<HeadingTrashLinkRecord>,
    /// Heading identifiers whose cascading trash recovery links were cleared.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deleted_heading_trash_link_ids: Vec<HeadingId>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct EngineSnapshotPayload {
    tasks: Vec<Task>,
    user_task_plans: Vec<UserTaskPlan>,
    projects: Vec<Project>,
    areas: Vec<Area>,
    headings: Vec<Heading>,
    checklist_items: Vec<ChecklistItem>,
    tags: Vec<Tag>,
    reminders: Vec<Reminder>,
    repeat_templates: Vec<RepeatTemplate>,
    order_entries: Vec<OrderEntry>,
    external_refs: Vec<ExternalRef>,
    share_grants: Vec<ShareGrant>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    heading_trash_links: BTreeMap<HeadingId, Vec<TaskId>>,
}

impl EngineSnapshotPayload {
    fn from_workspace(workspace: &WorkspaceState) -> Self {
        let snapshot = workspace.to_snapshot();
        Self {
            tasks: snapshot.tasks,
            user_task_plans: snapshot.user_task_plans,
            projects: snapshot.projects,
            areas: snapshot.areas,
            headings: snapshot.headings,
            checklist_items: snapshot.checklist_items,
            tags: snapshot.tags,
            reminders: snapshot.reminders,
            repeat_templates: snapshot.repeat_templates,
            order_entries: snapshot.order_entries,
            external_refs: snapshot.external_refs,
            share_grants: snapshot.share_grants,
            heading_trash_links: workspace
                .heading_trash_links
                .iter()
                .filter(|(_, ids)| !ids.is_empty())
                .map(|(&hid, ids)| (hid, ids.clone()))
                .collect(),
        }
    }

    fn into_snapshot_and_links(self) -> (Snapshot, BTreeMap<HeadingId, Vec<TaskId>>) {
        (
            Snapshot {
                tasks: self.tasks,
                user_task_plans: self.user_task_plans,
                projects: self.projects,
                areas: self.areas,
                headings: self.headings,
                checklist_items: self.checklist_items,
                tags: self.tags,
                reminders: self.reminders,
                repeat_templates: self.repeat_templates,
                order_entries: self.order_entries,
                external_refs: self.external_refs,
                share_grants: self.share_grants,
            },
            self.heading_trash_links
                .into_iter()
                .filter(|(_, ids)| !ids.is_empty())
                .collect(),
        )
    }
}

/// Structured result returned after a successful local mutation (`EngineClient.dispatch`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DispatchResult {
    /// Appended local op-log entry.
    pub op: OpLogEntry,
    /// Stringified identifiers of entities touched by this mutation.
    pub affected_ids: Vec<String>,
    /// Serialized post-mutation workspace [`Snapshot`].
    pub snapshot_json: String,
    /// Targeted entity deltas applied in SQLite.
    pub entity_deltas: EntityDeltas,
}

/// Smart-list view discriminator matching `EngineClient` `ViewKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientViewKind {
    /// Unprocessed Inbox capture list.
    Inbox,
    /// Personal Today list.
    Today,
    /// Future scheduled tasks.
    Upcoming,
    /// Active processed tasks.
    Anytime,
    /// Deferred Someday tasks.
    Someday,
    /// Logged completed/canceled tasks.
    Logbook,
    /// Soft-deleted recoverable Trash tasks.
    Trash,
    /// All non-trashed items.
    All,
}

/// Query payload matching `EngineClient` `ViewQuery`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientViewQuery {
    /// Target view kind.
    pub view: ClientViewKind,
    /// Optional local calendar date (`YYYY-MM-DD`).
    #[serde(default)]
    pub today: Option<CalendarDate>,
    /// Optional user ID for Personal Today Overlay lookup.
    #[serde(default)]
    pub user_id: Option<UserId>,
}

/// Summary badge counts across all smart lists matching `ViewCounts`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewCounts {
    /// Active Inbox count.
    pub inbox: usize,
    /// Active Today count.
    pub today: usize,
    /// Active Upcoming count.
    pub upcoming: usize,
    /// Active Anytime count.
    pub anytime: usize,
    /// Active Someday count.
    pub someday: usize,
    /// Logged task count.
    pub logbook: usize,
    /// Trashed task count.
    pub trash: usize,
}

/// Projected view returned by `EngineClient.queryView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewSnapshot {
    /// Queried view kind.
    pub view: ClientViewKind,
    /// Matching tasks in display order.
    pub tasks: Vec<Task>,
    /// Personal plans for the returned tasks.
    pub user_task_plans: Vec<UserTaskPlan>,
    /// Matching projects.
    pub projects: Vec<Project>,
    /// Workspace areas.
    pub areas: Vec<Area>,
    /// Smart-list badge counts.
    pub counts: ViewCounts,
}

/// Entity counts returned by `EngineClient.importJson`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportSummary {
    /// Imported tasks.
    pub tasks: usize,
    /// Imported personal plans.
    pub user_task_plans: usize,
    /// Imported projects.
    pub projects: usize,
    /// Imported areas.
    pub areas: usize,
    /// Imported headings.
    pub headings: usize,
    /// Imported checklist items.
    pub checklist_items: usize,
    /// Imported tags.
    pub tags: usize,
    /// Imported reminders.
    pub reminders: usize,
    /// Imported repeat templates.
    pub repeat_templates: usize,
    /// Imported order entries.
    pub order_entries: usize,
    /// Imported external refs.
    pub external_refs: usize,
    /// Imported share grants.
    pub share_grants: usize,
}

impl ImportSummary {
    /// Computes entity counts from a [`Snapshot`].
    #[must_use]
    pub fn from_snapshot(snapshot: &Snapshot) -> Self {
        Self {
            tasks: snapshot.tasks.len(),
            user_task_plans: snapshot.user_task_plans.len(),
            projects: snapshot.projects.len(),
            areas: snapshot.areas.len(),
            headings: snapshot.headings.len(),
            checklist_items: snapshot.checklist_items.len(),
            tags: snapshot.tags.len(),
            reminders: snapshot.reminders.len(),
            repeat_templates: snapshot.repeat_templates.len(),
            order_entries: snapshot.order_entries.len(),
            external_refs: snapshot.external_refs.len(),
            share_grants: snapshot.share_grants.len(),
        }
    }
}

/// Structured output returned by `EngineClient.parseQuickEntry`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickEntryParsed {
    /// Clean task title with absorbed shorthand tokens stripped.
    pub title: String,
    /// Deduplicated extracted tag names without leading `#`.
    pub tags: Vec<String>,
    /// Extracted hard calendar deadline, if any.
    pub deadline: Option<CalendarDate>,
    /// Extracted effort estimate in minutes, if any.
    pub effort_minutes: Option<u16>,
    /// Extracted planning bucket, if any.
    pub planning: Option<PlanningBucket>,
    /// Whether "This Evening" intent was requested.
    pub evening_intent: bool,
}

struct SqliteInner {
    conn: Connection,
    sync_state: SyncState,
    cache_dirty: bool,
}

impl SqliteInner {
    fn ensure_hydrated(&mut self) -> Result<(), DomainError> {
        if !self.cache_dirty {
            return Ok(());
        }
        self.sync_state = hydrate_sync_state(&self.conn)?;
        self.cache_dirty = false;
        Ok(())
    }
}

/// Local SQLite WAL storage adapter implementing [`StoragePort`] and driving native
/// `opending-core` reducer, query, parser, and sync operations.
#[derive(Clone)]
pub struct SqliteStorage {
    inner: Arc<AsyncMutex<SqliteInner>>,
    db_path: Option<PathBuf>,
}

impl fmt::Debug for SqliteStorage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SqliteStorage")
            .field("db_path", &self.db_path)
            .finish_non_exhaustive()
    }
}

impl SqliteStorage {
    /// Opens the default platform SQLite database file, creating parent directories if needed.
    pub fn open_default() -> Result<Self, DomainError> {
        Self::open(default_db_path())
    }

    /// Opens (or creates) a file-backed SQLite database at `path` with WAL mode enabled
    /// and migrates it to the current storage schema.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, DomainError> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|err| {
                DomainError::Storage(format!(
                    "failed to create database directory {}: {err}",
                    parent.display()
                ))
            })?;
        }
        let conn = Connection::open(&path).map_err(map_sql_err)?;
        configure_and_migrate(&conn)?;
        let sync_state = hydrate_sync_state(&conn)?;
        Ok(Self {
            inner: Arc::new(AsyncMutex::new(SqliteInner {
                conn,
                sync_state,
                cache_dirty: false,
            })),
            db_path: Some(path),
        })
    }

    /// Opens an isolated in-memory SQLite database for tests.
    pub fn open_in_memory() -> Result<Self, DomainError> {
        let conn = Connection::open_in_memory().map_err(map_sql_err)?;
        configure_and_migrate(&conn)?;
        let sync_state = hydrate_sync_state(&conn)?;
        Ok(Self {
            inner: Arc::new(AsyncMutex::new(SqliteInner {
                conn,
                sync_state,
                cache_dirty: false,
            })),
            db_path: None,
        })
    }

    /// Returns the file path of this database, or `None` for in-memory databases.
    #[must_use]
    pub fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    /// Queries the active SQLite `journal_mode` pragma (for example `"wal"`).
    pub async fn journal_mode(&self) -> Result<String, DomainError> {
        let guard = self.inner.lock().await;
        guard
            .conn
            .query_row("PRAGMA journal_mode;", [], |row| row.get::<_, String>(0))
            .map_err(map_sql_err)
    }

    /// Queries whether SQLite `foreign_keys` enforcement is active.
    pub async fn foreign_keys_enabled(&self) -> Result<bool, DomainError> {
        let guard = self.inner.lock().await;
        let enabled: i64 = guard
            .conn
            .query_row("PRAGMA foreign_keys;", [], |row| row.get(0))
            .map_err(map_sql_err)?;
        Ok(enabled != 0)
    }

    /// Queries the active SQLite `busy_timeout` pragma in milliseconds.
    pub async fn busy_timeout_ms(&self) -> Result<i64, DomainError> {
        let guard = self.inner.lock().await;
        guard
            .conn
            .query_row("PRAGMA busy_timeout;", [], |row| row.get(0))
            .map_err(map_sql_err)
    }

    /// Queries the stored schema version from the `meta` table.
    pub async fn schema_version(&self) -> Result<Option<String>, DomainError> {
        let guard = self.inner.lock().await;
        guard
            .conn
            .query_row(
                "SELECT value FROM meta WHERE key = 'schema_version'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(map_sql_err)
    }

    /// Loads durable sync metadata (`cursor`, `device_id`, `user_id`, `server_url`, etc.).
    pub async fn get_sync_meta(&self) -> Result<SyncMeta, DomainError> {
        let guard = self.inner.lock().await;
        read_sync_meta(&guard.conn)
    }

    /// Ensures a persisted local `user_id` exists in `sync_meta` (optionally updating it to `override_user_id`).
    pub async fn ensure_user_id(
        &self,
        override_user_id: Option<UserId>,
    ) -> Result<UserId, DomainError> {
        let guard = self.inner.lock().await;
        let current = read_sync_meta(&guard.conn)?.user_id;
        let resolved = override_user_id.or(current).unwrap_or_default();
        if current != Some(resolved) {
            run_sqlite_tx(&guard.conn, |conn| {
                // Initializing a device-local identity is not an account switch.
                if current.is_some() || override_user_id.is_some() {
                    delete_sync_meta(conn, META_TAG_SYNC)?;
                }
                upsert_sync_meta(conn, META_USER_ID, &resolved.to_string())
            })?;
        }
        Ok(resolved)
    }

    /// Persists or clears the configured remote server URL in `sync_meta`.
    pub async fn set_server_url(&self, server_url: Option<&str>) -> Result<(), DomainError> {
        let guard = self.inner.lock().await;
        let server_url = server_url.map(str::trim).filter(|s| !s.is_empty());
        if read_sync_meta(&guard.conn)?.server_url.as_deref() == server_url {
            return Ok(());
        }
        run_sqlite_tx(&guard.conn, |conn| {
            delete_sync_meta(conn, META_TAG_SYNC)?;
            match server_url {
                Some(url) => upsert_sync_meta(conn, META_SERVER_URL, url),
                None => delete_sync_meta(conn, META_SERVER_URL),
            }
        })
    }

    pub(crate) async fn reset_tag_sync_negotiation(&self) -> Result<(), DomainError> {
        let guard = self.inner.lock().await;
        delete_sync_meta(&guard.conn, META_TAG_SYNC)
    }

    pub(crate) async fn record_legacy_tag_sync_check(
        &self,
        remote: &SyncMeta,
        checked_at: Timestamp,
    ) -> Result<(), DomainError> {
        let guard = self.inner.lock().await;
        require_current_remote(&guard.conn, remote)?;
        write_tag_sync_check(&guard.conn, None, checked_at)
    }

    /// Updates the durable sync cursor and optional `last_synced_at` timestamp.
    pub async fn set_sync_cursor(
        &self,
        cursor: u64,
        synced_at: Option<Timestamp>,
    ) -> Result<(), DomainError> {
        let mut guard = self.inner.lock().await;
        upsert_sync_meta(&guard.conn, META_CURSOR, &cursor.to_string())?;
        if let Some(ts) = synced_at {
            upsert_sync_meta(
                &guard.conn,
                META_LAST_SYNCED_AT,
                &ts.as_millis().to_string(),
            )?;
        }
        guard.sync_state.server_cursor = cursor;
        Ok(())
    }

    /// Lists up to `limit` pending operations from `op_outbox` ordered by `client_seq ASC`.
    pub async fn list_pending_outbox(&self, limit: usize) -> Result<Vec<OutboxEntry>, DomainError> {
        let guard = self.inner.lock().await;
        query_outbox_by_status(&guard.conn, OutboxStatus::Pending, Some(limit), true)
    }

    pub(crate) async fn list_pushable_outbox(
        &self,
        limit: usize,
        tag_sync_owner: Option<UserId>,
    ) -> Result<Vec<OutboxEntry>, DomainError> {
        let guard = self.inner.lock().await;
        let confirmed = read_sync_meta(&guard.conn)?
            .tag_sync
            .and_then(|check| check.owner_id);
        let allow_delete = tag_sync_owner.is_some() && tag_sync_owner == confirmed;
        query_outbox_by_status(
            &guard.conn,
            OutboxStatus::Pending,
            Some(limit),
            allow_delete,
        )
    }

    pub(crate) async fn has_pending_tag_delete(&self) -> Result<bool, DomainError> {
        let guard = self.inner.lock().await;
        guard
            .conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM op_outbox WHERE status = 'pending'
                AND json_extract(envelope_json, '$.action.type') = 'delete_tag')",
                [],
                |row| row.get(0),
            )
            .map_err(map_sql_err)
    }

    /// Lists all permanently rejected operations recorded in `op_outbox`.
    pub async fn list_rejected_outbox(&self) -> Result<Vec<OutboxEntry>, DomainError> {
        let guard = self.inner.lock().await;
        query_outbox_by_status(&guard.conn, OutboxStatus::Rejected, None, true)
    }

    /// Counts pending operations waiting in `op_outbox`.
    pub async fn count_pending_outbox(&self) -> Result<usize, DomainError> {
        let guard = self.inner.lock().await;
        let count: i64 = guard
            .conn
            .query_row(
                "SELECT COUNT(*) FROM op_outbox WHERE status = 'pending'",
                [],
                |row| row.get(0),
            )
            .map_err(map_sql_err)?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Removes acknowledged (`applied`/`duplicate`) ops from `op_outbox` (and marks them synced in
    /// `op_log`) while recording any rejected ops with their error details.
    pub async fn ack_outbox_ops(
        &self,
        acked_op_ids: &[OpId],
        rejected: &[(OpId, RejectedOpError)],
    ) -> Result<(), DomainError> {
        if acked_op_ids.is_empty() && rejected.is_empty() {
            return Ok(());
        }
        let guard = self.inner.lock().await;
        run_sqlite_tx(&guard.conn, |conn| {
            mark_oplog_entries_synced(conn, acked_op_ids)?;
            let mut del_stmt = conn
                .prepare("DELETE FROM op_outbox WHERE op_id = ?1")
                .map_err(map_sql_err)?;
            for op_id in acked_op_ids {
                del_stmt
                    .execute(params![op_id.to_string()])
                    .map_err(map_sql_err)?;
            }

            let mut rej_stmt = conn
                .prepare(
                    "UPDATE op_outbox SET status = 'rejected', error_json = ?2 WHERE op_id = ?1
                     RETURNING json_extract(envelope_json, '$.action.type')",
                )
                .map_err(map_sql_err)?;
            for (op_id, err_info) in rejected {
                let err_json = serde_json::to_string(err_info)?;
                let kind: Option<String> = rej_stmt
                    .query_row(params![op_id.to_string(), err_json], |row| row.get(0))
                    .optional()
                    .map_err(map_sql_err)?;
                if kind.as_deref() == Some("delete_tag") {
                    // Refresh from a snapshot even after a crash between ack and recovery.
                    delete_sync_meta(conn, META_TAG_SYNC)?;
                }
            }
            Ok(())
        })
    }

    /// Loads all persisted per-field LWW clocks from the `field_clocks` table.
    pub async fn load_field_clocks(
        &self,
    ) -> Result<BTreeMap<(EntityKind, Uuid, FieldKey), FieldStamp>, DomainError> {
        let guard = self.inner.lock().await;
        load_field_clocks_from_conn(&guard.conn)
    }

    /// Validates, reduces, and durably commits a local [`DomainAction`] to SQLite WAL
    /// (entities + `field_clocks` + `tombstones` + `op_log` + `op_outbox`) in a single atomic
    /// transaction without touching the network.
    pub async fn dispatch_local_action(
        &self,
        action: DomainAction,
        meta: ActionMetadata,
        ctx: ActionContext,
    ) -> Result<DispatchResult, DomainError> {
        let mut guard = self.inner.lock().await;
        guard.ensure_hydrated()?;
        let sync_meta = read_sync_meta(&guard.conn)?;

        if let DomainAction::DeleteTag { tag_id } = action {
            let server_user = sync_meta.tag_sync.and_then(|check| check.owner_id);
            if sync_meta.server_url.is_some() && server_user.is_none() {
                return Err(DomainError::InvalidTransition(
                    "delete_tag requires negotiated sync support".into(),
                ));
            }
            tag_metadata::require_private_delete(
                &guard.sync_state.workspace,
                tag_id,
                sync_meta.user_id,
                server_user,
            )?;
        }

        match &action {
            // Local delete uses the reducer's live-tag patch. Only remote deletes may
            // create a tombstone for a tag not yet seen by this replica.
            DomainAction::DeleteTag { tag_id }
                if !guard.sync_state.workspace.tags.contains_key(tag_id) =>
            {
                return Err(DomainError::NotFound {
                    entity: "tag",
                    id: tag_id.to_string(),
                });
            }
            // A late remote upsert can update a tombstoned tag's parent source,
            // but a local edit must not persist the reducer's attempted recreation.
            DomainAction::UpsertTag { tag_id, .. }
                if guard
                    .sync_state
                    .is_purged(EntityKind::Tag, tag_id.as_uuid()) =>
            {
                return Err(DomainError::InvalidTransition(
                    "tag has been deleted".into(),
                ));
            }
            DomainAction::ReorderItem {
                context: OrderContext::Tags,
                item_id,
                ..
            } if guard.sync_state.is_purged(EntityKind::Tag, *item_id) => {
                return Err(DomainError::InvalidTransition(
                    "tag has been deleted".into(),
                ));
            }
            _ => {}
        }

        if guard.sync_state.applied_ops.contains_key(&meta.op_id) {
            return Err(DomainError::InvalidTransition(format!(
                "duplicate op_id: {}",
                meta.op_id
            )));
        }

        let client_seq = sync_meta.next_client_seq.max(1);

        // 1. Validate & compute exact touched entity patch via the pure reducer.
        let effect =
            apply_action_with_context(&mut guard.sync_state.workspace, action.clone(), meta, ctx)?;
        apply_undo(&mut guard.sync_state.workspace, &effect.undo_patch)?;

        let envelope = OpEnvelope {
            protocol_version: PROTOCOL_VERSION,
            op_id: meta.op_id,
            actor_id: meta.actor_id,
            actor_type: meta.actor_type,
            timestamp_ms: meta.timestamp_ms,
            client_seq,
            action: action.clone(),
        };

        // 2. Apply via `opending_core::sync::apply_remote_op` so per-field LWW clocks
        //    (including `CreatedMeta` and field-scoped updates), tombstones, and 3-way
        //    `NoteMergeState` revisions stay 100% identical to `opending_core::sync::merge`.
        let prev_server_cursor = guard.sync_state.server_cursor;
        let sync_ctx = SyncApplyContext {
            capabilities: ctx.capabilities,
            today: ctx.today,
            forbid_hard_delete: false,
            now_ms: None,
        };
        let apply_res = apply_remote_op(&mut guard.sync_state, &envelope, sync_ctx);
        guard.sync_state.server_cursor = prev_server_cursor;

        match apply_res.status {
            PushOpStatus::Applied => {}
            PushOpStatus::Duplicate => {
                return Err(DomainError::InvalidTransition(format!(
                    "duplicate op_id: {}",
                    meta.op_id
                )));
            }
            PushOpStatus::Rejected => {
                let reason = apply_res.error.map_or_else(
                    || "action rejected by sync engine".to_string(),
                    |e| e.message,
                );
                return Err(DomainError::InvalidTransition(reason));
            }
        }

        let entry = OpLogEntry {
            meta,
            action,
            synced: false,
        };

        let (deltas, affected_ids, sql_mutations, touched_clocks, touched_tombstones) =
            collect_deltas_and_clocks(&guard.sync_state, &effect.op_patch.mutations, meta.op_id)?;

        let envelope_json = serde_json::to_string(&envelope)?;
        let oplog_json = serde_json::to_string(&entry)?;
        let op_id_str = meta.op_id.to_string();
        let created_at_ms = meta.timestamp_ms.as_millis();
        let next_seq = client_seq.saturating_add(1);

        let tx_result = run_sqlite_tx(&guard.conn, |conn| {
            for mutation in &sql_mutations {
                apply_state_mutation_sql(conn, mutation)?;
            }
            if let DomainAction::DeleteTag { tag_id } = entry.action {
                replace_deleted_tag_clocks_sql(conn, tag_id, &guard.sync_state.field_clocks)?;
            } else {
                for ((kind, entity_id, field_key), field_stamp) in &touched_clocks {
                    upsert_field_clock(conn, *kind, *entity_id, *field_key, *field_stamp)?;
                }
            }
            if matches!(
                entry.action,
                DomainAction::DeleteTag { .. } | DomainAction::UpsertTag { .. }
            ) {
                replace_tag_parent_sources_sql(conn, &tag_parent_sources(&guard.sync_state)?)?;
            }
            for ((kind, entity_id), tombstone) in &touched_tombstones {
                match tombstone {
                    Some(rec) => upsert_tombstone(conn, *kind, *entity_id, rec)?,
                    None => delete_tombstone(conn, *kind, *entity_id)?,
                }
            }
            conn.execute(
                "INSERT INTO op_log (op_id, payload, synced) VALUES (?1, ?2, 0)",
                params![&op_id_str, &oplog_json],
            )
            .map_err(map_sql_err)?;
            conn.execute(
                "INSERT INTO op_outbox (op_id, client_seq, envelope_json, status, created_at)
                 VALUES (?1, ?2, ?3, 'pending', ?4)",
                params![
                    &op_id_str,
                    i64::try_from(client_seq).unwrap_or(i64::MAX),
                    &envelope_json,
                    created_at_ms,
                ],
            )
            .map_err(map_sql_err)?;
            upsert_sync_meta(conn, META_NEXT_CLIENT_SEQ, &next_seq.to_string())?;
            Ok(())
        });

        if let Err(err) = tx_result {
            // Re-hydrate in-memory state from SQLite on the next operation so RAM never diverges.
            guard.cache_dirty = true;
            return Err(err);
        }

        let snapshot_json = serde_json::to_string(&EngineSnapshotPayload::from_workspace(
            &guard.sync_state.workspace,
        ))?;

        Ok(DispatchResult {
            op: entry,
            affected_ids,
            snapshot_json,
            entity_deltas: deltas,
        })
    }

    /// Applies incoming remote [`ServerOpRecord`]s deterministically via
    /// [`opending_core::sync::apply_remote_op`] and persists the merged workspace,
    /// `field_clocks`, `tombstones`, and sync `cursor` atomically to SQLite.
    pub async fn apply_remote_records(
        &self,
        records: &[ServerOpRecord],
        new_cursor: Option<u64>,
    ) -> Result<RemoteApplySummary, DomainError> {
        // v1 pull and live must use a snapshot barrier, not a raw tag deletion.
        if records
            .iter()
            .any(|record| matches!(record.envelope.action, DomainAction::DeleteTag { .. }))
        {
            return Err(DomainError::InvalidTransition(
                "raw delete_tag received in a sync delta".into(),
            ));
        }
        self.merge_remote_records(records, new_cursor).await
    }

    // A future negotiated transport can call this without the legacy action gate.
    async fn merge_remote_records(
        &self,
        records: &[ServerOpRecord],
        new_cursor: Option<u64>,
    ) -> Result<RemoteApplySummary, DomainError> {
        let mut guard = self.inner.lock().await;
        guard.ensure_hydrated()?;

        let mut next_state = guard.sync_state.clone();
        let mut applied_count = 0usize;
        let mut duplicate_count = 0usize;
        let mut rejected_count = 0usize;
        let mut affected_set: Vec<String> = Vec::new();
        let mut seen_affected: HashSet<String> = HashSet::new();
        let mut echoed_op_ids: Vec<OpId> = Vec::new();
        let mut max_seq = read_sync_meta(&guard.conn)?.cursor;

        if let Some(c) = new_cursor {
            max_seq = max_seq.max(c);
        }

        let ctx = SyncApplyContext::default();
        for record in records {
            max_seq = max_seq.max(record.server_seq);
            let res = apply_remote_op(&mut next_state, &record.envelope, ctx);
            match res.status {
                PushOpStatus::Applied => {
                    applied_count += 1;
                    echoed_op_ids.push(record.envelope.op_id);
                    for id in action_target_ids(&record.envelope.action) {
                        if seen_affected.insert(id.clone()) {
                            affected_set.push(id);
                        }
                    }
                }
                PushOpStatus::Duplicate => {
                    duplicate_count += 1;
                    echoed_op_ids.push(record.envelope.op_id);
                }
                PushOpStatus::Rejected => {
                    rejected_count += 1;
                }
            }
        }

        next_state.server_cursor = max_seq;
        let synced_at = now_timestamp();

        let tx_result = run_sqlite_tx(&guard.conn, |conn| {
            if applied_count > 0 {
                write_sync_snapshot_sql(conn, &next_state)?;
            }
            if !echoed_op_ids.is_empty() {
                mark_oplog_entries_synced(conn, &echoed_op_ids)?;
                let mut del_stmt = conn
                    .prepare("DELETE FROM op_outbox WHERE op_id = ?1")
                    .map_err(map_sql_err)?;
                for op_id in &echoed_op_ids {
                    del_stmt
                        .execute(params![op_id.to_string()])
                        .map_err(map_sql_err)?;
                }
            }
            upsert_sync_meta(conn, META_CURSOR, &max_seq.to_string())?;
            upsert_sync_meta(
                conn,
                META_LAST_SYNCED_AT,
                &synced_at.as_millis().to_string(),
            )?;
            Ok(())
        });

        if let Err(err) = tx_result {
            guard.cache_dirty = true;
            return Err(err);
        }

        guard.sync_state = next_state;

        Ok(RemoteApplySummary {
            applied_count,
            duplicate_count,
            rejected_count,
            affected_ids: affected_set,
            cursor: max_seq,
        })
    }

    /// Replaces local workspace state with a server snapshot (e.g. after `410 Gone` compaction),
    /// replaying all pending unpushed `op_outbox` operations on top so offline edits are preserved.
    ///
    /// Returns the number of preserved pending outbox entries.
    pub async fn replace_snapshot_preserving_outbox(
        &self,
        snapshot: Snapshot,
        new_cursor: u64,
        synced_at: Timestamp,
    ) -> Result<usize, DomainError> {
        self.replace_snapshot_with_trash_links_preserving_outbox(
            snapshot,
            BTreeMap::new(),
            new_cursor,
            synced_at,
        )
        .await
    }

    /// Replaces local workspace state with a server snapshot and optional cascading heading-trash
    /// recovery links, replaying all pending unpushed `op_outbox` operations on top.
    ///
    /// Returns the number of preserved pending outbox entries.
    pub async fn replace_snapshot_with_trash_links_preserving_outbox(
        &self,
        snapshot: Snapshot,
        heading_trash_links: BTreeMap<HeadingId, Vec<TaskId>>,
        new_cursor: u64,
        synced_at: Timestamp,
    ) -> Result<usize, DomainError> {
        let mut workspace = WorkspaceState::from_snapshot(snapshot);
        workspace.heading_trash_links = heading_trash_links
            .into_iter()
            .filter(|(_, ids)| !ids.is_empty())
            .collect();
        self.install_sync_snapshot_preserving_outbox(
            SyncState::from_workspace(workspace),
            new_cursor,
            synced_at,
            None,
        )
        .await
    }

    pub(crate) async fn replace_negotiated_snapshot(
        &self,
        snapshot: Snapshot,
        heading_trash_links: BTreeMap<HeadingId, Vec<TaskId>>,
        metadata: TagSyncMetadata,
        new_cursor: u64,
        synced_at: Timestamp,
        remote: &SyncMeta,
    ) -> Result<usize, DomainError> {
        let owner = metadata.owner_id;
        let mut workspace = WorkspaceState::from_snapshot(snapshot);
        workspace.heading_trash_links = heading_trash_links
            .into_iter()
            .filter(|(_, ids)| !ids.is_empty())
            .collect();
        let state =
            tag_metadata::restore_snapshot_tags(SyncState::from_workspace(workspace), metadata);
        self.install_sync_snapshot_preserving_outbox(
            state,
            new_cursor,
            synced_at,
            Some((remote, owner)),
        )
        .await
    }

    async fn install_sync_snapshot_preserving_outbox(
        &self,
        mut merged_state: SyncState,
        new_cursor: u64,
        synced_at: Timestamp,
        negotiation: Option<(&SyncMeta, UserId)>,
    ) -> Result<usize, DomainError> {
        let mut guard = self.inner.lock().await;
        guard.ensure_hydrated()?;
        let pending = query_outbox_by_status(&guard.conn, OutboxStatus::Pending, None, true)?;
        if let Some((remote, _)) = negotiation {
            require_current_remote(&guard.conn, remote)?;
        } else {
            require_metadata_free_replacement(&guard.conn)?;
            if pending
                .iter()
                .any(|entry| matches!(entry.envelope.action, DomainAction::DeleteTag { .. }))
            {
                return Err(DomainError::InvalidTransition(
                    "snapshot replacement requires tag deletion metadata".into(),
                ));
            }
        }
        let preserved_count = pending.len();

        merged_state.server_cursor = new_cursor;
        let ctx = SyncApplyContext::default();
        for entry in &pending {
            let result = apply_remote_op(&mut merged_state, &entry.envelope, ctx);
            if matches!(entry.envelope.action, DomainAction::DeleteTag { .. })
                && result.status == PushOpStatus::Rejected
            {
                return Err(DomainError::InvalidTransition(format!(
                    "could not replay pending tag deletion {}",
                    entry.envelope.op_id
                )));
            }
        }
        merged_state.server_cursor = new_cursor;
        for (&(kind, id), record) in &guard.sync_state.tombstones {
            if kind != EntityKind::Tag || !record.is_purged() || merged_state.is_purged(kind, id) {
                continue;
            }
            let rejected = if let Some(stamp) =
                guard
                    .sync_state
                    .field_clocks
                    .get(&(kind, id, FieldKey::Deleted))
            {
                guard.conn.query_row(
                    "SELECT EXISTS (SELECT 1 FROM op_outbox WHERE op_id = ?1 AND status = 'rejected')",
                    [stamp.op_id.to_string()],
                    |row| row.get(0),
                ).map_err(map_sql_err)?
            } else {
                false
            };
            if !rejected {
                return Err(DomainError::InvalidTransition(
                    "sync snapshot omits a known tag tombstone".into(),
                ));
            }
        }

        let tx_result = run_sqlite_tx(&guard.conn, |conn| {
            write_sync_snapshot_sql(conn, &merged_state)?;
            if let Some((_, owner)) = negotiation {
                write_tag_sync_check(conn, Some(owner), synced_at)?;
            }
            upsert_sync_meta(conn, META_CURSOR, &new_cursor.to_string())?;
            upsert_sync_meta(
                conn,
                META_LAST_SYNCED_AT,
                &synced_at.as_millis().to_string(),
            )?;
            Ok(())
        });

        if let Err(err) = tx_result {
            guard.cache_dirty = true;
            return Err(err);
        }

        guard.sync_state = merged_state;
        guard.cache_dirty = false;
        Ok(preserved_count)
    }

    /// Evaluates a frontend [`ClientViewQuery`] natively via [`opending_core::query::evaluate_view`]
    /// and [`opending_core::query::inspect_workspace`].
    pub async fn query_client_view(
        &self,
        query: &ClientViewQuery,
    ) -> Result<ViewSnapshot, DomainError> {
        let mut guard = self.inner.lock().await;
        guard.ensure_hydrated()?;

        let today = query.today.unwrap_or_else(current_utc_date);
        let user_id = match query.user_id {
            Some(uid) => uid,
            None => read_sync_meta(&guard.conn)?
                .user_id
                .unwrap_or_else(|| UserId::from_uuid(Uuid::nil())),
        };

        let workspace = &guard.sync_state.workspace;
        let summary = inspect_workspace(workspace, user_id, today, 0);
        let counts = ViewCounts {
            inbox: summary.inbox_count,
            today: summary.today_count,
            upcoming: summary.upcoming_count,
            anytime: summary.anytime_count,
            someday: summary.someday_task_count,
            logbook: summary.logbook_task_count,
            trash: summary.trash_task_count,
        };

        let tasks: Vec<Task> = match query.view {
            ClientViewKind::All => workspace
                .tasks
                .values()
                .filter(|t| !t.is_trashed())
                .cloned()
                .collect(),
            kind => {
                let core_kind = match kind {
                    ClientViewKind::Inbox => CoreViewKind::Inbox,
                    ClientViewKind::Today => CoreViewKind::Today,
                    ClientViewKind::Upcoming => CoreViewKind::Upcoming,
                    ClientViewKind::Anytime => CoreViewKind::Anytime,
                    ClientViewKind::Someday => CoreViewKind::Someday,
                    ClientViewKind::Logbook => CoreViewKind::Logbook,
                    ClientViewKind::Trash => CoreViewKind::Trash,
                    ClientViewKind::All => unreachable!(),
                };
                let result =
                    evaluate_view(workspace, user_id, CoreViewQuery::new(core_kind), today);
                let task_ids = extract_task_ids_from_view_result(&result);
                task_ids
                    .into_iter()
                    .filter_map(|id| workspace.tasks.get(&id).cloned())
                    .collect()
            }
        };

        let task_id_set: HashSet<TaskId> = tasks.iter().map(|t| t.id).collect();
        let user_task_plans: Vec<UserTaskPlan> = workspace
            .user_task_plans
            .values()
            .filter(|plan| {
                task_id_set.contains(&plan.task_id)
                    && query.user_id.is_none_or(|uid| plan.user_id == uid)
            })
            .cloned()
            .collect();

        let projects: Vec<Project> = workspace
            .projects
            .values()
            .filter(|project| match query.view {
                ClientViewKind::Trash => project.trashed_at.is_some(),
                ClientViewKind::Logbook => {
                    project.trashed_at.is_none() && project.logged_at.is_some()
                }
                _ => project.trashed_at.is_none() && project.logged_at.is_none(),
            })
            .cloned()
            .collect();

        let areas: Vec<Area> = workspace.areas.values().cloned().collect();

        Ok(ViewSnapshot {
            view: query.view,
            tasks,
            user_task_plans,
            projects,
            areas,
            counts,
        })
    }

    /// Evaluates a full [`opending_core::ViewQuery`] natively against the live workspace.
    pub async fn evaluate_core_view(
        &self,
        user_id: UserId,
        query: CoreViewQuery,
        local_today: CalendarDate,
    ) -> Result<CoreViewResult, DomainError> {
        let mut guard = self.inner.lock().await;
        guard.ensure_hydrated()?;
        Ok(evaluate_view(
            &guard.sync_state.workspace,
            user_id,
            query,
            local_today,
        ))
    }

    /// Exports the current workspace [`Snapshot`] (plus non-empty `heading_trash_links`) as JSON.
    pub async fn export_snapshot_json(&self) -> Result<String, DomainError> {
        let mut guard = self.inner.lock().await;
        guard.ensure_hydrated()?;
        Ok(serde_json::to_string(
            &EngineSnapshotPayload::from_workspace(&guard.sync_state.workspace),
        )?)
    }

    /// Validates and imports a full workspace [`Snapshot`] JSON payload atomically into SQLite.
    pub async fn import_snapshot_json(&self, payload: &str) -> Result<ImportSummary, DomainError> {
        let parsed: EngineSnapshotPayload = serde_json::from_str(payload)?;
        let (snapshot, heading_trash_links) = parsed.into_snapshot_and_links();
        let summary = ImportSummary::from_snapshot(&snapshot);
        let mut guard = self.inner.lock().await;
        let current_cursor = read_sync_meta(&guard.conn)?.cursor;
        let mut workspace = WorkspaceState::from_snapshot(snapshot);
        workspace.heading_trash_links = heading_trash_links;
        let new_state = SyncState::from_workspace(workspace).with_server_cursor(current_cursor);

        let tx_result = run_sqlite_tx(&guard.conn, |conn| {
            require_metadata_free_replacement(conn)?;
            write_sync_snapshot_sql(conn, &new_state)
        });

        if let Err(err) = tx_result {
            guard.cache_dirty = true;
            return Err(err);
        }

        guard.sync_state = new_state;
        guard.cache_dirty = false;
        Ok(summary)
    }

    /// Parses natural-language Quick Entry text natively using [`opending_core::parser`].
    pub async fn parse_quick_entry(
        &self,
        input: &str,
        today: CalendarDate,
    ) -> Result<QuickEntryParsed, DomainError> {
        let mut guard = self.inner.lock().await;
        guard.ensure_hydrated()?;
        let known_projects: Vec<ProjectRef> = guard
            .sync_state
            .workspace
            .projects
            .values()
            .filter(|p| p.trashed_at.is_none() && p.logged_at.is_none())
            .map(|p| ProjectRef {
                id: p.id,
                title: p.title.clone(),
            })
            .collect();

        let parsed = finalize_capture_tokens(input, today, &known_projects);
        Ok(QuickEntryParsed {
            title: parsed.clean_title,
            tags: parsed.tags,
            deadline: parsed.deadline,
            effort_minutes: parsed.effort_minutes,
            planning: parsed.when.as_ref().map(|w| w.planning),
            evening_intent: parsed.when.as_ref().is_some_and(|w| w.evening_intent),
        })
    }
}

/// Active SQLite transaction handle returned by [`SqliteStorage::begin`].
///
/// Dropping an uncommitted transaction automatically issues `ROLLBACK`.
pub struct SqliteTransaction<'a> {
    inner: StdMutex<Option<OwnedMutexGuard<SqliteInner>>>,
    _marker: PhantomData<&'a SqliteStorage>,
}

impl fmt::Debug for SqliteTransaction<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let active = self
            .inner
            .lock()
            .map(|guard| guard.is_some())
            .unwrap_or(false);
        f.debug_struct("SqliteTransaction")
            .field("active", &active)
            .finish()
    }
}

impl Drop for SqliteTransaction<'_> {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.inner.lock()
            && let Some(guard) = slot.take()
        {
            let _ = guard.conn.execute_batch("ROLLBACK;");
        }
    }
}

impl SqliteTransaction<'_> {
    fn with_conn<F, R>(&self, f: F) -> Result<R, DomainError>
    where
        F: FnOnce(&Connection) -> Result<R, DomainError>,
    {
        let guard = self
            .inner
            .lock()
            .map_err(|err| DomainError::Storage(format!("transaction lock poisoned: {err}")))?;
        let inner = guard
            .as_deref()
            .ok_or_else(|| DomainError::Storage("transaction already finalized".to_string()))?;
        f(&inner.conn)
    }

    fn take_inner(self) -> Result<OwnedMutexGuard<SqliteInner>, DomainError> {
        let mut guard = self
            .inner
            .lock()
            .map_err(|err| DomainError::Storage(format!("transaction lock poisoned: {err}")))?;
        guard
            .take()
            .ok_or_else(|| DomainError::Storage("transaction already finalized".to_string()))
    }
}

#[async_trait::async_trait]
impl StoragePort for SqliteStorage {
    type Tx<'a>
        = SqliteTransaction<'a>
    where
        Self: 'a;

    async fn begin(&self) -> Result<Self::Tx<'_>, DomainError> {
        let guard = self.inner.clone().lock_owned().await;
        guard
            .conn
            .execute_batch("BEGIN IMMEDIATE;")
            .map_err(map_sql_err)?;
        Ok(SqliteTransaction {
            inner: StdMutex::new(Some(guard)),
            _marker: PhantomData,
        })
    }
}

#[async_trait::async_trait]
impl StorageTransaction for SqliteTransaction<'_> {
    async fn load_snapshot(&self) -> Result<Snapshot, DomainError> {
        self.with_conn(load_snapshot_from_conn)
    }

    async fn replace_snapshot(&mut self, snapshot: Snapshot) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            require_metadata_free_replacement(conn)?;
            write_full_snapshot_sql(conn, &snapshot)
        })
    }

    async fn get_task(&self, id: TaskId) -> Result<Option<Task>, DomainError> {
        self.with_conn(|conn| get_entity(conn, KIND_TASK, &id.to_string()))
    }

    async fn list_tasks(&self) -> Result<Vec<Task>, DomainError> {
        self.with_conn(|conn| list_entities(conn, KIND_TASK))
    }

    async fn upsert_task(&mut self, task: Task) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            upsert_entity(
                conn,
                KIND_TASK,
                &task.id.to_string(),
                "",
                &task,
                task.updated_at.as_millis(),
            )
        })
    }

    async fn delete_task(&mut self, id: TaskId) -> Result<(), DomainError> {
        self.with_conn(|conn| delete_entity(conn, KIND_TASK, &id.to_string()))
    }

    async fn get_user_task_plan(
        &self,
        user_id: UserId,
        task_id: TaskId,
    ) -> Result<Option<UserTaskPlan>, DomainError> {
        self.with_conn(|conn| {
            let payload: Option<String> = conn
                .query_row(
                    "SELECT payload FROM user_plans WHERE user_id = ?1 AND task_id = ?2",
                    params![user_id.to_string(), task_id.to_string()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(map_sql_err)?;
            payload
                .map(|raw| serde_json::from_str(&raw))
                .transpose()
                .map_err(Into::into)
        })
    }

    async fn list_user_task_plans(
        &self,
        user_id: UserId,
    ) -> Result<Vec<UserTaskPlan>, DomainError> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT payload FROM user_plans WHERE user_id = ?1 ORDER BY task_id ASC")
                .map_err(map_sql_err)?;
            collect_json_rows(&mut stmt, params![user_id.to_string()])
        })
    }

    async fn upsert_user_task_plan(&mut self, plan: UserTaskPlan) -> Result<(), DomainError> {
        self.with_conn(|conn| upsert_plan(conn, &plan))
    }

    async fn delete_user_task_plan(
        &mut self,
        user_id: UserId,
        task_id: TaskId,
    ) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            conn.execute(
                "DELETE FROM user_plans WHERE user_id = ?1 AND task_id = ?2",
                params![user_id.to_string(), task_id.to_string()],
            )
            .map_err(map_sql_err)?;
            Ok(())
        })
    }

    async fn get_project(&self, id: ProjectId) -> Result<Option<Project>, DomainError> {
        self.with_conn(|conn| get_entity(conn, KIND_PROJECT, &id.to_string()))
    }

    async fn list_projects(&self) -> Result<Vec<Project>, DomainError> {
        self.with_conn(|conn| list_entities(conn, KIND_PROJECT))
    }

    async fn upsert_project(&mut self, project: Project) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            upsert_entity(
                conn,
                KIND_PROJECT,
                &project.id.to_string(),
                "",
                &project,
                project.updated_at.as_millis(),
            )
        })
    }

    async fn delete_project(&mut self, id: ProjectId) -> Result<(), DomainError> {
        self.with_conn(|conn| delete_entity(conn, KIND_PROJECT, &id.to_string()))
    }

    async fn get_area(&self, id: AreaId) -> Result<Option<Area>, DomainError> {
        self.with_conn(|conn| get_entity(conn, KIND_AREA, &id.to_string()))
    }

    async fn list_areas(&self) -> Result<Vec<Area>, DomainError> {
        self.with_conn(|conn| list_entities(conn, KIND_AREA))
    }

    async fn upsert_area(&mut self, area: Area) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            upsert_entity(
                conn,
                KIND_AREA,
                &area.id.to_string(),
                "",
                &area,
                area.updated_at.as_millis(),
            )
        })
    }

    async fn delete_area(&mut self, id: AreaId) -> Result<(), DomainError> {
        self.with_conn(|conn| delete_entity(conn, KIND_AREA, &id.to_string()))
    }

    async fn get_heading(&self, id: HeadingId) -> Result<Option<Heading>, DomainError> {
        self.with_conn(|conn| get_entity(conn, KIND_HEADING, &id.to_string()))
    }

    async fn list_headings(&self, project_id: ProjectId) -> Result<Vec<Heading>, DomainError> {
        self.with_conn(|conn| list_entities_by_scope(conn, KIND_HEADING, &project_id.to_string()))
    }

    async fn upsert_heading(&mut self, heading: Heading) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            upsert_entity(
                conn,
                KIND_HEADING,
                &heading.id.to_string(),
                &heading.project_id.to_string(),
                &heading,
                heading.updated_at.as_millis(),
            )
        })
    }

    async fn delete_heading(&mut self, id: HeadingId) -> Result<(), DomainError> {
        self.with_conn(|conn| delete_entity(conn, KIND_HEADING, &id.to_string()))
    }

    async fn list_checklist_items(
        &self,
        task_id: TaskId,
    ) -> Result<Vec<ChecklistItem>, DomainError> {
        self.with_conn(|conn| {
            list_entities_by_scope(conn, KIND_CHECKLIST_ITEM, &task_id.to_string())
        })
    }

    async fn upsert_checklist_item(&mut self, item: ChecklistItem) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            upsert_entity(
                conn,
                KIND_CHECKLIST_ITEM,
                &item.id.to_string(),
                &item.task_id.to_string(),
                &item,
                item.updated_at.as_millis(),
            )
        })
    }

    async fn delete_checklist_item(&mut self, id: ChecklistItemId) -> Result<(), DomainError> {
        self.with_conn(|conn| delete_entity(conn, KIND_CHECKLIST_ITEM, &id.to_string()))
    }

    async fn get_tag(&self, id: TagId) -> Result<Option<Tag>, DomainError> {
        self.with_conn(|conn| get_entity(conn, KIND_TAG, &id.to_string()))
    }

    async fn list_tags(&self) -> Result<Vec<Tag>, DomainError> {
        self.with_conn(|conn| list_entities(conn, KIND_TAG))
    }

    async fn upsert_tag(&mut self, tag: Tag) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            upsert_entity(
                conn,
                KIND_TAG,
                &tag.id.to_string(),
                "",
                &tag,
                tag.updated_at.as_millis(),
            )
        })
    }

    async fn delete_tag(&mut self, id: TagId) -> Result<(), DomainError> {
        self.with_conn(|conn| delete_entity(conn, KIND_TAG, &id.to_string()))
    }

    async fn get_reminder(&self, id: ReminderId) -> Result<Option<Reminder>, DomainError> {
        self.with_conn(|conn| get_entity(conn, KIND_REMINDER, &id.to_string()))
    }

    async fn list_reminders(&self, task_id: TaskId) -> Result<Vec<Reminder>, DomainError> {
        self.with_conn(|conn| list_entities_by_scope(conn, KIND_REMINDER, &task_id.to_string()))
    }

    async fn upsert_reminder(&mut self, reminder: Reminder) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            upsert_entity(
                conn,
                KIND_REMINDER,
                &reminder.id.to_string(),
                &reminder.task_id.to_string(),
                &reminder,
                reminder.updated_at.as_millis(),
            )
        })
    }

    async fn delete_reminder(&mut self, id: ReminderId) -> Result<(), DomainError> {
        self.with_conn(|conn| delete_entity(conn, KIND_REMINDER, &id.to_string()))
    }

    async fn get_repeat_template(
        &self,
        id: RepeatTemplateId,
    ) -> Result<Option<RepeatTemplate>, DomainError> {
        self.with_conn(|conn| get_entity(conn, KIND_REPEAT_TEMPLATE, &id.to_string()))
    }

    async fn list_repeat_templates(&self) -> Result<Vec<RepeatTemplate>, DomainError> {
        self.with_conn(|conn| list_entities(conn, KIND_REPEAT_TEMPLATE))
    }

    async fn upsert_repeat_template(
        &mut self,
        template: RepeatTemplate,
    ) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            upsert_entity(
                conn,
                KIND_REPEAT_TEMPLATE,
                &template.id.to_string(),
                "",
                &template,
                template.updated_at.as_millis(),
            )
        })
    }

    async fn delete_repeat_template(&mut self, id: RepeatTemplateId) -> Result<(), DomainError> {
        self.with_conn(|conn| delete_entity(conn, KIND_REPEAT_TEMPLATE, &id.to_string()))
    }

    async fn list_order_entries(
        &self,
        context: OrderContext,
    ) -> Result<Vec<OrderEntry>, DomainError> {
        self.with_conn(|conn| {
            let context_key = serde_json::to_string(&context)?;
            let mut stmt = conn
                .prepare(
                    "SELECT payload FROM orders WHERE context = ?1 ORDER BY position ASC, item_id ASC",
                )
                .map_err(map_sql_err)?;
            collect_json_rows(&mut stmt, params![context_key])
        })
    }

    async fn upsert_order_entry(&mut self, entry: OrderEntry) -> Result<(), DomainError> {
        self.with_conn(|conn| upsert_order(conn, &entry))
    }

    async fn delete_order_entry(
        &mut self,
        context: OrderContext,
        item_id: Uuid,
    ) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            let context_key = serde_json::to_string(&context)?;
            conn.execute(
                "DELETE FROM orders WHERE context = ?1 AND item_id = ?2",
                params![context_key, item_id.to_string()],
            )
            .map_err(map_sql_err)?;
            Ok(())
        })
    }

    async fn list_external_refs(&self, task_id: TaskId) -> Result<Vec<ExternalRef>, DomainError> {
        self.with_conn(|conn| list_entities_by_scope(conn, KIND_EXTERNAL_REF, &task_id.to_string()))
    }

    async fn upsert_external_ref(&mut self, external_ref: ExternalRef) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            upsert_entity(
                conn,
                KIND_EXTERNAL_REF,
                &external_ref.id.to_string(),
                &external_ref.task_id.to_string(),
                &external_ref,
                external_ref.last_synced_at.map_or(0, |ts| ts.as_millis()),
            )
        })
    }

    async fn delete_external_ref(&mut self, id: ExternalRefId) -> Result<(), DomainError> {
        self.with_conn(|conn| delete_entity(conn, KIND_EXTERNAL_REF, &id.to_string()))
    }

    async fn list_share_grants(&self, scope: ShareScope) -> Result<Vec<ShareGrant>, DomainError> {
        self.with_conn(|conn| {
            let scope_key = serde_json::to_string(&scope)?;
            list_entities_by_scope(conn, KIND_SHARE_GRANT, &scope_key)
        })
    }

    async fn upsert_share_grant(&mut self, grant: ShareGrant) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            let scope_key = serde_json::to_string(&grant.scope)?;
            let id = share_grant_id(&scope_key, grant.user_id);
            upsert_entity(
                conn,
                KIND_SHARE_GRANT,
                &id,
                &scope_key,
                &grant,
                grant.updated_at.as_millis(),
            )
        })
    }

    async fn delete_share_grant(
        &mut self,
        scope: ShareScope,
        user_id: UserId,
    ) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            let scope_key = serde_json::to_string(&scope)?;
            let id = share_grant_id(&scope_key, user_id);
            delete_entity(conn, KIND_SHARE_GRANT, &id)
        })
    }

    async fn append_oplog_entry(&mut self, entry: OpLogEntry) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            let payload = serde_json::to_string(&entry)?;
            let synced = i64::from(entry.synced);
            conn.execute(
                "INSERT OR IGNORE INTO op_log (op_id, payload, synced) VALUES (?1, ?2, ?3)",
                params![entry.meta.op_id.to_string(), payload, synced],
            )
            .map_err(map_sql_err)?;
            Ok(())
        })
    }

    async fn list_unsynced_oplog(&self) -> Result<Vec<OpLogEntry>, DomainError> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT payload FROM op_log WHERE synced = 0 ORDER BY seq ASC")
                .map_err(map_sql_err)?;
            collect_json_rows(&mut stmt, [])
        })
    }

    async fn list_all_oplog(&self) -> Result<Vec<OpLogEntry>, DomainError> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT payload, synced FROM op_log ORDER BY seq ASC")
                .map_err(map_sql_err)?;
            let rows = stmt
                .query_map([], |row| {
                    let payload: String = row.get(0)?;
                    let synced: i64 = row.get(1)?;
                    Ok((payload, synced != 0))
                })
                .map_err(map_sql_err)?;
            let mut out = Vec::new();
            for row in rows {
                let (payload, synced) = row.map_err(map_sql_err)?;
                let mut entry: OpLogEntry = serde_json::from_str(&payload)?;
                entry.synced = synced;
                out.push(entry);
            }
            Ok(out)
        })
    }

    async fn mark_oplog_synced(&mut self, op_ids: &[OpId]) -> Result<(), DomainError> {
        self.with_conn(|conn| mark_oplog_entries_synced(conn, op_ids))
    }

    async fn commit(self) -> Result<(), DomainError> {
        let mut guard = self.take_inner()?;
        if let Err(err) = guard.conn.execute_batch("COMMIT;") {
            let _ = guard.conn.execute_batch("ROLLBACK;");
            return Err(map_sql_err(err));
        }
        guard.cache_dirty = true;
        Ok(())
    }

    async fn rollback(self) -> Result<(), DomainError> {
        let guard = self.take_inner()?;
        guard.conn.execute_batch("ROLLBACK;").map_err(map_sql_err)?;
        Ok(())
    }
}

// ============================================================================
// Migrations & SQLite Helpers
// ============================================================================

fn configure_and_migrate(conn: &Connection) -> Result<(), DomainError> {
    conn.execute_batch(INIT_PRAGMAS_AND_V1_SCHEMA)
        .map_err(map_sql_err)?;

    let current_version: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_sql_err)?;

    let migrations = [
        MIGRATION_V2_SCHEMA,
        MIGRATION_V3_SCHEMA,
        MIGRATION_V4_SCHEMA,
    ];
    let pending = match current_version.as_deref() {
        None | Some("1") => &migrations[..],
        Some("2") => &migrations[1..],
        Some("3") => &migrations[2..],
        Some(SCHEMA_VERSION) => &[],
        Some(other) => {
            return Err(DomainError::Storage(format!(
                "unsupported SQLite schema version: {other}"
            )));
        }
    };
    if !pending.is_empty() {
        run_sqlite_tx(conn, |tx_conn| {
            for migration in pending {
                tx_conn.execute_batch(migration).map_err(map_sql_err)?;
            }
            tx_conn
                .execute(
                    "INSERT INTO meta (key, value) VALUES ('schema_version', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![SCHEMA_VERSION],
                )
                .map_err(map_sql_err)?;
            Ok(())
        })?;
    }

    // Ensure baseline sync_meta keys exist.
    conn.execute(
        "INSERT OR IGNORE INTO sync_meta (key, value) VALUES (?1, '0')",
        params![META_CURSOR],
    )
    .map_err(map_sql_err)?;
    conn.execute(
        "INSERT OR IGNORE INTO sync_meta (key, value) VALUES (?1, ?2)",
        params![META_DEVICE_ID, Uuid::now_v7().to_string()],
    )
    .map_err(map_sql_err)?;
    conn.execute(
        "INSERT OR IGNORE INTO sync_meta (key, value) VALUES (?1, '1')",
        params![META_NEXT_CLIENT_SEQ],
    )
    .map_err(map_sql_err)?;

    Ok(())
}

fn run_sqlite_tx<F, R>(conn: &Connection, f: F) -> Result<R, DomainError>
where
    F: FnOnce(&Connection) -> Result<R, DomainError>,
{
    conn.execute_batch("BEGIN IMMEDIATE;")
        .map_err(map_sql_err)?;
    match f(conn) {
        Ok(val) => {
            if let Err(err) = conn.execute_batch("COMMIT;") {
                let _ = conn.execute_batch("ROLLBACK;");
                return Err(map_sql_err(err));
            }
            Ok(val)
        }
        Err(err) => {
            let _ = conn.execute_batch("ROLLBACK;");
            Err(err)
        }
    }
}

fn hydrate_sync_state(conn: &Connection) -> Result<SyncState, DomainError> {
    let snapshot = load_snapshot_from_conn(conn)?;
    let sync_meta = read_sync_meta(conn)?;
    let mut workspace = WorkspaceState::from_snapshot(snapshot);
    workspace.heading_trash_links = load_heading_trash_links_from_conn(conn)?;
    let sources = load_tag_parent_sources_from_conn(conn)?;
    let mut state =
        tag_metadata::hydrate_workspace(workspace, sources)?.with_server_cursor(sync_meta.cursor);

    let persisted_clocks = load_field_clocks_from_conn(conn)?;
    for (key, stamp) in persisted_clocks {
        state.hlc.observe_deterministic(stamp.hlc());
        state.field_clocks.insert(key, stamp);
    }

    let persisted_tombstones = load_tombstones_from_conn(conn)?;
    for (key, rec) in persisted_tombstones {
        state.tombstones.insert(key, rec);
    }

    // Seed applied_ops from local op_log so remote echoes are recognized idempotently across restarts.
    let mut stmt = conn
        .prepare("SELECT op_id FROM op_log")
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(map_sql_err)?;
    for row in rows {
        let raw = row.map_err(map_sql_err)?;
        if let Ok(op_id) = OpId::from_str(&raw) {
            state.applied_ops.entry(op_id).or_insert(0);
        }
    }

    Ok(state)
}

fn read_sync_meta(conn: &Connection) -> Result<SyncMeta, DomainError> {
    let mut stmt = conn
        .prepare("SELECT key, value FROM sync_meta")
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(map_sql_err)?;

    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for row in rows {
        let (k, v) = row.map_err(map_sql_err)?;
        map.insert(k, v);
    }

    let cursor = map
        .get(META_CURSOR)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let device_id = map
        .get(META_DEVICE_ID)
        .cloned()
        .unwrap_or_else(|| Uuid::now_v7().to_string());
    let user_id = map.get(META_USER_ID).and_then(|s| UserId::from_str(s).ok());
    let server_url = map.get(META_SERVER_URL).cloned();
    let next_client_seq = map
        .get(META_NEXT_CLIENT_SEQ)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(1);
    let last_synced_at = map
        .get(META_LAST_SYNCED_AT)
        .and_then(|s| s.parse::<i64>().ok())
        .map(Timestamp::from_millis);

    Ok(SyncMeta {
        cursor,
        device_id,
        user_id,
        server_url,
        next_client_seq,
        last_synced_at,
        tag_sync: map
            .get(META_TAG_SYNC)
            .map(|value| serde_json::from_str(value))
            .transpose()?,
    })
}

fn require_current_remote(conn: &Connection, remote: &SyncMeta) -> Result<(), DomainError> {
    let current = read_sync_meta(conn)?;
    if current.server_url != remote.server_url || current.user_id != remote.user_id {
        return Err(DomainError::InvalidTransition(
            "sync configuration changed during snapshot fetch".into(),
        ));
    }
    Ok(())
}

fn write_tag_sync_check(
    conn: &Connection,
    owner_id: Option<UserId>,
    checked_at: Timestamp,
) -> Result<(), DomainError> {
    upsert_sync_meta(
        conn,
        META_TAG_SYNC,
        &serde_json::to_string(&TagSyncNegotiation {
            owner_id,
            checked_at,
        })?,
    )
}

fn upsert_sync_meta(conn: &Connection, key: &str, value: &str) -> Result<(), DomainError> {
    conn.execute(
        "INSERT INTO sync_meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn delete_sync_meta(conn: &Connection, key: &str) -> Result<(), DomainError> {
    conn.execute("DELETE FROM sync_meta WHERE key = ?1", params![key])
        .map_err(map_sql_err)?;
    Ok(())
}

fn query_outbox_by_status(
    conn: &Connection,
    status: OutboxStatus,
    limit: Option<usize>,
    allow_tag_delete: bool,
) -> Result<Vec<OutboxEntry>, DomainError> {
    let mut stmt = conn.prepare(
        "SELECT op_id, client_seq, envelope_json, status, error_json, created_at
         FROM op_outbox WHERE status = ?1 AND (?2 OR json_extract(envelope_json, '$.action.type') <> 'delete_tag')
         ORDER BY client_seq ASC LIMIT ?3",
    ).map_err(map_sql_err)?;

    let row_mapper = |row: &rusqlite::Row<'_>| -> rusqlite::Result<(String, i64, String, String, Option<String>, i64)> {
        Ok((
            row.get(0)?,
            row.get(1)?,
            row.get(2)?,
            row.get(3)?,
            row.get(4)?,
            row.get(5)?,
        ))
    };

    let limit = limit.map_or(-1, |lim| i64::try_from(lim).unwrap_or(i64::MAX));
    let raw_rows: Vec<_> = stmt
        .query_map(
            params![status.as_str(), allow_tag_delete, limit],
            row_mapper,
        )
        .map_err(map_sql_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(map_sql_err)?;

    let mut out = Vec::with_capacity(raw_rows.len());
    for (op_id_str, client_seq, envelope_json, status_str, error_json, created_at) in raw_rows {
        let op_id = OpId::from_str(&op_id_str)
            .map_err(|err| DomainError::Storage(format!("invalid outbox op_id: {err}")))?;
        let envelope: OpEnvelope = serde_json::from_str(&envelope_json)?;
        let error: Option<RejectedOpError> = error_json
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?;
        out.push(OutboxEntry {
            op_id,
            client_seq: u64::try_from(client_seq).unwrap_or(0),
            envelope,
            status: OutboxStatus::from_db(&status_str),
            error,
            created_at: Timestamp::from_millis(created_at),
        });
    }
    Ok(out)
}

fn load_snapshot_from_conn(conn: &Connection) -> Result<Snapshot, DomainError> {
    let tasks = list_entities(conn, KIND_TASK)?;
    let projects = list_entities(conn, KIND_PROJECT)?;
    let areas = list_entities(conn, KIND_AREA)?;
    let headings = list_entities(conn, KIND_HEADING)?;
    let checklist_items = list_entities(conn, KIND_CHECKLIST_ITEM)?;
    let tags = list_entities(conn, KIND_TAG)?;
    let reminders = list_entities(conn, KIND_REMINDER)?;
    let repeat_templates = list_entities(conn, KIND_REPEAT_TEMPLATE)?;
    let external_refs = list_entities(conn, KIND_EXTERNAL_REF)?;
    let share_grants = list_entities(conn, KIND_SHARE_GRANT)?;

    let mut plan_stmt = conn
        .prepare("SELECT payload FROM user_plans ORDER BY user_id ASC, task_id ASC")
        .map_err(map_sql_err)?;
    let user_task_plans = collect_json_rows(&mut plan_stmt, [])?;

    let mut order_stmt = conn
        .prepare("SELECT payload FROM orders ORDER BY context ASC, position ASC, item_id ASC")
        .map_err(map_sql_err)?;
    let order_entries = collect_json_rows(&mut order_stmt, [])?;

    Ok(Snapshot {
        tasks,
        user_task_plans,
        projects,
        areas,
        headings,
        checklist_items,
        tags,
        reminders,
        repeat_templates,
        order_entries,
        external_refs,
        share_grants,
    })
}

fn write_full_snapshot_sql(conn: &Connection, snapshot: &Snapshot) -> Result<(), DomainError> {
    conn.execute_batch(
        "DELETE FROM entities; DELETE FROM user_plans; DELETE FROM orders; DELETE FROM heading_trash_links;",
    )
    .map_err(map_sql_err)?;

    for task in &snapshot.tasks {
        upsert_entity(
            conn,
            KIND_TASK,
            &task.id.to_string(),
            "",
            task,
            task.updated_at.as_millis(),
        )?;
    }
    for plan in &snapshot.user_task_plans {
        upsert_plan(conn, plan)?;
    }
    for project in &snapshot.projects {
        upsert_entity(
            conn,
            KIND_PROJECT,
            &project.id.to_string(),
            "",
            project,
            project.updated_at.as_millis(),
        )?;
    }
    for area in &snapshot.areas {
        upsert_entity(
            conn,
            KIND_AREA,
            &area.id.to_string(),
            "",
            area,
            area.updated_at.as_millis(),
        )?;
    }
    for heading in &snapshot.headings {
        upsert_entity(
            conn,
            KIND_HEADING,
            &heading.id.to_string(),
            &heading.project_id.to_string(),
            heading,
            heading.updated_at.as_millis(),
        )?;
    }
    for item in &snapshot.checklist_items {
        upsert_entity(
            conn,
            KIND_CHECKLIST_ITEM,
            &item.id.to_string(),
            &item.task_id.to_string(),
            item,
            item.updated_at.as_millis(),
        )?;
    }
    for tag in &snapshot.tags {
        upsert_entity(
            conn,
            KIND_TAG,
            &tag.id.to_string(),
            "",
            tag,
            tag.updated_at.as_millis(),
        )?;
    }
    for reminder in &snapshot.reminders {
        upsert_entity(
            conn,
            KIND_REMINDER,
            &reminder.id.to_string(),
            &reminder.task_id.to_string(),
            reminder,
            reminder.updated_at.as_millis(),
        )?;
    }
    for template in &snapshot.repeat_templates {
        upsert_entity(
            conn,
            KIND_REPEAT_TEMPLATE,
            &template.id.to_string(),
            "",
            template,
            template.updated_at.as_millis(),
        )?;
    }
    for entry in &snapshot.order_entries {
        upsert_order(conn, entry)?;
    }
    for ext in &snapshot.external_refs {
        upsert_entity(
            conn,
            KIND_EXTERNAL_REF,
            &ext.id.to_string(),
            &ext.task_id.to_string(),
            ext,
            ext.last_synced_at.map_or(0, |ts| ts.as_millis()),
        )?;
    }
    for grant in &snapshot.share_grants {
        let scope_key = serde_json::to_string(&grant.scope)?;
        let id = share_grant_id(&scope_key, grant.user_id);
        upsert_entity(
            conn,
            KIND_SHARE_GRANT,
            &id,
            &scope_key,
            grant,
            grant.updated_at.as_millis(),
        )?;
    }
    Ok(())
}

fn apply_state_mutation_sql(
    conn: &Connection,
    mutation: &StateMutation,
) -> Result<(), DomainError> {
    match mutation {
        StateMutation::UpsertTask(task) => upsert_entity(
            conn,
            KIND_TASK,
            &task.id.to_string(),
            "",
            task,
            task.updated_at.as_millis(),
        ),
        StateMutation::DeleteTask(id) => delete_entity(conn, KIND_TASK, &id.to_string()),
        StateMutation::UpsertUserTaskPlan(plan) => upsert_plan(conn, plan),
        StateMutation::DeleteUserTaskPlan { user_id, task_id } => {
            conn.execute(
                "DELETE FROM user_plans WHERE user_id = ?1 AND task_id = ?2",
                params![user_id.to_string(), task_id.to_string()],
            )
            .map_err(map_sql_err)?;
            Ok(())
        }
        StateMutation::UpsertProject(project) => upsert_entity(
            conn,
            KIND_PROJECT,
            &project.id.to_string(),
            "",
            project,
            project.updated_at.as_millis(),
        ),
        StateMutation::DeleteProject(id) => delete_entity(conn, KIND_PROJECT, &id.to_string()),
        StateMutation::UpsertArea(area) => upsert_entity(
            conn,
            KIND_AREA,
            &area.id.to_string(),
            "",
            area,
            area.updated_at.as_millis(),
        ),
        StateMutation::DeleteArea(id) => delete_entity(conn, KIND_AREA, &id.to_string()),
        StateMutation::UpsertHeading(heading) => upsert_entity(
            conn,
            KIND_HEADING,
            &heading.id.to_string(),
            &heading.project_id.to_string(),
            heading,
            heading.updated_at.as_millis(),
        ),
        StateMutation::DeleteHeading(id) => delete_entity(conn, KIND_HEADING, &id.to_string()),
        StateMutation::UpsertChecklistItem(item) => upsert_entity(
            conn,
            KIND_CHECKLIST_ITEM,
            &item.id.to_string(),
            &item.task_id.to_string(),
            item,
            item.updated_at.as_millis(),
        ),
        StateMutation::DeleteChecklistItem(id) => {
            delete_entity(conn, KIND_CHECKLIST_ITEM, &id.to_string())
        }
        StateMutation::UpsertTag(tag) => upsert_entity(
            conn,
            KIND_TAG,
            &tag.id.to_string(),
            "",
            tag,
            tag.updated_at.as_millis(),
        ),
        StateMutation::DeleteTag(id) => delete_entity(conn, KIND_TAG, &id.to_string()),
        StateMutation::UpsertReminder(reminder) => upsert_entity(
            conn,
            KIND_REMINDER,
            &reminder.id.to_string(),
            &reminder.task_id.to_string(),
            reminder,
            reminder.updated_at.as_millis(),
        ),
        StateMutation::DeleteReminder(id) => delete_entity(conn, KIND_REMINDER, &id.to_string()),
        StateMutation::UpsertRepeatTemplate(template) => upsert_entity(
            conn,
            KIND_REPEAT_TEMPLATE,
            &template.id.to_string(),
            "",
            template,
            template.updated_at.as_millis(),
        ),
        StateMutation::DeleteRepeatTemplate(id) => {
            delete_entity(conn, KIND_REPEAT_TEMPLATE, &id.to_string())
        }
        StateMutation::UpsertOrderEntry(entry) => upsert_order(conn, entry),
        StateMutation::DeleteOrderEntry { context, item_id } => {
            let context_key = serde_json::to_string(context)?;
            conn.execute(
                "DELETE FROM orders WHERE context = ?1 AND item_id = ?2",
                params![context_key, item_id.to_string()],
            )
            .map_err(map_sql_err)?;
            Ok(())
        }
        StateMutation::UpsertExternalRef(ext) => upsert_entity(
            conn,
            KIND_EXTERNAL_REF,
            &ext.id.to_string(),
            &ext.task_id.to_string(),
            ext,
            ext.last_synced_at.map_or(0, |ts| ts.as_millis()),
        ),
        StateMutation::DeleteExternalRef(id) => {
            delete_entity(conn, KIND_EXTERNAL_REF, &id.to_string())
        }
        StateMutation::SetHeadingTrashLinks {
            heading_id,
            task_ids,
        } => upsert_heading_trash_links(conn, *heading_id, task_ids),
        StateMutation::ClearHeadingTrashLinks { heading_id } => {
            delete_heading_trash_links(conn, *heading_id)
        }
        StateMutation::SetProjectTrashLinks { .. }
        | StateMutation::ClearProjectTrashLinks { .. } => Ok(()),
    }
}

fn upsert_heading_trash_links(
    conn: &Connection,
    heading_id: HeadingId,
    task_ids: &[TaskId],
) -> Result<(), DomainError> {
    if task_ids.is_empty() {
        return delete_heading_trash_links(conn, heading_id);
    }
    let task_ids_json = serde_json::to_string(task_ids)?;
    conn.execute(
        "INSERT INTO heading_trash_links (heading_id, task_ids_json)
         VALUES (?1, ?2)
         ON CONFLICT(heading_id) DO UPDATE SET task_ids_json = excluded.task_ids_json",
        params![heading_id.to_string(), task_ids_json],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn delete_heading_trash_links(conn: &Connection, heading_id: HeadingId) -> Result<(), DomainError> {
    conn.execute(
        "DELETE FROM heading_trash_links WHERE heading_id = ?1",
        params![heading_id.to_string()],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn replace_heading_trash_links_sql(
    conn: &Connection,
    links: &BTreeMap<HeadingId, Vec<TaskId>>,
) -> Result<(), DomainError> {
    conn.execute("DELETE FROM heading_trash_links", [])
        .map_err(map_sql_err)?;
    for (&heading_id, task_ids) in links {
        if !task_ids.is_empty() {
            upsert_heading_trash_links(conn, heading_id, task_ids)?;
        }
    }
    Ok(())
}

fn load_heading_trash_links_from_conn(
    conn: &Connection,
) -> Result<BTreeMap<HeadingId, Vec<TaskId>>, DomainError> {
    let mut stmt = conn
        .prepare("SELECT heading_id, task_ids_json FROM heading_trash_links")
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(map_sql_err)?;

    let mut out = BTreeMap::new();
    for row in rows {
        let (heading_raw, task_ids_json) = row.map_err(map_sql_err)?;
        let heading_id = HeadingId::from_str(&heading_raw).map_err(|err| {
            DomainError::Storage(format!("invalid heading_trash_links heading_id: {err}"))
        })?;
        let task_ids: Vec<TaskId> = serde_json::from_str(&task_ids_json)?;
        if !task_ids.is_empty() {
            out.insert(heading_id, task_ids);
        }
    }
    Ok(out)
}

fn replace_tag_parent_sources_sql(
    conn: &Connection,
    sources: &TagParentSources,
) -> Result<(), DomainError> {
    conn.execute("DELETE FROM tag_parent_sources", [])
        .map_err(map_sql_err)?;
    let mut insert = conn
        .prepare("INSERT INTO tag_parent_sources (tag_id, parent_id) VALUES (?1, ?2)")
        .map_err(map_sql_err)?;
    for (tag, parent) in sources {
        insert
            .execute(params![tag.to_string(), parent.map(|id| id.to_string())])
            .map_err(map_sql_err)?;
    }
    Ok(())
}

fn load_tag_parent_sources_from_conn(conn: &Connection) -> Result<TagParentSources, DomainError> {
    let mut stmt = conn
        .prepare("SELECT tag_id, parent_id FROM tag_parent_sources")
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
        })
        .map_err(map_sql_err)?;
    let parse_id = |id: &str| {
        TagId::from_str(id)
            .map_err(|err| DomainError::Storage(format!("invalid tag_parent_sources ID: {err}")))
    };
    let mut sources = BTreeMap::new();
    for row in rows {
        let (tag, parent) = row.map_err(map_sql_err)?;
        sources.insert(
            parse_id(&tag)?,
            parent.as_deref().map(parse_id).transpose()?,
        );
    }
    Ok(sources)
}

fn require_metadata_free_replacement(conn: &Connection) -> Result<(), DomainError> {
    let has_tag_tombstone: bool = conn
        .query_row(
            "SELECT EXISTS (SELECT 1 FROM tombstones WHERE entity_kind = ?1 AND purged_at IS NOT NULL)",
            params![serde_json::to_string(&EntityKind::Tag)?],
            |row| row.get(0),
        )
        .map_err(map_sql_err)?;
    if has_tag_tombstone {
        return Err(DomainError::InvalidTransition(
            "snapshot replacement requires tag deletion metadata".into(),
        ));
    }
    Ok(())
}

fn write_sync_snapshot_sql(conn: &Connection, state: &SyncState) -> Result<(), DomainError> {
    write_full_snapshot_sql(conn, &state.workspace.to_snapshot())?;
    replace_heading_trash_links_sql(conn, &state.workspace.heading_trash_links)?;
    replace_field_clocks_sql(conn, &state.field_clocks)?;
    replace_tombstones_sql(conn, &state.tombstones)?;
    replace_tag_parent_sources_sql(conn, &tag_parent_sources(state)?)?;
    Ok(())
}

fn upsert_field_clock(
    conn: &Connection,
    kind: EntityKind,
    entity_id: Uuid,
    field_key: FieldKey,
    stamp: FieldStamp,
) -> Result<(), DomainError> {
    let kind_json = serde_json::to_string(&kind)?;
    let field_json = serde_json::to_string(&field_key)?;
    conn.execute(
        "INSERT INTO field_clocks
            (entity_kind, entity_id, field_key, timestamp_ms, logical, node_id, actor_id, op_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(entity_kind, entity_id, field_key) DO UPDATE SET
            timestamp_ms = excluded.timestamp_ms,
            logical = excluded.logical,
            node_id = excluded.node_id,
            actor_id = excluded.actor_id,
            op_id = excluded.op_id",
        params![
            kind_json,
            entity_id.to_string(),
            field_json,
            stamp.timestamp_ms.as_millis(),
            i64::from(stamp.logical),
            i64::from(stamp.node_id),
            stamp.actor_id.to_string(),
            stamp.op_id.to_string(),
        ],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

// DeleteTag can evict clocks as well as stamp Deleted. Reconcile only the two
// affected clock scopes; association/child projection must leave their clocks alone.
fn replace_deleted_tag_clocks_sql(
    conn: &Connection,
    tag_id: TagId,
    clocks: &BTreeMap<(EntityKind, Uuid, FieldKey), FieldStamp>,
) -> Result<(), DomainError> {
    let tag_id = tag_id.as_uuid();
    let scopes = [
        (EntityKind::Tag, tag_id),
        (
            EntityKind::OrderEntry,
            order_entity_uuid(OrderContext::Tags, tag_id),
        ),
    ];
    for (kind, id) in scopes {
        conn.execute(
            "DELETE FROM field_clocks WHERE entity_kind = ?1 AND entity_id = ?2",
            params![serde_json::to_string(&kind)?, id.to_string()],
        )
        .map_err(map_sql_err)?;
    }
    for (&(kind, id, key), &stamp) in clocks {
        if scopes.contains(&(kind, id)) {
            upsert_field_clock(conn, kind, id, key, stamp)?;
        }
    }
    Ok(())
}

fn replace_field_clocks_sql(
    conn: &Connection,
    clocks: &BTreeMap<(EntityKind, Uuid, FieldKey), FieldStamp>,
) -> Result<(), DomainError> {
    conn.execute("DELETE FROM field_clocks", [])
        .map_err(map_sql_err)?;
    for (&(kind, entity_id, field_key), &stamp) in clocks {
        upsert_field_clock(conn, kind, entity_id, field_key, stamp)?;
    }
    Ok(())
}

fn load_field_clocks_from_conn(
    conn: &Connection,
) -> Result<BTreeMap<(EntityKind, Uuid, FieldKey), FieldStamp>, DomainError> {
    let mut stmt = conn
        .prepare(
            "SELECT entity_kind, entity_id, field_key, timestamp_ms, logical, node_id, actor_id, op_id
             FROM field_clocks",
        )
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
            ))
        })
        .map_err(map_sql_err)?;

    let mut clocks = BTreeMap::new();
    for row in rows {
        let (kind_raw, id_raw, field_raw, ts_ms, logical, node_id, actor_raw, op_raw) =
            row.map_err(map_sql_err)?;
        let kind: EntityKind = serde_json::from_str(&kind_raw)?;
        let entity_id = Uuid::from_str(&id_raw)
            .map_err(|err| DomainError::Storage(format!("invalid field_clock entity_id: {err}")))?;
        let field_key: FieldKey = serde_json::from_str(&field_raw)?;
        let actor_id = ActorId::from_str(&actor_raw)
            .map_err(|err| DomainError::Storage(format!("invalid field_clock actor_id: {err}")))?;
        let op_id = OpId::from_str(&op_raw)
            .map_err(|err| DomainError::Storage(format!("invalid field_clock op_id: {err}")))?;
        let stamp = FieldStamp {
            timestamp_ms: Timestamp::from_millis(ts_ms),
            logical: u16::try_from(logical).unwrap_or(0),
            node_id: u32::try_from(node_id).unwrap_or(0),
            actor_id,
            op_id,
        };
        clocks.insert((kind, entity_id, field_key), stamp);
    }
    Ok(clocks)
}

fn upsert_tombstone(
    conn: &Connection,
    kind: EntityKind,
    entity_id: Uuid,
    rec: &TombstoneRecord,
) -> Result<(), DomainError> {
    let kind_json = serde_json::to_string(&kind)?;
    conn.execute(
        "INSERT INTO tombstones
            (entity_kind, entity_id, trashed_at, purged_at, hlc_wall_ms, hlc_logical, hlc_node_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
         ON CONFLICT(entity_kind, entity_id) DO UPDATE SET
            trashed_at = excluded.trashed_at,
            purged_at = excluded.purged_at,
            hlc_wall_ms = excluded.hlc_wall_ms,
            hlc_logical = excluded.hlc_logical,
            hlc_node_id = excluded.hlc_node_id",
        params![
            kind_json,
            entity_id.to_string(),
            rec.trashed_at.map(|t| t.as_millis()),
            rec.purged_at.map(|t| t.as_millis()),
            i64::try_from(rec.tombstone_hlc.wall_ms).unwrap_or(i64::MAX),
            i64::from(rec.tombstone_hlc.logical),
            i64::from(rec.tombstone_hlc.node_id),
        ],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn delete_tombstone(
    conn: &Connection,
    kind: EntityKind,
    entity_id: Uuid,
) -> Result<(), DomainError> {
    let kind_json = serde_json::to_string(&kind)?;
    conn.execute(
        "DELETE FROM tombstones WHERE entity_kind = ?1 AND entity_id = ?2",
        params![kind_json, entity_id.to_string()],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn replace_tombstones_sql(
    conn: &Connection,
    tombstones: &BTreeMap<(EntityKind, Uuid), TombstoneRecord>,
) -> Result<(), DomainError> {
    conn.execute("DELETE FROM tombstones", [])
        .map_err(map_sql_err)?;
    for (&(kind, entity_id), rec) in tombstones {
        upsert_tombstone(conn, kind, entity_id, rec)?;
    }
    Ok(())
}

fn load_tombstones_from_conn(
    conn: &Connection,
) -> Result<BTreeMap<(EntityKind, Uuid), TombstoneRecord>, DomainError> {
    let mut stmt = conn
        .prepare(
            "SELECT entity_kind, entity_id, trashed_at, purged_at, hlc_wall_ms, hlc_logical, hlc_node_id
             FROM tombstones",
        )
        .map_err(map_sql_err)?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<i64>>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })
        .map_err(map_sql_err)?;

    let mut out = BTreeMap::new();
    for row in rows {
        let (kind_raw, id_raw, trashed_at, purged_at, wall_ms, logical, node_id) =
            row.map_err(map_sql_err)?;
        let kind: EntityKind = serde_json::from_str(&kind_raw)?;
        let entity_id = Uuid::from_str(&id_raw)
            .map_err(|err| DomainError::Storage(format!("invalid tombstone entity_id: {err}")))?;
        out.insert(
            (kind, entity_id),
            TombstoneRecord {
                trashed_at: trashed_at.map(Timestamp::from_millis),
                purged_at: purged_at.map(Timestamp::from_millis),
                tombstone_hlc: HlcTimestamp::new(
                    u64::try_from(wall_ms).unwrap_or(0),
                    u16::try_from(logical).unwrap_or(0),
                    u32::try_from(node_id).unwrap_or(0),
                ),
            },
        );
    }
    Ok(out)
}

fn mark_oplog_entries_synced(conn: &Connection, op_ids: &[OpId]) -> Result<(), DomainError> {
    let mut select_stmt = conn
        .prepare("SELECT payload FROM op_log WHERE op_id = ?1")
        .map_err(map_sql_err)?;
    let mut update_stmt = conn
        .prepare("UPDATE op_log SET synced = 1, payload = ?2 WHERE op_id = ?1")
        .map_err(map_sql_err)?;
    for op_id in op_ids {
        let id_str = op_id.to_string();
        let maybe_payload: Option<String> = select_stmt
            .query_row(params![&id_str], |row| row.get(0))
            .optional()
            .map_err(map_sql_err)?;
        if let Some(payload) = maybe_payload {
            let mut entry: OpLogEntry = serde_json::from_str(&payload)?;
            entry.synced = true;
            let updated_payload = serde_json::to_string(&entry)?;
            update_stmt
                .execute(params![&id_str, updated_payload])
                .map_err(map_sql_err)?;
        }
    }
    Ok(())
}

type TouchedClocks = Vec<((EntityKind, Uuid, FieldKey), FieldStamp)>;
type TouchedTombstones = Vec<((EntityKind, Uuid), Option<TombstoneRecord>)>;
type LocalMutationArtifacts = (
    EntityDeltas,
    Vec<String>,
    Vec<StateMutation>,
    TouchedClocks,
    TouchedTombstones,
);

fn collect_deltas_and_clocks(
    sync_state: &SyncState,
    reducer_mutations: &[StateMutation],
    op_id: OpId,
) -> Result<LocalMutationArtifacts, DomainError> {
    let workspace = &sync_state.workspace;
    let mut deltas = EntityDeltas::default();
    let mut affected_ids: Vec<String> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut sql_mutations: Vec<StateMutation> = Vec::with_capacity(reducer_mutations.len());
    let mut touched_tombstone_keys: Vec<(EntityKind, Uuid)> = Vec::new();
    let mut seen_tombstone_keys: HashSet<(EntityKind, Uuid)> = HashSet::new();
    let mut seen_upserted_heading_links: HashSet<HeadingId> = HashSet::new();
    let mut seen_deleted_heading_links: HashSet<HeadingId> = HashSet::new();
    let mut touched_order_contexts: Vec<OrderContext> = Vec::new();

    let mut push_affected = |id: String| {
        if seen_ids.insert(id.clone()) {
            affected_ids.push(id);
        }
    };
    let mut track_tombstone = |kind: EntityKind, id: Uuid| {
        if seen_tombstone_keys.insert((kind, id)) {
            touched_tombstone_keys.push((kind, id));
        }
    };

    for mutation in reducer_mutations {
        match mutation {
            StateMutation::UpsertTask(reducer_task) => {
                let task = workspace
                    .tasks
                    .get(&reducer_task.id)
                    .unwrap_or(reducer_task);
                let id_str = task.id.to_string();
                deltas
                    .upserted_entities
                    .push(entity_record(KIND_TASK, &id_str, task)?);
                push_affected(id_str);
                track_tombstone(EntityKind::Task, Uuid::from(task.id));
                sql_mutations.push(StateMutation::UpsertTask(task.clone()));
            }
            StateMutation::DeleteTask(id) => {
                let id_str = id.to_string();
                deltas.deleted_entities.push(EntityKey {
                    kind: KIND_TASK.to_string(),
                    id: id_str.clone(),
                });
                push_affected(id_str);
                track_tombstone(EntityKind::Task, Uuid::from(*id));
                sql_mutations.push(StateMutation::DeleteTask(*id));
            }
            StateMutation::UpsertUserTaskPlan(reducer_plan) => {
                let plan = workspace
                    .user_task_plans
                    .get(&reducer_plan.key())
                    .unwrap_or(reducer_plan);
                deltas.upserted_user_plans.push(plan.clone());
                push_affected(plan.task_id.to_string());
                sql_mutations.push(StateMutation::UpsertUserTaskPlan(plan.clone()));
            }
            StateMutation::DeleteUserTaskPlan { user_id, task_id } => {
                deltas.deleted_user_plans.push(UserPlanKey {
                    user_id: *user_id,
                    task_id: *task_id,
                });
                push_affected(task_id.to_string());
                sql_mutations.push(StateMutation::DeleteUserTaskPlan {
                    user_id: *user_id,
                    task_id: *task_id,
                });
            }
            StateMutation::UpsertProject(reducer_project) => {
                let project = workspace
                    .projects
                    .get(&reducer_project.id)
                    .unwrap_or(reducer_project);
                let id_str = project.id.to_string();
                deltas
                    .upserted_entities
                    .push(entity_record(KIND_PROJECT, &id_str, project)?);
                push_affected(id_str);
                track_tombstone(EntityKind::Project, Uuid::from(project.id));
                sql_mutations.push(StateMutation::UpsertProject(project.clone()));
            }
            StateMutation::DeleteProject(id) => {
                let id_str = id.to_string();
                deltas.deleted_entities.push(EntityKey {
                    kind: KIND_PROJECT.to_string(),
                    id: id_str.clone(),
                });
                push_affected(id_str);
                track_tombstone(EntityKind::Project, Uuid::from(*id));
                sql_mutations.push(StateMutation::DeleteProject(*id));
            }
            StateMutation::UpsertArea(reducer_area) => {
                let area = workspace
                    .areas
                    .get(&reducer_area.id)
                    .unwrap_or(reducer_area);
                let id_str = area.id.to_string();
                deltas
                    .upserted_entities
                    .push(entity_record(KIND_AREA, &id_str, area)?);
                push_affected(id_str);
                sql_mutations.push(StateMutation::UpsertArea(area.clone()));
            }
            StateMutation::DeleteArea(id) => {
                let id_str = id.to_string();
                deltas.deleted_entities.push(EntityKey {
                    kind: KIND_AREA.to_string(),
                    id: id_str.clone(),
                });
                push_affected(id_str);
                sql_mutations.push(StateMutation::DeleteArea(*id));
            }
            StateMutation::UpsertHeading(reducer_heading) => {
                let heading = workspace
                    .headings
                    .get(&reducer_heading.id)
                    .unwrap_or(reducer_heading);
                let id_str = heading.id.to_string();
                deltas
                    .upserted_entities
                    .push(entity_record(KIND_HEADING, &id_str, heading)?);
                push_affected(id_str);
                track_tombstone(EntityKind::Heading, Uuid::from(heading.id));
                sql_mutations.push(StateMutation::UpsertHeading(heading.clone()));
            }
            StateMutation::DeleteHeading(id) => {
                let id_str = id.to_string();
                deltas.deleted_entities.push(EntityKey {
                    kind: KIND_HEADING.to_string(),
                    id: id_str.clone(),
                });
                push_affected(id_str);
                track_tombstone(EntityKind::Heading, Uuid::from(*id));
                sql_mutations.push(StateMutation::DeleteHeading(*id));
            }
            StateMutation::UpsertChecklistItem(reducer_item) => {
                let item = workspace
                    .checklist_items
                    .get(&reducer_item.id)
                    .unwrap_or(reducer_item);
                let id_str = item.id.to_string();
                deltas
                    .upserted_entities
                    .push(entity_record(KIND_CHECKLIST_ITEM, &id_str, item)?);
                push_affected(id_str);
                sql_mutations.push(StateMutation::UpsertChecklistItem(item.clone()));
            }
            StateMutation::DeleteChecklistItem(id) => {
                let id_str = id.to_string();
                deltas.deleted_entities.push(EntityKey {
                    kind: KIND_CHECKLIST_ITEM.to_string(),
                    id: id_str.clone(),
                });
                push_affected(id_str);
                sql_mutations.push(StateMutation::DeleteChecklistItem(*id));
            }
            StateMutation::UpsertTag(reducer_tag) => {
                let tag = workspace.tags.get(&reducer_tag.id).unwrap_or(reducer_tag);
                let id_str = tag.id.to_string();
                deltas
                    .upserted_entities
                    .push(entity_record(KIND_TAG, &id_str, tag)?);
                push_affected(id_str);
                sql_mutations.push(StateMutation::UpsertTag(tag.clone()));
            }
            StateMutation::DeleteTag(id) => {
                let id_str = id.to_string();
                deltas.deleted_entities.push(EntityKey {
                    kind: KIND_TAG.to_string(),
                    id: id_str.clone(),
                });
                push_affected(id_str);
                track_tombstone(EntityKind::Tag, id.as_uuid());
                sql_mutations.push(StateMutation::DeleteTag(*id));
            }
            StateMutation::UpsertReminder(reducer_rem) => {
                let reminder = workspace
                    .reminders
                    .get(&reducer_rem.id)
                    .unwrap_or(reducer_rem);
                let id_str = reminder.id.to_string();
                deltas
                    .upserted_entities
                    .push(entity_record(KIND_REMINDER, &id_str, reminder)?);
                push_affected(id_str);
                sql_mutations.push(StateMutation::UpsertReminder(reminder.clone()));
            }
            StateMutation::DeleteReminder(id) => {
                let id_str = id.to_string();
                deltas.deleted_entities.push(EntityKey {
                    kind: KIND_REMINDER.to_string(),
                    id: id_str.clone(),
                });
                push_affected(id_str);
                sql_mutations.push(StateMutation::DeleteReminder(*id));
            }
            StateMutation::UpsertRepeatTemplate(reducer_tpl) => {
                let template = workspace
                    .repeat_templates
                    .get(&reducer_tpl.id)
                    .unwrap_or(reducer_tpl);
                let id_str = template.id.to_string();
                deltas.upserted_entities.push(entity_record(
                    KIND_REPEAT_TEMPLATE,
                    &id_str,
                    template,
                )?);
                push_affected(id_str);
                sql_mutations.push(StateMutation::UpsertRepeatTemplate(template.clone()));
            }
            StateMutation::DeleteRepeatTemplate(id) => {
                let id_str = id.to_string();
                deltas.deleted_entities.push(EntityKey {
                    kind: KIND_REPEAT_TEMPLATE.to_string(),
                    id: id_str.clone(),
                });
                push_affected(id_str);
                sql_mutations.push(StateMutation::DeleteRepeatTemplate(*id));
            }
            StateMutation::UpsertOrderEntry(reducer_entry) => {
                let entry = workspace
                    .order_entries
                    .get(&(reducer_entry.context, reducer_entry.item_id))
                    .unwrap_or(reducer_entry);
                push_affected(entry.item_id.to_string());
                if !touched_order_contexts.contains(&entry.context) {
                    touched_order_contexts.push(entry.context);
                }
                sql_mutations.push(StateMutation::UpsertOrderEntry(entry.clone()));
            }
            StateMutation::DeleteOrderEntry { context, item_id } => {
                push_affected(item_id.to_string());
                if !touched_order_contexts.contains(context) {
                    touched_order_contexts.push(*context);
                }
                sql_mutations.push(StateMutation::DeleteOrderEntry {
                    context: *context,
                    item_id: *item_id,
                });
            }
            StateMutation::UpsertExternalRef(reducer_ext) => {
                let ext = workspace
                    .external_refs
                    .get(&reducer_ext.id)
                    .unwrap_or(reducer_ext);
                let id_str = ext.id.to_string();
                deltas
                    .upserted_entities
                    .push(entity_record(KIND_EXTERNAL_REF, &id_str, ext)?);
                push_affected(id_str);
                sql_mutations.push(StateMutation::UpsertExternalRef(ext.clone()));
            }
            StateMutation::DeleteExternalRef(id) => {
                let id_str = id.to_string();
                deltas.deleted_entities.push(EntityKey {
                    kind: KIND_EXTERNAL_REF.to_string(),
                    id: id_str.clone(),
                });
                push_affected(id_str);
                sql_mutations.push(StateMutation::DeleteExternalRef(*id));
            }
            StateMutation::SetHeadingTrashLinks { heading_id, .. }
            | StateMutation::ClearHeadingTrashLinks { heading_id } => {
                push_affected(heading_id.to_string());
                if let Some(task_ids) = workspace
                    .heading_trash_links
                    .get(heading_id)
                    .filter(|ids| !ids.is_empty())
                {
                    if seen_upserted_heading_links.insert(*heading_id) {
                        deltas
                            .upserted_heading_trash_links
                            .push(HeadingTrashLinkRecord {
                                heading_id: *heading_id,
                                task_ids: task_ids.clone(),
                            });
                        sql_mutations.push(StateMutation::SetHeadingTrashLinks {
                            heading_id: *heading_id,
                            task_ids: task_ids.clone(),
                        });
                    }
                } else if seen_deleted_heading_links.insert(*heading_id) {
                    deltas.deleted_heading_trash_link_ids.push(*heading_id);
                    sql_mutations.push(StateMutation::ClearHeadingTrashLinks {
                        heading_id: *heading_id,
                    });
                }
            }
            StateMutation::SetProjectTrashLinks { .. }
            | StateMutation::ClearProjectTrashLinks { .. } => {}
        }
    }

    for ctx in touched_order_contexts {
        let context_key = order_context_key(ctx);
        let entries: Vec<OrderEntry> = workspace
            .order_entries
            .values()
            .filter(|e| e.context == ctx)
            .cloned()
            .collect();
        if entries.is_empty() {
            deltas.deleted_order_keys.push(context_key);
        } else {
            deltas.upserted_orders.push(OrderContextRecord {
                context_key,
                context: ctx,
                entries,
            });
        }
    }

    // Persist ONLY the exact per-field LWW clocks stamped by `opending_core::sync::apply_remote_op`
    // for this `op_id` so untouched fields preserve their prior clocks for concurrent remote merges.
    let clocks: TouchedClocks = sync_state
        .field_clocks
        .iter()
        .filter(|(_, stamp)| stamp.op_id == op_id)
        .map(|(&key, &stamp)| (key, stamp))
        .collect();

    let tombstones: TouchedTombstones = touched_tombstone_keys
        .into_iter()
        .map(|key| (key, sync_state.tombstones.get(&key).cloned()))
        .collect();

    Ok((deltas, affected_ids, sql_mutations, clocks, tombstones))
}

fn action_target_ids(action: &DomainAction) -> Vec<String> {
    match action {
        DomainAction::CreateTask { task_id, .. }
        | DomainAction::UpdateTaskContent { task_id, .. }
        | DomainAction::AssignPersonalPlan { task_id, .. }
        | DomainAction::AssignDeadline { task_id, .. }
        | DomainAction::SetEffort { task_id, .. }
        | DomainAction::MoveTask { task_id, .. }
        | DomainAction::CompleteTask { task_id, .. }
        | DomainAction::CancelTask { task_id }
        | DomainAction::ReopenTask { task_id }
        | DomainAction::TrashTask { task_id }
        | DomainAction::RestoreTask { task_id } => vec![task_id.to_string()],
        DomainAction::ConvertTaskToProject {
            task_id,
            new_project_id,
            ..
        } => vec![task_id.to_string(), new_project_id.to_string()],
        DomainAction::LogCompleted {
            task_ids,
            project_ids,
        } => task_ids
            .iter()
            .map(ToString::to_string)
            .chain(project_ids.iter().map(ToString::to_string))
            .collect(),
        DomainAction::PurgeTrashed { target } => match target {
            opending_core::PurgeTarget::Task(id) => vec![id.to_string()],
            opending_core::PurgeTarget::Project(id) => vec![id.to_string()],
            opending_core::PurgeTarget::Heading(id) => vec![id.to_string()],
        },
        DomainAction::CreateProject { project_id, .. }
        | DomainAction::UpdateProject { project_id, .. }
        | DomainAction::CompleteProject { project_id } => vec![project_id.to_string()],
        DomainAction::CreateArea { area_id, .. } | DomainAction::UpdateArea { area_id, .. } => {
            vec![area_id.to_string()]
        }
        DomainAction::CreateHeading { heading_id, .. }
        | DomainAction::RenameHeading { heading_id, .. }
        | DomainAction::ArchiveHeading { heading_id }
        | DomainAction::UnarchiveHeading { heading_id }
        | DomainAction::TrashHeading { heading_id, .. }
        | DomainAction::RestoreHeading { heading_id } => vec![heading_id.to_string()],
        DomainAction::UpsertChecklistItem { item_id, .. }
        | DomainAction::ToggleChecklistItem { item_id, .. }
        | DomainAction::DeleteChecklistItem { item_id } => vec![item_id.to_string()],
        DomainAction::UpsertTag { tag_id, .. } | DomainAction::DeleteTag { tag_id } => {
            vec![tag_id.to_string()]
        }
        DomainAction::SetItemTags { target, .. } => match target {
            opending_core::TagTarget::Task(id) => vec![id.to_string()],
            opending_core::TagTarget::Project(id) => vec![id.to_string()],
            opending_core::TagTarget::Area(id) => vec![id.to_string()],
        },
        DomainAction::ReorderItem { item_id, .. } => vec![item_id.to_string()],
        DomainAction::UpsertReminder { reminder_id, .. }
        | DomainAction::DismissReminder { reminder_id }
        | DomainAction::SnoozeReminder { reminder_id, .. } => vec![reminder_id.to_string()],
        DomainAction::UpsertRepeatTemplate { template_id, .. }
        | DomainAction::PauseRepeatTemplate { template_id, .. }
        | DomainAction::StopRepeatTemplate { template_id } => vec![template_id.to_string()],
        DomainAction::UpsertExternalRef {
            external_ref_id, ..
        } => {
            vec![external_ref_id.to_string()]
        }
    }
}

fn extract_task_ids_from_view_result(result: &CoreViewResult) -> Vec<TaskId> {
    match result {
        CoreViewResult::Inbox(v) => v.task_ids(),
        CoreViewResult::Today(v) => v.all_task_ids(),
        CoreViewResult::Upcoming(v) => v.scheduled_task_ids(),
        CoreViewResult::Anytime(v) => v.all_task_ids(),
        CoreViewResult::Someday(v) => v.task_ids(),
        CoreViewResult::Logbook(v) => v.tasks.iter().map(|t| t.task_id).collect(),
        CoreViewResult::Trash(v) => v.tasks.iter().map(|t| t.task_id).collect(),
        _ => Vec::new(),
    }
}

fn entity_record<T: Serialize>(
    kind: &str,
    id: &str,
    value: &T,
) -> Result<EntityRecord, DomainError> {
    Ok(EntityRecord {
        kind: kind.to_string(),
        id: id.to_string(),
        data: serde_json::to_value(value)?,
    })
}

fn order_context_key(context: OrderContext) -> String {
    match context {
        OrderContext::Inbox => "inbox".to_string(),
        OrderContext::Area(id) => format!("area:{id}"),
        OrderContext::Project(id) => format!("project:{id}"),
        OrderContext::Heading(id) => format!("heading:{id}"),
        OrderContext::Checklist(id) => format!("checklist:{id}"),
        OrderContext::Tags => "tags".to_string(),
        OrderContext::PersonalToday(id) => format!("personal_today:{id}"),
    }
}

fn map_sql_err(err: rusqlite::Error) -> DomainError {
    DomainError::Storage(err.to_string())
}

fn share_grant_id(scope_key: &str, user_id: UserId) -> String {
    format!("{scope_key}::{user_id}")
}

fn upsert_entity<T: Serialize>(
    conn: &Connection,
    kind: &str,
    id: &str,
    scope_key: &str,
    value: &T,
    updated_at: i64,
) -> Result<(), DomainError> {
    let payload = serde_json::to_string(value)?;
    conn.execute(
        "INSERT INTO entities (kind, id, scope_key, payload, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(kind, id) DO UPDATE SET
             scope_key = excluded.scope_key,
             payload = excluded.payload,
             updated_at = excluded.updated_at",
        params![kind, id, scope_key, payload, updated_at],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn get_entity<T: DeserializeOwned>(
    conn: &Connection,
    kind: &str,
    id: &str,
) -> Result<Option<T>, DomainError> {
    let payload: Option<String> = conn
        .query_row(
            "SELECT payload FROM entities WHERE kind = ?1 AND id = ?2",
            params![kind, id],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_sql_err)?;
    payload
        .map(|raw| serde_json::from_str(&raw))
        .transpose()
        .map_err(Into::into)
}

fn list_entities<T: DeserializeOwned>(
    conn: &Connection,
    kind: &str,
) -> Result<Vec<T>, DomainError> {
    let mut stmt = conn
        .prepare("SELECT payload FROM entities WHERE kind = ?1 ORDER BY id ASC")
        .map_err(map_sql_err)?;
    collect_json_rows(&mut stmt, params![kind])
}

fn list_entities_by_scope<T: DeserializeOwned>(
    conn: &Connection,
    kind: &str,
    scope_key: &str,
) -> Result<Vec<T>, DomainError> {
    let mut stmt = conn
        .prepare("SELECT payload FROM entities WHERE kind = ?1 AND scope_key = ?2 ORDER BY id ASC")
        .map_err(map_sql_err)?;
    collect_json_rows(&mut stmt, params![kind, scope_key])
}

fn delete_entity(conn: &Connection, kind: &str, id: &str) -> Result<(), DomainError> {
    conn.execute(
        "DELETE FROM entities WHERE kind = ?1 AND id = ?2",
        params![kind, id],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn upsert_plan(conn: &Connection, plan: &UserTaskPlan) -> Result<(), DomainError> {
    let payload = serde_json::to_string(plan)?;
    conn.execute(
        "INSERT INTO user_plans (user_id, task_id, payload, updated_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(user_id, task_id) DO UPDATE SET
             payload = excluded.payload,
             updated_at = excluded.updated_at",
        params![
            plan.user_id.to_string(),
            plan.task_id.to_string(),
            payload,
            plan.updated_at.as_millis()
        ],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn upsert_order(conn: &Connection, entry: &OrderEntry) -> Result<(), DomainError> {
    let context_key = serde_json::to_string(&entry.context)?;
    let payload = serde_json::to_string(entry)?;
    conn.execute(
        "INSERT INTO orders (context, item_id, position, payload, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(context, item_id) DO UPDATE SET
             position = excluded.position,
             payload = excluded.payload,
             updated_at = excluded.updated_at",
        params![
            context_key,
            entry.item_id.to_string(),
            entry.position.as_str(),
            payload,
            entry.updated_at.as_millis()
        ],
    )
    .map_err(map_sql_err)?;
    Ok(())
}

fn collect_json_rows<T, P>(
    stmt: &mut rusqlite::Statement<'_>,
    params: P,
) -> Result<Vec<T>, DomainError>
where
    T: DeserializeOwned,
    P: rusqlite::Params,
{
    let rows = stmt
        .query_map(params, |row| row.get::<_, String>(0))
        .map_err(map_sql_err)?;
    let mut out = Vec::new();
    for row in rows {
        let raw = row.map_err(map_sql_err)?;
        out.push(serde_json::from_str(&raw)?);
    }
    Ok(out)
}

pub(crate) fn now_timestamp() -> Timestamp {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|dur| i64::try_from(dur.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0);
    Timestamp::from_millis(millis)
}

pub(crate) fn current_utc_date() -> CalendarDate {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    // Howard Hinnant's civil-from-days algorithm (UTC).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u8;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u8;
    let year = (y + i64::from(m <= 2)) as i32;
    CalendarDate::new(year, m, d).unwrap_or_else(|_| CalendarDate::new(2026, 1, 1).unwrap())
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use opending_core::{
        ActionMetadata, ActorId, ActorType, CalendarDate, DomainAction, FieldPatch, LifecycleState,
        OrderKey, PlanningBucket, ProcessingState, Timestamp,
    };

    fn sample_task(user_id: UserId) -> Task {
        let now = Timestamp::from_millis(1_764_201_600_000);
        Task {
            id: TaskId::new(),
            title: "Verify SQLite WAL storage".to_string(),
            notes: "Durable local persistence".to_string(),
            processing: ProcessingState::Inbox,
            parent: None,
            deadline: None,
            effort_minutes: Some(30),
            lifecycle: LifecycleState::Open,
            logged_at: None,
            trashed_at: None,
            assignee_id: Some(user_id),
            created_by: user_id,
            updated_by: user_id,
            completed_by: None,
            repeat_occurrence: None,
            source_url: Some("https://opending.dev".to_string()),
            tag_ids: Vec::new(),
            created_at: now,
            updated_at: now,
        }
    }

    #[tokio::test]
    async fn desktop_delete_tag_is_blocked_without_writes_or_cursor_advance() {
        let storage = SqliteStorage::open_in_memory().unwrap();
        let tag_id = TagId::new();
        let actor_id = ActorId::new();
        let meta = ActionMetadata {
            op_id: OpId::new(),
            actor_id,
            actor_type: ActorType::Human,
            timestamp_ms: Timestamp::from_millis(100),
        };
        let delete = DomainAction::DeleteTag { tag_id };
        assert!(
            storage
                .dispatch_local_action(delete.clone(), meta, ActionContext::default())
                .await
                .is_err()
        );
        assert!(storage.list_pending_outbox(1).await.unwrap().is_empty());
        let before = storage.get_sync_meta().await.unwrap();

        let remote = [ServerOpRecord {
            server_seq: before.cursor + 1,
            received_at_ms: meta.timestamp_ms,
            envelope: OpEnvelope {
                protocol_version: PROTOCOL_VERSION,
                op_id: meta.op_id,
                actor_id,
                actor_type: meta.actor_type,
                timestamp_ms: meta.timestamp_ms,
                client_seq: 1,
                action: delete,
            },
        }];
        assert!(
            storage
                .apply_remote_records(&remote, Some(before.cursor + 1))
                .await
                .is_err()
        );
        assert_eq!(storage.get_sync_meta().await.unwrap().cursor, before.cursor);
        assert!(storage.load_field_clocks().await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn sqlite_wal_pragmas_and_roundtrip_persistence() {
        let temp_dir = std::env::temp_dir().join(format!("opending-wal-test-{}", Uuid::now_v7()));
        let db_path = temp_dir.join("local.db");

        let storage = SqliteStorage::open(&db_path).expect("open file-backed sqlite db");
        assert_eq!(storage.journal_mode().await.unwrap().to_lowercase(), "wal");
        assert!(storage.foreign_keys_enabled().await.unwrap());
        assert_eq!(storage.busy_timeout_ms().await.unwrap(), 5000);
        assert_eq!(
            storage.schema_version().await.unwrap().as_deref(),
            Some(SCHEMA_VERSION)
        );

        let user_id = UserId::new();
        let task = sample_task(user_id);
        let today = CalendarDate::new(2026, 11, 27).unwrap();
        let op_id = OpId::new();

        // Rolled-back transaction must not persist.
        {
            let mut tx = storage.begin().await.unwrap();
            tx.upsert_task(task.clone()).await.unwrap();
            tx.rollback().await.unwrap();
        }
        assert!(storage.load_snapshot().await.unwrap().tasks.is_empty());

        // Committed transaction persists tasks, personal plans, orders, and op-log.
        {
            let mut tx = storage.begin().await.unwrap();
            tx.upsert_task(task.clone()).await.unwrap();
            tx.upsert_user_task_plan(UserTaskPlan {
                user_id,
                task_id: task.id,
                planning: PlanningBucket::Scheduled(today),
                evening_intent: true,
                today_order: Some(OrderKey::new("a0").unwrap()),
                updated_at: Timestamp::from_millis(1_764_201_600_000),
            })
            .await
            .unwrap();
            tx.upsert_order_entry(OrderEntry {
                context: OrderContext::PersonalToday(user_id),
                item_id: Uuid::from(task.id),
                position: OrderKey::new("a0").unwrap(),
                updated_at: Timestamp::from_millis(1_764_201_600_000),
            })
            .await
            .unwrap();
            let entry = OpLogEntry {
                meta: ActionMetadata {
                    op_id,
                    actor_id: ActorId::new(),
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(1_764_201_600_000),
                },
                action: DomainAction::TrashTask { task_id: task.id },
                synced: false,
            };
            tx.append_oplog_entry(entry.clone()).await.unwrap();
            tx.append_oplog_entry(entry).await.unwrap(); // idempotent on op_id
            tx.commit().await.unwrap();
        }

        // Reopen from disk to prove durable persistence across restarts.
        drop(storage);
        let reopened = SqliteStorage::open(&db_path).expect("reopen sqlite db");
        assert_eq!(reopened.journal_mode().await.unwrap().to_lowercase(), "wal");
        assert!(reopened.foreign_keys_enabled().await.unwrap());

        let snapshot = reopened.load_snapshot().await.unwrap();
        assert_eq!(snapshot.tasks, vec![task.clone()]);
        assert_eq!(snapshot.user_task_plans.len(), 1);
        assert_eq!(snapshot.order_entries.len(), 1);

        let mut tx = reopened.begin().await.unwrap();
        assert_eq!(tx.get_task(task.id).await.unwrap(), Some(task));
        assert_eq!(tx.list_unsynced_oplog().await.unwrap().len(), 1);
        tx.mark_oplog_synced(&[op_id]).await.unwrap();
        assert!(tx.list_unsynced_oplog().await.unwrap().is_empty());
        assert_eq!(tx.list_all_oplog().await.unwrap().len(), 1);
        tx.commit().await.unwrap();

        drop(reopened);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn sqlite_in_memory_replace_snapshot_roundtrip() {
        let storage = SqliteStorage::open_in_memory().unwrap();
        assert!(storage.foreign_keys_enabled().await.unwrap());
        let user_id = UserId::new();
        let task = sample_task(user_id);

        let mut snapshot = Snapshot::default();
        snapshot.tasks.push(task.clone());
        storage.replace_snapshot(snapshot.clone()).await.unwrap();
        assert_eq!(storage.load_snapshot().await.unwrap(), snapshot);

        storage.replace_snapshot(Snapshot::default()).await.unwrap();
        assert_eq!(storage.load_snapshot().await.unwrap(), Snapshot::default());
    }

    #[tokio::test]
    async fn sqlite_migrates_v1_database_to_v2_preserving_rows() {
        let temp_dir = std::env::temp_dir().join(format!("opending-v1-migrate-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("local.db");

        let user_id = UserId::new();
        let task = sample_task(user_id);

        // Seed a pure M0 v1 database before opening with v2 SqliteStorage.
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(INIT_PRAGMAS_AND_V1_SCHEMA).unwrap();
            conn.execute(
                "INSERT INTO meta (key, value) VALUES ('schema_version', '1')",
                [],
            )
            .unwrap();
            upsert_entity(
                &conn,
                KIND_TASK,
                &task.id.to_string(),
                "",
                &task,
                task.updated_at.as_millis(),
            )
            .unwrap();
        }

        let storage = SqliteStorage::open(&db_path).unwrap();
        assert_eq!(
            storage.schema_version().await.unwrap().as_deref(),
            Some(SCHEMA_VERSION)
        );
        let snap = storage.load_snapshot().await.unwrap();
        assert_eq!(snap.tasks, vec![task]);

        let meta = storage.get_sync_meta().await.unwrap();
        assert_eq!(meta.cursor, 0);
        assert!(!meta.device_id.is_empty());
        assert_eq!(meta.next_client_seq, 1);

        drop(storage);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn offline_queue_commit_latency_under_10ms_and_restart_persistence() {
        let temp_dir =
            std::env::temp_dir().join(format!("opending-offline-commit-{}", Uuid::now_v7()));
        let db_path = temp_dir.join("local.db");
        let storage = SqliteStorage::open(&db_path).unwrap();

        let user_id = storage.ensure_user_id(None).await.unwrap();
        let actor_id = ActorId::from_uuid(user_id.as_uuid());
        let today = CalendarDate::new(2026, 11, 28).unwrap();

        // Warm up WAL page cache with one initial commit.
        let warmup_id = TaskId::new();
        storage
            .dispatch_local_action(
                DomainAction::CreateTask {
                    task_id: warmup_id,
                    title: "Warmup task".to_string(),
                    notes: String::new(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: None,
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                },
                ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(1_764_288_000_000),
                },
                ActionContext {
                    today: Some(today),
                    ..ActionContext::default()
                },
            )
            .await
            .unwrap();

        // Measure offline local SQLite commit latency (< 10 ms invariant).
        let task_id = TaskId::new();
        let op_id = OpId::new();
        let started = Instant::now();
        let result = storage
            .dispatch_local_action(
                DomainAction::CreateTask {
                    task_id,
                    title: "Ship offline Quick Entry".to_string(),
                    notes: "Must commit in <10ms offline".to_string(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: Some(CalendarDate::new(2026, 12, 1).unwrap()),
                    effort_minutes: Some(25),
                    assignee_id: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                },
                ActionMetadata {
                    op_id,
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(1_764_288_001_000),
                },
                ActionContext {
                    today: Some(today),
                    ..ActionContext::default()
                },
            )
            .await
            .unwrap();
        let elapsed = started.elapsed();

        assert!(
            elapsed.as_millis() < 10,
            "local SQLite offline commit took {}ms (must be < 10ms)",
            elapsed.as_millis()
        );
        assert_eq!(result.affected_ids, vec![task_id.to_string()]);
        assert_eq!(result.op.meta.op_id, op_id);

        // Assign Today plan and verify native view query + field_clocks + op_outbox.
        storage
            .dispatch_local_action(
                DomainAction::AssignPersonalPlan {
                    user_id,
                    task_id,
                    planning: PlanningBucket::Scheduled(today),
                    evening_intent: true,
                    today_order: FieldPatch::Set(OrderKey::new("a0").unwrap()),
                },
                ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(1_764_288_002_000),
                },
                ActionContext {
                    today: Some(today),
                    ..ActionContext::default()
                },
            )
            .await
            .unwrap();

        let pending_before = storage.list_pending_outbox(50).await.unwrap();
        assert_eq!(pending_before.len(), 3);
        assert_eq!(pending_before[0].client_seq, 1);
        assert_eq!(pending_before[1].client_seq, 2);
        assert_eq!(pending_before[2].client_seq, 3);

        let clocks_before = storage.load_field_clocks().await.unwrap();
        assert!(clocks_before.contains_key(&(
            EntityKind::Task,
            Uuid::from(task_id),
            FieldKey::Title
        )));

        // Close and reopen SQLite file to verify full restart persistence.
        drop(storage);
        let reopened = SqliteStorage::open(&db_path).unwrap();

        let pending_after = reopened.list_pending_outbox(50).await.unwrap();
        assert_eq!(pending_after.len(), 3);
        assert_eq!(pending_after[1].op_id, op_id);

        let clocks_after = reopened.load_field_clocks().await.unwrap();
        assert_eq!(clocks_after.len(), clocks_before.len());
        assert_eq!(
            clocks_after.get(&(EntityKind::Task, Uuid::from(task_id), FieldKey::Title)),
            clocks_before.get(&(EntityKind::Task, Uuid::from(task_id), FieldKey::Title))
        );

        let today_view = reopened
            .query_client_view(&ClientViewQuery {
                view: ClientViewKind::Today,
                today: Some(today),
                user_id: Some(user_id),
            })
            .await
            .unwrap();
        assert_eq!(today_view.tasks.len(), 1);
        assert_eq!(today_view.tasks[0].id, task_id);
        assert_eq!(today_view.counts.today, 1);
        // Assigning a personal Today plan automatically processes the task out of Inbox.
        assert_eq!(today_view.counts.inbox, 1);

        let parsed = reopened
            .parse_quick_entry("Review desktop sync #sync !2026-12-05 ~45m tonight", today)
            .await
            .unwrap();
        assert_eq!(parsed.title, "Review desktop sync");
        assert_eq!(parsed.tags, vec!["sync"]);
        assert_eq!(
            parsed.deadline,
            Some(CalendarDate::new(2026, 12, 5).unwrap())
        );
        assert_eq!(parsed.effort_minutes, Some(45));
        assert!(parsed.evening_intent);

        drop(reopened);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn offline_title_only_edit_preserves_concurrent_remote_deadline_and_notes() {
        let temp_dir =
            std::env::temp_dir().join(format!("opending-field-clock-merge-{}", Uuid::now_v7()));
        let db_path = temp_dir.join("local.db");
        let storage = SqliteStorage::open(&db_path).unwrap();

        let user_id = storage.ensure_user_id(None).await.unwrap();
        let actor_id = ActorId::from_uuid(user_id.as_uuid());
        let task_id = TaskId::new();
        let task_uuid = Uuid::from(task_id);

        let t_create = Timestamp::from_millis(1_764_288_000_000);
        let t_remote = Timestamp::from_millis(1_764_288_010_000);
        let t_local_title = Timestamp::from_millis(1_764_288_020_000);

        // 1. Create initial task at t=0.
        storage
            .dispatch_local_action(
                DomainAction::CreateTask {
                    task_id,
                    title: "Initial title".to_string(),
                    notes: "Line 1\nLine 2".to_string(),
                    processing: ProcessingState::Inbox,
                    parent: None,
                    deadline: None,
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: Vec::new(),
                },
                ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: t_create,
                },
                ActionContext::default(),
            )
            .await
            .unwrap();

        // 2. Perform an offline title-only edit at t=20s (strictly AFTER concurrent remote ops at t=10s).
        storage
            .dispatch_local_action(
                DomainAction::UpdateTaskContent {
                    task_id,
                    title: Some("Edited locally offline".to_string()),
                    notes: None,
                    assignee_id: FieldPatch::Unchanged,
                    source_url: FieldPatch::Unchanged,
                },
                ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: t_local_title,
                },
                ActionContext::default(),
            )
            .await
            .unwrap();

        // Verify field_clocks stamped Title at t=20s while preserving CreatedMeta, Deadline, Notes at t=0!
        let clocks = storage.load_field_clocks().await.unwrap();
        assert_eq!(
            clocks
                .get(&(EntityKind::Task, task_uuid, FieldKey::CreatedMeta))
                .map(|s| s.timestamp_ms),
            Some(t_create)
        );
        assert_eq!(
            clocks
                .get(&(EntityKind::Task, task_uuid, FieldKey::Title))
                .map(|s| s.timestamp_ms),
            Some(t_local_title)
        );
        assert_eq!(
            clocks
                .get(&(EntityKind::Task, task_uuid, FieldKey::Deadline))
                .map(|s| s.timestamp_ms),
            Some(t_create)
        );
        assert_eq!(
            clocks
                .get(&(EntityKind::Task, task_uuid, FieldKey::Notes))
                .map(|s| s.timestamp_ms),
            Some(t_create)
        );

        // Reopen from disk to prove field-level clock precision survives restarts too.
        drop(storage);
        let reopened = SqliteStorage::open(&db_path).unwrap();

        // 3. Apply concurrent remote deadline + notes edits stamped at t=10s (< t_local_title).
        let remote_deadline = CalendarDate::new(2026, 12, 15).unwrap();
        let remote_actor = ActorId::new();
        let remote_records = vec![
            ServerOpRecord {
                server_seq: 2,
                received_at_ms: t_remote,
                envelope: OpEnvelope {
                    protocol_version: PROTOCOL_VERSION,
                    op_id: OpId::new(),
                    actor_id: remote_actor,
                    actor_type: ActorType::Human,
                    timestamp_ms: t_remote,
                    client_seq: 1,
                    action: DomainAction::AssignDeadline {
                        task_id,
                        deadline: Some(remote_deadline),
                    },
                },
            },
            ServerOpRecord {
                server_seq: 3,
                received_at_ms: t_remote,
                envelope: OpEnvelope {
                    protocol_version: PROTOCOL_VERSION,
                    op_id: OpId::new(),
                    actor_id: remote_actor,
                    actor_type: ActorType::Human,
                    timestamp_ms: t_remote,
                    client_seq: 2,
                    action: DomainAction::UpdateTaskContent {
                        task_id,
                        title: None,
                        notes: Some("Line 1\nLine 2\nAdded remotely".to_string()),
                        assignee_id: FieldPatch::Unchanged,
                        source_url: FieldPatch::Unchanged,
                    },
                },
            },
        ];

        let summary = reopened
            .apply_remote_records(&remote_records, Some(3))
            .await
            .unwrap();
        assert_eq!(summary.applied_count, 2);

        let tx = reopened.begin().await.unwrap();
        let merged = tx.get_task(task_id).await.unwrap().unwrap();
        assert_eq!(merged.title, "Edited locally offline");
        assert_eq!(merged.deadline, Some(remote_deadline));
        assert_eq!(merged.notes, "Line 1\nLine 2\nAdded remotely");

        drop(tx);
        drop(reopened);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn sqlite_migrates_v2_database_to_v3_preserving_rows() {
        let temp_dir = std::env::temp_dir().join(format!("opending-v2-migrate-{}", Uuid::now_v7()));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let db_path = temp_dir.join("local.db");

        let user_id = UserId::new();
        let task = sample_task(user_id);

        // Seed a v2 database lacking `heading_trash_links` before opening with v3 SqliteStorage.
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.execute_batch(INIT_PRAGMAS_AND_V1_SCHEMA).unwrap();
            conn.execute_batch(MIGRATION_V2_SCHEMA).unwrap();
            conn.execute(
                "INSERT INTO meta (key, value) VALUES ('schema_version', '2')",
                [],
            )
            .unwrap();
            upsert_entity(
                &conn,
                KIND_TASK,
                &task.id.to_string(),
                "",
                &task,
                task.updated_at.as_millis(),
            )
            .unwrap();
        }

        let storage = SqliteStorage::open(&db_path).unwrap();
        assert_eq!(
            storage.schema_version().await.unwrap().as_deref(),
            Some(SCHEMA_VERSION)
        );
        let snap = storage.load_snapshot().await.unwrap();
        assert_eq!(snap.tasks, vec![task]);

        drop(storage);
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[tokio::test]
    async fn heading_trash_restore_and_purge_persist_across_restarts() {
        let temp_dir =
            std::env::temp_dir().join(format!("opending-heading-trash-{}", Uuid::now_v7()));
        let db_path = temp_dir.join("local.db");

        let project_id = ProjectId::new();
        let heading_id = HeadingId::new();
        let linked_task_id = TaskId::new();
        let actor_id;
        let user_id;

        {
            let storage = SqliteStorage::open(&db_path).unwrap();
            user_id = storage.ensure_user_id(None).await.unwrap();
            actor_id = ActorId::from_uuid(user_id.as_uuid());

            async fn dispatch(
                storage: &SqliteStorage,
                actor_id: ActorId,
                action: DomainAction,
                ts: i64,
            ) -> Result<DispatchResult, DomainError> {
                let meta = ActionMetadata {
                    op_id: OpId::new(),
                    actor_id,
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(ts),
                };
                storage
                    .dispatch_local_action(action, meta, ActionContext::default())
                    .await
            }

            dispatch(
                &storage,
                actor_id,
                DomainAction::CreateProject {
                    project_id,
                    title: "Launch".to_string(),
                    notes: String::new(),
                    area_id: None,
                    planning: PlanningBucket::Active,
                    deadline: None,
                    tag_ids: vec![],
                },
                1_000,
            )
            .await
            .unwrap();

            dispatch(
                &storage,
                actor_id,
                DomainAction::CreateHeading {
                    heading_id,
                    project_id,
                    title: "Milestone 1".to_string(),
                },
                2_000,
            )
            .await
            .unwrap();

            dispatch(
                &storage,
                actor_id,
                DomainAction::CreateTask {
                    task_id: linked_task_id,
                    title: "Ship checklist".to_string(),
                    notes: String::new(),
                    processing: opending_core::ProcessingState::Processed,
                    parent: Some(opending_core::TaskParent::Project {
                        project_id,
                        heading_id: Some(heading_id),
                    }),
                    deadline: None,
                    effort_minutes: None,
                    assignee_id: None,
                    source_url: None,
                    tag_ids: vec![],
                },
                3_000,
            )
            .await
            .unwrap();

            dispatch(
                &storage,
                actor_id,
                DomainAction::ArchiveHeading { heading_id },
                4_000,
            )
            .await
            .unwrap();

            let trashed = dispatch(
                &storage,
                actor_id,
                DomainAction::TrashHeading {
                    heading_id,
                    trash_open_tasks: true,
                },
                5_000,
            )
            .await
            .unwrap();

            assert_eq!(
                trashed.entity_deltas.upserted_heading_trash_links,
                vec![HeadingTrashLinkRecord {
                    heading_id,
                    task_ids: vec![linked_task_id],
                }]
            );
            assert!(
                trashed
                    .entity_deltas
                    .deleted_heading_trash_link_ids
                    .is_empty()
            );

            let snap_val: Value = serde_json::from_str(&trashed.snapshot_json).unwrap();
            assert_eq!(
                snap_val["heading_trash_links"][heading_id.to_string()],
                serde_json::json!([linked_task_id.to_string()])
            );
        }

        // Restart 1: verify trashed_at + heading_trash_links survive reopen and RestoreHeading cascades.
        {
            let reopened = SqliteStorage::open(&db_path).unwrap();
            let exported: Value =
                serde_json::from_str(&reopened.export_snapshot_json().await.unwrap()).unwrap();
            assert_eq!(
                exported["heading_trash_links"][heading_id.to_string()],
                serde_json::json!([linked_task_id.to_string()])
            );
            assert_eq!(
                exported["headings"][0]["trashed_at"],
                serde_json::json!(5_000)
            );

            let restored = reopened
                .dispatch_local_action(
                    DomainAction::RestoreHeading { heading_id },
                    ActionMetadata {
                        op_id: OpId::new(),
                        actor_id,
                        actor_type: ActorType::Human,
                        timestamp_ms: Timestamp::from_millis(6_000),
                    },
                    ActionContext::default(),
                )
                .await
                .unwrap();
            assert_eq!(
                restored.entity_deltas.deleted_heading_trash_link_ids,
                vec![heading_id]
            );

            let snap = reopened.load_snapshot().await.unwrap();
            assert_eq!(snap.headings[0].trashed_at, None);
            assert!(snap.headings[0].archived_at.is_some());
            assert_eq!(snap.tasks[0].trashed_at, None);

            // Trash again with detach (trash_open_tasks: false), then permanently purge the heading.
            reopened
                .dispatch_local_action(
                    DomainAction::TrashHeading {
                        heading_id,
                        trash_open_tasks: false,
                    },
                    ActionMetadata {
                        op_id: OpId::new(),
                        actor_id,
                        actor_type: ActorType::Human,
                        timestamp_ms: Timestamp::from_millis(7_000),
                    },
                    ActionContext::default(),
                )
                .await
                .unwrap();

            let purged = reopened
                .dispatch_local_action(
                    DomainAction::PurgeTrashed {
                        target: opending_core::PurgeTarget::Heading(heading_id),
                    },
                    ActionMetadata {
                        op_id: OpId::new(),
                        actor_id,
                        actor_type: ActorType::Human,
                        timestamp_ms: Timestamp::from_millis(8_000),
                    },
                    ActionContext {
                        capabilities: opending_core::ActorCapabilities {
                            allow_permanent_purge: true,
                        },
                        today: None,
                    },
                )
                .await
                .unwrap();
            assert!(
                purged
                    .entity_deltas
                    .deleted_entities
                    .iter()
                    .any(|k| { k.kind == KIND_HEADING && k.id == heading_id.to_string() })
            );
        }

        // Restart 2: heading stays purged, child task is detached at project root, and purge tombstone rejects stale remote rename.
        {
            let reopened = SqliteStorage::open(&db_path).unwrap();
            let snap = reopened.load_snapshot().await.unwrap();
            assert!(snap.headings.is_empty());
            assert_eq!(
                snap.tasks[0].parent,
                Some(opending_core::TaskParent::Project {
                    project_id,
                    heading_id: None,
                })
            );

            let stale_remote = ServerOpRecord {
                server_seq: 1,
                received_at_ms: Timestamp::from_millis(7_500),
                envelope: OpEnvelope {
                    protocol_version: PROTOCOL_VERSION,
                    op_id: OpId::new(),
                    actor_id: ActorId::new(),
                    actor_type: ActorType::Human,
                    timestamp_ms: Timestamp::from_millis(7_500),
                    client_seq: 1,
                    action: DomainAction::RenameHeading {
                        heading_id,
                        title: "Zombie Heading".to_string(),
                    },
                },
            };
            let summary = reopened
                .apply_remote_records(&[stale_remote], Some(1))
                .await
                .unwrap();
            assert_eq!(summary.applied_count, 0);
            assert_eq!(summary.rejected_count, 1);
            assert!(reopened.load_snapshot().await.unwrap().headings.is_empty());
        }

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
