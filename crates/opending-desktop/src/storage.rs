//! Local SQLite WAL implementation of [`opending_core::StoragePort`].

use std::fmt;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex};

use directories::ProjectDirs;
use opending_core::{
    Area, AreaId, ChecklistItem, ChecklistItemId, DomainError, ExternalRef, ExternalRefId, Heading,
    HeadingId, OpId, OpLogEntry, OrderContext, OrderEntry, Project, ProjectId, Reminder,
    ReminderId, RepeatTemplate, RepeatTemplateId, ShareGrant, ShareScope, Snapshot, StoragePort,
    StorageTransaction, Tag, TagId, Task, TaskId, UserId, UserTaskPlan,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};
use uuid::Uuid;

const SCHEMA_VERSION: &str = "1";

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

const INIT_PRAGMAS_AND_SCHEMA: &str = r#"
PRAGMA journal_mode = WAL;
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

/// Resolves the platform-appropriate SQLite database path for OpenDing Desktop.
#[must_use]
pub fn default_db_path() -> PathBuf {
    if let Some(project_dirs) = ProjectDirs::from("dev", "opending", "OpenDing") {
        return project_dirs.data_local_dir().join("opending.sqlite3");
    }
    std::env::temp_dir()
        .join("opending")
        .join("opending.sqlite3")
}

/// Local SQLite WAL storage adapter implementing [`StoragePort`].
#[derive(Clone)]
pub struct SqliteStorage {
    conn: Arc<AsyncMutex<Connection>>,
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

    /// Opens (or creates) a file-backed SQLite database at `path` with WAL mode enabled.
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
        Ok(Self {
            conn: Arc::new(AsyncMutex::new(conn)),
            db_path: Some(path),
        })
    }

    /// Opens an isolated in-memory SQLite database for tests.
    pub fn open_in_memory() -> Result<Self, DomainError> {
        let conn = Connection::open_in_memory().map_err(map_sql_err)?;
        configure_and_migrate(&conn)?;
        Ok(Self {
            conn: Arc::new(AsyncMutex::new(conn)),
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
        let conn = self.conn.lock().await;
        conn.query_row("PRAGMA journal_mode;", [], |row| row.get::<_, String>(0))
            .map_err(map_sql_err)
    }

    /// Queries whether SQLite `foreign_keys` enforcement is active.
    pub async fn foreign_keys_enabled(&self) -> Result<bool, DomainError> {
        let conn = self.conn.lock().await;
        let enabled: i64 = conn
            .query_row("PRAGMA foreign_keys;", [], |row| row.get(0))
            .map_err(map_sql_err)?;
        Ok(enabled != 0)
    }

    /// Queries the active SQLite `busy_timeout` pragma in milliseconds.
    pub async fn busy_timeout_ms(&self) -> Result<i64, DomainError> {
        let conn = self.conn.lock().await;
        conn.query_row("PRAGMA busy_timeout;", [], |row| row.get(0))
            .map_err(map_sql_err)
    }

    /// Queries the stored schema version from the `meta` table.
    pub async fn schema_version(&self) -> Result<Option<String>, DomainError> {
        let conn = self.conn.lock().await;
        conn.query_row(
            "SELECT value FROM meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .optional()
        .map_err(map_sql_err)
    }
}

/// Active SQLite transaction handle returned by [`SqliteStorage::begin`].
///
/// Dropping an uncommitted transaction automatically issues `ROLLBACK`.
pub struct SqliteTransaction<'a> {
    conn: StdMutex<Option<OwnedMutexGuard<Connection>>>,
    _marker: PhantomData<&'a SqliteStorage>,
}

impl fmt::Debug for SqliteTransaction<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let active = self
            .conn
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
        if let Ok(mut slot) = self.conn.lock()
            && let Some(conn) = slot.take()
        {
            let _ = conn.execute_batch("ROLLBACK;");
        }
    }
}

impl SqliteTransaction<'_> {
    fn with_conn<F, R>(&self, f: F) -> Result<R, DomainError>
    where
        F: FnOnce(&Connection) -> Result<R, DomainError>,
    {
        let guard = self
            .conn
            .lock()
            .map_err(|err| DomainError::Storage(format!("transaction lock poisoned: {err}")))?;
        let conn = guard
            .as_deref()
            .ok_or_else(|| DomainError::Storage("transaction already finalized".to_string()))?;
        f(conn)
    }

    fn take_conn(self) -> Result<OwnedMutexGuard<Connection>, DomainError> {
        let mut guard = self
            .conn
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
        let conn = self.conn.clone().lock_owned().await;
        conn.execute_batch("BEGIN IMMEDIATE;")
            .map_err(map_sql_err)?;
        Ok(SqliteTransaction {
            conn: StdMutex::new(Some(conn)),
            _marker: PhantomData,
        })
    }
}

#[async_trait::async_trait]
impl StorageTransaction for SqliteTransaction<'_> {
    async fn load_snapshot(&self) -> Result<Snapshot, DomainError> {
        self.with_conn(|conn| {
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
                .prepare(
                    "SELECT payload FROM orders ORDER BY context ASC, position ASC, item_id ASC",
                )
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
        })
    }

    async fn replace_snapshot(&mut self, snapshot: Snapshot) -> Result<(), DomainError> {
        self.with_conn(|conn| {
            conn.execute_batch("DELETE FROM entities; DELETE FROM user_plans; DELETE FROM orders;")
                .map_err(map_sql_err)?;

            for task in snapshot.tasks {
                upsert_entity(
                    conn,
                    KIND_TASK,
                    &task.id.to_string(),
                    "",
                    &task,
                    task.updated_at.as_millis(),
                )?;
            }
            for plan in snapshot.user_task_plans {
                upsert_plan(conn, &plan)?;
            }
            for project in snapshot.projects {
                upsert_entity(
                    conn,
                    KIND_PROJECT,
                    &project.id.to_string(),
                    "",
                    &project,
                    project.updated_at.as_millis(),
                )?;
            }
            for area in snapshot.areas {
                upsert_entity(
                    conn,
                    KIND_AREA,
                    &area.id.to_string(),
                    "",
                    &area,
                    area.updated_at.as_millis(),
                )?;
            }
            for heading in snapshot.headings {
                upsert_entity(
                    conn,
                    KIND_HEADING,
                    &heading.id.to_string(),
                    &heading.project_id.to_string(),
                    &heading,
                    heading.updated_at.as_millis(),
                )?;
            }
            for item in snapshot.checklist_items {
                upsert_entity(
                    conn,
                    KIND_CHECKLIST_ITEM,
                    &item.id.to_string(),
                    &item.task_id.to_string(),
                    &item,
                    item.updated_at.as_millis(),
                )?;
            }
            for tag in snapshot.tags {
                upsert_entity(
                    conn,
                    KIND_TAG,
                    &tag.id.to_string(),
                    "",
                    &tag,
                    tag.updated_at.as_millis(),
                )?;
            }
            for reminder in snapshot.reminders {
                upsert_entity(
                    conn,
                    KIND_REMINDER,
                    &reminder.id.to_string(),
                    &reminder.task_id.to_string(),
                    &reminder,
                    reminder.updated_at.as_millis(),
                )?;
            }
            for template in snapshot.repeat_templates {
                upsert_entity(
                    conn,
                    KIND_REPEAT_TEMPLATE,
                    &template.id.to_string(),
                    "",
                    &template,
                    template.updated_at.as_millis(),
                )?;
            }
            for entry in snapshot.order_entries {
                upsert_order(conn, &entry)?;
            }
            for ext in snapshot.external_refs {
                upsert_entity(
                    conn,
                    KIND_EXTERNAL_REF,
                    &ext.id.to_string(),
                    &ext.task_id.to_string(),
                    &ext,
                    ext.last_synced_at.map_or(0, |ts| ts.as_millis()),
                )?;
            }
            for grant in snapshot.share_grants {
                let scope_key = serde_json::to_string(&grant.scope)?;
                let id = share_grant_id(&scope_key, grant.user_id);
                upsert_entity(
                    conn,
                    KIND_SHARE_GRANT,
                    &id,
                    &scope_key,
                    &grant,
                    grant.updated_at.as_millis(),
                )?;
            }
            Ok(())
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
        self.with_conn(|conn| {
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
        })
    }

    async fn commit(self) -> Result<(), DomainError> {
        let conn = self.take_conn()?;
        if let Err(err) = conn.execute_batch("COMMIT;") {
            let _ = conn.execute_batch("ROLLBACK;");
            return Err(map_sql_err(err));
        }
        Ok(())
    }

    async fn rollback(self) -> Result<(), DomainError> {
        let conn = self.take_conn()?;
        conn.execute_batch("ROLLBACK;").map_err(map_sql_err)?;
        Ok(())
    }
}

fn configure_and_migrate(conn: &Connection) -> Result<(), DomainError> {
    conn.execute_batch(INIT_PRAGMAS_AND_SCHEMA)
        .map_err(map_sql_err)?;
    conn.execute(
        "INSERT OR IGNORE INTO meta (key, value) VALUES ('schema_version', ?1)",
        params![SCHEMA_VERSION],
    )
    .map_err(map_sql_err)?;
    Ok(())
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

#[cfg(test)]
mod tests {
    use super::*;
    use opending_core::{
        ActionMetadata, ActorId, ActorType, CalendarDate, DomainAction, LifecycleState, OrderKey,
        PlanningBucket, ProcessingState, Timestamp,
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
    async fn sqlite_wal_pragmas_and_roundtrip_persistence() {
        let temp_dir = std::env::temp_dir().join(format!("opending-wal-test-{}", Uuid::now_v7()));
        let db_path = temp_dir.join("opending.sqlite3");

        let storage = SqliteStorage::open(&db_path).expect("open file-backed sqlite db");
        assert_eq!(storage.journal_mode().await.unwrap().to_lowercase(), "wal");
        assert!(storage.foreign_keys_enabled().await.unwrap());
        assert_eq!(storage.busy_timeout_ms().await.unwrap(), 5000);
        assert_eq!(
            storage.schema_version().await.unwrap().as_deref(),
            Some("1")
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
}
