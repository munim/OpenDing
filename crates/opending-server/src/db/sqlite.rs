//! SQLite WAL storage adapter with split writer (`max=1`) and concurrent reader pools.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::str::FromStr;
use std::time::Duration;

use async_trait::async_trait;
use opending_core::sync::order_entity_uuid;
use opending_core::{
    ActorId, Area, AreaId, CalendarDate, ChecklistItem, ChecklistItemId, ExternalRef,
    ExternalRefId, Heading, HeadingId, OccurrenceMeta, OpId, OrderContext, OrderEntry, Project,
    ProjectId, Reminder, ReminderId, RepeatCadence, RepeatTemplate, RepeatTemplateId, ShareGrant,
    ShareScope, Tag, TagId, Task, TaskId, Timestamp, UserId, UserTaskPlan,
};
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteRow, SqliteSynchronous,
};
use sqlx::{Executor, QueryBuilder, Row, Sqlite, SqliteConnection, SqlitePool, Transaction};
use uuid::Uuid;

use crate::config::{ensure_sqlite_parent_dir, is_sqlite_in_memory};
use crate::db::codec::{
    decode_actor_type, decode_external_sync_mode, decode_json, decode_lifecycle,
    decode_order_context, decode_planning, decode_processing, decode_reminder_state,
    decode_repeat_mode, decode_repeat_target, decode_share_role, decode_share_scope,
    decode_task_parent, encode_actor_type, encode_external_sync_mode, encode_json,
    encode_lifecycle, encode_order_context, encode_planning, encode_processing,
    encode_reminder_state, encode_repeat_mode, encode_repeat_target, encode_share_role,
    encode_share_scope, encode_task_parent, fts5_match_query, parse_date, parse_iana_tz, parse_id,
    parse_opt_date, parse_opt_id, parse_opt_order_key, parse_opt_wall_time, parse_order_key,
    parse_wall_time,
};
use crate::db::error::{DbError, DbResult};
use crate::db::models::{
    AppendSyncOpResult, CalendarFeed, CalendarFeedDirection, CompactionWatermark, EmailInbox,
    FieldClock, NewSyncOp, OidcIdentity, PersonalAccessToken, ShareInvite, SyncOpRecord,
    SyncOpStatus, TagParentSourceChange, TagReverseReferences, TagSyncPatch, TaggedItemType,
    TaskSearchHit, User, UserRole, UserSession, Webhook, WebhookDelivery, WebhookDeliveryStatus,
};
use crate::db::repository::{
    IntegrationRepo, Repository, ShareRepo, SyncOpRepo, UserRepo, WorkspaceRepo,
};

static SQLITE_MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations/sqlite");

/// SQLite WAL implementation of [`Repository`].
///
/// Uses a serialized single-connection writer pool alongside a concurrent read-only reader pool
/// for file-backed databases, and a shared single pool for `:memory:` databases.
#[derive(Debug, Clone)]
pub struct SqliteRepository {
    writer: SqlitePool,
    reader: SqlitePool,
}

impl SqliteRepository {
    /// Connects to a SQLite database URL, auto-creates parent directories, configures WAL pragmas,
    /// and applies embedded migrations.
    pub async fn connect(url: &str, reader_connections: u32) -> DbResult<Self> {
        ensure_sqlite_parent_dir(url).map_err(|err| DbError::Connection(err.to_string()))?;
        let in_memory = is_sqlite_in_memory(url);

        let writer_opts = SqliteConnectOptions::from_str(url)
            .map_err(|err| DbError::Connection(err.to_string()))?
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_millis(5000))
            .foreign_keys(true)
            .pragma("temp_store", "MEMORY")
            .pragma("recursive_triggers", "ON");

        let writer = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(writer_opts)
            .await?;

        SQLITE_MIGRATOR.run(&writer).await?;

        let reader = if in_memory {
            writer.clone()
        } else {
            let reader_opts = SqliteConnectOptions::from_str(url)
                .map_err(|err| DbError::Connection(err.to_string()))?
                .create_if_missing(false)
                .journal_mode(SqliteJournalMode::Wal)
                .synchronous(SqliteSynchronous::Normal)
                .busy_timeout(Duration::from_millis(5000))
                .foreign_keys(true)
                .pragma("temp_store", "MEMORY")
                .pragma("query_only", "ON");

            SqlitePoolOptions::new()
                .max_connections(reader_connections.clamp(1, 16))
                .connect_with(reader_opts)
                .await?
        };

        Ok(Self { writer, reader })
    }

    /// Returns a reference to the serialized writer pool (`max_connections = 1`).
    #[must_use]
    pub fn writer_pool(&self) -> &SqlitePool {
        &self.writer
    }

    /// Returns a reference to the concurrent reader pool.
    #[must_use]
    pub fn reader_pool(&self) -> &SqlitePool {
        &self.reader
    }

    async fn replace_item_tags_tx(
        tx: &mut Transaction<'_, Sqlite>,
        item_type: TaggedItemType,
        item_id: &str,
        tag_ids: &[TagId],
    ) -> DbResult<()> {
        sqlx::query("DELETE FROM item_tags WHERE item_type = ? AND item_id = ?")
            .bind(item_type.as_str())
            .bind(item_id)
            .execute(&mut **tx)
            .await?;

        for tag_id in tag_ids {
            sqlx::query(
                "INSERT OR IGNORE INTO item_tags (item_type, item_id, tag_id) VALUES (?, ?, ?)",
            )
            .bind(item_type.as_str())
            .bind(item_id)
            .bind(tag_id.to_string())
            .execute(&mut **tx)
            .await?;
        }
        Ok(())
    }

    async fn load_item_tags_for_one(
        &self,
        item_type: TaggedItemType,
        item_id: &str,
    ) -> DbResult<Vec<TagId>> {
        let rows: Vec<(String,)> = sqlx::query_as(
            "SELECT tag_id FROM item_tags WHERE item_type = ? AND item_id = ? ORDER BY tag_id ASC",
        )
        .bind(item_type.as_str())
        .bind(item_id)
        .fetch_all(&self.reader)
        .await?;

        rows.into_iter()
            .map(|(raw,)| parse_id::<TagId>(&raw, "tag_id"))
            .collect()
    }

    async fn load_item_tags_batch(
        &self,
        item_type: TaggedItemType,
        item_ids: &[String],
    ) -> DbResult<HashMap<String, Vec<TagId>>> {
        if item_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut qb: QueryBuilder<'_, Sqlite> =
            QueryBuilder::new("SELECT item_id, tag_id FROM item_tags WHERE item_type = ");
        qb.push_bind(item_type.as_str());
        qb.push(" AND item_id IN (");
        {
            let mut separated = qb.separated(", ");
            for id in item_ids {
                separated.push_bind(id);
            }
        }
        qb.push(") ORDER BY item_id ASC, tag_id ASC");

        let rows = qb.build().fetch_all(&self.reader).await?;
        let mut map: HashMap<String, Vec<TagId>> = HashMap::new();
        for row in rows {
            let item_id: String = row.try_get("item_id")?;
            let tag_id: String = row.try_get("tag_id")?;
            map.entry(item_id)
                .or_default()
                .push(parse_id::<TagId>(&tag_id, "tag_id")?);
        }
        Ok(map)
    }
}

// ============================================================================
// Row Mappers
// ============================================================================

fn map_user(row: &SqliteRow) -> DbResult<User> {
    Ok(User {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        email: row.try_get("email")?,
        username: row.try_get("username")?,
        display_name: row.try_get("display_name")?,
        password_hash: row.try_get("password_hash")?,
        role: UserRole::from_str(&row.try_get::<String, _>("role")?)?,
        disabled_at: row
            .try_get::<Option<i64>, _>("disabled_at")?
            .map(Timestamp::from_millis),
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_session(row: &SqliteRow) -> DbResult<UserSession> {
    Ok(UserSession {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        user_id: parse_id(&row.try_get::<String, _>("user_id")?, "user_id")?,
        token_hash: row.try_get("token_hash")?,
        user_agent: row.try_get("user_agent")?,
        ip_address: row.try_get("ip_address")?,
        expires_at: Timestamp::from_millis(row.try_get("expires_at")?),
        revoked_at: row
            .try_get::<Option<i64>, _>("revoked_at")?
            .map(Timestamp::from_millis),
        last_used_at: Timestamp::from_millis(row.try_get("last_used_at")?),
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
    })
}

fn map_oidc_identity(row: &SqliteRow) -> DbResult<OidcIdentity> {
    Ok(OidcIdentity {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        user_id: parse_id(&row.try_get::<String, _>("user_id")?, "user_id")?,
        provider: row.try_get("provider")?,
        subject: row.try_get("subject")?,
        email: row.try_get("email")?,
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_pat(row: &SqliteRow) -> DbResult<PersonalAccessToken> {
    let scopes_json: String = row.try_get("scopes_json")?;
    Ok(PersonalAccessToken {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        user_id: parse_id(&row.try_get::<String, _>("user_id")?, "user_id")?,
        name: row.try_get("name")?,
        token_prefix: row.try_get("token_prefix")?,
        token_hash: row.try_get("token_hash")?,
        scopes: decode_json(&scopes_json, "scopes_json")?,
        expires_at: row
            .try_get::<Option<i64>, _>("expires_at")?
            .map(Timestamp::from_millis),
        revoked_at: row
            .try_get::<Option<i64>, _>("revoked_at")?
            .map(Timestamp::from_millis),
        last_used_at: row
            .try_get::<Option<i64>, _>("last_used_at")?
            .map(Timestamp::from_millis),
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
    })
}

fn map_area(row: &SqliteRow, tag_ids: Vec<TagId>) -> DbResult<Area> {
    Ok(Area {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        name: row.try_get("name")?,
        tag_ids,
        created_by: parse_id(&row.try_get::<String, _>("created_by")?, "created_by")?,
        updated_by: parse_id(&row.try_get::<String, _>("updated_by")?, "updated_by")?,
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_project(row: &SqliteRow, tag_ids: Vec<TagId>) -> DbResult<Project> {
    Ok(Project {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        title: row.try_get("title")?,
        notes: row.try_get("notes")?,
        area_id: parse_opt_id(row.try_get("area_id")?, "area_id")?,
        planning: decode_planning(
            &row.try_get::<String, _>("planning_state")?,
            row.try_get("start_date")?,
        )?,
        deadline: parse_opt_date(row.try_get("deadline")?, "deadline")?,
        evening_intent: row.try_get::<bool, _>("evening_intent")?,
        lifecycle: decode_lifecycle(
            &row.try_get::<String, _>("lifecycle_status")?,
            row.try_get("lifecycle_at")?,
        )?,
        logged_at: row
            .try_get::<Option<i64>, _>("logged_at")?
            .map(Timestamp::from_millis),
        trashed_at: row
            .try_get::<Option<i64>, _>("trashed_at")?
            .map(Timestamp::from_millis),
        tag_ids,
        created_by: parse_id(&row.try_get::<String, _>("created_by")?, "created_by")?,
        updated_by: parse_id(&row.try_get::<String, _>("updated_by")?, "updated_by")?,
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_heading(row: &SqliteRow) -> DbResult<Heading> {
    Ok(Heading {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        project_id: parse_id(&row.try_get::<String, _>("project_id")?, "project_id")?,
        title: row.try_get("title")?,
        archived_at: row
            .try_get::<Option<i64>, _>("archived_at")?
            .map(Timestamp::from_millis),
        trashed_at: row
            .try_get::<Option<i64>, _>("trashed_at")?
            .map(Timestamp::from_millis),
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_task(row: &SqliteRow, tag_ids: Vec<TagId>) -> DbResult<Task> {
    let effort_raw: Option<i64> = row.try_get("effort_minutes")?;
    let effort_minutes = effort_raw
        .map(|v| {
            u16::try_from(v)
                .map_err(|_| DbError::Query(format!("effort_minutes out of range: {v}")))
        })
        .transpose()?;

    let template_id: Option<String> = row.try_get("repeat_template_id")?;
    let occurrence_date: Option<String> = row.try_get("occurrence_date")?;
    let repeat_occurrence = match (template_id, occurrence_date) {
        (Some(tid), Some(date)) => Some(OccurrenceMeta {
            template_id: parse_id::<RepeatTemplateId>(&tid, "repeat_template_id")?,
            occurrence_date: parse_date(&date, "occurrence_date")?,
        }),
        (None, None) => None,
        _ => {
            return Err(DbError::Query(
                "inconsistent repeat_template_id / occurrence_date".to_string(),
            ));
        }
    };

    Ok(Task {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        title: row.try_get("title")?,
        notes: row.try_get("notes")?,
        processing: decode_processing(&row.try_get::<String, _>("processing_state")?)?,
        parent: decode_task_parent(
            row.try_get("area_id")?,
            row.try_get("project_id")?,
            row.try_get("heading_id")?,
        )?,
        deadline: parse_opt_date(row.try_get("deadline")?, "deadline")?,
        effort_minutes,
        lifecycle: decode_lifecycle(
            &row.try_get::<String, _>("lifecycle_status")?,
            row.try_get("lifecycle_at")?,
        )?,
        logged_at: row
            .try_get::<Option<i64>, _>("logged_at")?
            .map(Timestamp::from_millis),
        trashed_at: row
            .try_get::<Option<i64>, _>("trashed_at")?
            .map(Timestamp::from_millis),
        assignee_id: parse_opt_id(row.try_get("assignee_id")?, "assignee_id")?,
        created_by: parse_id(&row.try_get::<String, _>("created_by")?, "created_by")?,
        updated_by: parse_id(&row.try_get::<String, _>("updated_by")?, "updated_by")?,
        completed_by: parse_opt_id(row.try_get("completed_by")?, "completed_by")?,
        repeat_occurrence,
        source_url: row.try_get("source_url")?,
        tag_ids,
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_checklist_item(row: &SqliteRow) -> DbResult<ChecklistItem> {
    Ok(ChecklistItem {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        task_id: parse_id(&row.try_get::<String, _>("task_id")?, "task_id")?,
        text: row.try_get("text")?,
        completed: row.try_get("completed")?,
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_tag(row: &SqliteRow) -> DbResult<Tag> {
    let shortcut_raw: Option<i64> = row.try_get("shortcut_slot")?;
    let shortcut_slot = shortcut_raw
        .map(|v| {
            u8::try_from(v).map_err(|_| DbError::Query(format!("shortcut_slot out of range: {v}")))
        })
        .transpose()?;
    Ok(Tag {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        name: row.try_get("name")?,
        parent_id: parse_opt_id(row.try_get("parent_id")?, "parent_id")?,
        shortcut_slot,
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_reminder(row: &SqliteRow) -> DbResult<Reminder> {
    Ok(Reminder {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        task_id: parse_id(&row.try_get::<String, _>("task_id")?, "task_id")?,
        time: parse_wall_time(&row.try_get::<String, _>("local_time")?, "local_time")?,
        timezone: parse_iana_tz(&row.try_get::<String, _>("timezone")?, "timezone")?,
        state: decode_reminder_state(
            &row.try_get::<String, _>("state_status")?,
            row.try_get("state_at")?,
        )?,
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_repeat_template(row: &SqliteRow) -> DbResult<RepeatTemplate> {
    let cadence_json: String = row.try_get("cadence_json")?;
    let cadence: RepeatCadence = decode_json(&cadence_json, "cadence_json")?;
    let offset_raw: Option<i64> = row.try_get("deadline_offset_days")?;
    let deadline_offset_days = offset_raw
        .map(|v| {
            u16::try_from(v)
                .map_err(|_| DbError::Query(format!("deadline_offset_days out of range: {v}")))
        })
        .transpose()?;

    Ok(RepeatTemplate {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        target_kind: decode_repeat_target(&row.try_get::<String, _>("target_kind")?)?,
        title: row.try_get("title")?,
        notes: row.try_get("notes")?,
        parent: decode_task_parent(
            row.try_get("area_id")?,
            row.try_get("project_id")?,
            row.try_get("heading_id")?,
        )?,
        mode: decode_repeat_mode(&row.try_get::<String, _>("mode")?)?,
        cadence,
        deadline_offset_days,
        reminder_time: parse_opt_wall_time(row.try_get("reminder_time")?, "reminder_time")?,
        end_date: parse_opt_date(row.try_get("end_date")?, "end_date")?,
        paused: row.try_get("paused")?,
        stopped_at: row
            .try_get::<Option<i64>, _>("stopped_at")?
            .map(Timestamp::from_millis),
        created_by: parse_id(&row.try_get::<String, _>("created_by")?, "created_by")?,
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_user_task_plan(row: &SqliteRow) -> DbResult<UserTaskPlan> {
    Ok(UserTaskPlan {
        user_id: parse_id(&row.try_get::<String, _>("user_id")?, "user_id")?,
        task_id: parse_id(&row.try_get::<String, _>("task_id")?, "task_id")?,
        planning: decode_planning(
            &row.try_get::<String, _>("planning_state")?,
            row.try_get("start_date")?,
        )?,
        evening_intent: row.try_get("evening_intent")?,
        today_order: parse_opt_order_key(row.try_get("today_order")?, "today_order")?,
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_order_entry(row: &SqliteRow) -> DbResult<OrderEntry> {
    Ok(OrderEntry {
        context: decode_order_context(
            &row.try_get::<String, _>("context_kind")?,
            &row.try_get::<String, _>("context_id")?,
        )?,
        item_id: parse_id(&row.try_get::<String, _>("item_id")?, "item_id")?,
        position: parse_order_key(&row.try_get::<String, _>("position")?, "position")?,
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_share_grant(row: &SqliteRow) -> DbResult<ShareGrant> {
    Ok(ShareGrant {
        scope: decode_share_scope(
            &row.try_get::<String, _>("resource_type")?,
            &row.try_get::<String, _>("resource_id")?,
        )?,
        user_id: parse_id(&row.try_get::<String, _>("user_id")?, "user_id")?,
        role: decode_share_role(&row.try_get::<String, _>("role")?)?,
        granted_by: parse_id(&row.try_get::<String, _>("granted_by")?, "granted_by")?,
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_share_invite(row: &SqliteRow) -> DbResult<ShareInvite> {
    let max_uses_raw: Option<i64> = row.try_get("max_uses")?;
    let max_uses = max_uses_raw
        .map(|v| u32::try_from(v).map_err(|_| DbError::Query(format!("invalid max_uses: {v}"))))
        .transpose()?;
    let use_count_raw: i64 = row.try_get("use_count")?;
    let use_count = u32::try_from(use_count_raw)
        .map_err(|_| DbError::Query(format!("invalid use_count: {use_count_raw}")))?;

    Ok(ShareInvite {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        scope: decode_share_scope(
            &row.try_get::<String, _>("resource_type")?,
            &row.try_get::<String, _>("resource_id")?,
        )?,
        role: decode_share_role(&row.try_get::<String, _>("role")?)?,
        token_hash: row.try_get("token_hash")?,
        created_by: parse_id(&row.try_get::<String, _>("created_by")?, "created_by")?,
        max_uses,
        use_count,
        expires_at: row
            .try_get::<Option<i64>, _>("expires_at")?
            .map(Timestamp::from_millis),
        revoked_at: row
            .try_get::<Option<i64>, _>("revoked_at")?
            .map(Timestamp::from_millis),
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
    })
}

fn map_sync_op(row: &SqliteRow) -> DbResult<SyncOpRecord> {
    Ok(SyncOpRecord {
        server_seq: row.try_get("server_seq")?,
        op_id: parse_id::<OpId>(&row.try_get::<String, _>("op_id")?, "op_id")?,
        scope_key: row.try_get("scope_key")?,
        entity_type: row.try_get("entity_type")?,
        entity_id: row.try_get("entity_id")?,
        actor_id: parse_id::<ActorId>(&row.try_get::<String, _>("actor_id")?, "actor_id")?,
        actor_type: decode_actor_type(&row.try_get::<String, _>("actor_type")?)?,
        client_timestamp: Timestamp::from_millis(row.try_get("client_timestamp")?),
        payload_json: row.try_get("payload_json")?,
        received_at: Timestamp::from_millis(row.try_get("received_at")?),
    })
}

fn map_field_clock(row: &SqliteRow) -> DbResult<FieldClock> {
    Ok(FieldClock {
        entity_type: row.try_get("entity_type")?,
        entity_id: row.try_get("entity_id")?,
        field_name: row.try_get("field_name")?,
        hlc_timestamp: Timestamp::from_millis(row.try_get("hlc_timestamp")?),
        actor_id: parse_id::<ActorId>(&row.try_get::<String, _>("actor_id")?, "actor_id")?,
        op_id: parse_id::<OpId>(&row.try_get::<String, _>("op_id")?, "op_id")?,
    })
}

fn map_external_ref(row: &SqliteRow) -> DbResult<ExternalRef> {
    Ok(ExternalRef {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        task_id: parse_id(&row.try_get::<String, _>("task_id")?, "task_id")?,
        provider: row.try_get("provider")?,
        external_id: row.try_get("external_id")?,
        external_url: row.try_get("external_url")?,
        remote_status: row.try_get("remote_status")?,
        sync_mode: decode_external_sync_mode(&row.try_get::<String, _>("sync_mode")?)?,
        last_synced_at: row
            .try_get::<Option<i64>, _>("last_synced_at")?
            .map(Timestamp::from_millis),
    })
}

fn map_calendar_feed(row: &SqliteRow) -> DbResult<CalendarFeed> {
    Ok(CalendarFeed {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        user_id: parse_id(&row.try_get::<String, _>("user_id")?, "user_id")?,
        direction: CalendarFeedDirection::from_str(&row.try_get::<String, _>("direction")?)?,
        name: row.try_get("name")?,
        source_url: row.try_get("source_url")?,
        token_hash: row.try_get("token_hash")?,
        enabled: row.try_get("enabled")?,
        etag: row.try_get("etag")?,
        last_synced_at: row
            .try_get::<Option<i64>, _>("last_synced_at")?
            .map(Timestamp::from_millis),
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_webhook(row: &SqliteRow) -> DbResult<Webhook> {
    let events_json: String = row.try_get("events_json")?;
    Ok(Webhook {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        user_id: parse_id(&row.try_get::<String, _>("user_id")?, "user_id")?,
        url: row.try_get("url")?,
        secret: row.try_get("secret")?,
        events: decode_json(&events_json, "events_json")?,
        enabled: row.try_get("enabled")?,
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

fn map_webhook_delivery(row: &SqliteRow) -> DbResult<WebhookDelivery> {
    let attempt_raw: i64 = row.try_get("attempt_count")?;
    let attempt_count = u32::try_from(attempt_raw)
        .map_err(|_| DbError::Query(format!("invalid attempt_count: {attempt_raw}")))?;
    let status_raw: Option<i64> = row.try_get("response_status")?;
    let response_status = status_raw
        .map(|v| {
            u16::try_from(v).map_err(|_| DbError::Query(format!("invalid response_status: {v}")))
        })
        .transpose()?;

    Ok(WebhookDelivery {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        webhook_id: parse_id(&row.try_get::<String, _>("webhook_id")?, "webhook_id")?,
        event_type: row.try_get("event_type")?,
        payload_json: row.try_get("payload_json")?,
        status: WebhookDeliveryStatus::from_str(&row.try_get::<String, _>("status")?)?,
        attempt_count,
        response_status,
        response_body: row.try_get("response_body")?,
        next_attempt_at: row
            .try_get::<Option<i64>, _>("next_attempt_at")?
            .map(Timestamp::from_millis),
        delivered_at: row
            .try_get::<Option<i64>, _>("delivered_at")?
            .map(Timestamp::from_millis),
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
    })
}

fn map_email_inbox(row: &SqliteRow) -> DbResult<EmailInbox> {
    Ok(EmailInbox {
        id: parse_id(&row.try_get::<String, _>("id")?, "id")?,
        user_id: parse_id(&row.try_get::<String, _>("user_id")?, "user_id")?,
        address_token_hash: row.try_get("address_token_hash")?,
        label: row.try_get("label")?,
        target_project_id: parse_opt_id(row.try_get("target_project_id")?, "target_project_id")?,
        enabled: row.try_get("enabled")?,
        created_at: Timestamp::from_millis(row.try_get("created_at")?),
        updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
    })
}

// ============================================================================
// UserRepo
// ============================================================================

#[async_trait]
impl UserRepo for SqliteRepository {
    async fn create_user(&self, user: &User) -> DbResult<()> {
        let email = user.email.trim().to_ascii_lowercase();
        sqlx::query(
            "INSERT INTO users (id, email, username, display_name, password_hash, role, disabled_at, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(user.id.to_string())
        .bind(email)
        .bind(&user.username)
        .bind(&user.display_name)
        .bind(&user.password_hash)
        .bind(user.role.as_str())
        .bind(user.disabled_at.map(|t| t.as_millis()))
        .bind(user.created_at.as_millis())
        .bind(user.updated_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn update_user(&self, user: &User) -> DbResult<()> {
        let email = user.email.trim().to_ascii_lowercase();
        let res = sqlx::query(
            "UPDATE users
             SET email = ?, username = ?, display_name = ?, password_hash = ?, role = ?, disabled_at = ?, updated_at = ?
             WHERE id = ?",
        )
        .bind(email)
        .bind(&user.username)
        .bind(&user.display_name)
        .bind(&user.password_hash)
        .bind(user.role.as_str())
        .bind(user.disabled_at.map(|t| t.as_millis()))
        .bind(user.updated_at.as_millis())
        .bind(user.id.to_string())
        .execute(&self.writer)
        .await?;
        if res.rows_affected() == 0 {
            return Err(DbError::NotFound(format!("user {}", user.id)));
        }
        Ok(())
    }

    async fn get_user_by_id(&self, user_id: UserId) -> DbResult<Option<User>> {
        let row = sqlx::query("SELECT * FROM users WHERE id = ?")
            .bind(user_id.to_string())
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_user).transpose()
    }

    async fn get_user_by_email(&self, email: &str) -> DbResult<Option<User>> {
        let normalized = email.trim().to_ascii_lowercase();
        let row = sqlx::query("SELECT * FROM users WHERE email = ?")
            .bind(normalized)
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_user).transpose()
    }

    async fn get_user_by_username(&self, username: &str) -> DbResult<Option<User>> {
        let row = sqlx::query("SELECT * FROM users WHERE username = ?")
            .bind(username)
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_user).transpose()
    }

    async fn list_users(&self) -> DbResult<Vec<User>> {
        let rows = sqlx::query("SELECT * FROM users ORDER BY created_at ASC, id ASC")
            .fetch_all(&self.reader)
            .await?;
        rows.iter().map(map_user).collect()
    }

    async fn delete_user(&self, user_id: UserId) -> DbResult<bool> {
        let res = sqlx::query("DELETE FROM users WHERE id = ?")
            .bind(user_id.to_string())
            .execute(&self.writer)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn create_session(&self, session: &UserSession) -> DbResult<()> {
        sqlx::query(
            "INSERT INTO user_sessions (id, user_id, token_hash, user_agent, ip_address, expires_at, revoked_at, last_used_at, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(session.id.to_string())
        .bind(session.user_id.to_string())
        .bind(&session.token_hash)
        .bind(&session.user_agent)
        .bind(&session.ip_address)
        .bind(session.expires_at.as_millis())
        .bind(session.revoked_at.map(|t| t.as_millis()))
        .bind(session.last_used_at.as_millis())
        .bind(session.created_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn get_session_by_token_hash(&self, token_hash: &str) -> DbResult<Option<UserSession>> {
        let row = sqlx::query("SELECT * FROM user_sessions WHERE token_hash = ?")
            .bind(token_hash)
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_session).transpose()
    }

    async fn list_user_sessions(&self, user_id: UserId) -> DbResult<Vec<UserSession>> {
        let rows = sqlx::query(
            "SELECT * FROM user_sessions WHERE user_id = ? ORDER BY created_at DESC, id ASC",
        )
        .bind(user_id.to_string())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_session).collect()
    }

    async fn touch_session(&self, session_id: Uuid, used_at: Timestamp) -> DbResult<bool> {
        let res = sqlx::query(
            "UPDATE user_sessions SET last_used_at = ? WHERE id = ? AND revoked_at IS NULL",
        )
        .bind(used_at.as_millis())
        .bind(session_id.to_string())
        .execute(&self.writer)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn revoke_session(&self, session_id: Uuid, revoked_at: Timestamp) -> DbResult<bool> {
        let res = sqlx::query(
            "UPDATE user_sessions SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
        )
        .bind(revoked_at.as_millis())
        .bind(session_id.to_string())
        .execute(&self.writer)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn revoke_all_user_sessions(
        &self,
        user_id: UserId,
        revoked_at: Timestamp,
    ) -> DbResult<u64> {
        let res = sqlx::query(
            "UPDATE user_sessions SET revoked_at = ? WHERE user_id = ? AND revoked_at IS NULL",
        )
        .bind(revoked_at.as_millis())
        .bind(user_id.to_string())
        .execute(&self.writer)
        .await?;
        Ok(res.rows_affected())
    }

    async fn create_oidc_identity(&self, identity: &OidcIdentity) -> DbResult<()> {
        sqlx::query(
            "INSERT INTO oidc_identities (id, user_id, provider, subject, email, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(identity.id.to_string())
        .bind(identity.user_id.to_string())
        .bind(&identity.provider)
        .bind(&identity.subject)
        .bind(&identity.email)
        .bind(identity.created_at.as_millis())
        .bind(identity.updated_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn get_oidc_identity(
        &self,
        provider: &str,
        subject: &str,
    ) -> DbResult<Option<OidcIdentity>> {
        let row = sqlx::query("SELECT * FROM oidc_identities WHERE provider = ? AND subject = ?")
            .bind(provider)
            .bind(subject)
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_oidc_identity).transpose()
    }

    async fn list_oidc_identities(&self, user_id: UserId) -> DbResult<Vec<OidcIdentity>> {
        let rows = sqlx::query(
            "SELECT * FROM oidc_identities WHERE user_id = ? ORDER BY created_at ASC, id ASC",
        )
        .bind(user_id.to_string())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_oidc_identity).collect()
    }

    async fn delete_oidc_identity(&self, id: Uuid) -> DbResult<bool> {
        let res = sqlx::query("DELETE FROM oidc_identities WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.writer)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn create_pat(&self, pat: &PersonalAccessToken) -> DbResult<()> {
        let scopes_json = encode_json(&pat.scopes, "scopes")?;
        sqlx::query(
            "INSERT INTO personal_access_tokens
             (id, user_id, name, token_prefix, token_hash, scopes_json, expires_at, revoked_at, last_used_at, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(pat.id.to_string())
        .bind(pat.user_id.to_string())
        .bind(&pat.name)
        .bind(&pat.token_prefix)
        .bind(&pat.token_hash)
        .bind(scopes_json)
        .bind(pat.expires_at.map(|t| t.as_millis()))
        .bind(pat.revoked_at.map(|t| t.as_millis()))
        .bind(pat.last_used_at.map(|t| t.as_millis()))
        .bind(pat.created_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn get_pat_by_token_hash(
        &self,
        token_hash: &str,
    ) -> DbResult<Option<PersonalAccessToken>> {
        let row = sqlx::query("SELECT * FROM personal_access_tokens WHERE token_hash = ?")
            .bind(token_hash)
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_pat).transpose()
    }

    async fn list_pats(&self, user_id: UserId) -> DbResult<Vec<PersonalAccessToken>> {
        let rows = sqlx::query(
            "SELECT * FROM personal_access_tokens WHERE user_id = ? ORDER BY created_at DESC, id ASC",
        )
        .bind(user_id.to_string())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_pat).collect()
    }

    async fn touch_pat(&self, pat_id: Uuid, used_at: Timestamp) -> DbResult<bool> {
        let res = sqlx::query(
            "UPDATE personal_access_tokens SET last_used_at = ? WHERE id = ? AND revoked_at IS NULL",
        )
        .bind(used_at.as_millis())
        .bind(pat_id.to_string())
        .execute(&self.writer)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn revoke_pat(&self, pat_id: Uuid, revoked_at: Timestamp) -> DbResult<bool> {
        let res = sqlx::query(
            "UPDATE personal_access_tokens SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
        )
        .bind(revoked_at.as_millis())
        .bind(pat_id.to_string())
        .execute(&self.writer)
        .await?;
        Ok(res.rows_affected() > 0)
    }
}

// ============================================================================
// WorkspaceRepo
// ============================================================================

#[async_trait]
impl WorkspaceRepo for SqliteRepository {
    async fn upsert_area(&self, owner_id: UserId, area: &Area) -> DbResult<()> {
        let id = area.id.to_string();
        let mut tx = self.writer.begin().await?;
        sqlx::query(
            "INSERT INTO areas (id, owner_id, name, created_by, updated_by, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                 owner_id = excluded.owner_id,
                 name = excluded.name,
                 updated_by = excluded.updated_by,
                 updated_at = excluded.updated_at",
        )
        .bind(&id)
        .bind(owner_id.to_string())
        .bind(&area.name)
        .bind(area.created_by.to_string())
        .bind(area.updated_by.to_string())
        .bind(area.created_at.as_millis())
        .bind(area.updated_at.as_millis())
        .execute(&mut *tx)
        .await?;

        Self::replace_item_tags_tx(&mut tx, TaggedItemType::Area, &id, &area.tag_ids).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn get_area(&self, area_id: AreaId) -> DbResult<Option<Area>> {
        let id = area_id.to_string();
        let row = sqlx::query("SELECT * FROM areas WHERE id = ?")
            .bind(&id)
            .fetch_optional(&self.reader)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let tag_ids = self
            .load_item_tags_for_one(TaggedItemType::Area, &id)
            .await?;
        Ok(Some(map_area(&row, tag_ids)?))
    }

    async fn list_areas_by_owner(&self, owner_id: UserId) -> DbResult<Vec<Area>> {
        let rows =
            sqlx::query("SELECT * FROM areas WHERE owner_id = ? ORDER BY created_at ASC, id ASC")
                .bind(owner_id.to_string())
                .fetch_all(&self.reader)
                .await?;
        let ids: Vec<String> = rows
            .iter()
            .map(|r| r.try_get::<String, _>("id"))
            .collect::<Result<_, _>>()?;
        let mut tags_map = self
            .load_item_tags_batch(TaggedItemType::Area, &ids)
            .await?;
        rows.iter()
            .map(|row| {
                let id: String = row.try_get("id")?;
                let tag_ids = tags_map.remove(&id).unwrap_or_default();
                map_area(row, tag_ids)
            })
            .collect()
    }

    async fn delete_area(&self, area_id: AreaId) -> DbResult<bool> {
        let id = area_id.to_string();
        let mut tx = self.writer.begin().await?;
        sqlx::query("DELETE FROM item_tags WHERE item_type = 'area' AND item_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM resource_shares WHERE resource_type = 'area' AND resource_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM share_invites WHERE resource_type = 'area' AND resource_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "DELETE FROM order_entries WHERE (context_kind = 'area' AND context_id = ?) OR item_id = ?",
        )
        .bind(&id)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
        let res = sqlx::query("DELETE FROM areas WHERE id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    async fn upsert_project(&self, owner_id: UserId, project: &Project) -> DbResult<()> {
        let id = project.id.to_string();
        let (planning_state, start_date) = encode_planning(project.planning);
        let (lifecycle_status, lifecycle_at) = encode_lifecycle(project.lifecycle);

        let mut tx = self.writer.begin().await?;
        sqlx::query(
            "INSERT INTO projects (
                 id, owner_id, area_id, title, notes, planning_state, start_date, deadline,
                 evening_intent, lifecycle_status, lifecycle_at, logged_at, trashed_at,
                 created_by, updated_by, created_at, updated_at
             )
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                 owner_id = excluded.owner_id,
                 area_id = excluded.area_id,
                 title = excluded.title,
                 notes = excluded.notes,
                 planning_state = excluded.planning_state,
                 start_date = excluded.start_date,
                 deadline = excluded.deadline,
                 evening_intent = excluded.evening_intent,
                 lifecycle_status = excluded.lifecycle_status,
                 lifecycle_at = excluded.lifecycle_at,
                 logged_at = excluded.logged_at,
                 trashed_at = excluded.trashed_at,
                 updated_by = excluded.updated_by,
                 updated_at = excluded.updated_at",
        )
        .bind(&id)
        .bind(owner_id.to_string())
        .bind(project.area_id.map(|a| a.to_string()))
        .bind(&project.title)
        .bind(&project.notes)
        .bind(planning_state)
        .bind(start_date)
        .bind(project.deadline.map(|d| d.to_string()))
        .bind(project.evening_intent)
        .bind(lifecycle_status)
        .bind(lifecycle_at)
        .bind(project.logged_at.map(|t| t.as_millis()))
        .bind(project.trashed_at.map(|t| t.as_millis()))
        .bind(project.created_by.to_string())
        .bind(project.updated_by.to_string())
        .bind(project.created_at.as_millis())
        .bind(project.updated_at.as_millis())
        .execute(&mut *tx)
        .await?;

        Self::replace_item_tags_tx(&mut tx, TaggedItemType::Project, &id, &project.tag_ids).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn get_project(&self, project_id: ProjectId) -> DbResult<Option<Project>> {
        let id = project_id.to_string();
        let row = sqlx::query("SELECT * FROM projects WHERE id = ?")
            .bind(&id)
            .fetch_optional(&self.reader)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let tag_ids = self
            .load_item_tags_for_one(TaggedItemType::Project, &id)
            .await?;
        Ok(Some(map_project(&row, tag_ids)?))
    }

    async fn list_projects_by_owner(
        &self,
        owner_id: UserId,
        include_trashed: bool,
    ) -> DbResult<Vec<Project>> {
        let sql = if include_trashed {
            "SELECT * FROM projects WHERE owner_id = ? ORDER BY created_at ASC, id ASC"
        } else {
            "SELECT * FROM projects WHERE owner_id = ? AND trashed_at IS NULL ORDER BY created_at ASC, id ASC"
        };
        let rows = sqlx::query(sql)
            .bind(owner_id.to_string())
            .fetch_all(&self.reader)
            .await?;
        let ids: Vec<String> = rows
            .iter()
            .map(|r| r.try_get::<String, _>("id"))
            .collect::<Result<_, _>>()?;
        let mut tags_map = self
            .load_item_tags_batch(TaggedItemType::Project, &ids)
            .await?;
        rows.iter()
            .map(|row| {
                let id: String = row.try_get("id")?;
                let tag_ids = tags_map.remove(&id).unwrap_or_default();
                map_project(row, tag_ids)
            })
            .collect()
    }

    async fn delete_project(&self, project_id: ProjectId) -> DbResult<bool> {
        let id = project_id.to_string();
        let mut tx = self.writer.begin().await?;
        sqlx::query("DELETE FROM item_tags WHERE item_type = 'project' AND item_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "DELETE FROM resource_shares WHERE resource_type = 'project' AND resource_id = ?",
        )
        .bind(&id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM share_invites WHERE resource_type = 'project' AND resource_id = ?",
        )
        .bind(&id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM order_entries
             WHERE (context_kind = 'project' AND context_id = ?)
                OR item_id = ?
                OR (context_kind = 'heading' AND context_id IN (SELECT id FROM headings WHERE project_id = ?))
                OR item_id IN (SELECT id FROM headings WHERE project_id = ?)",
        )
        .bind(&id)
        .bind(&id)
        .bind(&id)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "DELETE FROM heading_trash_links
             WHERE heading_id IN (SELECT id FROM headings WHERE project_id = ?)",
        )
        .bind(&id)
        .execute(&mut *tx)
        .await?;
        let res = sqlx::query("DELETE FROM projects WHERE id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    async fn upsert_heading(&self, heading: &Heading) -> DbResult<()> {
        sqlx::query(
            "INSERT INTO headings (id, project_id, title, archived_at, trashed_at, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                 project_id = excluded.project_id,
                 title = excluded.title,
                 archived_at = excluded.archived_at,
                 trashed_at = excluded.trashed_at,
                 updated_at = excluded.updated_at",
        )
        .bind(heading.id.to_string())
        .bind(heading.project_id.to_string())
        .bind(&heading.title)
        .bind(heading.archived_at.map(|t| t.as_millis()))
        .bind(heading.trashed_at.map(|t| t.as_millis()))
        .bind(heading.created_at.as_millis())
        .bind(heading.updated_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn get_heading(&self, heading_id: HeadingId) -> DbResult<Option<Heading>> {
        let row = sqlx::query("SELECT * FROM headings WHERE id = ?")
            .bind(heading_id.to_string())
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_heading).transpose()
    }

    async fn list_headings_by_project(&self, project_id: ProjectId) -> DbResult<Vec<Heading>> {
        let rows = sqlx::query(
            "SELECT * FROM headings WHERE project_id = ? ORDER BY created_at ASC, id ASC",
        )
        .bind(project_id.to_string())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_heading).collect()
    }

    async fn delete_heading(&self, heading_id: HeadingId) -> DbResult<bool> {
        let id = heading_id.to_string();
        let mut tx = self.writer.begin().await?;
        sqlx::query("DELETE FROM heading_trash_links WHERE heading_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "DELETE FROM order_entries WHERE (context_kind = 'heading' AND context_id = ?) OR item_id = ?",
        )
        .bind(&id)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
        let res = sqlx::query("DELETE FROM headings WHERE id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    async fn set_heading_trash_links(
        &self,
        heading_id: HeadingId,
        task_ids: &[TaskId],
    ) -> DbResult<()> {
        let hid = heading_id.to_string();
        let unique: BTreeSet<TaskId> = task_ids.iter().copied().collect();
        let mut tx = self.writer.begin().await?;
        sqlx::query("DELETE FROM heading_trash_links WHERE heading_id = ?")
            .bind(&hid)
            .execute(&mut *tx)
            .await?;
        for tid in unique {
            sqlx::query(
                "INSERT INTO heading_trash_links (heading_id, task_id)
                 VALUES (?, ?)
                 ON CONFLICT(heading_id, task_id) DO NOTHING",
            )
            .bind(&hid)
            .bind(tid.to_string())
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    async fn list_heading_trash_links(&self, heading_id: HeadingId) -> DbResult<Vec<TaskId>> {
        let rows = sqlx::query(
            "SELECT task_id FROM heading_trash_links WHERE heading_id = ? ORDER BY task_id ASC",
        )
        .bind(heading_id.to_string())
        .fetch_all(&self.reader)
        .await?;
        let mut task_ids: Vec<TaskId> = rows
            .iter()
            .map(|row| parse_id::<TaskId>(&row.try_get::<String, _>("task_id")?, "task_id"))
            .collect::<DbResult<_>>()?;
        task_ids.sort();
        Ok(task_ids)
    }

    async fn find_heading_trash_link_for_task(
        &self,
        task_id: TaskId,
    ) -> DbResult<Option<HeadingId>> {
        let row = sqlx::query(
            "SELECT heading_id FROM heading_trash_links WHERE task_id = ? ORDER BY heading_id ASC LIMIT 1",
        )
        .bind(task_id.to_string())
        .fetch_optional(&self.reader)
        .await?;
        row.map(|r| parse_id::<HeadingId>(&r.try_get::<String, _>("heading_id")?, "heading_id"))
            .transpose()
    }

    async fn clear_heading_trash_links(&self, heading_id: HeadingId) -> DbResult<()> {
        sqlx::query("DELETE FROM heading_trash_links WHERE heading_id = ?")
            .bind(heading_id.to_string())
            .execute(&self.writer)
            .await?;
        Ok(())
    }

    async fn upsert_task(&self, owner_id: UserId, task: &Task) -> DbResult<()> {
        let id = task.id.to_string();
        let (area_id, project_id, heading_id) = encode_task_parent(task.parent);
        let (lifecycle_status, lifecycle_at) = encode_lifecycle(task.lifecycle);
        let (repeat_template_id, occurrence_date) = match task.repeat_occurrence {
            Some(meta) => (
                Some(meta.template_id.to_string()),
                Some(meta.occurrence_date.to_string()),
            ),
            None => (None, None),
        };

        let mut tx = self.writer.begin().await?;
        sqlx::query(
            "INSERT INTO tasks (
                 id, owner_id, title, notes, processing_state, area_id, project_id, heading_id,
                 deadline, effort_minutes, lifecycle_status, lifecycle_at, logged_at, trashed_at,
                 assignee_id, created_by, updated_by, completed_by, repeat_template_id,
                 occurrence_date, source_url, created_at, updated_at
             )
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                 owner_id = excluded.owner_id,
                 title = excluded.title,
                 notes = excluded.notes,
                 processing_state = excluded.processing_state,
                 area_id = excluded.area_id,
                 project_id = excluded.project_id,
                 heading_id = excluded.heading_id,
                 deadline = excluded.deadline,
                 effort_minutes = excluded.effort_minutes,
                 lifecycle_status = excluded.lifecycle_status,
                 lifecycle_at = excluded.lifecycle_at,
                 logged_at = excluded.logged_at,
                 trashed_at = excluded.trashed_at,
                 assignee_id = excluded.assignee_id,
                 updated_by = excluded.updated_by,
                 completed_by = excluded.completed_by,
                 repeat_template_id = excluded.repeat_template_id,
                 occurrence_date = excluded.occurrence_date,
                 source_url = excluded.source_url,
                 updated_at = excluded.updated_at",
        )
        .bind(&id)
        .bind(owner_id.to_string())
        .bind(&task.title)
        .bind(&task.notes)
        .bind(encode_processing(task.processing))
        .bind(area_id)
        .bind(project_id)
        .bind(heading_id)
        .bind(task.deadline.map(|d| d.to_string()))
        .bind(task.effort_minutes.map(i64::from))
        .bind(lifecycle_status)
        .bind(lifecycle_at)
        .bind(task.logged_at.map(|t| t.as_millis()))
        .bind(task.trashed_at.map(|t| t.as_millis()))
        .bind(task.assignee_id.map(|u| u.to_string()))
        .bind(task.created_by.to_string())
        .bind(task.updated_by.to_string())
        .bind(task.completed_by.map(|u| u.to_string()))
        .bind(repeat_template_id)
        .bind(occurrence_date)
        .bind(&task.source_url)
        .bind(task.created_at.as_millis())
        .bind(task.updated_at.as_millis())
        .execute(&mut *tx)
        .await?;

        Self::replace_item_tags_tx(&mut tx, TaggedItemType::Task, &id, &task.tag_ids).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn get_task(&self, task_id: TaskId) -> DbResult<Option<Task>> {
        let id = task_id.to_string();
        let row = sqlx::query("SELECT * FROM tasks WHERE id = ?")
            .bind(&id)
            .fetch_optional(&self.reader)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let tag_ids = self
            .load_item_tags_for_one(TaggedItemType::Task, &id)
            .await?;
        Ok(Some(map_task(&row, tag_ids)?))
    }

    async fn list_tasks_by_owner(
        &self,
        owner_id: UserId,
        include_trashed: bool,
    ) -> DbResult<Vec<Task>> {
        let sql = if include_trashed {
            "SELECT * FROM tasks WHERE owner_id = ? ORDER BY created_at ASC, id ASC"
        } else {
            "SELECT * FROM tasks WHERE owner_id = ? AND trashed_at IS NULL ORDER BY created_at ASC, id ASC"
        };
        let rows = sqlx::query(sql)
            .bind(owner_id.to_string())
            .fetch_all(&self.reader)
            .await?;
        let ids: Vec<String> = rows
            .iter()
            .map(|r| r.try_get::<String, _>("id"))
            .collect::<Result<_, _>>()?;
        let mut tags_map = self
            .load_item_tags_batch(TaggedItemType::Task, &ids)
            .await?;
        rows.iter()
            .map(|row| {
                let id: String = row.try_get("id")?;
                let tag_ids = tags_map.remove(&id).unwrap_or_default();
                map_task(row, tag_ids)
            })
            .collect()
    }

    async fn list_tasks_by_project(
        &self,
        project_id: ProjectId,
        heading_id: Option<HeadingId>,
        include_trashed: bool,
    ) -> DbResult<Vec<Task>> {
        let mut qb: QueryBuilder<'_, Sqlite> =
            QueryBuilder::new("SELECT * FROM tasks WHERE project_id = ");
        qb.push_bind(project_id.to_string());
        if let Some(hid) = heading_id {
            qb.push(" AND heading_id = ");
            qb.push_bind(hid.to_string());
        }
        if !include_trashed {
            qb.push(" AND trashed_at IS NULL");
        }
        qb.push(" ORDER BY created_at ASC, id ASC");

        let rows = qb.build().fetch_all(&self.reader).await?;
        let ids: Vec<String> = rows
            .iter()
            .map(|r| r.try_get::<String, _>("id"))
            .collect::<Result<_, _>>()?;
        let mut tags_map = self
            .load_item_tags_batch(TaggedItemType::Task, &ids)
            .await?;
        rows.iter()
            .map(|row| {
                let id: String = row.try_get("id")?;
                let tag_ids = tags_map.remove(&id).unwrap_or_default();
                map_task(row, tag_ids)
            })
            .collect()
    }

    async fn delete_task(&self, task_id: TaskId) -> DbResult<bool> {
        let id = task_id.to_string();
        let mut tx = self.writer.begin().await?;
        sqlx::query("DELETE FROM item_tags WHERE item_type = 'task' AND item_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "DELETE FROM order_entries WHERE (context_kind = 'checklist' AND context_id = ?) OR item_id = ?",
        )
        .bind(&id)
        .bind(&id)
        .execute(&mut *tx)
        .await?;
        let res = sqlx::query("DELETE FROM tasks WHERE id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    async fn upsert_checklist_item(&self, item: &ChecklistItem) -> DbResult<()> {
        sqlx::query(
            "INSERT INTO checklist_items (id, task_id, text, completed, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                 task_id = excluded.task_id,
                 text = excluded.text,
                 completed = excluded.completed,
                 updated_at = excluded.updated_at",
        )
        .bind(item.id.to_string())
        .bind(item.task_id.to_string())
        .bind(&item.text)
        .bind(item.completed)
        .bind(item.created_at.as_millis())
        .bind(item.updated_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn list_checklist_items(&self, task_id: TaskId) -> DbResult<Vec<ChecklistItem>> {
        let rows = sqlx::query(
            "SELECT * FROM checklist_items WHERE task_id = ? ORDER BY created_at ASC, id ASC",
        )
        .bind(task_id.to_string())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_checklist_item).collect()
    }

    async fn delete_checklist_item(&self, item_id: ChecklistItemId) -> DbResult<bool> {
        let id = item_id.to_string();
        let mut tx = self.writer.begin().await?;
        sqlx::query("DELETE FROM order_entries WHERE item_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        let res = sqlx::query("DELETE FROM checklist_items WHERE id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    async fn upsert_tag(&self, owner_id: UserId, tag: &Tag) -> DbResult<()> {
        sqlx::query(
            "INSERT INTO tags (id, owner_id, name, parent_id, shortcut_slot, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                 owner_id = excluded.owner_id,
                 name = excluded.name,
                 parent_id = excluded.parent_id,
                 shortcut_slot = excluded.shortcut_slot,
                 updated_at = excluded.updated_at",
        )
        .bind(tag.id.to_string())
        .bind(owner_id.to_string())
        .bind(&tag.name)
        .bind(tag.parent_id.map(|p| p.to_string()))
        .bind(tag.shortcut_slot.map(i64::from))
        .bind(tag.created_at.as_millis())
        .bind(tag.updated_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn get_tag(&self, tag_id: TagId) -> DbResult<Option<Tag>> {
        let row = sqlx::query("SELECT * FROM tags WHERE id = ?")
            .bind(tag_id.to_string())
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_tag).transpose()
    }

    async fn list_tags_by_owner(&self, owner_id: UserId) -> DbResult<Vec<Tag>> {
        let rows = sqlx::query("SELECT * FROM tags WHERE owner_id = ? ORDER BY name ASC, id ASC")
            .bind(owner_id.to_string())
            .fetch_all(&self.reader)
            .await?;
        rows.iter().map(map_tag).collect()
    }

    async fn list_tag_references(&self, tag_id: TagId) -> DbResult<TagReverseReferences> {
        read_tag_references(&self.reader, tag_id).await
    }

    async fn delete_tag(&self, tag_id: TagId) -> DbResult<bool> {
        let id = tag_id.to_string();
        let mut tx = self.writer.begin().await?;
        sqlx::query("DELETE FROM order_entries WHERE item_id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        let res = sqlx::query("DELETE FROM tags WHERE id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    async fn set_item_tags(
        &self,
        item_type: TaggedItemType,
        item_id: Uuid,
        tag_ids: &[TagId],
    ) -> DbResult<()> {
        let mut tx = self.writer.begin().await?;
        Self::replace_item_tags_tx(&mut tx, item_type, &item_id.to_string(), tag_ids).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn list_item_tags(
        &self,
        item_type: TaggedItemType,
        item_id: Uuid,
    ) -> DbResult<Vec<TagId>> {
        self.load_item_tags_for_one(item_type, &item_id.to_string())
            .await
    }

    async fn upsert_reminder(&self, reminder: &Reminder) -> DbResult<()> {
        let (state_status, state_at) = encode_reminder_state(reminder.state);
        sqlx::query(
            "INSERT INTO reminders (id, task_id, local_time, timezone, state_status, state_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                 task_id = excluded.task_id,
                 local_time = excluded.local_time,
                 timezone = excluded.timezone,
                 state_status = excluded.state_status,
                 state_at = excluded.state_at,
                 updated_at = excluded.updated_at",
        )
        .bind(reminder.id.to_string())
        .bind(reminder.task_id.to_string())
        .bind(reminder.time.to_string())
        .bind(reminder.timezone.as_str())
        .bind(state_status)
        .bind(state_at)
        .bind(reminder.updated_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn get_reminder(&self, reminder_id: ReminderId) -> DbResult<Option<Reminder>> {
        let row = sqlx::query("SELECT * FROM reminders WHERE id = ?")
            .bind(reminder_id.to_string())
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_reminder).transpose()
    }

    async fn list_reminders_by_task(&self, task_id: TaskId) -> DbResult<Vec<Reminder>> {
        let rows = sqlx::query(
            "SELECT * FROM reminders WHERE task_id = ? ORDER BY local_time ASC, id ASC",
        )
        .bind(task_id.to_string())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_reminder).collect()
    }

    async fn delete_reminder(&self, reminder_id: ReminderId) -> DbResult<bool> {
        let res = sqlx::query("DELETE FROM reminders WHERE id = ?")
            .bind(reminder_id.to_string())
            .execute(&self.writer)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn upsert_repeat_template(
        &self,
        owner_id: UserId,
        template: &RepeatTemplate,
    ) -> DbResult<()> {
        let (area_id, project_id, heading_id) = encode_task_parent(template.parent);
        let cadence_json = encode_json(&template.cadence, "cadence")?;

        sqlx::query(
            "INSERT INTO repeat_templates (
                 id, owner_id, target_kind, title, notes, area_id, project_id, heading_id,
                 mode, cadence_json, deadline_offset_days, reminder_time, end_date,
                 paused, stopped_at, created_by, updated_at
             )
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                 owner_id = excluded.owner_id,
                 target_kind = excluded.target_kind,
                 title = excluded.title,
                 notes = excluded.notes,
                 area_id = excluded.area_id,
                 project_id = excluded.project_id,
                 heading_id = excluded.heading_id,
                 mode = excluded.mode,
                 cadence_json = excluded.cadence_json,
                 deadline_offset_days = excluded.deadline_offset_days,
                 reminder_time = excluded.reminder_time,
                 end_date = excluded.end_date,
                 paused = excluded.paused,
                 stopped_at = excluded.stopped_at,
                 updated_at = excluded.updated_at",
        )
        .bind(template.id.to_string())
        .bind(owner_id.to_string())
        .bind(encode_repeat_target(template.target_kind))
        .bind(&template.title)
        .bind(&template.notes)
        .bind(area_id)
        .bind(project_id)
        .bind(heading_id)
        .bind(encode_repeat_mode(template.mode))
        .bind(cadence_json)
        .bind(template.deadline_offset_days.map(i64::from))
        .bind(template.reminder_time.map(|t| t.to_string()))
        .bind(template.end_date.map(|d| d.to_string()))
        .bind(template.paused)
        .bind(template.stopped_at.map(|t| t.as_millis()))
        .bind(template.created_by.to_string())
        .bind(template.updated_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn get_repeat_template(
        &self,
        template_id: RepeatTemplateId,
    ) -> DbResult<Option<RepeatTemplate>> {
        let row = sqlx::query("SELECT * FROM repeat_templates WHERE id = ?")
            .bind(template_id.to_string())
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_repeat_template).transpose()
    }

    async fn list_repeat_templates_by_owner(
        &self,
        owner_id: UserId,
    ) -> DbResult<Vec<RepeatTemplate>> {
        let rows = sqlx::query(
            "SELECT * FROM repeat_templates WHERE owner_id = ? ORDER BY updated_at DESC, id ASC",
        )
        .bind(owner_id.to_string())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_repeat_template).collect()
    }

    async fn delete_repeat_template(&self, template_id: RepeatTemplateId) -> DbResult<bool> {
        let id = template_id.to_string();
        let mut tx = self.writer.begin().await?;
        sqlx::query(
            "UPDATE tasks
             SET repeat_template_id = NULL, occurrence_date = NULL
             WHERE repeat_template_id = ?",
        )
        .bind(&id)
        .execute(&mut *tx)
        .await?;
        let res = sqlx::query("DELETE FROM repeat_templates WHERE id = ?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(res.rows_affected() > 0)
    }

    async fn upsert_user_task_plan(&self, plan: &UserTaskPlan) -> DbResult<()> {
        let (planning_state, start_date) = encode_planning(plan.planning);
        sqlx::query(
            "INSERT INTO user_task_plans (user_id, task_id, planning_state, start_date, evening_intent, today_order, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(user_id, task_id) DO UPDATE SET
                 planning_state = excluded.planning_state,
                 start_date = excluded.start_date,
                 evening_intent = excluded.evening_intent,
                 today_order = excluded.today_order,
                 updated_at = excluded.updated_at",
        )
        .bind(plan.user_id.to_string())
        .bind(plan.task_id.to_string())
        .bind(planning_state)
        .bind(start_date)
        .bind(plan.evening_intent)
        .bind(plan.today_order.as_ref().map(|k| k.as_str().to_string()))
        .bind(plan.updated_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn get_user_task_plan(
        &self,
        user_id: UserId,
        task_id: TaskId,
    ) -> DbResult<Option<UserTaskPlan>> {
        let row = sqlx::query("SELECT * FROM user_task_plans WHERE user_id = ? AND task_id = ?")
            .bind(user_id.to_string())
            .bind(task_id.to_string())
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_user_task_plan).transpose()
    }

    async fn list_user_task_plans(
        &self,
        user_id: UserId,
        start_date_lte: Option<CalendarDate>,
    ) -> DbResult<Vec<UserTaskPlan>> {
        let rows = match start_date_lte {
            Some(date) => {
                sqlx::query(
                    "SELECT * FROM user_task_plans
                     WHERE user_id = ? AND planning_state = 'scheduled' AND start_date <= ?
                     ORDER BY start_date ASC, task_id ASC",
                )
                .bind(user_id.to_string())
                .bind(date.to_string())
                .fetch_all(&self.reader)
                .await?
            }
            None => {
                sqlx::query(
                    "SELECT * FROM user_task_plans WHERE user_id = ? ORDER BY updated_at DESC, task_id ASC",
                )
                .bind(user_id.to_string())
                .fetch_all(&self.reader)
                .await?
            }
        };
        rows.iter().map(map_user_task_plan).collect()
    }

    async fn delete_user_task_plan(&self, user_id: UserId, task_id: TaskId) -> DbResult<bool> {
        let res = sqlx::query("DELETE FROM user_task_plans WHERE user_id = ? AND task_id = ?")
            .bind(user_id.to_string())
            .bind(task_id.to_string())
            .execute(&self.writer)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn upsert_order_entry(&self, owner_id: UserId, entry: &OrderEntry) -> DbResult<()> {
        let (context_kind, context_id) = encode_order_context(owner_id, entry.context);
        sqlx::query(
            "INSERT INTO order_entries (context_kind, context_id, item_id, position, updated_at)
             VALUES (?, ?, ?, ?, ?)
             ON CONFLICT(context_kind, context_id, item_id) DO UPDATE SET
                 position = excluded.position,
                 updated_at = excluded.updated_at",
        )
        .bind(context_kind)
        .bind(context_id)
        .bind(entry.item_id.to_string())
        .bind(entry.position.as_str())
        .bind(entry.updated_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn list_order_entries(
        &self,
        owner_id: UserId,
        context: OrderContext,
    ) -> DbResult<Vec<OrderEntry>> {
        let (context_kind, context_id) = encode_order_context(owner_id, context);
        let rows = sqlx::query(
            "SELECT * FROM order_entries
             WHERE context_kind = ? AND context_id = ?
             ORDER BY position ASC, item_id ASC",
        )
        .bind(context_kind)
        .bind(context_id)
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_order_entry).collect()
    }

    async fn delete_order_entry(
        &self,
        owner_id: UserId,
        context: OrderContext,
        item_id: Uuid,
    ) -> DbResult<bool> {
        let (context_kind, context_id) = encode_order_context(owner_id, context);
        let res = sqlx::query(
            "DELETE FROM order_entries WHERE context_kind = ? AND context_id = ? AND item_id = ?",
        )
        .bind(context_kind)
        .bind(context_id)
        .bind(item_id.to_string())
        .execute(&self.writer)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn search_tasks_fts(
        &self,
        user_id: UserId,
        query: &str,
        include_trashed: bool,
        limit: u32,
    ) -> DbResult<Vec<TaskSearchHit>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let Some(match_expr) = fts5_match_query(query) else {
            return Ok(Vec::new());
        };

        let uid = user_id.to_string();
        let trashed_clause = if include_trashed {
            ""
        } else {
            " AND t.trashed_at IS NULL"
        };
        let sql = format!(
            "SELECT t.*, (-bm25(tasks_fts)) AS rank_score
             FROM tasks_fts
             INNER JOIN tasks t ON t.id = tasks_fts.task_id
             WHERE tasks_fts MATCH ?
               AND (
                   t.owner_id = ?
                   OR EXISTS (
                       SELECT 1 FROM resource_shares rs
                       WHERE rs.user_id = ?
                         AND (
                             (rs.resource_type = 'project' AND rs.resource_id = t.project_id)
                             OR (rs.resource_type = 'area' AND rs.resource_id = t.area_id)
                             OR (rs.resource_type = 'area' AND rs.resource_id = (
                                 SELECT p.area_id FROM projects p WHERE p.id = t.project_id
                             ))
                         )
                   )
               )
               {trashed_clause}
             ORDER BY bm25(tasks_fts) ASC, t.updated_at DESC
             LIMIT ?"
        );

        let rows = sqlx::query(&sql)
            .bind(match_expr)
            .bind(&uid)
            .bind(&uid)
            .bind(i64::from(limit))
            .fetch_all(&self.reader)
            .await?;

        let ids: Vec<String> = rows
            .iter()
            .map(|r| r.try_get::<String, _>("id"))
            .collect::<Result<_, _>>()?;
        let mut tags_map = self
            .load_item_tags_batch(TaggedItemType::Task, &ids)
            .await?;

        rows.iter()
            .map(|row| {
                let id: String = row.try_get("id")?;
                let tag_ids = tags_map.remove(&id).unwrap_or_default();
                let score: f64 = row.try_get("rank_score")?;
                Ok(TaskSearchHit {
                    task: map_task(row, tag_ids)?,
                    score,
                })
            })
            .collect()
    }
}

// ============================================================================
// ShareRepo
// ============================================================================

#[async_trait]
impl ShareRepo for SqliteRepository {
    async fn upsert_share(&self, grant: &ShareGrant) -> DbResult<()> {
        let (resource_type, resource_id) = encode_share_scope(grant.scope);
        sqlx::query(
            "INSERT INTO resource_shares (resource_type, resource_id, user_id, role, granted_by, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(resource_type, resource_id, user_id) DO UPDATE SET
                 role = excluded.role,
                 granted_by = excluded.granted_by,
                 updated_at = excluded.updated_at",
        )
        .bind(resource_type)
        .bind(resource_id)
        .bind(grant.user_id.to_string())
        .bind(encode_share_role(grant.role))
        .bind(grant.granted_by.to_string())
        .bind(grant.created_at.as_millis())
        .bind(grant.updated_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn get_share(&self, scope: ShareScope, user_id: UserId) -> DbResult<Option<ShareGrant>> {
        let (resource_type, resource_id) = encode_share_scope(scope);
        let row = sqlx::query(
            "SELECT * FROM resource_shares WHERE resource_type = ? AND resource_id = ? AND user_id = ?",
        )
        .bind(resource_type)
        .bind(resource_id)
        .bind(user_id.to_string())
        .fetch_optional(&self.reader)
        .await?;
        row.as_ref().map(map_share_grant).transpose()
    }

    async fn delete_share(&self, scope: ShareScope, user_id: UserId) -> DbResult<bool> {
        let (resource_type, resource_id) = encode_share_scope(scope);
        let res = sqlx::query(
            "DELETE FROM resource_shares WHERE resource_type = ? AND resource_id = ? AND user_id = ?",
        )
        .bind(resource_type)
        .bind(resource_id)
        .bind(user_id.to_string())
        .execute(&self.writer)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn list_resource_shares(&self, scope: ShareScope) -> DbResult<Vec<ShareGrant>> {
        let (resource_type, resource_id) = encode_share_scope(scope);
        let rows = sqlx::query(
            "SELECT * FROM resource_shares
             WHERE resource_type = ? AND resource_id = ?
             ORDER BY created_at ASC, user_id ASC",
        )
        .bind(resource_type)
        .bind(resource_id)
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_share_grant).collect()
    }

    async fn list_user_shares(&self, user_id: UserId) -> DbResult<Vec<ShareGrant>> {
        let rows = sqlx::query(
            "SELECT * FROM resource_shares WHERE user_id = ? ORDER BY created_at ASC, resource_id ASC",
        )
        .bind(user_id.to_string())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_share_grant).collect()
    }

    async fn create_share_invite(&self, invite: &ShareInvite) -> DbResult<()> {
        let (resource_type, resource_id) = encode_share_scope(invite.scope);
        sqlx::query(
            "INSERT INTO share_invites
             (id, resource_type, resource_id, role, token_hash, created_by, max_uses, use_count, expires_at, revoked_at, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(invite.id.to_string())
        .bind(resource_type)
        .bind(resource_id)
        .bind(encode_share_role(invite.role))
        .bind(&invite.token_hash)
        .bind(invite.created_by.to_string())
        .bind(invite.max_uses.map(i64::from))
        .bind(i64::from(invite.use_count))
        .bind(invite.expires_at.map(|t| t.as_millis()))
        .bind(invite.revoked_at.map(|t| t.as_millis()))
        .bind(invite.created_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn get_share_invite_by_token_hash(
        &self,
        token_hash: &str,
    ) -> DbResult<Option<ShareInvite>> {
        let row = sqlx::query("SELECT * FROM share_invites WHERE token_hash = ?")
            .bind(token_hash)
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_share_invite).transpose()
    }

    async fn list_share_invites(&self, scope: ShareScope) -> DbResult<Vec<ShareInvite>> {
        let (resource_type, resource_id) = encode_share_scope(scope);
        let rows = sqlx::query(
            "SELECT * FROM share_invites
             WHERE resource_type = ? AND resource_id = ?
             ORDER BY created_at DESC, id ASC",
        )
        .bind(resource_type)
        .bind(resource_id)
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_share_invite).collect()
    }

    async fn accept_share_invite(
        &self,
        token_hash: &str,
        user_id: UserId,
        now: Timestamp,
    ) -> DbResult<ShareGrant> {
        let mut tx = self.writer.begin().await?;
        let row = sqlx::query("SELECT * FROM share_invites WHERE token_hash = ?")
            .bind(token_hash)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| DbError::NotFound("share invite not found".to_string()))?;

        let invite = map_share_invite(&row)?;
        if invite.revoked_at.is_some() {
            return Err(DbError::Conflict(
                "share invite has been revoked".to_string(),
            ));
        }
        if let Some(expires_at) = invite.expires_at
            && now > expires_at
        {
            return Err(DbError::Conflict("share invite has expired".to_string()));
        }
        if let Some(max_uses) = invite.max_uses
            && invite.use_count >= max_uses
        {
            return Err(DbError::Conflict(
                "share invite max uses reached".to_string(),
            ));
        }

        sqlx::query("UPDATE share_invites SET use_count = use_count + 1 WHERE id = ?")
            .bind(invite.id.to_string())
            .execute(&mut *tx)
            .await?;

        let (resource_type, resource_id) = encode_share_scope(invite.scope);
        sqlx::query(
            "INSERT INTO resource_shares (resource_type, resource_id, user_id, role, granted_by, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(resource_type, resource_id, user_id) DO UPDATE SET
                 role = excluded.role,
                 granted_by = excluded.granted_by,
                 updated_at = excluded.updated_at",
        )
        .bind(resource_type)
        .bind(resource_id)
        .bind(user_id.to_string())
        .bind(encode_share_role(invite.role))
        .bind(invite.created_by.to_string())
        .bind(now.as_millis())
        .bind(now.as_millis())
        .execute(&mut *tx)
        .await?;

        tx.commit().await?;

        Ok(ShareGrant {
            scope: invite.scope,
            user_id,
            role: invite.role,
            granted_by: invite.created_by,
            created_at: now,
            updated_at: now,
        })
    }

    async fn revoke_share_invite(&self, invite_id: Uuid, revoked_at: Timestamp) -> DbResult<bool> {
        let res = sqlx::query(
            "UPDATE share_invites SET revoked_at = ? WHERE id = ? AND revoked_at IS NULL",
        )
        .bind(revoked_at.as_millis())
        .bind(invite_id.to_string())
        .execute(&self.writer)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn purge_user_task_plans_for_resource(
        &self,
        user_id: UserId,
        scope: ShareScope,
    ) -> DbResult<u64> {
        let res = match scope {
            ShareScope::Project(project_id) => {
                sqlx::query(
                    "DELETE FROM user_task_plans
                     WHERE user_id = ?
                       AND task_id IN (SELECT id FROM tasks WHERE project_id = ?)",
                )
                .bind(user_id.to_string())
                .bind(project_id.to_string())
                .execute(&self.writer)
                .await?
            }
            ShareScope::Area(area_id) => {
                let aid = area_id.to_string();
                sqlx::query(
                    "DELETE FROM user_task_plans
                     WHERE user_id = ?
                       AND task_id IN (
                           SELECT id FROM tasks
                           WHERE area_id = ?
                              OR project_id IN (SELECT id FROM projects WHERE area_id = ?)
                       )",
                )
                .bind(user_id.to_string())
                .bind(&aid)
                .bind(&aid)
                .execute(&self.writer)
                .await?
            }
        };
        Ok(res.rows_affected())
    }
}

// ============================================================================
// SyncOpRepo
// ============================================================================

async fn read_tag_references<'e>(
    executor: impl Executor<'e, Database = Sqlite>,
    tag_id: TagId,
) -> DbResult<TagReverseReferences> {
    // Read one snapshot and ignore dangling links from the polymorphic item_tags table.
    let rows = sqlx::query(
        "SELECT slot.context_kind AS kind, slot.item_id, slot.position, slot.updated_at
         FROM tags AS tag JOIN order_entries AS slot
             ON slot.context_kind = 'tags' AND slot.context_id = tag.owner_id
             AND slot.item_id = tag.id
         WHERE tag.id = ?1
         UNION ALL
         SELECT 'child', id, NULL, NULL FROM tags WHERE parent_id = ?1
         UNION ALL
         SELECT item_type, item_id, NULL, NULL
         FROM item_tags AS link WHERE tag_id = ?1 AND CASE item_type
             WHEN 'area' THEN EXISTS (SELECT 1 FROM areas WHERE id = link.item_id)
             WHEN 'project' THEN EXISTS (SELECT 1 FROM projects WHERE id = link.item_id)
             WHEN 'task' THEN EXISTS (SELECT 1 FROM tasks WHERE id = link.item_id)
             ELSE FALSE END",
    )
    .bind(tag_id.to_string())
    .fetch_all(executor)
    .await?;

    let mut references = TagReverseReferences::default();
    for row in rows {
        let item_id: String = row.try_get("item_id")?;
        match row.try_get::<&str, _>("kind")? {
            "child" => references
                .child_tag_ids
                .push(parse_id(&item_id, "item_id")?),
            "area" => references.area_ids.push(parse_id(&item_id, "item_id")?),
            "project" => references.project_ids.push(parse_id(&item_id, "item_id")?),
            "task" => references.task_ids.push(parse_id(&item_id, "item_id")?),
            "tags" => {
                references.order_entry = Some(OrderEntry {
                    context: OrderContext::Tags,
                    item_id: tag_id.as_uuid(),
                    position: parse_order_key(&row.try_get::<String, _>("position")?, "position")?,
                    updated_at: Timestamp::from_millis(row.try_get("updated_at")?),
                });
            }
            kind => {
                return Err(DbError::Query(format!(
                    "invalid tag reference kind '{kind}'"
                )));
            }
        }
    }
    references.child_tag_ids.sort_unstable();
    references.area_ids.sort_unstable();
    references.project_ids.sort_unstable();
    references.task_ids.sort_unstable();
    Ok(references)
}

async fn append_sync_op(
    conn: &mut SqliteConnection,
    op: &NewSyncOp,
) -> DbResult<AppendSyncOpResult> {
    if op.scope_key.trim().is_empty()
        || op.entity_type.trim().is_empty()
        || op.entity_id.trim().is_empty()
    {
        return Err(DbError::InvalidInput(
            "sync op scope_key, entity_type, and entity_id must be non-empty".to_string(),
        ));
    }

    let op_id_str = op.op_id.to_string();
    let inserted = sqlx::query_scalar(
        "INSERT INTO sync_ops (
             op_id, scope_key, entity_type, entity_id,
             actor_id, actor_type, client_timestamp, payload_json, received_at
         )
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)
         ON CONFLICT(op_id) DO NOTHING
         RETURNING server_seq",
    )
    .bind(&op_id_str)
    .bind(&op.scope_key)
    .bind(&op.entity_type)
    .bind(&op.entity_id)
    .bind(op.actor_id.to_string())
    .bind(encode_actor_type(op.actor_type))
    .bind(op.client_timestamp.as_millis())
    .bind(&op.payload_json)
    .bind(op.received_at.as_millis())
    .fetch_optional(&mut *conn)
    .await?;

    let (server_seq, status) = if let Some(seq) = inserted {
        (seq, SyncOpStatus::Applied)
    } else {
        let seq = sqlx::query_scalar("SELECT server_seq FROM sync_ops WHERE op_id = ?")
            .bind(&op_id_str)
            .fetch_one(conn)
            .await?;
        (seq, SyncOpStatus::Duplicate)
    };
    Ok(AppendSyncOpResult {
        op_id: op.op_id,
        server_seq,
        status,
    })
}

async fn write_field_clocks(conn: &mut SqliteConnection, clocks: &[FieldClock]) -> DbResult<()> {
    for clock in clocks {
        sqlx::query(
            "INSERT INTO entity_field_clocks (entity_type, entity_id, field_name, hlc_timestamp, actor_id, op_id)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(entity_type, entity_id, field_name) DO UPDATE SET
                 hlc_timestamp = excluded.hlc_timestamp,
                 actor_id = excluded.actor_id,
                 op_id = excluded.op_id
             WHERE excluded.hlc_timestamp > entity_field_clocks.hlc_timestamp
                OR (excluded.hlc_timestamp = entity_field_clocks.hlc_timestamp
                    AND (excluded.actor_id > entity_field_clocks.actor_id
                         OR (excluded.actor_id = entity_field_clocks.actor_id
                             AND excluded.op_id > entity_field_clocks.op_id)))",
        )
        .bind(&clock.entity_type)
        .bind(&clock.entity_id)
        .bind(&clock.field_name)
        .bind(clock.hlc_timestamp.as_millis())
        .bind(clock.actor_id.to_string())
        .bind(clock.op_id.to_string())
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

async fn write_watermark<'e>(
    executor: impl Executor<'e, Database = Sqlite>,
    scope_key: &str,
    compacted_before_seq: i64,
    updated_at: Timestamp,
) -> DbResult<()> {
    sqlx::query(
        "INSERT INTO sync_watermarks (scope_key, compacted_before_seq, updated_at)
         VALUES (?, ?, ?)
         ON CONFLICT(scope_key) DO UPDATE SET
             compacted_before_seq = MAX(sync_watermarks.compacted_before_seq, excluded.compacted_before_seq),
             updated_at = excluded.updated_at",
    )
    .bind(scope_key)
    .bind(compacted_before_seq)
    .bind(updated_at.as_millis())
    .execute(executor)
    .await?;
    Ok(())
}

#[async_trait]
impl SyncOpRepo for SqliteRepository {
    async fn append_sync_ops(&self, ops: &[NewSyncOp]) -> DbResult<Vec<AppendSyncOpResult>> {
        if ops.is_empty() {
            return Ok(Vec::new());
        }

        let mut tx = self.writer.begin().await?;
        let mut results = Vec::with_capacity(ops.len());

        for op in ops {
            results.push(append_sync_op(&mut tx, op).await?);
        }

        tx.commit().await?;
        Ok(results)
    }

    async fn list_tag_parent_sources(
        &self,
        owner_id: UserId,
    ) -> DbResult<BTreeMap<TagId, Option<TagId>>> {
        let rows: Vec<(String, Option<String>)> =
            sqlx::query_as("SELECT tag_id, parent_id FROM tag_parent_sources WHERE owner_id = ?")
                .bind(owner_id.to_string())
                .fetch_all(&self.reader)
                .await?;
        rows.into_iter()
            .map(|(tag, parent)| {
                Ok((
                    parse_id(&tag, "tag_id")?,
                    parse_opt_id(parent, "parent_id")?,
                ))
            })
            .collect()
    }

    async fn commit_tag_sync_op(
        &self,
        owner_id: UserId,
        op: &NewSyncOp,
        patch: &TagSyncPatch,
    ) -> DbResult<AppendSyncOpResult> {
        let tag_id = TagSyncPatch::target(owner_id, op)?;
        let owner = owner_id.to_string();
        let id = tag_id.to_string();
        let mut tx = self.writer.begin().await?;
        let result = append_sync_op(&mut tx, op).await?;
        if result.status == SyncOpStatus::Duplicate {
            tx.rollback().await?;
            return Ok(result);
        }
        patch.validate(op, tag_id)?;

        if let Some(expected) = &patch.delete_tag {
            // Appending acquired the SQLite write lock; no new references can appear now.
            let current_owner =
                sqlx::query_scalar::<_, String>("SELECT owner_id FROM tags WHERE id = ?")
                    .bind(&id)
                    .fetch_optional(&mut *tx)
                    .await?;
            if current_owner.as_deref() != Some(owner.as_str())
                || &read_tag_references(&mut *tx, tag_id).await? != expected
            {
                return Err(DbError::Conflict(
                    "tag delete references or ownership changed".into(),
                ));
            }
        } else if let Some(tag) = &patch.upsert_tag {
            let result = sqlx::query(
                "INSERT INTO tags (id, owner_id, name, parent_id, shortcut_slot, created_at, updated_at)
                 SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7
                 WHERE NOT EXISTS (SELECT 1 FROM entity_field_clocks
                                   WHERE entity_type = 'tag' AND entity_id = ?1 AND field_name = 'deleted')
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, parent_id = excluded.parent_id,
                     shortcut_slot = excluded.shortcut_slot, created_at = excluded.created_at,
                     updated_at = excluded.updated_at
                 WHERE tags.owner_id = excluded.owner_id",
            ).bind(&id).bind(&owner).bind(&tag.name).bind(tag.parent_id.map(|p| p.to_string()))
                .bind(tag.shortcut_slot.map(i64::from)).bind(tag.created_at.as_millis())
                .bind(tag.updated_at.as_millis()).execute(&mut *tx).await?;
            if result.rows_affected() != 1 {
                return Err(DbError::Conflict(
                    "tag is deleted or not owned by actor".into(),
                ));
            }
        } else {
            let owned: bool = sqlx::query_scalar(
                "SELECT EXISTS (SELECT 1 FROM tags WHERE id = ?1 AND owner_id = ?2
                                UNION ALL
                                SELECT 1 FROM tag_parent_sources WHERE tag_id = ?1 AND owner_id = ?2)",
            ).bind(&id).bind(&owner).fetch_one(&mut *tx).await?;
            if !owned {
                return Err(DbError::Conflict("tag ownership changed".into()));
            }
        }

        for (&tag, change) in &patch.parent_sources {
            let tag = tag.to_string();
            match change {
                TagParentSourceChange::Set(parent) => {
                    let result = sqlx::query(
                        "INSERT INTO tag_parent_sources (tag_id, owner_id, parent_id)
                         SELECT ?1, ?2, ?3 WHERE EXISTS (SELECT 1 FROM tags WHERE id = ?1 AND owner_id = ?2
                                                        UNION ALL SELECT 1 FROM tag_parent_sources
                                                        WHERE tag_id = ?1 AND owner_id = ?2)
                         ON CONFLICT(tag_id) DO UPDATE SET parent_id = excluded.parent_id
                         WHERE tag_parent_sources.owner_id = excluded.owner_id",
                    ).bind(&tag).bind(&owner).bind(parent.map(|p| p.to_string()))
                        .execute(&mut *tx).await?;
                    if result.rows_affected() != 1 {
                        return Err(DbError::Conflict(
                            "tag parent source ownership changed".into(),
                        ));
                    }
                }
                TagParentSourceChange::Clear => {
                    sqlx::query(
                        "DELETE FROM tag_parent_sources WHERE tag_id = ?1 AND owner_id = ?2
                         AND EXISTS (SELECT 1 FROM tags WHERE id = ?1 AND owner_id = ?2)",
                    )
                    .bind(&tag)
                    .bind(&owner)
                    .execute(&mut *tx)
                    .await?;
                }
            }
        }
        for (child, parent) in &patch.projected_parents {
            let result = sqlx::query("UPDATE tags SET parent_id = ? WHERE id = ? AND owner_id = ?")
                .bind(parent.map(|p| p.to_string()))
                .bind(child.to_string())
                .bind(&owner)
                .execute(&mut *tx)
                .await?;
            if result.rows_affected() != 1 {
                return Err(DbError::Conflict("tag projection target changed".into()));
            }
        }
        if patch.delete_tag.is_some() {
            // Only the owner Tags slot is affected, not other contexts reusing this UUID.
            sqlx::query("DELETE FROM order_entries WHERE context_kind = 'tags' AND context_id = ? AND item_id = ?")
                .bind(&owner).bind(&id).execute(&mut *tx).await?;
            sqlx::query(
                "DELETE FROM entity_field_clocks
                 WHERE (entity_type = 'tag' AND entity_id = ? AND field_name IN ('name', 'shortcut_slot', 'created_meta', 'updated_meta'))
                    OR (entity_type = 'order_entry' AND entity_id = ? AND field_name IN ('position', 'updated_meta'))",
            ).bind(&id).bind(order_entity_uuid(OrderContext::Tags, tag_id.as_uuid()).to_string())
                .execute(&mut *tx).await?;
            // After checking the authorized references and reparenting children, cascade only
            // removes links to this tag. It does not update surviving entities or their clocks.
            sqlx::query("DELETE FROM tags WHERE id = ? AND owner_id = ?")
                .bind(&id)
                .bind(&owner)
                .execute(&mut *tx)
                .await?;
        }
        write_field_clocks(&mut tx, &patch.field_clocks).await?;
        for scope in &patch.resync_scopes {
            write_watermark(&mut *tx, scope, result.server_seq, op.received_at).await?;
        }
        tx.commit().await?;
        Ok(result)
    }

    async fn pull_sync_ops(
        &self,
        since_seq: i64,
        scopes: &[String],
        limit: u32,
    ) -> DbResult<Vec<SyncOpRecord>> {
        if scopes.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }

        let mut qb: QueryBuilder<'_, Sqlite> =
            QueryBuilder::new("SELECT * FROM sync_ops WHERE server_seq > ");
        qb.push_bind(since_seq);
        qb.push(" AND scope_key IN (");
        {
            let mut separated = qb.separated(", ");
            for scope in scopes {
                separated.push_bind(scope);
            }
        }
        qb.push(") ORDER BY server_seq ASC LIMIT ");
        qb.push_bind(i64::from(limit));

        let rows = qb.build().fetch_all(&self.reader).await?;
        rows.iter().map(map_sync_op).collect()
    }

    async fn get_field_clocks(
        &self,
        entity_type: &str,
        entity_id: &str,
    ) -> DbResult<Vec<FieldClock>> {
        let rows = sqlx::query(
            "SELECT * FROM entity_field_clocks WHERE entity_type = ? AND entity_id = ? ORDER BY field_name ASC",
        )
        .bind(entity_type)
        .bind(entity_id)
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_field_clock).collect()
    }

    async fn upsert_field_clocks(&self, clocks: &[FieldClock]) -> DbResult<()> {
        if clocks.is_empty() {
            return Ok(());
        }
        let mut tx = self.writer.begin().await?;
        write_field_clocks(&mut tx, clocks).await?;
        tx.commit().await?;
        Ok(())
    }

    async fn latest_server_seq(&self) -> DbResult<i64> {
        let (seq,): (i64,) = sqlx::query_as("SELECT COALESCE(MAX(server_seq), 0) FROM sync_ops")
            .fetch_one(&self.reader)
            .await?;
        Ok(seq)
    }

    async fn get_compaction_watermark(
        &self,
        scope_key: &str,
    ) -> DbResult<Option<CompactionWatermark>> {
        let row = sqlx::query("SELECT * FROM sync_watermarks WHERE scope_key = ?")
            .bind(scope_key)
            .fetch_optional(&self.reader)
            .await?;
        row.map(|r| {
            Ok(CompactionWatermark {
                scope_key: r.try_get("scope_key")?,
                compacted_before_seq: r.try_get("compacted_before_seq")?,
                updated_at: Timestamp::from_millis(r.try_get("updated_at")?),
            })
        })
        .transpose()
    }

    async fn set_compaction_watermark(
        &self,
        scope_key: &str,
        compacted_before_seq: i64,
        updated_at: Timestamp,
    ) -> DbResult<()> {
        write_watermark(&self.writer, scope_key, compacted_before_seq, updated_at).await
    }
}

// ============================================================================
// IntegrationRepo
// ============================================================================

#[async_trait]
impl IntegrationRepo for SqliteRepository {
    async fn upsert_external_ref(&self, ext_ref: &ExternalRef) -> DbResult<()> {
        sqlx::query(
            "INSERT INTO external_refs (id, task_id, provider, external_id, external_url, remote_status, sync_mode, last_synced_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                 task_id = excluded.task_id,
                 provider = excluded.provider,
                 external_id = excluded.external_id,
                 external_url = excluded.external_url,
                 remote_status = excluded.remote_status,
                 sync_mode = excluded.sync_mode,
                 last_synced_at = excluded.last_synced_at",
        )
        .bind(ext_ref.id.to_string())
        .bind(ext_ref.task_id.to_string())
        .bind(&ext_ref.provider)
        .bind(&ext_ref.external_id)
        .bind(&ext_ref.external_url)
        .bind(&ext_ref.remote_status)
        .bind(encode_external_sync_mode(ext_ref.sync_mode))
        .bind(ext_ref.last_synced_at.map(|t| t.as_millis()))
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn list_external_refs_by_task(&self, task_id: TaskId) -> DbResult<Vec<ExternalRef>> {
        let rows = sqlx::query(
            "SELECT * FROM external_refs WHERE task_id = ? ORDER BY provider ASC, id ASC",
        )
        .bind(task_id.to_string())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_external_ref).collect()
    }

    async fn find_external_refs(
        &self,
        provider: &str,
        external_id: &str,
    ) -> DbResult<Vec<ExternalRef>> {
        let rows = sqlx::query(
            "SELECT * FROM external_refs WHERE provider = ? AND external_id = ? ORDER BY id ASC",
        )
        .bind(provider)
        .bind(external_id)
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_external_ref).collect()
    }

    async fn delete_external_ref(&self, id: ExternalRefId) -> DbResult<bool> {
        let res = sqlx::query("DELETE FROM external_refs WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.writer)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn upsert_calendar_feed(&self, feed: &CalendarFeed) -> DbResult<()> {
        sqlx::query(
            "INSERT INTO calendar_feeds
             (id, user_id, direction, name, source_url, token_hash, enabled, etag, last_synced_at, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                 direction = excluded.direction,
                 name = excluded.name,
                 source_url = excluded.source_url,
                 token_hash = excluded.token_hash,
                 enabled = excluded.enabled,
                 etag = excluded.etag,
                 last_synced_at = excluded.last_synced_at,
                 updated_at = excluded.updated_at",
        )
        .bind(feed.id.to_string())
        .bind(feed.user_id.to_string())
        .bind(feed.direction.as_str())
        .bind(&feed.name)
        .bind(&feed.source_url)
        .bind(&feed.token_hash)
        .bind(feed.enabled)
        .bind(&feed.etag)
        .bind(feed.last_synced_at.map(|t| t.as_millis()))
        .bind(feed.created_at.as_millis())
        .bind(feed.updated_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn get_calendar_feed_by_token_hash(
        &self,
        token_hash: &str,
    ) -> DbResult<Option<CalendarFeed>> {
        let row = sqlx::query("SELECT * FROM calendar_feeds WHERE token_hash = ?")
            .bind(token_hash)
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_calendar_feed).transpose()
    }

    async fn list_calendar_feeds(&self, user_id: UserId) -> DbResult<Vec<CalendarFeed>> {
        let rows = sqlx::query(
            "SELECT * FROM calendar_feeds WHERE user_id = ? ORDER BY created_at ASC, id ASC",
        )
        .bind(user_id.to_string())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_calendar_feed).collect()
    }

    async fn delete_calendar_feed(&self, id: Uuid) -> DbResult<bool> {
        let res = sqlx::query("DELETE FROM calendar_feeds WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.writer)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn upsert_webhook(&self, webhook: &Webhook) -> DbResult<()> {
        let events_json = encode_json(&webhook.events, "events")?;
        sqlx::query(
            "INSERT INTO webhooks (id, user_id, url, secret, events_json, enabled, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                 url = excluded.url,
                 secret = excluded.secret,
                 events_json = excluded.events_json,
                 enabled = excluded.enabled,
                 updated_at = excluded.updated_at",
        )
        .bind(webhook.id.to_string())
        .bind(webhook.user_id.to_string())
        .bind(&webhook.url)
        .bind(&webhook.secret)
        .bind(events_json)
        .bind(webhook.enabled)
        .bind(webhook.created_at.as_millis())
        .bind(webhook.updated_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn get_webhook(&self, id: Uuid) -> DbResult<Option<Webhook>> {
        let row = sqlx::query("SELECT * FROM webhooks WHERE id = ?")
            .bind(id.to_string())
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_webhook).transpose()
    }

    async fn list_webhooks(&self, user_id: UserId) -> DbResult<Vec<Webhook>> {
        let rows =
            sqlx::query("SELECT * FROM webhooks WHERE user_id = ? ORDER BY created_at ASC, id ASC")
                .bind(user_id.to_string())
                .fetch_all(&self.reader)
                .await?;
        rows.iter().map(map_webhook).collect()
    }

    async fn delete_webhook(&self, id: Uuid) -> DbResult<bool> {
        let res = sqlx::query("DELETE FROM webhooks WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.writer)
            .await?;
        Ok(res.rows_affected() > 0)
    }

    async fn upsert_webhook_delivery(&self, delivery: &WebhookDelivery) -> DbResult<()> {
        sqlx::query(
            "INSERT INTO webhook_deliveries
             (id, webhook_id, event_type, payload_json, status, attempt_count, response_status, response_body, next_attempt_at, delivered_at, created_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                 status = excluded.status,
                 attempt_count = excluded.attempt_count,
                 response_status = excluded.response_status,
                 response_body = excluded.response_body,
                 next_attempt_at = excluded.next_attempt_at,
                 delivered_at = excluded.delivered_at",
        )
        .bind(delivery.id.to_string())
        .bind(delivery.webhook_id.to_string())
        .bind(&delivery.event_type)
        .bind(&delivery.payload_json)
        .bind(delivery.status.as_str())
        .bind(i64::from(delivery.attempt_count))
        .bind(delivery.response_status.map(i64::from))
        .bind(&delivery.response_body)
        .bind(delivery.next_attempt_at.map(|t| t.as_millis()))
        .bind(delivery.delivered_at.map(|t| t.as_millis()))
        .bind(delivery.created_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn list_webhook_deliveries(
        &self,
        webhook_id: Uuid,
        limit: u32,
    ) -> DbResult<Vec<WebhookDelivery>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            "SELECT * FROM webhook_deliveries WHERE webhook_id = ? ORDER BY created_at DESC, id ASC LIMIT ?",
        )
        .bind(webhook_id.to_string())
        .bind(i64::from(limit))
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_webhook_delivery).collect()
    }

    async fn upsert_email_inbox(&self, inbox: &EmailInbox) -> DbResult<()> {
        sqlx::query(
            "INSERT INTO email_inboxes
             (id, user_id, address_token_hash, label, target_project_id, enabled, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                 address_token_hash = excluded.address_token_hash,
                 label = excluded.label,
                 target_project_id = excluded.target_project_id,
                 enabled = excluded.enabled,
                 updated_at = excluded.updated_at",
        )
        .bind(inbox.id.to_string())
        .bind(inbox.user_id.to_string())
        .bind(&inbox.address_token_hash)
        .bind(&inbox.label)
        .bind(inbox.target_project_id.map(|p| p.to_string()))
        .bind(inbox.enabled)
        .bind(inbox.created_at.as_millis())
        .bind(inbox.updated_at.as_millis())
        .execute(&self.writer)
        .await?;
        Ok(())
    }

    async fn get_email_inbox_by_token_hash(
        &self,
        address_token_hash: &str,
    ) -> DbResult<Option<EmailInbox>> {
        let row = sqlx::query("SELECT * FROM email_inboxes WHERE address_token_hash = ?")
            .bind(address_token_hash)
            .fetch_optional(&self.reader)
            .await?;
        row.as_ref().map(map_email_inbox).transpose()
    }

    async fn list_email_inboxes(&self, user_id: UserId) -> DbResult<Vec<EmailInbox>> {
        let rows = sqlx::query(
            "SELECT * FROM email_inboxes WHERE user_id = ? ORDER BY created_at ASC, id ASC",
        )
        .bind(user_id.to_string())
        .fetch_all(&self.reader)
        .await?;
        rows.iter().map(map_email_inbox).collect()
    }

    async fn delete_email_inbox(&self, id: Uuid) -> DbResult<bool> {
        let res = sqlx::query("DELETE FROM email_inboxes WHERE id = ?")
            .bind(id.to_string())
            .execute(&self.writer)
            .await?;
        Ok(res.rows_affected() > 0)
    }
}

#[async_trait]
impl Repository for SqliteRepository {
    async fn health_check(&self) -> DbResult<()> {
        let (one,): (i64,) = sqlx::query_as("SELECT 1").fetch_one(&self.reader).await?;
        if one != 1 {
            return Err(DbError::Connection(
                "unexpected health check result".to_string(),
            ));
        }
        Ok(())
    }
}
