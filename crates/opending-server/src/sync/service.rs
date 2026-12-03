//! Authoritative sync engine bridging `opending_core::sync::apply_remote_op`,
//! persistent storage (`Repository`), `AclService`, `SharingService`, and `RealtimeHub`.

mod tag;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fmt;
use std::str::FromStr;
use std::sync::{Arc, Mutex as StdMutex};

use opending_core::sync::{
    EntityKind, FieldKey, FieldStamp, HlcTimestamp, NoteMergeState, SyncApplyContext, SyncState,
    TombstoneRecord, apply_remote_op, order_entity_uuid, plan_entity_uuid,
};
use opending_core::wire::{
    ApiError, OpEnvelope, PROTOCOL_VERSION, PushOpStatus, ServerOpRecord, SyncPushAck,
    TagSyncMetadata,
};
use opending_core::{
    ActorCapabilities, ActorId, ActorType, Area, AreaId, ChecklistItem, DomainAction, ExternalRef,
    FieldPatch, Heading, HeadingId, OpId, OrderContext, OrderEntry, Project, ProjectId,
    PurgeTarget, Reminder, RepeatTemplate, ShareGrant, ShareRole, ShareScope, Snapshot, Tag, TagId,
    TagTarget, Task, TaskId, TaskParent, Timestamp, UserId, UserTaskPlan, WorkspaceState,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use crate::auth::crypto::now_timestamp;
use crate::auth::{AuthContext, Scope};
use crate::db::{DbError, DbResult, FieldClock, NewSyncOp, Repository, SyncOpStatus};
use crate::observability::MetricsRegistry;
use crate::realtime::{
    LiveDeltaEvent, PresenceEntityKind, RealtimeHub, is_op_visible_to_user, is_personal_plan_action,
};
use crate::sharing::{
    AclService, AssigneeResource, EntityRef, ResourceType, ScopeRevokedEvent, ShareError,
    SharingService, area_scope_key, project_scope_key, user_scope_key,
};
use crate::sync::error::SyncError;

/// Maximum number of operations accepted in a single `POST /api/v1/sync/push` request.
pub const MAX_PUSH_BATCH_SIZE: usize = 500;

/// Default page size for `GET /api/v1/sync/pull`.
pub const DEFAULT_PULL_LIMIT: u32 = 500;

/// Maximum page size for `GET /api/v1/sync/pull`.
pub const MAX_PULL_LIMIT: u32 = 500;

/// Global compaction watermark scope key checked in addition to per-scope watermarks.
pub const GLOBAL_WATERMARK_SCOPE: &str = "global";

/// Synthetic `sync_ops.entity_type` value recorded when a user's scope access is revoked.
pub const SCOPE_REVOKED_ENTITY_TYPE: &str = "scope_revoked";

/// Sentinel field name stored in `entity_field_clocks` to persist permanent purge tombstones.
const PURGED_AT_FIELD_NAME: &str = "__purged_at";

/// Sentinel field prefix stored in `entity_field_clocks` alongside [`PURGED_AT_FIELD_NAME`]
/// to record the owning project of a purged heading for post-purge ACL enforcement.
const PURGED_PROJECT_FIELD_PREFIX: &str = "__purged_project:";

/// Maximum number of `op_id -> server_seq` entries kept in the in-memory fast-path dedup cache.
const OP_CACHE_MAX_ENTRIES: usize = 50_000;

/// Maximum number of per-entity Markdown note merge states retained in memory.
const MAX_NOTE_STATES: usize = 4_096;

/// Maximum number of concurrent revisions retained per entity before checkpointing.
const MAX_NOTE_REVISIONS_PER_ENTITY: usize = 64;

// ============================================================================
// Wire / HTTP DTOs
// ============================================================================

/// Authorized domain entities returned inside [`SyncSnapshotResponse`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotEntities {
    /// Authorized tasks visible to the authenticated user.
    pub tasks: Vec<Task>,
    /// Authorized projects visible to the authenticated user.
    pub projects: Vec<Project>,
    /// Authorized areas visible to the authenticated user.
    pub areas: Vec<Area>,
    /// Headings belonging to authorized projects.
    pub headings: Vec<Heading>,
    /// Checklist items belonging to authorized tasks.
    pub checklist_items: Vec<ChecklistItem>,
    /// User's tags plus tags attached to authorized shared items.
    pub tags: Vec<Tag>,
    /// Reminders belonging to authorized tasks.
    pub reminders: Vec<Reminder>,
    /// Repeat templates owned by the authenticated user.
    pub repeat_templates: Vec<RepeatTemplate>,
    /// External references attached to authorized tasks.
    pub external_refs: Vec<ExternalRef>,
}

/// Full authorized workspace snapshot returned by `GET /api/v1/sync/snapshot`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncSnapshotResponse {
    /// Wire protocol version (`PROTOCOL_VERSION`).
    pub protocol_version: u32,
    /// Authorized domain entities.
    pub entities: SnapshotEntities,
    /// Personal Today Overlay plans strictly for the authenticated user.
    pub user_task_plans: Vec<UserTaskPlan>,
    /// Manual ordering entries for authorized contexts and the user's personal contexts.
    pub order_entries: Vec<OrderEntry>,
    /// Share grants on containers authorized for the authenticated user.
    pub shares: Vec<ShareGrant>,
    /// Cascade-trashed task IDs linked to authorized trashed headings (for restore-with-tasks).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub heading_trash_links: BTreeMap<HeadingId, Vec<TaskId>>,
    /// Owner-scoped tag merge state and positive `DeleteTag` capability, when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_sync: Option<TagSyncMetadata>,
    /// Highest server sequence number at snapshot time.
    pub latest_seq: u64,
    /// Current compaction watermark sequence (`0` when uncompacted).
    pub compaction_watermark: u64,
    /// Authoritative server wall-clock time (UTC epoch ms).
    pub server_time_ms: Timestamp,
}

impl SyncSnapshotResponse {
    /// Converts this HTTP snapshot response into a core [`opending_core::Snapshot`].
    #[must_use]
    pub fn to_core_snapshot(&self) -> Snapshot {
        Snapshot {
            tasks: self.entities.tasks.clone(),
            user_task_plans: self.user_task_plans.clone(),
            projects: self.entities.projects.clone(),
            areas: self.entities.areas.clone(),
            headings: self.entities.headings.clone(),
            checklist_items: self.entities.checklist_items.clone(),
            tags: self.entities.tags.clone(),
            reminders: self.entities.reminders.clone(),
            repeat_templates: self.entities.repeat_templates.clone(),
            order_entries: self.order_entries.clone(),
            external_refs: self.entities.external_refs.clone(),
            share_grants: self.shares.clone(),
        }
    }
}

const fn default_protocol_version() -> u32 {
    PROTOCOL_VERSION
}

/// Request payload accepted by `POST /api/v1/sync/push`.
///
/// Compatible with both [`opending_core::SyncPushRequest`] and simplified `{ "ops": [...] }` bodies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushRequest {
    /// Wire protocol version (defaults to `PROTOCOL_VERSION`).
    #[serde(default = "default_protocol_version")]
    pub protocol_version: u32,
    /// Optional client device identifier.
    #[serde(default)]
    pub device_id: String,
    /// Ordered batch of operations (maximum [`MAX_PUSH_BATCH_SIZE`]).
    pub ops: Vec<OpEnvelope>,
}

/// Explicit rejection descriptor for an individual unauthorized or invalid operation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedOp {
    /// Operation identifier from the rejected [`OpEnvelope`].
    pub op_id: OpId,
    /// Machine-readable error code.
    pub code: String,
    /// Human-readable rejection reason.
    pub reason: String,
}

/// Response returned by `POST /api/v1/sync/push`.
///
/// Includes both concise summary fields (`accepted_op_ids`, `duplicate_op_ids`, `rejected`,
/// `latest_seq`) and full [`opending_core::SyncPushResponse`] compatibility (`protocol_version`,
/// `acks`, `server_cursor`, `server_time_ms`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushResponse {
    /// Wire protocol version (`PROTOCOL_VERSION`).
    pub protocol_version: u32,
    /// Operation IDs newly accepted and persisted in this batch.
    pub accepted_op_ids: Vec<OpId>,
    /// Operation IDs deduplicated as idempotent retries.
    pub duplicate_op_ids: Vec<OpId>,
    /// Operations rejected due to validation, policy, or ACL violations.
    pub rejected: Vec<RejectedOp>,
    /// Latest monotonic server sequence after processing the batch.
    pub latest_seq: u64,
    /// Per-operation wire acknowledgements matching `opending_core::SyncPushResponse`.
    pub acks: Vec<SyncPushAck>,
    /// Alias of `latest_seq` matching `opending_core::SyncPushResponse`.
    pub server_cursor: u64,
    /// Authoritative server wall-clock time (UTC epoch ms).
    pub server_time_ms: Timestamp,
}

/// Persisted scope revocation notice delivered to offline clients on `GET /api/v1/sync/pull`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokedScopeNotice {
    /// Monotonic server sequence number assigned to the revocation op.
    pub server_seq: u64,
    /// Server receipt timestamp (UTC epoch ms).
    pub received_at_ms: Timestamp,
    /// Revoked container kind (`area` or `project`).
    pub resource_type: ResourceType,
    /// Revoked container identifier.
    pub resource_id: Uuid,
    /// Canonical revoked scope key (`area:{id}` or `project:{id}`).
    pub scope_key: String,
}

/// Paginated delta response returned by `GET /api/v1/sync/pull` (and `POST /api/v1/sync/pull`).
///
/// Compatible with [`opending_core::SyncPullResponse`] while also exposing `next_seq`,
/// `latest_seq`, and `revoked_scopes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullResponse {
    /// Wire protocol version (`PROTOCOL_VERSION`).
    pub protocol_version: u32,
    /// Ordered domain operations strictly after the requested cursor.
    pub ops: Vec<ServerOpRecord>,
    /// Scope revocation notices recorded for the authenticated user in this cursor range.
    #[serde(default)]
    pub revoked_scopes: Vec<RevokedScopeNotice>,
    /// Next cursor sequence to pass on subsequent pulls.
    pub next_seq: u64,
    /// Alias of `next_seq` matching `opending_core::SyncPullResponse`.
    pub next_cursor: u64,
    /// Whether additional operations remain beyond `next_seq`.
    pub has_more: bool,
    /// Current highest server sequence number.
    pub latest_seq: u64,
    /// Authoritative server wall-clock time (UTC epoch ms).
    pub server_time_ms: Timestamp,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ScopeRevokedPayload {
    resource_type: ResourceType,
    resource_id: Uuid,
    scope_key: String,
}

// ============================================================================
// Bounded Op Dedup Cache
// ============================================================================

#[derive(Debug, Default)]
struct OpDedupCache {
    map: HashMap<OpId, u64>,
    order: VecDeque<OpId>,
}

impl OpDedupCache {
    fn get(&self, op_id: OpId) -> Option<u64> {
        self.map.get(&op_id).copied()
    }

    fn insert(&mut self, op_id: OpId, server_seq: u64) {
        if self.map.insert(op_id, server_seq).is_none() {
            self.order.push_back(op_id);
            if self.order.len() > OP_CACHE_MAX_ENTRIES
                && let Some(oldest) = self.order.pop_front()
            {
                self.map.remove(&oldest);
            }
        }
    }
}

#[derive(Debug, Default)]
struct NoteStateCache {
    map: HashMap<(EntityKind, Uuid), NoteMergeState>,
    order: VecDeque<(EntityKind, Uuid)>,
}

impl NoteStateCache {
    fn get(&self, key: &(EntityKind, Uuid)) -> Option<&NoteMergeState> {
        self.map.get(key)
    }

    fn insert(&mut self, key: (EntityKind, Uuid), mut state: NoteMergeState) {
        if state.revisions.len() > MAX_NOTE_REVISIONS_PER_ENTITY {
            let merged = state.resolve().merged;
            state.checkpoint(merged);
        }
        let is_new = self.map.insert(key, state).is_none();
        if is_new {
            self.order.push_back(key);
            while self.map.len() > MAX_NOTE_STATES {
                let Some(oldest) = self.order.pop_front() else {
                    break;
                };
                self.map.remove(&oldest);
            }
        }
    }

    fn remove(&mut self, key: &(EntityKind, Uuid)) {
        if self.map.remove(key).is_some() {
            self.order.retain(|k| k != key);
        }
    }
}

/// Optional non-blocking observer notified after each committed sync operation.
pub trait PostCommitHook: Send + Sync + fmt::Debug {
    /// Invoked after an operation has been persisted and broadcast to [`RealtimeHub`].
    fn on_committed(self: Arc<Self>, scopes: Vec<String>, record: ServerOpRecord);
}

/// Returns the highest watermark across the global scope and the caller's authorized scopes.
pub(crate) async fn effective_compaction_watermark(
    repo: &dyn Repository,
    authorized_scopes: &[String],
) -> DbResult<i64> {
    let mut watermark = 0;
    for scope in
        std::iter::once(GLOBAL_WATERMARK_SCOPE).chain(authorized_scopes.iter().map(String::as_str))
    {
        if let Some(wm) = repo.get_compaction_watermark(scope).await? {
            watermark = watermark.max(wm.compacted_before_seq);
        }
    }
    Ok(watermark)
}

// ============================================================================
// SyncService
// ============================================================================

/// Authoritative server-side sync coordinator handling `/snapshot`, `/push`, `/pull`,
/// and scope revocation persistence + live fan-out.
pub struct SyncService {
    repo: Arc<dyn Repository>,
    acl: AclService<dyn Repository>,
    sharing: Arc<SharingService<dyn Repository>>,
    realtime: RealtimeHub,
    post_commit_hook: Option<Arc<dyn PostCommitHook>>,
    metrics: Option<Arc<MetricsRegistry>>,
    push_lock: Arc<AsyncMutex<()>>,
    op_cache: Arc<StdMutex<OpDedupCache>>,
    note_states: Arc<StdMutex<NoteStateCache>>,
}

impl fmt::Debug for SyncService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncService")
            .field("realtime", &self.realtime)
            .finish()
    }
}

impl SyncService {
    /// Constructs a new [`SyncService`].
    #[must_use]
    pub fn new(
        repo: Arc<dyn Repository>,
        sharing: Arc<SharingService<dyn Repository>>,
        realtime: RealtimeHub,
    ) -> Self {
        let acl = AclService::new(Arc::clone(&repo));
        Self {
            repo,
            acl,
            sharing,
            realtime,
            post_commit_hook: None,
            metrics: None,
            push_lock: Arc::new(AsyncMutex::new(())),
            op_cache: Arc::new(StdMutex::new(OpDedupCache::default())),
            note_states: Arc::new(StdMutex::new(NoteStateCache::default())),
        }
    }

    /// Attaches an optional non-blocking [`PostCommitHook`] invoked after each committed op.
    #[must_use]
    pub fn with_post_commit_hook(mut self, hook: Arc<dyn PostCommitHook>) -> Self {
        self.post_commit_hook = Some(hook);
        self
    }

    /// Attaches an optional Prometheus [`MetricsRegistry`] to record sync push operation outcomes.
    #[must_use]
    pub fn with_metrics(mut self, metrics: Arc<MetricsRegistry>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    /// Returns a reference to the underlying [`RealtimeHub`].
    #[must_use]
    pub fn realtime(&self) -> &RealtimeHub {
        &self.realtime
    }

    /// Returns a reference to the underlying [`AclService`].
    #[must_use]
    pub fn acl(&self) -> &AclService<dyn Repository> {
        &self.acl
    }

    /// Builds a full authorized workspace snapshot for `auth.user_id`.
    ///
    /// Strictly includes `user_task_plans` and `PersonalToday` ordering ONLY for `auth.user_id`.
    /// Internal consumers (REST views, exports, etc.) do not need sync merge metadata.
    pub async fn snapshot(&self, auth: &AuthContext) -> Result<SyncSnapshotResponse, SyncError> {
        self.snapshot_inner(auth, false).await
    }

    pub(super) async fn wire_snapshot(
        &self,
        auth: &AuthContext,
    ) -> Result<SyncSnapshotResponse, SyncError> {
        self.snapshot_inner(auth, true).await
    }

    async fn snapshot_inner(
        &self,
        auth: &AuthContext,
        include_tag_sync: bool,
    ) -> Result<SyncSnapshotResponse, SyncError> {
        auth.require_any_scope(&[Scope::Sync, Scope::Read])?;
        // Do not return a cursor from after a snapshot barrier with rows read before it.
        let _guard = self.write_guard().await;
        let user_id = auth.user_id;

        let authorized_scopes = self.acl.resolve_authorized_scopes(user_id).await?;
        let (authorized_areas, authorized_projects) =
            parse_authorized_containers(&authorized_scopes);

        let mut areas = Vec::with_capacity(authorized_areas.len());
        for &area_id in &authorized_areas {
            if let Some(area) = self.repo.get_area(area_id).await? {
                areas.push(area);
            }
        }
        areas.sort_by_key(|a| a.id);

        let mut projects = Vec::with_capacity(authorized_projects.len());
        let mut headings = Vec::new();
        for &project_id in &authorized_projects {
            if let Some(project) = self.repo.get_project(project_id).await? {
                projects.push(project);
                let mut proj_headings = self.repo.list_headings_by_project(project_id).await?;
                headings.append(&mut proj_headings);
            }
        }
        projects.sort_by_key(|p| p.id);
        headings.sort_by_key(|h| h.id);

        let tasks_map = self
            .load_authorized_tasks(user_id, &authorized_areas, &authorized_projects)
            .await?;

        let mut checklist_items = Vec::new();
        let mut reminders = Vec::new();
        let mut external_refs = Vec::new();
        for &task_id in tasks_map.keys() {
            checklist_items.extend(self.repo.list_checklist_items(task_id).await?);
            reminders.extend(self.repo.list_reminders_by_task(task_id).await?);
            external_refs.extend(self.repo.list_external_refs_by_task(task_id).await?);
        }
        checklist_items.sort_by_key(|c| c.id);
        reminders.sort_by_key(|r| r.id);
        external_refs.sort_by_key(|e| e.id);

        let tasks: Vec<Task> = tasks_map.values().cloned().collect();

        // Collect user's own tags plus any tags referenced on authorized shared containers/tasks.
        let mut tags_map: BTreeMap<_, Tag> = BTreeMap::new();
        for tag in self.repo.list_tags_by_owner(user_id).await? {
            tags_map.insert(tag.id, tag);
        }
        // Metadata must use only owned tags, and be read under the same guard as the cursor.
        let tag_sync = if include_tag_sync {
            Some(
                self.snapshot_tag_sync(user_id, tags_map.keys().copied())
                    .await?,
            )
        } else {
            None
        };
        let mut referenced_tag_ids = BTreeSet::new();
        for area in &areas {
            referenced_tag_ids.extend(area.tag_ids.iter().copied());
        }
        for project in &projects {
            referenced_tag_ids.extend(project.tag_ids.iter().copied());
        }
        for task in &tasks {
            referenced_tag_ids.extend(task.tag_ids.iter().copied());
        }
        for tag_id in referenced_tag_ids {
            if !tags_map.contains_key(&tag_id)
                && let Some(tag) = self.repo.get_tag(tag_id).await?
            {
                tags_map.insert(tag.id, tag);
            }
        }
        let tags: Vec<Tag> = tags_map.into_values().collect();

        let mut repeat_templates = self.repo.list_repeat_templates_by_owner(user_id).await?;
        repeat_templates.sort_by_key(|t| t.id);

        // STRICT INVARIANT: only return UserTaskPlan rows belonging to `auth.user_id`.
        let mut user_task_plans: Vec<UserTaskPlan> = self
            .repo
            .list_user_task_plans(user_id, None)
            .await?
            .into_iter()
            .filter(|plan| plan.user_id == user_id && tasks_map.contains_key(&plan.task_id))
            .collect();
        user_task_plans.sort_by_key(|p| (p.user_id, p.task_id));

        // Collect order entries for personal contexts + authorized shared containers.
        let mut order_entries = Vec::new();
        order_entries.extend(
            self.repo
                .list_order_entries(user_id, OrderContext::Inbox)
                .await?,
        );
        order_entries.extend(
            self.repo
                .list_order_entries(user_id, OrderContext::Tags)
                .await?,
        );
        order_entries.extend(
            self.repo
                .list_order_entries(user_id, OrderContext::PersonalToday(user_id))
                .await?,
        );
        for &area_id in &authorized_areas {
            order_entries.extend(
                self.repo
                    .list_order_entries(user_id, OrderContext::Area(area_id))
                    .await?,
            );
        }
        for &project_id in &authorized_projects {
            order_entries.extend(
                self.repo
                    .list_order_entries(user_id, OrderContext::Project(project_id))
                    .await?,
            );
        }
        for heading in &headings {
            order_entries.extend(
                self.repo
                    .list_order_entries(user_id, OrderContext::Heading(heading.id))
                    .await?,
            );
        }
        for &task_id in tasks_map.keys() {
            order_entries.extend(
                self.repo
                    .list_order_entries(user_id, OrderContext::Checklist(task_id))
                    .await?,
            );
        }

        // Collect share grants for authorized Areas and Projects.
        let mut shares = Vec::new();
        for &area_id in &authorized_areas {
            shares.extend(
                self.repo
                    .list_resource_shares(ShareScope::Area(area_id))
                    .await?,
            );
        }
        for &project_id in &authorized_projects {
            shares.extend(
                self.repo
                    .list_resource_shares(ShareScope::Project(project_id))
                    .await?,
            );
        }

        // Collect cascade-trash links strictly for authorized trashed headings and authorized tasks.
        let mut heading_trash_links = BTreeMap::new();
        for heading in &headings {
            if heading.trashed_at.is_some() {
                let linked: Vec<TaskId> = self
                    .repo
                    .list_heading_trash_links(heading.id)
                    .await?
                    .into_iter()
                    .filter(|tid| tasks_map.contains_key(tid))
                    .collect();
                if !linked.is_empty() {
                    heading_trash_links.insert(heading.id, linked);
                }
            }
        }

        let latest_seq = self.repo.latest_server_seq().await?.max(0) as u64;
        let compaction_watermark =
            effective_compaction_watermark(self.repo.as_ref(), &authorized_scopes).await? as u64;

        Ok(SyncSnapshotResponse {
            protocol_version: PROTOCOL_VERSION,
            entities: SnapshotEntities {
                tasks,
                projects,
                areas,
                headings,
                checklist_items,
                tags,
                reminders,
                repeat_templates,
                external_refs,
            },
            user_task_plans,
            order_entries,
            shares,
            heading_trash_links,
            tag_sync,
            latest_seq,
            compaction_watermark,
            server_time_ms: now_timestamp(),
        })
    }

    /// Pulls authorized sync operations strictly after `since`, returning `410 Gone`
    /// if `since` falls below the effective compaction watermark.
    pub async fn pull(
        &self,
        auth: &AuthContext,
        since: i64,
        limit: u32,
    ) -> Result<PullResponse, SyncError> {
        auth.require_any_scope(&[Scope::Sync, Scope::Read])?;
        if since < 0 {
            return Err(SyncError::bad_request(
                "invalid_since",
                "since cursor must be >= 0",
            ));
        }
        if limit == 0 {
            return Err(SyncError::bad_request(
                "invalid_limit",
                "limit must be >= 1",
            ));
        }
        let effective_limit = limit.min(MAX_PULL_LIMIT);
        let _guard = self.write_guard().await;

        let authorized_scopes = self.acl.resolve_authorized_scopes(auth.user_id).await?;
        let compaction_watermark =
            effective_compaction_watermark(self.repo.as_ref(), &authorized_scopes).await?;
        let latest_seq = self.repo.latest_server_seq().await?.max(0) as u64;

        if compaction_watermark > 0 && since < compaction_watermark {
            return Err(SyncError::gone(
                format!(
                    "cursor {since} is below server compaction watermark {compaction_watermark}; re-bootstrap via /api/v1/sync/snapshot"
                ),
                compaction_watermark as u64,
                latest_seq,
            ));
        }

        let fetch_limit = effective_limit.saturating_add(1);
        let mut rows = self
            .repo
            .pull_sync_ops(since, &authorized_scopes, fetch_limit)
            .await?;

        let has_more = rows.len() > effective_limit as usize;
        if has_more {
            rows.truncate(effective_limit as usize);
        }

        let mut ops = Vec::new();
        let mut revoked_scopes = Vec::new();
        let mut next_seq = since.max(0) as u64;

        for row in rows {
            let seq = row.server_seq.max(0) as u64;
            if seq > next_seq {
                next_seq = seq;
            }

            if row.entity_type == SCOPE_REVOKED_ENTITY_TYPE {
                if let Ok(payload) = serde_json::from_str::<ScopeRevokedPayload>(&row.payload_json)
                {
                    revoked_scopes.push(RevokedScopeNotice {
                        server_seq: seq,
                        received_at_ms: row.received_at,
                        resource_type: payload.resource_type,
                        resource_id: payload.resource_id,
                        scope_key: payload.scope_key,
                    });
                }
                continue;
            }

            let envelope: OpEnvelope = serde_json::from_str(&row.payload_json).map_err(|err| {
                SyncError::Internal(format!(
                    "corrupt sync_ops payload at server_seq {}: {err}",
                    row.server_seq
                ))
            })?;
            // Defense in depth: the scoped snapshot barrier, not a v1 delta, conveys deletion.
            if matches!(envelope.action, DomainAction::DeleteTag { .. }) {
                continue;
            }
            let record = ServerOpRecord {
                server_seq: seq,
                received_at_ms: row.received_at,
                envelope,
            };

            // Defense-in-depth: NEVER leak another user's UserTaskPlan or PersonalToday order.
            if !is_op_visible_to_user(&record, auth.user_id) {
                continue;
            }

            ops.push(record);
        }

        Ok(PullResponse {
            protocol_version: PROTOCOL_VERSION,
            ops,
            revoked_scopes,
            next_seq,
            next_cursor: next_seq,
            has_more,
            latest_seq,
            server_time_ms: now_timestamp(),
        })
    }

    pub(crate) async fn write_guard(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.push_lock.lock().await
    }

    /// Processes a batch of client [`OpEnvelope`]s deterministically, persisting valid
    /// materialized updates + per-field LWW clocks + `sync_ops` and fanning out live deltas.
    pub async fn push(
        &self,
        auth: &AuthContext,
        req: PushRequest,
    ) -> Result<PushResponse, SyncError> {
        auth.require_any_scope(&[Scope::Sync, Scope::WriteTasks])?;

        if req.protocol_version != PROTOCOL_VERSION {
            return Err(SyncError::bad_request(
                "invalid_protocol_version",
                format!(
                    "unsupported protocol_version {}, expected {PROTOCOL_VERSION}",
                    req.protocol_version
                ),
            ));
        }

        if req.ops.len() > MAX_PUSH_BATCH_SIZE {
            return Err(SyncError::payload_too_large(
                "batch_too_large",
                format!(
                    "push batch contains {} ops, exceeding maximum of {MAX_PUSH_BATCH_SIZE}",
                    req.ops.len()
                ),
            ));
        }

        let _push_guard = self.write_guard().await;

        let mut accepted_op_ids = Vec::new();
        let mut duplicate_op_ids = Vec::new();
        let mut rejected = Vec::new();
        let mut acks = Vec::with_capacity(req.ops.len());
        let mut fanout_items: Vec<(Vec<String>, ServerOpRecord)> = Vec::new();
        let mut cascade_trashed_task_ids: Vec<TaskId> = Vec::new();

        for mut envelope in req.ops {
            let op_id = envelope.op_id;

            // 1. Strict actor identity check (prevents spoofing or probing another user's op_ids).
            let envelope_user = UserId::from_uuid(envelope.actor_id.as_uuid());
            if envelope_user != auth.user_id {
                let err = ApiError::new(
                    "actor_mismatch",
                    "operation actor_id does not match authenticated user",
                );
                push_rejection(&mut rejected, &mut acks, op_id, err);
                continue;
            }

            // 2. Protocol version guard per op.
            if envelope.protocol_version != PROTOCOL_VERSION {
                let err = ApiError::new(
                    "invalid_protocol_version",
                    format!(
                        "unsupported protocol_version {}, expected {PROTOCOL_VERSION}",
                        envelope.protocol_version
                    ),
                );
                push_rejection(&mut rejected, &mut acks, op_id, err);
                continue;
            }

            let is_tag_delete = matches!(envelope.action, DomainAction::DeleteTag { .. });
            // Permanent tag deletion requires the same write scope as the REST route.
            if is_tag_delete && !auth.scopes.allows(Scope::WriteTasks) {
                let err =
                    ApiError::new("insufficient_scope", "missing required scope 'write_tasks'");
                push_rejection(&mut rejected, &mut acks, op_id, err);
                continue;
            }

            // 3. Fast-path idempotent deduplication from in-memory cache. A delete
            // retry uses its owned tombstone instead of the unscoped cache.
            if !is_tag_delete && let Some(existing_seq) = self.cached_op_seq(op_id) {
                duplicate_op_ids.push(op_id);
                acks.push(SyncPushAck {
                    op_id,
                    server_seq: existing_seq,
                    status: PushOpStatus::Duplicate,
                    error: None,
                });
                continue;
            }

            // 4. Hard-delete policy enforcement (`forbid_hard_delete` for agent/MCP PATs).
            if auth.forbid_hard_delete
                && (is_tag_delete || matches!(envelope.action, DomainAction::PurgeTrashed { .. }))
            {
                let err = ApiError::new(
                    "hard_delete_forbidden",
                    "agent/mcp tokens are forbidden from performing permanent hard deletes",
                );
                push_rejection(&mut rejected, &mut acks, op_id, err);
                continue;
            }

            // 5. Authoritative ACL check before touching state or sync_ops.
            if let Err(api_err) = self.authorize_op(auth, &envelope).await? {
                push_rejection(&mut rejected, &mut acks, op_id, api_err);
                continue;
            }

            let tag_result = match envelope.action {
                DomainAction::UpsertTag {
                    tag_id, parent_id, ..
                } => Some(
                    self.apply_tag_upsert(auth.user_id, tag_id, parent_id, &envelope)
                        .await?,
                ),
                DomainAction::DeleteTag { tag_id } => Some(
                    match self
                        .apply_tag_delete(auth, tag_id, &envelope, Some(&req.device_id))
                        .await
                    {
                        // The atomic commit already signals a snapshot refresh; never
                        // enqueue a replayable DeleteTag delta, even for this device.
                        Ok(committed) => Ok((committed, None)),
                        Err(SyncError::Share(ShareError::NotFound(message))) => {
                            Err(ApiError::new("not_found", message))
                        }
                        Err(SyncError::Share(ShareError::Forbidden(message))) => {
                            Err(ApiError::new("permission_denied", message))
                        }
                        Err(SyncError::Db(DbError::Conflict(message))) => {
                            Err(ApiError::new("conflict", message))
                        }
                        Err(other) => return Err(other),
                    },
                ),
                _ => None,
            };
            if let Some(tag_result) = tag_result {
                let (committed, replay_received_at) = match tag_result {
                    Ok(result) => result,
                    Err(err) => {
                        if !is_tag_delete
                            && let Some(seq) =
                                self.find_persisted_op_seq(auth.user_id, op_id).await?
                        {
                            self.cache_op_seq(op_id, seq);
                            duplicate_op_ids.push(op_id);
                            acks.push(SyncPushAck {
                                op_id,
                                server_seq: seq,
                                status: PushOpStatus::Duplicate,
                                error: None,
                            });
                        } else {
                            push_rejection(&mut rejected, &mut acks, op_id, err);
                        }
                        continue;
                    }
                };
                let seq = committed.server_seq.max(0) as u64;
                if !is_tag_delete {
                    self.cache_op_seq(op_id, seq);
                }
                let status = match committed.status {
                    SyncOpStatus::Duplicate => {
                        duplicate_op_ids.push(op_id);
                        PushOpStatus::Duplicate
                    }
                    SyncOpStatus::Applied => {
                        accepted_op_ids.push(op_id);
                        if let Some(received_at_ms) = replay_received_at {
                            fanout_items.push((
                                vec![user_scope_key(auth.user_id)],
                                ServerOpRecord {
                                    server_seq: seq,
                                    received_at_ms,
                                    envelope,
                                },
                            ));
                        }
                        PushOpStatus::Applied
                    }
                };
                acks.push(SyncPushAck {
                    op_id,
                    server_seq: seq,
                    status,
                    error: None,
                });
                continue;
            }

            // 6. Hydrate scoped SyncState + entity_field_clocks + purge tombstones.
            let old_project_area = match &envelope.action {
                DomainAction::UpdateProject { project_id, .. } => self
                    .repo
                    .get_project(*project_id)
                    .await?
                    .map(|p| (*project_id, p.area_id)),
                _ => None,
            };
            let old_task_parent = match &envelope.action {
                DomainAction::MoveTask { task_id, .. }
                | DomainAction::PurgeTrashed {
                    target: PurgeTarget::Task(task_id),
                }
                | DomainAction::ConvertTaskToProject { task_id, .. } => {
                    self.repo.get_task(*task_id).await?.and_then(|t| t.parent)
                }
                _ => None,
            };
            let old_heading_project = match &envelope.action {
                DomainAction::PurgeTrashed {
                    target: PurgeTarget::Heading(heading_id),
                } => match self.repo.get_heading(*heading_id).await? {
                    Some(h) => Some(h.project_id),
                    None => self.purged_heading_project(*heading_id).await?,
                },
                DomainAction::TrashHeading { heading_id, .. }
                | DomainAction::RestoreHeading { heading_id } => self
                    .repo
                    .get_heading(*heading_id)
                    .await?
                    .map(|h| h.project_id),
                _ => None,
            };

            let mut sync_state = self
                .hydrate_sync_state_for_action(auth.user_id, &envelope.action)
                .await?;
            self.restore_cached_note_states(&mut sync_state);
            let before_workspace = sync_state.workspace.clone();
            let before_clocks = sync_state.field_clocks.clone();
            let before_tombstones = sync_state.tombstones.clone();

            let apply_ctx = SyncApplyContext {
                capabilities: ActorCapabilities {
                    allow_permanent_purge: !auth.forbid_hard_delete
                        && auth.actor_type != ActorType::Agent,
                },
                today: None,
                forbid_hard_delete: auth.forbid_hard_delete,
                now_ms: None,
            };

            let apply_result = apply_remote_op(&mut sync_state, &envelope, apply_ctx);

            // Do not replay a core no-op as a new order entry on v1 snapshot replicas,
            // which do not have tombstones for deleted tags.
            let stale_tag_order = matches!(envelope.action,
                DomainAction::ReorderItem { context: OrderContext::Tags, item_id, .. }
                if sync_state.is_purged(EntityKind::Tag, item_id)
            );
            if apply_result.status == PushOpStatus::Rejected || stale_tag_order {
                // Fallback DB duplicate check handles server-restart retries of non-repeatable ops.
                if let Some(existing_seq) = self.find_persisted_op_seq(auth.user_id, op_id).await? {
                    self.cache_op_seq(op_id, existing_seq);
                    duplicate_op_ids.push(op_id);
                    acks.push(SyncPushAck {
                        op_id,
                        server_seq: existing_seq,
                        status: PushOpStatus::Duplicate,
                        error: None,
                    });
                    continue;
                }

                let err = apply_result.error.unwrap_or_else(|| {
                    if stale_tag_order {
                        ApiError::new("tag_deleted", "cannot reorder a deleted tag")
                    } else {
                        ApiError::new("rejected", "operation rejected by sync engine")
                    }
                });
                push_rejection(&mut rejected, &mut acks, op_id, err);
                continue;
            }

            // 7. Compute storage scope_key, entity metadata, and realtime fan-out scopes.
            let routing = self
                .resolve_op_routing(
                    auth.user_id,
                    &envelope.action,
                    &sync_state.workspace,
                    old_task_parent,
                    old_heading_project,
                )
                .await?;

            // Legacy replicas do not have snapshot tombstones. Replay the projected tag IDs,
            // not references that the authoritative merge has already removed.
            if let Some(tag_ids) = action_tag_ids_mut(&mut envelope.action) {
                tag_ids.retain(|id| !sync_state.is_purged(EntityKind::Tag, id.as_uuid()));
            }
            let received_at = now_timestamp();
            let payload_json = serde_json::to_string(&envelope).map_err(|err| {
                SyncError::Internal(format!("failed to serialize op envelope: {err}"))
            })?;

            let new_sync_op = NewSyncOp {
                op_id,
                scope_key: routing.scope_key.clone(),
                entity_type: routing.entity_type,
                entity_id: routing.entity_id,
                actor_id: envelope.actor_id,
                actor_type: envelope.actor_type,
                client_timestamp: envelope.timestamp_ms,
                payload_json,
                received_at,
            };

            // 8. Append idempotently to `sync_ops` to obtain authoritative monotonic `server_seq`.
            let append_results = self.repo.append_sync_ops(&[new_sync_op]).await?;
            let Some(append_res) = append_results.into_iter().next() else {
                return Err(SyncError::Internal(
                    "append_sync_ops returned empty result".to_string(),
                ));
            };
            let assigned_seq = append_res.server_seq.max(0) as u64;
            self.cache_op_seq(op_id, assigned_seq);

            match append_res.status {
                SyncOpStatus::Duplicate => {
                    duplicate_op_ids.push(op_id);
                    acks.push(SyncPushAck {
                        op_id,
                        server_seq: assigned_seq,
                        status: PushOpStatus::Duplicate,
                        error: None,
                    });
                }
                SyncOpStatus::Applied => {
                    // 9. Materialize workspace diff + per-field clocks + purge tombstones to DB.
                    self.persist_workspace_diff(
                        auth.user_id,
                        &before_workspace,
                        &sync_state.workspace,
                    )
                    .await?;
                    self.persist_field_clock_diff(
                        &before_workspace,
                        &before_clocks,
                        &sync_state.field_clocks,
                        &before_tombstones,
                        &sync_state.tombstones,
                        envelope.actor_id,
                        envelope.op_id,
                    )
                    .await?;
                    self.save_cached_note_states(&sync_state);

                    if matches!(envelope.action, DomainAction::TrashHeading { .. }) {
                        for (&tid, after_task) in &sync_state.workspace.tasks {
                            if after_task.trashed_at.is_some()
                                && before_workspace
                                    .tasks
                                    .get(&tid)
                                    .is_none_or(|b| b.trashed_at.is_none())
                            {
                                cascade_trashed_task_ids.push(tid);
                            }
                        }
                    }

                    // 10. If UpdateProject moved a project out of a shared Area, emit ScopeRevoked.
                    if let Some((project_id, old_area_id)) = old_project_area {
                        let new_area_id = sync_state
                            .workspace
                            .projects
                            .get(&project_id)
                            .and_then(|p| p.area_id);
                        if old_area_id != new_area_id && old_area_id.is_some() {
                            let revoked_events = self
                                .sharing
                                .handle_project_area_change(project_id, old_area_id, new_area_id)
                                .await?;
                            self.publish_scope_revocations_locked(auth.user_id, &revoked_events)
                                .await?;
                        }
                    }

                    accepted_op_ids.push(op_id);
                    acks.push(SyncPushAck {
                        op_id,
                        server_seq: assigned_seq,
                        status: PushOpStatus::Applied,
                        error: None,
                    });

                    let expanded_scopes = self
                        .expand_member_fanout_scopes(routing.fanout_scopes)
                        .await?;
                    fanout_items.push((
                        expanded_scopes,
                        ServerOpRecord {
                            server_seq: assigned_seq,
                            received_at_ms: received_at,
                            envelope,
                        },
                    ));
                }
            }
        }

        let latest_seq = self.repo.latest_server_seq().await?.max(0) as u64;
        drop(_push_guard);

        // Fan out accepted ops to RealtimeHub and any non-blocking post-commit observer.
        for (scopes, record) in fanout_items {
            let seq = record.server_seq;
            self.realtime.publish_to_scopes(
                &scopes,
                LiveDeltaEvent::OpsAvailable {
                    latest_seq: seq,
                    ops: vec![record.clone()],
                },
            );
            if let Some(hook) = &self.post_commit_hook {
                Arc::clone(hook).on_committed(scopes, record);
            }
        }
        if !cascade_trashed_task_ids.is_empty() {
            let now_ms = now_timestamp();
            for tid in cascade_trashed_task_ids {
                self.realtime.invalidate_entity_presence(
                    PresenceEntityKind::Task,
                    &tid.to_string(),
                    now_ms,
                );
            }
        }

        if let Some(metrics) = &self.metrics {
            if !accepted_op_ids.is_empty() {
                metrics.inc_sync_push_ops("applied", accepted_op_ids.len() as u64);
            }
            if !duplicate_op_ids.is_empty() {
                metrics.inc_sync_push_ops("duplicate", duplicate_op_ids.len() as u64);
            }
            if !rejected.is_empty() {
                metrics.inc_sync_push_ops("rejected", rejected.len() as u64);
            }
        }

        Ok(PushResponse {
            protocol_version: PROTOCOL_VERSION,
            accepted_op_ids,
            duplicate_op_ids,
            rejected,
            latest_seq,
            acks,
            server_cursor: latest_seq,
            server_time_ms: now_timestamp(),
        })
    }

    /// Records `ScopeRevoked` sync ops for offline `/pull` delivery and publishes live
    /// `LiveDeltaEvent::ScopeRevoked` frames to each revoked user's `user:{uid}` channel.
    pub async fn publish_scope_revocations(
        &self,
        actor_id: UserId,
        events: &[ScopeRevokedEvent],
    ) -> Result<(), SyncError> {
        if events.is_empty() {
            return Ok(());
        }
        let _push_guard = self.push_lock.lock().await;
        self.publish_scope_revocations_locked(actor_id, events)
            .await
    }

    async fn publish_scope_revocations_locked(
        &self,
        actor_id: UserId,
        events: &[ScopeRevokedEvent],
    ) -> Result<(), SyncError> {
        if events.is_empty() {
            return Ok(());
        }

        let now = now_timestamp();
        let mut ops = Vec::with_capacity(events.len());
        for event in events {
            let payload = ScopeRevokedPayload {
                resource_type: event.resource_type,
                resource_id: event.resource_id,
                scope_key: event.scope_key(),
            };
            let payload_json = serde_json::to_string(&payload).map_err(|err| {
                SyncError::Internal(format!("failed to serialize scope_revoked op: {err}"))
            })?;
            ops.push(NewSyncOp {
                op_id: OpId::new(),
                scope_key: user_scope_key(event.user_id),
                entity_type: SCOPE_REVOKED_ENTITY_TYPE.to_string(),
                entity_id: event.scope_key(),
                actor_id: ActorId::from_uuid(actor_id.as_uuid()),
                actor_type: ActorType::Human,
                client_timestamp: now,
                payload_json,
                received_at: now,
            });
        }

        let _ = self.repo.append_sync_ops(&ops).await?;

        for event in events {
            self.realtime.publish_scope_revoked(
                event.user_id,
                event.resource_type,
                event.resource_id,
            );
        }

        Ok(())
    }

    // ========================================================================
    // Internal Helpers: Authorization, Hydration, Persistence, Routing
    // ========================================================================

    fn cached_op_seq(&self, op_id: OpId) -> Option<u64> {
        self.op_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .get(op_id)
    }

    fn cache_op_seq(&self, op_id: OpId, server_seq: u64) {
        self.op_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(op_id, server_seq);
    }

    fn restore_cached_note_states(&self, sync_state: &mut SyncState) {
        let cache = self
            .note_states
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (&key, state) in &mut sync_state.note_states {
            if let Some(cached) = cache.get(&key) {
                *state = cached.clone();
            }
        }
    }

    fn save_cached_note_states(&self, sync_state: &SyncState) {
        let mut cache = self
            .note_states
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for (&key, state) in &sync_state.note_states {
            cache.insert(key, state.clone());
        }
        for (&key, tombstone) in &sync_state.tombstones {
            if tombstone.purged_at.is_some() {
                cache.remove(&key);
            }
        }
    }

    async fn expand_member_fanout_scopes(
        &self,
        mut scopes: Vec<String>,
    ) -> Result<Vec<String>, SyncError> {
        let mut extra_users = Vec::new();
        for scope in &scopes {
            if let Some(raw_pid) = scope.strip_prefix("project:")
                && let Ok(pid) = ProjectId::from_str(raw_pid)
            {
                if let Some(project) = self.repo.get_project(pid).await? {
                    if self
                        .acl
                        .can_read(project.created_by, EntityRef::Project(pid))
                        .await?
                    {
                        extra_users.push(project.created_by);
                    }
                    if let Some(aid) = project.area_id {
                        if let Some(area) = self.repo.get_area(aid).await?
                            && self
                                .acl
                                .can_read(area.created_by, EntityRef::Project(pid))
                                .await?
                        {
                            extra_users.push(area.created_by);
                        }
                        for grant in self
                            .repo
                            .list_resource_shares(ShareScope::Area(aid))
                            .await?
                        {
                            extra_users.push(grant.user_id);
                        }
                    }
                }
                for grant in self
                    .repo
                    .list_resource_shares(ShareScope::Project(pid))
                    .await?
                {
                    extra_users.push(grant.user_id);
                }
            } else if let Some(raw_aid) = scope.strip_prefix("area:")
                && let Ok(aid) = AreaId::from_str(raw_aid)
            {
                if let Some(area) = self.repo.get_area(aid).await?
                    && self
                        .acl
                        .can_read(area.created_by, EntityRef::Area(aid))
                        .await?
                {
                    extra_users.push(area.created_by);
                }
                for grant in self
                    .repo
                    .list_resource_shares(ShareScope::Area(aid))
                    .await?
                {
                    extra_users.push(grant.user_id);
                }
            }
        }

        for uid in extra_users {
            push_unique(&mut scopes, user_scope_key(uid));
        }
        Ok(scopes)
    }

    async fn find_persisted_op_seq(
        &self,
        user_id: UserId,
        op_id: OpId,
    ) -> Result<Option<u64>, SyncError> {
        let scopes = self.acl.resolve_authorized_scopes(user_id).await?;
        let mut cursor: i64 = 0;
        loop {
            let batch = self.repo.pull_sync_ops(cursor, &scopes, 500).await?;
            if batch.is_empty() {
                return Ok(None);
            }
            for rec in &batch {
                if rec.op_id == op_id {
                    return Ok(Some(rec.server_seq.max(0) as u64));
                }
                cursor = cursor.max(rec.server_seq);
            }
            if batch.len() < 500 {
                return Ok(None);
            }
        }
    }

    async fn load_authorized_tasks(
        &self,
        user_id: UserId,
        authorized_areas: &BTreeSet<AreaId>,
        authorized_projects: &BTreeSet<ProjectId>,
    ) -> Result<BTreeMap<TaskId, Task>, SyncError> {
        let mut tasks = BTreeMap::new();

        for task in self.repo.list_tasks_by_owner(user_id, true).await? {
            if self.acl.can_read(user_id, EntityRef::Task(task.id)).await? {
                tasks.insert(task.id, task);
            }
        }

        for &project_id in authorized_projects {
            for task in self
                .repo
                .list_tasks_by_project(project_id, None, true)
                .await?
            {
                tasks.insert(task.id, task);
            }
        }

        // Also discover direct Area-parented tasks created by any workspace user (including
        // former collaborators who later left or were removed from the shared Area).
        if !authorized_areas.is_empty() {
            for user in self.repo.list_users().await? {
                if user.id == user_id {
                    continue;
                }
                for task in self.repo.list_tasks_by_owner(user.id, true).await? {
                    if let Some(TaskParent::Area(aid)) = task.parent
                        && authorized_areas.contains(&aid)
                    {
                        tasks.insert(task.id, task);
                    }
                }
            }
        }

        Ok(tasks)
    }

    async fn purged_heading_project(
        &self,
        heading_id: HeadingId,
    ) -> Result<Option<ProjectId>, SyncError> {
        let clocks = self
            .repo
            .get_field_clocks(EntityKind::Heading.as_str(), &heading_id.to_string())
            .await?;
        Ok(clocks.iter().find_map(|clock| {
            clock
                .field_name
                .strip_prefix(PURGED_PROJECT_FIELD_PREFIX)
                .and_then(|raw| ProjectId::from_str(raw).ok())
        }))
    }

    async fn has_writable_heading_op_history(
        &self,
        user_id: UserId,
        heading_id: HeadingId,
    ) -> Result<bool, SyncError> {
        let scopes = self.acl.resolve_authorized_scopes(user_id).await?;
        let hid_str = heading_id.to_string();
        let mut cursor: i64 = 0;
        loop {
            let batch = self.repo.pull_sync_ops(cursor, &scopes, 500).await?;
            if batch.is_empty() {
                return Ok(false);
            }
            for rec in &batch {
                if rec.entity_type == EntityKind::Heading.as_str()
                    && rec.entity_id == hid_str
                    && let Some(raw_pid) = rec.scope_key.strip_prefix("project:")
                    && let Ok(pid) = ProjectId::from_str(raw_pid)
                    && self
                        .acl
                        .can_write_shared(user_id, EntityRef::Project(pid))
                        .await?
                {
                    return Ok(true);
                }
                cursor = cursor.max(rec.server_seq);
            }
            if batch.len() < 500 {
                return Ok(false);
            }
        }
    }

    /// Authorizes write/purge actions targeting a heading that no longer exists in `headings`.
    ///
    /// - If no `__purged_at` tombstone exists, returns `Ok(Ok(()))` so `apply_remote_op` emits its
    ///   standard `not_found` error.
    /// - If a purge tombstone exists, verifies that `user_id` currently has write access to the
    ///   heading's owning project (recorded via `__purged_project:<pid>` or authorized op history,
    ///   falling back to the purging actor only when the owning project itself was also purged).
    /// - Unauthorized callers (outsiders, viewers, or revoked members) receive the exact same
    ///   `not_found` error as an unknown heading — eliminating any `Applied` or `tombstone_conflict`
    ///   existence oracle while preserving idempotent purges and `tombstone_conflict` for authorized
    ///   project editors/owners.
    async fn authorize_purged_heading_write(
        &self,
        user_id: UserId,
        heading_id: HeadingId,
    ) -> Result<Result<(), ApiError>, SyncError> {
        let clocks = self
            .repo
            .get_field_clocks(EntityKind::Heading.as_str(), &heading_id.to_string())
            .await?;

        let Some(purged_clock) = clocks.iter().find(|c| c.field_name == PURGED_AT_FIELD_NAME)
        else {
            return Ok(Ok(()));
        };

        let recorded_project_id = clocks.iter().find_map(|c| {
            c.field_name
                .strip_prefix(PURGED_PROJECT_FIELD_PREFIX)
                .and_then(|raw| ProjectId::from_str(raw).ok())
        });

        let authorized = if let Some(pid) = recorded_project_id {
            if self.repo.get_project(pid).await?.is_some() {
                self.acl
                    .can_write_shared(user_id, EntityRef::Project(pid))
                    .await?
            } else {
                purged_clock.actor_id == ActorId::from_uuid(user_id.as_uuid())
            }
        } else {
            self.has_writable_heading_op_history(user_id, heading_id)
                .await?
        };

        if authorized {
            Ok(Ok(()))
        } else {
            Ok(Err(ApiError::new(
                "not_found",
                format!("heading not found: {heading_id}"),
            )))
        }
    }

    /// Enforces server-side RBAC, container ownership, assignee validity, and
    /// `UserTaskPlan` isolation BEFORE `apply_remote_op` or `sync_ops` insertion.
    async fn authorize_op(
        &self,
        auth: &AuthContext,
        envelope: &OpEnvelope,
    ) -> Result<Result<(), ApiError>, SyncError> {
        let user_id = auth.user_id;

        match &envelope.action {
            DomainAction::CreateTask {
                task_id,
                parent,
                assignee_id,
                ..
            } => {
                if self.repo.get_task(*task_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Task(*task_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to mutate existing task",
                    )));
                }
                if let Err(err) = self.require_parent_write(user_id, *parent).await? {
                    return Ok(Err(err));
                }
                if let Some(assignee) = assignee_id {
                    let resource = match parent {
                        Some(TaskParent::Project { project_id, .. }) => AssigneeResource::Project {
                            project_id: *project_id,
                        },
                        Some(TaskParent::Area(area_id)) => {
                            AssigneeResource::Area { area_id: *area_id }
                        }
                        None => AssigneeResource::Personal { owner_id: user_id },
                    };
                    if let Err(err) = self.acl.validate_assignee(resource, *assignee).await {
                        return Ok(Err(ApiError::new("invalid_assignee", err.to_string())));
                    }
                }
            }

            DomainAction::UpdateTaskContent {
                task_id,
                assignee_id,
                ..
            } => {
                if self.repo.get_task(*task_id).await?.is_some() {
                    if !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Task(*task_id))
                        .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to mutate shared task content",
                        )));
                    }
                    if let FieldPatch::Set(assignee) = assignee_id
                        && let Err(err) = self.acl.validate_task_assignee(*task_id, *assignee).await
                    {
                        return Ok(Err(ApiError::new("invalid_assignee", err.to_string())));
                    }
                }
            }

            DomainAction::AssignPersonalPlan {
                user_id: target_uid,
                task_id,
                ..
            } => {
                if *target_uid != user_id {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "cannot modify another user's personal task plan",
                    )));
                }
                if self.repo.get_task(*task_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_personal_plan_for(user_id, *target_uid, *task_id)
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to plan this task",
                    )));
                }
            }

            DomainAction::AssignDeadline { task_id, .. }
            | DomainAction::SetEffort { task_id, .. }
            | DomainAction::CancelTask { task_id }
            | DomainAction::ReopenTask { task_id }
            | DomainAction::TrashTask { task_id }
            | DomainAction::RestoreTask { task_id } => {
                if self.repo.get_task(*task_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Task(*task_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to mutate task",
                    )));
                }
            }

            DomainAction::CompleteTask {
                task_id,
                completed_by,
            } => {
                if *completed_by != user_id {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "completed_by must match authenticated user",
                    )));
                }
                if self.repo.get_task(*task_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Task(*task_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to complete task",
                    )));
                }
            }

            DomainAction::MoveTask {
                task_id, parent, ..
            } => {
                if self.repo.get_task(*task_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Task(*task_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to move task",
                    )));
                }
                if let Err(err) = self.require_parent_write(user_id, *parent).await? {
                    return Ok(Err(err));
                }
            }

            DomainAction::LogCompleted {
                task_ids,
                project_ids,
            } => {
                for &tid in task_ids {
                    if self.repo.get_task(tid).await?.is_some()
                        && !self
                            .acl
                            .can_write_shared(user_id, EntityRef::Task(tid))
                            .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to log completed task",
                        )));
                    }
                }
                for &pid in project_ids {
                    if self.repo.get_project(pid).await?.is_some()
                        && !self
                            .acl
                            .can_write_shared(user_id, EntityRef::Project(pid))
                            .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to log completed project",
                        )));
                    }
                }
            }

            DomainAction::PurgeTrashed { target } => match target {
                PurgeTarget::Task(tid) => {
                    if self.repo.get_task(*tid).await?.is_some()
                        && !self
                            .acl
                            .can_write_shared(user_id, EntityRef::Task(*tid))
                            .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to purge task",
                        )));
                    }
                }
                PurgeTarget::Project(pid) => {
                    // Editor cannot delete/trash/purge a shared Project — Owner only!
                    if self.repo.get_project(*pid).await?.is_some()
                        && !self
                            .acl
                            .can_trash_resource(user_id, ShareScope::Project(*pid))
                            .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "only an owner may delete or purge a shared project",
                        )));
                    }
                }
                PurgeTarget::Heading(hid) => {
                    if self.repo.get_heading(*hid).await?.is_some() {
                        if !self
                            .acl
                            .can_write_shared(user_id, EntityRef::Heading(*hid))
                            .await?
                        {
                            return Ok(Err(ApiError::new(
                                "permission_denied",
                                "not authorized to purge heading in shared project",
                            )));
                        }
                    } else if let Err(err) =
                        self.authorize_purged_heading_write(user_id, *hid).await?
                    {
                        return Ok(Err(err));
                    }
                }
            },

            DomainAction::ConvertTaskToProject {
                task_id,
                new_project_id,
                area_id,
            } => {
                if self.repo.get_project(*new_project_id).await?.is_some() {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "target project id already exists",
                    )));
                }
                if self.repo.get_task(*task_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Task(*task_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to convert task to project",
                    )));
                }
                if let Some(aid) = area_id
                    && self.repo.get_area(*aid).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Area(*aid))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to create project in target area",
                    )));
                }
            }

            DomainAction::CreateProject {
                project_id,
                area_id,
                ..
            } => {
                if self.repo.get_project(*project_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Project(*project_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to mutate existing project",
                    )));
                }
                if let Some(aid) = area_id
                    && self.repo.get_area(*aid).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Area(*aid))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to create project in target area",
                    )));
                }
            }

            DomainAction::UpdateProject {
                project_id,
                area_id,
                ..
            } => {
                if let Some(existing) = self.repo.get_project(*project_id).await? {
                    if !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Project(*project_id))
                        .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to update project",
                        )));
                    }
                    match area_id {
                        FieldPatch::Set(new_aid) => {
                            if self.repo.get_area(*new_aid).await?.is_some()
                                && !self
                                    .acl
                                    .can_write_shared(user_id, EntityRef::Area(*new_aid))
                                    .await?
                            {
                                return Ok(Err(ApiError::new(
                                    "permission_denied",
                                    "not authorized to move project into target area",
                                )));
                            }
                            if let Some(old_aid) = existing.area_id
                                && old_aid != *new_aid
                                && !self
                                    .acl
                                    .can_manage_share(user_id, ShareScope::Project(*project_id))
                                    .await?
                            {
                                return Ok(Err(ApiError::new(
                                    "permission_denied",
                                    "only a project owner may move a project out of a shared area",
                                )));
                            }
                        }
                        FieldPatch::Clear => {
                            if existing.area_id.is_some()
                                && !self
                                    .acl
                                    .can_manage_share(user_id, ShareScope::Project(*project_id))
                                    .await?
                            {
                                return Ok(Err(ApiError::new(
                                    "permission_denied",
                                    "only a project owner may remove a project from a shared area",
                                )));
                            }
                        }
                        FieldPatch::Unchanged => {}
                    }
                }
            }

            DomainAction::CompleteProject { project_id } => {
                if self.repo.get_project(*project_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Project(*project_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to complete project",
                    )));
                }
            }

            DomainAction::CreateArea { area_id, .. } | DomainAction::UpdateArea { area_id, .. } => {
                if self.repo.get_area(*area_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Area(*area_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to mutate shared area",
                    )));
                }
            }

            DomainAction::CreateHeading {
                heading_id,
                project_id,
                ..
            } => {
                if let Some(existing) = self.repo.get_heading(*heading_id).await? {
                    if existing.project_id != *project_id {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "cannot reassign existing heading to a different project",
                        )));
                    }
                    if !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Heading(*heading_id))
                        .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to mutate existing heading",
                        )));
                    }
                }
                if self.repo.get_project(*project_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Project(*project_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to create heading in shared project",
                    )));
                }
            }

            DomainAction::RenameHeading { heading_id, .. }
            | DomainAction::ArchiveHeading { heading_id }
            | DomainAction::UnarchiveHeading { heading_id }
            | DomainAction::TrashHeading { heading_id, .. }
            | DomainAction::RestoreHeading { heading_id } => {
                if self.repo.get_heading(*heading_id).await?.is_some() {
                    if !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Heading(*heading_id))
                        .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to mutate heading in shared project",
                        )));
                    }
                } else if let Err(err) = self
                    .authorize_purged_heading_write(user_id, *heading_id)
                    .await?
                {
                    return Ok(Err(err));
                }
            }

            DomainAction::UpsertChecklistItem {
                item_id, task_id, ..
            } => {
                if self.repo.get_task(*task_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Task(*task_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to mutate checklist items on shared task",
                    )));
                }
                let on_target_task = self
                    .repo
                    .list_checklist_items(*task_id)
                    .await?
                    .iter()
                    .any(|item| item.id == *item_id);
                if !on_target_task
                    && self
                        .find_any_checklist_item_owner(*item_id)
                        .await?
                        .is_some()
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "checklist item id already belongs to another task",
                    )));
                }
            }

            DomainAction::ToggleChecklistItem { item_id, .. }
            | DomainAction::DeleteChecklistItem { item_id } => {
                if let Some((task_id, _)) =
                    self.find_checklist_item_owner(user_id, *item_id).await?
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Task(task_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to mutate checklist item",
                    )));
                }
            }

            // The atomic tag path checks ownership and affected-reference ACLs.
            DomainAction::UpsertTag { .. } | DomainAction::DeleteTag { .. } => {}

            DomainAction::SetItemTags { target, .. } => match target {
                TagTarget::Task(tid) => {
                    if self.repo.get_task(*tid).await?.is_some()
                        && !self
                            .acl
                            .can_write_shared(user_id, EntityRef::Task(*tid))
                            .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to tag shared task",
                        )));
                    }
                }
                TagTarget::Project(pid) => {
                    if self.repo.get_project(*pid).await?.is_some()
                        && !self
                            .acl
                            .can_write_shared(user_id, EntityRef::Project(*pid))
                            .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to tag shared project",
                        )));
                    }
                }
                TagTarget::Area(aid) => {
                    if self.repo.get_area(*aid).await?.is_some()
                        && !self
                            .acl
                            .can_write_shared(user_id, EntityRef::Area(*aid))
                            .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to tag shared area",
                        )));
                    }
                }
            },

            DomainAction::ReorderItem {
                context, item_id, ..
            } => match context {
                OrderContext::PersonalToday(target_uid) => {
                    if *target_uid != user_id {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "cannot modify another user's personal Today order",
                        )));
                    }
                    let tid = TaskId::from_uuid(*item_id);
                    if self.repo.get_task(tid).await?.is_some()
                        && !self.acl.can_read(user_id, EntityRef::Task(tid)).await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to order this task in personal Today",
                        )));
                    }
                }
                OrderContext::Project(pid) => {
                    if self.repo.get_project(*pid).await?.is_some()
                        && !self
                            .acl
                            .can_write_shared(user_id, EntityRef::Project(*pid))
                            .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to reorder shared project",
                        )));
                    }
                }
                OrderContext::Heading(hid) => {
                    if self.repo.get_heading(*hid).await?.is_some() {
                        if !self
                            .acl
                            .can_write_shared(user_id, EntityRef::Heading(*hid))
                            .await?
                        {
                            return Ok(Err(ApiError::new(
                                "permission_denied",
                                "not authorized to reorder shared heading",
                            )));
                        }
                    } else if let Err(err) =
                        self.authorize_purged_heading_write(user_id, *hid).await?
                    {
                        return Ok(Err(err));
                    }
                }
                OrderContext::Area(aid) => {
                    if self.repo.get_area(*aid).await?.is_some()
                        && !self
                            .acl
                            .can_write_shared(user_id, EntityRef::Area(*aid))
                            .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to reorder shared area",
                        )));
                    }
                }
                OrderContext::Checklist(tid) => {
                    if self.repo.get_task(*tid).await?.is_some()
                        && !self
                            .acl
                            .can_write_shared(user_id, EntityRef::Task(*tid))
                            .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to reorder shared checklist",
                        )));
                    }
                }
                OrderContext::Inbox => {
                    let tid = TaskId::from_uuid(*item_id);
                    if self.repo.get_task(tid).await?.is_some()
                        && !self
                            .acl
                            .can_write_shared(user_id, EntityRef::Task(tid))
                            .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to reorder task in inbox",
                        )));
                    }
                }
                OrderContext::Tags => {}
            },

            DomainAction::UpsertReminder {
                reminder_id,
                task_id,
                ..
            } => {
                if let Some(existing) = self.repo.get_reminder(*reminder_id).await? {
                    if existing.task_id != *task_id {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "cannot reassign existing reminder to a different task",
                        )));
                    }
                    if !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Reminder(*reminder_id))
                        .await?
                    {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to mutate existing reminder",
                        )));
                    }
                }
                if self.repo.get_task(*task_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Task(*task_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to manage reminders on shared task",
                    )));
                }
            }

            DomainAction::DismissReminder { reminder_id }
            | DomainAction::SnoozeReminder { reminder_id, .. } => {
                if self.repo.get_reminder(*reminder_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Reminder(*reminder_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to mutate reminder on shared task",
                    )));
                }
            }

            DomainAction::UpsertRepeatTemplate {
                template_id,
                parent,
                ..
            } => {
                if let Err(err) = self.require_parent_write(user_id, *parent).await? {
                    return Ok(Err(err));
                }
                if self.repo.get_repeat_template(*template_id).await?.is_some() {
                    let owned = self
                        .repo
                        .list_repeat_templates_by_owner(user_id)
                        .await?
                        .iter()
                        .any(|t| t.id == *template_id);
                    if !owned {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to modify another user's repeat template",
                        )));
                    }
                }
            }

            DomainAction::PauseRepeatTemplate { template_id, .. }
            | DomainAction::StopRepeatTemplate { template_id } => {
                if self.repo.get_repeat_template(*template_id).await?.is_some() {
                    let owned = self
                        .repo
                        .list_repeat_templates_by_owner(user_id)
                        .await?
                        .iter()
                        .any(|t| t.id == *template_id);
                    if !owned {
                        return Ok(Err(ApiError::new(
                            "permission_denied",
                            "not authorized to modify another user's repeat template",
                        )));
                    }
                }
            }

            DomainAction::UpsertExternalRef {
                external_ref_id,
                task_id,
                ..
            } => {
                if self.repo.get_task(*task_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Task(*task_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "not authorized to link external ref on shared task",
                    )));
                }
                let on_target_task = self
                    .repo
                    .list_external_refs_by_task(*task_id)
                    .await?
                    .iter()
                    .any(|ext| ext.id == *external_ref_id);
                if !on_target_task
                    && self
                        .find_any_external_ref_owner(*external_ref_id)
                        .await?
                        .is_some()
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "external reference id already belongs to another task",
                    )));
                }
            }
        }

        Ok(Ok(()))
    }

    async fn require_parent_write(
        &self,
        user_id: UserId,
        parent: Option<TaskParent>,
    ) -> Result<Result<(), ApiError>, SyncError> {
        match parent {
            None => Ok(Ok(())),
            Some(TaskParent::Area(area_id)) => {
                if self.repo.get_area(area_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Area(area_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "viewer role or non-member cannot mutate shared area",
                    )));
                }
                Ok(Ok(()))
            }
            Some(TaskParent::Project { project_id, .. }) => {
                if self.repo.get_project(project_id).await?.is_some()
                    && !self
                        .acl
                        .can_write_shared(user_id, EntityRef::Project(project_id))
                        .await?
                {
                    return Ok(Err(ApiError::new(
                        "permission_denied",
                        "viewer role or non-member cannot mutate shared project",
                    )));
                }
                Ok(Ok(()))
            }
        }
    }

    async fn find_any_checklist_item_owner(
        &self,
        item_id: opending_core::ChecklistItemId,
    ) -> Result<Option<TaskId>, SyncError> {
        for user in self.repo.list_users().await? {
            for task in self.repo.list_tasks_by_owner(user.id, true).await? {
                for item in self.repo.list_checklist_items(task.id).await? {
                    if item.id == item_id {
                        return Ok(Some(task.id));
                    }
                }
            }
        }
        Ok(None)
    }

    async fn find_any_external_ref_owner(
        &self,
        external_ref_id: opending_core::ExternalRefId,
    ) -> Result<Option<TaskId>, SyncError> {
        for user in self.repo.list_users().await? {
            for task in self.repo.list_tasks_by_owner(user.id, true).await? {
                for ext in self.repo.list_external_refs_by_task(task.id).await? {
                    if ext.id == external_ref_id {
                        return Ok(Some(task.id));
                    }
                }
            }
        }
        Ok(None)
    }

    async fn find_checklist_item_owner(
        &self,
        user_id: UserId,
        item_id: opending_core::ChecklistItemId,
    ) -> Result<Option<(TaskId, ChecklistItem)>, SyncError> {
        let scopes = self.acl.resolve_authorized_scopes(user_id).await?;
        let (areas, projects) = parse_authorized_containers(&scopes);
        let tasks = self
            .load_authorized_tasks(user_id, &areas, &projects)
            .await?;
        for &task_id in tasks.keys() {
            for item in self.repo.list_checklist_items(task_id).await? {
                if item.id == item_id {
                    return Ok(Some((task_id, item)));
                }
            }
        }
        Ok(None)
    }

    /// Hydrates a focused [`SyncState`] containing all entities, share grants, per-field LWW
    /// clocks, and purge tombstones needed to run `opending_core::sync::apply_remote_op`.
    async fn hydrate_sync_state_for_action(
        &self,
        user_id: UserId,
        action: &DomainAction,
    ) -> Result<SyncState, SyncError> {
        let mut ws = WorkspaceState::default();
        let mut clock_targets: BTreeSet<(EntityKind, Uuid)> = BTreeSet::new();

        match action {
            DomainAction::CreateTask {
                task_id, parent, ..
            } => {
                clock_targets.insert((EntityKind::Task, task_id.as_uuid()));
                self.load_task_with_ancestors(&mut ws, &mut clock_targets, *task_id)
                    .await?;
                self.load_parent_ancestors(&mut ws, &mut clock_targets, *parent)
                    .await?;
            }
            DomainAction::UpdateTaskContent { task_id, .. }
            | DomainAction::AssignDeadline { task_id, .. }
            | DomainAction::SetEffort { task_id, .. }
            | DomainAction::CompleteTask { task_id, .. }
            | DomainAction::CancelTask { task_id }
            | DomainAction::ReopenTask { task_id }
            | DomainAction::TrashTask { task_id }
            | DomainAction::RestoreTask { task_id } => {
                clock_targets.insert((EntityKind::Task, task_id.as_uuid()));
                self.load_task_with_ancestors(&mut ws, &mut clock_targets, *task_id)
                    .await?;
            }
            DomainAction::MoveTask {
                task_id, parent, ..
            } => {
                clock_targets.insert((EntityKind::Task, task_id.as_uuid()));
                self.load_task_with_ancestors(&mut ws, &mut clock_targets, *task_id)
                    .await?;
                self.load_parent_ancestors(&mut ws, &mut clock_targets, *parent)
                    .await?;
            }
            DomainAction::AssignPersonalPlan {
                user_id: plan_uid,
                task_id,
                ..
            } => {
                clock_targets.insert((EntityKind::Task, task_id.as_uuid()));
                clock_targets.insert((
                    EntityKind::UserTaskPlan,
                    plan_entity_uuid(*plan_uid, *task_id),
                ));
                clock_targets.insert((
                    EntityKind::OrderEntry,
                    order_entity_uuid(OrderContext::PersonalToday(*plan_uid), task_id.as_uuid()),
                ));
                self.load_task_with_ancestors(&mut ws, &mut clock_targets, *task_id)
                    .await?;
                if let Some(plan) = self.repo.get_user_task_plan(*plan_uid, *task_id).await? {
                    ws.user_task_plans.insert((*plan_uid, *task_id), plan);
                }
                for entry in self
                    .repo
                    .list_order_entries(*plan_uid, OrderContext::PersonalToday(*plan_uid))
                    .await?
                {
                    ws.order_entries
                        .insert((entry.context, entry.item_id), entry);
                }
            }
            DomainAction::LogCompleted {
                task_ids,
                project_ids,
            } => {
                for &tid in task_ids {
                    clock_targets.insert((EntityKind::Task, tid.as_uuid()));
                    self.load_task_with_ancestors(&mut ws, &mut clock_targets, tid)
                        .await?;
                }
                for &pid in project_ids {
                    clock_targets.insert((EntityKind::Project, pid.as_uuid()));
                    self.load_project_with_area(&mut ws, &mut clock_targets, pid)
                        .await?;
                }
            }
            DomainAction::PurgeTrashed { target } => match target {
                PurgeTarget::Task(tid) => {
                    clock_targets.insert((EntityKind::Task, tid.as_uuid()));
                    self.load_task_with_ancestors(&mut ws, &mut clock_targets, *tid)
                        .await?;
                    self.load_task_children(&mut ws, &mut clock_targets, user_id, *tid)
                        .await?;
                }
                PurgeTarget::Project(pid) => {
                    clock_targets.insert((EntityKind::Project, pid.as_uuid()));
                    self.load_project_with_area(&mut ws, &mut clock_targets, *pid)
                        .await?;
                    for heading in self.repo.list_headings_by_project(*pid).await? {
                        clock_targets.insert((EntityKind::Heading, heading.id.as_uuid()));
                        let linked = self.repo.list_heading_trash_links(heading.id).await?;
                        if !linked.is_empty() {
                            ws.heading_trash_links.insert(heading.id, linked);
                        }
                        ws.headings.insert(heading.id, heading);
                    }
                    for task in self.repo.list_tasks_by_project(*pid, None, true).await? {
                        let tid = task.id;
                        clock_targets.insert((EntityKind::Task, tid.as_uuid()));
                        ws.tasks.insert(tid, task);
                        self.load_task_children(&mut ws, &mut clock_targets, user_id, tid)
                            .await?;
                    }
                }
                PurgeTarget::Heading(hid) => {
                    clock_targets.insert((EntityKind::Heading, hid.as_uuid()));
                    if let Some(heading) = self.repo.get_heading(*hid).await? {
                        let pid = heading.project_id;
                        ws.headings.insert(heading.id, heading);
                        self.load_project_with_area(&mut ws, &mut clock_targets, pid)
                            .await?;
                        for task in self
                            .repo
                            .list_tasks_by_project(pid, Some(*hid), true)
                            .await?
                        {
                            clock_targets.insert((EntityKind::Task, task.id.as_uuid()));
                            ws.tasks.insert(task.id, task);
                        }
                        let linked = self.repo.list_heading_trash_links(*hid).await?;
                        if !linked.is_empty() {
                            for &tid in &linked {
                                if !ws.tasks.contains_key(&tid) {
                                    self.load_task_with_ancestors(&mut ws, &mut clock_targets, tid)
                                        .await?;
                                } else {
                                    clock_targets.insert((EntityKind::Task, tid.as_uuid()));
                                }
                            }
                            ws.heading_trash_links.insert(*hid, linked);
                        }
                        for entry in self
                            .repo
                            .list_order_entries(user_id, OrderContext::Heading(*hid))
                            .await?
                        {
                            ws.order_entries
                                .insert((entry.context, entry.item_id), entry);
                        }
                        for entry in self
                            .repo
                            .list_order_entries(user_id, OrderContext::Project(pid))
                            .await?
                        {
                            if entry.item_id == hid.as_uuid() {
                                ws.order_entries
                                    .insert((entry.context, entry.item_id), entry);
                            }
                        }
                        let mut template_owners = BTreeSet::new();
                        template_owners.insert(user_id);
                        if let Some(project) = ws.projects.get(&pid) {
                            template_owners.insert(project.created_by);
                            if let Some(aid) = project.area_id {
                                if let Some(area) = ws.areas.get(&aid) {
                                    template_owners.insert(area.created_by);
                                }
                                for grant in self
                                    .repo
                                    .list_resource_shares(ShareScope::Area(aid))
                                    .await?
                                {
                                    template_owners.insert(grant.user_id);
                                }
                            }
                        }
                        for grant in self
                            .repo
                            .list_resource_shares(ShareScope::Project(pid))
                            .await?
                        {
                            template_owners.insert(grant.user_id);
                        }
                        for owner_id in template_owners {
                            for tpl in self.repo.list_repeat_templates_by_owner(owner_id).await? {
                                if matches!(
                                    tpl.parent,
                                    Some(TaskParent::Project {
                                        heading_id: Some(h),
                                        ..
                                    }) if h == *hid
                                ) {
                                    clock_targets
                                        .insert((EntityKind::RepeatTemplate, tpl.id.as_uuid()));
                                    ws.repeat_templates.insert(tpl.id, tpl);
                                }
                            }
                        }
                    }
                }
            },
            DomainAction::ConvertTaskToProject {
                task_id,
                new_project_id,
                area_id,
            } => {
                clock_targets.insert((EntityKind::Task, task_id.as_uuid()));
                clock_targets.insert((EntityKind::Project, new_project_id.as_uuid()));
                self.load_task_with_ancestors(&mut ws, &mut clock_targets, *task_id)
                    .await?;
                self.load_task_children(&mut ws, &mut clock_targets, user_id, *task_id)
                    .await?;
                if let Some(aid) = area_id {
                    self.load_area(&mut ws, &mut clock_targets, *aid).await?;
                }
                if let Some(plan) = self.repo.get_user_task_plan(user_id, *task_id).await? {
                    ws.user_task_plans.insert((user_id, *task_id), plan);
                }
            }
            DomainAction::CreateProject {
                project_id,
                area_id,
                ..
            } => {
                clock_targets.insert((EntityKind::Project, project_id.as_uuid()));
                self.load_project_with_area(&mut ws, &mut clock_targets, *project_id)
                    .await?;
                if let Some(aid) = area_id {
                    self.load_area(&mut ws, &mut clock_targets, *aid).await?;
                }
            }
            DomainAction::UpdateProject {
                project_id,
                area_id,
                ..
            } => {
                clock_targets.insert((EntityKind::Project, project_id.as_uuid()));
                self.load_project_with_area(&mut ws, &mut clock_targets, *project_id)
                    .await?;
                if let FieldPatch::Set(aid) = area_id {
                    self.load_area(&mut ws, &mut clock_targets, *aid).await?;
                }
            }
            DomainAction::CompleteProject { project_id } => {
                clock_targets.insert((EntityKind::Project, project_id.as_uuid()));
                self.load_project_with_area(&mut ws, &mut clock_targets, *project_id)
                    .await?;
            }
            DomainAction::CreateArea { area_id, .. } | DomainAction::UpdateArea { area_id, .. } => {
                clock_targets.insert((EntityKind::Area, area_id.as_uuid()));
                self.load_area(&mut ws, &mut clock_targets, *area_id)
                    .await?;
            }
            DomainAction::CreateHeading {
                heading_id,
                project_id,
                ..
            } => {
                clock_targets.insert((EntityKind::Heading, heading_id.as_uuid()));
                if let Some(heading) = self.repo.get_heading(*heading_id).await? {
                    ws.headings.insert(heading.id, heading);
                }
                self.load_project_with_area(&mut ws, &mut clock_targets, *project_id)
                    .await?;
            }
            DomainAction::RenameHeading { heading_id, .. }
            | DomainAction::ArchiveHeading { heading_id }
            | DomainAction::UnarchiveHeading { heading_id } => {
                clock_targets.insert((EntityKind::Heading, heading_id.as_uuid()));
                if let Some(heading) = self.repo.get_heading(*heading_id).await? {
                    let pid = heading.project_id;
                    ws.headings.insert(heading.id, heading);
                    self.load_project_with_area(&mut ws, &mut clock_targets, pid)
                        .await?;
                }
            }
            DomainAction::TrashHeading { heading_id, .. }
            | DomainAction::RestoreHeading { heading_id } => {
                clock_targets.insert((EntityKind::Heading, heading_id.as_uuid()));
                if let Some(heading) = self.repo.get_heading(*heading_id).await? {
                    let pid = heading.project_id;
                    ws.headings.insert(heading.id, heading);
                    self.load_project_with_area(&mut ws, &mut clock_targets, pid)
                        .await?;
                    for task in self
                        .repo
                        .list_tasks_by_project(pid, Some(*heading_id), true)
                        .await?
                    {
                        clock_targets.insert((EntityKind::Task, task.id.as_uuid()));
                        ws.tasks.insert(task.id, task);
                    }
                    let linked = self.repo.list_heading_trash_links(*heading_id).await?;
                    if !linked.is_empty() {
                        for &tid in &linked {
                            if !ws.tasks.contains_key(&tid) {
                                self.load_task_with_ancestors(&mut ws, &mut clock_targets, tid)
                                    .await?;
                            } else {
                                clock_targets.insert((EntityKind::Task, tid.as_uuid()));
                            }
                        }
                        ws.heading_trash_links.insert(*heading_id, linked);
                    }
                }
            }
            DomainAction::UpsertChecklistItem {
                item_id, task_id, ..
            } => {
                clock_targets.insert((EntityKind::ChecklistItem, item_id.as_uuid()));
                clock_targets.insert((EntityKind::Task, task_id.as_uuid()));
                self.load_task_with_ancestors(&mut ws, &mut clock_targets, *task_id)
                    .await?;
                for item in self.repo.list_checklist_items(*task_id).await? {
                    clock_targets.insert((EntityKind::ChecklistItem, item.id.as_uuid()));
                    ws.checklist_items.insert(item.id, item);
                }
            }
            DomainAction::ToggleChecklistItem { item_id, .. }
            | DomainAction::DeleteChecklistItem { item_id } => {
                clock_targets.insert((EntityKind::ChecklistItem, item_id.as_uuid()));
                if let Some((task_id, item)) =
                    self.find_checklist_item_owner(user_id, *item_id).await?
                {
                    ws.checklist_items.insert(item.id, item);
                    self.load_task_with_ancestors(&mut ws, &mut clock_targets, task_id)
                        .await?;
                }
            }
            DomainAction::DeleteTag { .. } | DomainAction::UpsertTag { .. } => {
                unreachable!("tag writes use the atomic tag path");
            }
            DomainAction::SetItemTags { target, .. } => match target {
                TagTarget::Task(tid) => {
                    clock_targets.insert((EntityKind::Task, tid.as_uuid()));
                    self.load_task_with_ancestors(&mut ws, &mut clock_targets, *tid)
                        .await?;
                }
                TagTarget::Project(pid) => {
                    clock_targets.insert((EntityKind::Project, pid.as_uuid()));
                    self.load_project_with_area(&mut ws, &mut clock_targets, *pid)
                        .await?;
                }
                TagTarget::Area(aid) => {
                    clock_targets.insert((EntityKind::Area, aid.as_uuid()));
                    self.load_area(&mut ws, &mut clock_targets, *aid).await?;
                }
            },
            DomainAction::ReorderItem {
                context, item_id, ..
            } => {
                clock_targets.insert((
                    EntityKind::OrderEntry,
                    order_entity_uuid(*context, *item_id),
                ));
                match context {
                    OrderContext::PersonalToday(uid) => {
                        let tid = TaskId::from_uuid(*item_id);
                        clock_targets.insert((EntityKind::Task, *item_id));
                        self.load_task_with_ancestors(&mut ws, &mut clock_targets, tid)
                            .await?;
                        if let Some(plan) = self.repo.get_user_task_plan(*uid, tid).await? {
                            clock_targets
                                .insert((EntityKind::UserTaskPlan, plan_entity_uuid(*uid, tid)));
                            ws.user_task_plans.insert((*uid, tid), plan);
                        }
                    }
                    OrderContext::Project(pid) => {
                        clock_targets.insert((EntityKind::Project, pid.as_uuid()));
                        clock_targets.insert((EntityKind::Task, *item_id));
                        self.load_project_with_area(&mut ws, &mut clock_targets, *pid)
                            .await?;
                    }
                    OrderContext::Heading(hid) => {
                        clock_targets.insert((EntityKind::Heading, hid.as_uuid()));
                        clock_targets.insert((EntityKind::Task, *item_id));
                        if let Some(heading) = self.repo.get_heading(*hid).await? {
                            let pid = heading.project_id;
                            ws.headings.insert(heading.id, heading);
                            self.load_project_with_area(&mut ws, &mut clock_targets, pid)
                                .await?;
                        }
                    }
                    OrderContext::Area(aid) => {
                        clock_targets.insert((EntityKind::Area, aid.as_uuid()));
                        clock_targets.insert((EntityKind::Task, *item_id));
                        clock_targets.insert((EntityKind::Project, *item_id));
                        self.load_area(&mut ws, &mut clock_targets, *aid).await?;
                    }
                    OrderContext::Checklist(tid) => {
                        clock_targets.insert((EntityKind::Task, tid.as_uuid()));
                        clock_targets.insert((EntityKind::ChecklistItem, *item_id));
                        self.load_task_with_ancestors(&mut ws, &mut clock_targets, *tid)
                            .await?;
                        for item in self.repo.list_checklist_items(*tid).await? {
                            clock_targets.insert((EntityKind::ChecklistItem, item.id.as_uuid()));
                            ws.checklist_items.insert(item.id, item);
                        }
                    }
                    OrderContext::Inbox => {
                        clock_targets.insert((EntityKind::Task, *item_id));
                    }
                    OrderContext::Tags => {
                        clock_targets.insert((EntityKind::Tag, *item_id));
                    }
                }
                for entry in self.repo.list_order_entries(user_id, *context).await? {
                    if entry.item_id == *item_id {
                        ws.order_entries
                            .insert((entry.context, entry.item_id), entry);
                    }
                }
            }
            DomainAction::UpsertReminder {
                reminder_id,
                task_id,
                ..
            } => {
                clock_targets.insert((EntityKind::Reminder, reminder_id.as_uuid()));
                clock_targets.insert((EntityKind::Task, task_id.as_uuid()));
                self.load_task_with_ancestors(&mut ws, &mut clock_targets, *task_id)
                    .await?;
                if let Some(rem) = self.repo.get_reminder(*reminder_id).await? {
                    ws.reminders.insert(rem.id, rem);
                }
            }
            DomainAction::DismissReminder { reminder_id }
            | DomainAction::SnoozeReminder { reminder_id, .. } => {
                clock_targets.insert((EntityKind::Reminder, reminder_id.as_uuid()));
                if let Some(rem) = self.repo.get_reminder(*reminder_id).await? {
                    let tid = rem.task_id;
                    ws.reminders.insert(rem.id, rem);
                    self.load_task_with_ancestors(&mut ws, &mut clock_targets, tid)
                        .await?;
                }
            }
            DomainAction::UpsertRepeatTemplate {
                template_id,
                parent,
                ..
            } => {
                clock_targets.insert((EntityKind::RepeatTemplate, template_id.as_uuid()));
                if let Some(tpl) = self.repo.get_repeat_template(*template_id).await? {
                    ws.repeat_templates.insert(tpl.id, tpl);
                }
                self.load_parent_ancestors(&mut ws, &mut clock_targets, *parent)
                    .await?;
            }
            DomainAction::PauseRepeatTemplate { template_id, .. }
            | DomainAction::StopRepeatTemplate { template_id } => {
                clock_targets.insert((EntityKind::RepeatTemplate, template_id.as_uuid()));
                if let Some(tpl) = self.repo.get_repeat_template(*template_id).await? {
                    let parent = tpl.parent;
                    ws.repeat_templates.insert(tpl.id, tpl);
                    self.load_parent_ancestors(&mut ws, &mut clock_targets, parent)
                        .await?;
                }
            }
            DomainAction::UpsertExternalRef {
                external_ref_id,
                task_id,
                ..
            } => {
                clock_targets.insert((EntityKind::ExternalRef, external_ref_id.as_uuid()));
                clock_targets.insert((EntityKind::Task, task_id.as_uuid()));
                self.load_task_with_ancestors(&mut ws, &mut clock_targets, *task_id)
                    .await?;
                for ext in self.repo.list_external_refs_by_task(*task_id).await? {
                    ws.external_refs.insert(ext.id, ext);
                }
            }
        }

        if let Some(tag_ids) = action_tag_ids(action) {
            clock_targets.extend(tag_ids.iter().map(|id| (EntityKind::Tag, id.as_uuid())));
        }
        let mut sync_state = SyncState::from_workspace(ws);
        for (kind, entity_uuid) in clock_targets {
            self.load_entity_clocks(&mut sync_state, kind, entity_uuid)
                .await?;
        }
        Ok(sync_state)
    }

    async fn load_entity_clocks(
        &self,
        state: &mut SyncState,
        kind: EntityKind,
        id: Uuid,
    ) -> Result<(), SyncError> {
        for clock in self
            .repo
            .get_field_clocks(kind.as_str(), &id.to_string())
            .await?
        {
            let stamp = FieldStamp::new(clock.hlc_timestamp, 0, clock.actor_id, clock.op_id);
            let key = parse_field_key(&clock.field_name);
            if clock.field_name == PURGED_AT_FIELD_NAME
                || (kind == EntityKind::Tag && key == Some(FieldKey::Deleted))
            {
                state.tombstones.insert(
                    (kind, id),
                    TombstoneRecord {
                        trashed_at: None,
                        purged_at: Some(clock.hlc_timestamp),
                        tombstone_hlc: if kind == EntityKind::Tag {
                            stamp.hlc()
                        } else {
                            HlcTimestamp::from_timestamp(clock.hlc_timestamp, 0, 0)
                        },
                    },
                );
            }
            if let Some(field) = key {
                state.field_clocks.insert((kind, id, field), stamp);
            }
        }
        Ok(())
    }

    async fn load_area(
        &self,
        ws: &mut WorkspaceState,
        clock_targets: &mut BTreeSet<(EntityKind, Uuid)>,
        area_id: AreaId,
    ) -> Result<(), SyncError> {
        clock_targets.insert((EntityKind::Area, area_id.as_uuid()));
        if let Some(area) = self.repo.get_area(area_id).await? {
            let created_by = area.created_by;
            let created_at = area.created_at;
            let updated_at = area.updated_at;
            ws.areas.insert(area.id, area);
            self.load_scope_shares(
                ws,
                ShareScope::Area(area_id),
                created_by,
                created_at,
                updated_at,
            )
            .await?;
        }
        Ok(())
    }

    async fn load_project_with_area(
        &self,
        ws: &mut WorkspaceState,
        clock_targets: &mut BTreeSet<(EntityKind, Uuid)>,
        project_id: ProjectId,
    ) -> Result<(), SyncError> {
        clock_targets.insert((EntityKind::Project, project_id.as_uuid()));
        if let Some(project) = self.repo.get_project(project_id).await? {
            let area_id = project.area_id;
            let created_by = project.created_by;
            let created_at = project.created_at;
            let updated_at = project.updated_at;
            ws.projects.insert(project.id, project);
            self.load_scope_shares(
                ws,
                ShareScope::Project(project_id),
                created_by,
                created_at,
                updated_at,
            )
            .await?;
            if let Some(aid) = area_id {
                self.load_area(ws, clock_targets, aid).await?;
            }
        }
        Ok(())
    }

    async fn load_parent_ancestors(
        &self,
        ws: &mut WorkspaceState,
        clock_targets: &mut BTreeSet<(EntityKind, Uuid)>,
        parent: Option<TaskParent>,
    ) -> Result<(), SyncError> {
        match parent {
            None => Ok(()),
            Some(TaskParent::Area(aid)) => self.load_area(ws, clock_targets, aid).await,
            Some(TaskParent::Project {
                project_id,
                heading_id,
            }) => {
                self.load_project_with_area(ws, clock_targets, project_id)
                    .await?;
                if let Some(hid) = heading_id {
                    clock_targets.insert((EntityKind::Heading, hid.as_uuid()));
                    if let Some(heading) = self.repo.get_heading(hid).await? {
                        ws.headings.insert(heading.id, heading);
                    }
                }
                Ok(())
            }
        }
    }

    async fn load_task_with_ancestors(
        &self,
        ws: &mut WorkspaceState,
        clock_targets: &mut BTreeSet<(EntityKind, Uuid)>,
        task_id: TaskId,
    ) -> Result<(), SyncError> {
        clock_targets.insert((EntityKind::Task, task_id.as_uuid()));
        if let Some(task) = self.repo.get_task(task_id).await? {
            let parent = task.parent;
            ws.tasks.insert(task.id, task);
            self.load_parent_ancestors(ws, clock_targets, parent)
                .await?;
            if let Some(linked_hid) = self.repo.find_heading_trash_link_for_task(task_id).await?
                && !ws.heading_trash_links.contains_key(&linked_hid)
            {
                let linked = self.repo.list_heading_trash_links(linked_hid).await?;
                if !linked.is_empty() {
                    ws.heading_trash_links.insert(linked_hid, linked);
                }
            }
        }
        Ok(())
    }

    async fn load_task_children(
        &self,
        ws: &mut WorkspaceState,
        clock_targets: &mut BTreeSet<(EntityKind, Uuid)>,
        user_id: UserId,
        task_id: TaskId,
    ) -> Result<(), SyncError> {
        for item in self.repo.list_checklist_items(task_id).await? {
            clock_targets.insert((EntityKind::ChecklistItem, item.id.as_uuid()));
            ws.checklist_items.insert(item.id, item);
        }
        for rem in self.repo.list_reminders_by_task(task_id).await? {
            clock_targets.insert((EntityKind::Reminder, rem.id.as_uuid()));
            ws.reminders.insert(rem.id, rem);
        }
        for ext in self.repo.list_external_refs_by_task(task_id).await? {
            clock_targets.insert((EntityKind::ExternalRef, ext.id.as_uuid()));
            ws.external_refs.insert(ext.id, ext);
        }
        for entry in self
            .repo
            .list_order_entries(user_id, OrderContext::Checklist(task_id))
            .await?
        {
            ws.order_entries
                .insert((entry.context, entry.item_id), entry);
        }
        Ok(())
    }

    async fn load_scope_shares(
        &self,
        ws: &mut WorkspaceState,
        scope: ShareScope,
        created_by: UserId,
        created_at: Timestamp,
        updated_at: Timestamp,
    ) -> Result<(), SyncError> {
        let grants = self.repo.list_resource_shares(scope).await?;
        if !grants.is_empty() {
            let has_owner = grants.iter().any(|g| g.role == ShareRole::Owner);
            if !has_owner {
                ws.share_grants.insert(
                    (scope, created_by),
                    ShareGrant {
                        scope,
                        user_id: created_by,
                        role: ShareRole::Owner,
                        granted_by: created_by,
                        created_at,
                        updated_at,
                    },
                );
            }
            for grant in grants {
                ws.share_grants.insert((grant.scope, grant.user_id), grant);
            }
        }
        Ok(())
    }

    async fn resolve_container_owner(
        &self,
        scope: ShareScope,
        fallback: UserId,
    ) -> Result<UserId, SyncError> {
        let grants = self.repo.list_resource_shares(scope).await?;
        if let Some(owner) = grants.iter().find(|g| g.role == ShareRole::Owner) {
            return Ok(owner.user_id);
        }
        Ok(fallback)
    }

    /// Persists all additions, updates, and deletions between `before` and `after` workspaces.
    async fn persist_workspace_diff(
        &self,
        actor_id: UserId,
        before: &WorkspaceState,
        after: &WorkspaceState,
    ) -> Result<(), SyncError> {
        // Areas (must precede Projects/Tasks for FK integrity).
        for (id, area) in &after.areas {
            if before.areas.get(id) != Some(area) {
                let owner_id = self
                    .resolve_container_owner(ShareScope::Area(*id), area.created_by)
                    .await?;
                self.repo.upsert_area(owner_id, area).await?;
            }
        }

        // Projects (must precede Headings/Tasks).
        for (id, project) in &after.projects {
            if before.projects.get(id) != Some(project) {
                let owner_id = self
                    .resolve_container_owner(ShareScope::Project(*id), project.created_by)
                    .await?;
                self.repo.upsert_project(owner_id, project).await?;
            }
        }

        // Headings.
        for (id, heading) in &after.headings {
            if before.headings.get(id) != Some(heading) {
                self.repo.upsert_heading(heading).await?;
            }
        }

        // Tasks.
        for (id, task) in &after.tasks {
            if before.tasks.get(id) != Some(task) {
                self.repo.upsert_task(task.created_by, task).await?;
            }
        }

        // Heading trash links (headings and tasks already upserted for FK integrity).
        for (heading_id, task_ids) in &after.heading_trash_links {
            if before.heading_trash_links.get(heading_id) != Some(task_ids) {
                self.repo
                    .set_heading_trash_links(*heading_id, task_ids)
                    .await?;
            }
        }
        for heading_id in before.heading_trash_links.keys() {
            if !after.heading_trash_links.contains_key(heading_id) {
                self.repo.clear_heading_trash_links(*heading_id).await?;
            }
        }

        // Checklist items.
        for (id, item) in &after.checklist_items {
            if before.checklist_items.get(id) != Some(item) {
                self.repo.upsert_checklist_item(item).await?;
            }
        }
        for id in before.checklist_items.keys() {
            if !after.checklist_items.contains_key(id) {
                self.repo.delete_checklist_item(*id).await?;
            }
        }

        // Reminders.
        for (id, rem) in &after.reminders {
            if before.reminders.get(id) != Some(rem) {
                self.repo.upsert_reminder(rem).await?;
            }
        }
        for id in before.reminders.keys() {
            if !after.reminders.contains_key(id) {
                self.repo.delete_reminder(*id).await?;
            }
        }

        // Repeat templates.
        for (id, tpl) in &after.repeat_templates {
            if before.repeat_templates.get(id) != Some(tpl) {
                self.repo
                    .upsert_repeat_template(tpl.created_by, tpl)
                    .await?;
            }
        }
        for id in before.repeat_templates.keys() {
            if !after.repeat_templates.contains_key(id) {
                self.repo.delete_repeat_template(*id).await?;
            }
        }

        // External refs.
        for (id, ext) in &after.external_refs {
            if before.external_refs.get(id) != Some(ext) {
                self.repo.upsert_external_ref(ext).await?;
            }
        }
        for id in before.external_refs.keys() {
            if !after.external_refs.contains_key(id) {
                self.repo.delete_external_ref(*id).await?;
            }
        }

        // UserTaskPlans.
        for (key, plan) in &after.user_task_plans {
            if before.user_task_plans.get(key) != Some(plan) {
                self.repo.upsert_user_task_plan(plan).await?;
            }
        }
        for &(uid, tid) in before.user_task_plans.keys() {
            if !after.user_task_plans.contains_key(&(uid, tid)) {
                self.repo.delete_user_task_plan(uid, tid).await?;
            }
        }

        // OrderEntries.
        for (key, entry) in &after.order_entries {
            if before.order_entries.get(key) != Some(entry) {
                self.repo.upsert_order_entry(actor_id, entry).await?;
            }
        }
        for &(ctx, item_id) in before.order_entries.keys() {
            if !after.order_entries.contains_key(&(ctx, item_id)) {
                self.repo.delete_order_entry(actor_id, ctx, item_id).await?;
            }
        }

        // Deletions of Tasks, Headings, Projects, Areas (reverse FK order).
        for id in before.tasks.keys() {
            if !after.tasks.contains_key(id) {
                self.repo.delete_task(*id).await?;
            }
        }
        for id in before.headings.keys() {
            if !after.headings.contains_key(id) {
                self.repo.delete_heading(*id).await?;
            }
        }
        for id in before.projects.keys() {
            if !after.projects.contains_key(id) {
                self.repo.delete_project(*id).await?;
            }
        }
        for id in before.areas.keys() {
            if !after.areas.contains_key(id) {
                self.repo.delete_area(*id).await?;
            }
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn persist_field_clock_diff(
        &self,
        before_workspace: &WorkspaceState,
        before_clocks: &BTreeMap<(EntityKind, Uuid, FieldKey), FieldStamp>,
        after_clocks: &BTreeMap<(EntityKind, Uuid, FieldKey), FieldStamp>,
        before_tombstones: &BTreeMap<(EntityKind, Uuid), TombstoneRecord>,
        after_tombstones: &BTreeMap<(EntityKind, Uuid), TombstoneRecord>,
        actor_id: ActorId,
        op_id: OpId,
    ) -> Result<(), SyncError> {
        let mut updates = Vec::new();

        for (&(kind, entity_uuid, field_key), &stamp) in after_clocks {
            if before_clocks.get(&(kind, entity_uuid, field_key)) != Some(&stamp) {
                updates.push(FieldClock {
                    entity_type: kind.as_str().to_string(),
                    entity_id: entity_uuid.to_string(),
                    field_name: field_key_to_str(field_key).to_string(),
                    hlc_timestamp: stamp.timestamp_ms,
                    actor_id: stamp.actor_id,
                    op_id: stamp.op_id,
                });
            }
        }

        for (&(kind, entity_uuid), tombstone) in after_tombstones {
            if let Some(purged_at) = tombstone.purged_at {
                let previously_purged = before_tombstones
                    .get(&(kind, entity_uuid))
                    .and_then(|t| t.purged_at);
                if previously_purged != Some(purged_at) {
                    updates.push(FieldClock {
                        entity_type: kind.as_str().to_string(),
                        entity_id: entity_uuid.to_string(),
                        field_name: PURGED_AT_FIELD_NAME.to_string(),
                        hlc_timestamp: purged_at,
                        actor_id,
                        op_id,
                    });
                    if kind == EntityKind::Heading
                        && let Some(heading) = before_workspace
                            .headings
                            .get(&HeadingId::from_uuid(entity_uuid))
                    {
                        updates.push(FieldClock {
                            entity_type: kind.as_str().to_string(),
                            entity_id: entity_uuid.to_string(),
                            field_name: format!(
                                "{PURGED_PROJECT_FIELD_PREFIX}{}",
                                heading.project_id
                            ),
                            hlc_timestamp: purged_at,
                            actor_id,
                            op_id,
                        });
                    }
                }
            }
        }

        if !updates.is_empty() {
            self.repo.upsert_field_clocks(&updates).await?;
        }
        Ok(())
    }

    /// Resolves `scope_key`, `entity_type`, `entity_id`, and `fanout_scopes` for an accepted op.
    ///
    /// CRITICAL INVARIANT: `AssignPersonalPlan` and `ReorderItem` on `PersonalToday` ALWAYS
    /// route strictly to `user:{actor_id}` — NEVER to `area:*` or `project:*`.
    async fn resolve_op_routing(
        &self,
        actor_id: UserId,
        action: &DomainAction,
        after: &WorkspaceState,
        old_task_parent: Option<TaskParent>,
        old_heading_project: Option<ProjectId>,
    ) -> Result<OpRouting, SyncError> {
        let user_scope = user_scope_key(actor_id);

        if is_personal_plan_action(action) {
            let (entity_type, entity_id) = match action {
                DomainAction::AssignPersonalPlan {
                    user_id, task_id, ..
                } => (
                    EntityKind::UserTaskPlan.as_str().to_string(),
                    plan_entity_uuid(*user_id, *task_id).to_string(),
                ),
                DomainAction::ReorderItem {
                    context, item_id, ..
                } => (
                    EntityKind::OrderEntry.as_str().to_string(),
                    order_entity_uuid(*context, *item_id).to_string(),
                ),
                _ => unreachable!("checked by is_personal_plan_action"),
            };
            return Ok(OpRouting {
                scope_key: user_scope.clone(),
                entity_type,
                entity_id,
                fanout_scopes: vec![user_scope],
            });
        }

        match action {
            DomainAction::CreateTask {
                task_id, parent, ..
            } => {
                let effective_parent = after.tasks.get(task_id).map_or(*parent, |t| t.parent);
                Ok(task_parent_routing(
                    actor_id,
                    EntityKind::Task,
                    task_id.as_uuid(),
                    effective_parent,
                    None,
                ))
            }
            DomainAction::UpdateTaskContent { task_id, .. }
            | DomainAction::AssignDeadline { task_id, .. }
            | DomainAction::SetEffort { task_id, .. }
            | DomainAction::CompleteTask { task_id, .. }
            | DomainAction::CancelTask { task_id }
            | DomainAction::ReopenTask { task_id }
            | DomainAction::TrashTask { task_id }
            | DomainAction::RestoreTask { task_id } => {
                let parent = after.tasks.get(task_id).and_then(|t| t.parent);
                Ok(task_parent_routing(
                    actor_id,
                    EntityKind::Task,
                    task_id.as_uuid(),
                    parent,
                    None,
                ))
            }
            DomainAction::MoveTask {
                task_id, parent, ..
            } => {
                let new_parent = after.tasks.get(task_id).map_or(*parent, |t| t.parent);
                Ok(task_parent_routing(
                    actor_id,
                    EntityKind::Task,
                    task_id.as_uuid(),
                    new_parent,
                    old_task_parent,
                ))
            }
            DomainAction::LogCompleted {
                task_ids,
                project_ids,
            } => {
                let mut scopes = Vec::new();
                let mut primary: Option<String> = None;
                for &pid in project_ids {
                    let s = project_scope_key(pid);
                    if primary.is_none() {
                        primary = Some(s.clone());
                    }
                    push_unique(&mut scopes, s);
                }
                for &tid in task_ids {
                    if let Some(parent) = after.tasks.get(&tid).and_then(|t| t.parent)
                        && let Some(s) = parent_scope_key(parent)
                    {
                        if primary.is_none() {
                            primary = Some(s.clone());
                        }
                        push_unique(&mut scopes, s);
                    }
                }
                push_unique(&mut scopes, user_scope.clone());
                let scope_key = primary.unwrap_or_else(|| user_scope.clone());
                let (entity_type, entity_id) = if let Some(&tid) = task_ids.first() {
                    (EntityKind::Task.as_str().to_string(), tid.to_string())
                } else if let Some(&pid) = project_ids.first() {
                    (EntityKind::Project.as_str().to_string(), pid.to_string())
                } else {
                    ("workspace".to_string(), actor_id.to_string())
                };
                Ok(OpRouting {
                    scope_key,
                    entity_type,
                    entity_id,
                    fanout_scopes: scopes,
                })
            }
            DomainAction::PurgeTrashed { target } => match target {
                PurgeTarget::Task(tid) => Ok(task_parent_routing(
                    actor_id,
                    EntityKind::Task,
                    tid.as_uuid(),
                    old_task_parent,
                    None,
                )),
                PurgeTarget::Project(pid) => {
                    let pscope = project_scope_key(*pid);
                    Ok(OpRouting {
                        scope_key: pscope.clone(),
                        entity_type: EntityKind::Project.as_str().to_string(),
                        entity_id: pid.to_string(),
                        fanout_scopes: vec![pscope, user_scope],
                    })
                }
                PurgeTarget::Heading(hid) => {
                    let (scope_key, fanout_scopes) = match old_heading_project {
                        Some(pid) => {
                            let ps = project_scope_key(pid);
                            (ps.clone(), vec![ps, user_scope])
                        }
                        None => (user_scope.clone(), vec![user_scope]),
                    };
                    Ok(OpRouting {
                        scope_key,
                        entity_type: EntityKind::Heading.as_str().to_string(),
                        entity_id: hid.to_string(),
                        fanout_scopes,
                    })
                }
            },
            DomainAction::ConvertTaskToProject { new_project_id, .. } => {
                let pscope = project_scope_key(*new_project_id);
                let mut fanout = vec![pscope.clone()];
                if let Some(area_id) = after.projects.get(new_project_id).and_then(|p| p.area_id) {
                    push_unique(&mut fanout, area_scope_key(area_id));
                }
                if let Some(old_parent) = old_task_parent
                    && let Some(old_scope) = parent_scope_key(old_parent)
                {
                    push_unique(&mut fanout, old_scope);
                }
                push_unique(&mut fanout, user_scope);
                Ok(OpRouting {
                    scope_key: pscope,
                    entity_type: EntityKind::Project.as_str().to_string(),
                    entity_id: new_project_id.to_string(),
                    fanout_scopes: fanout,
                })
            }
            DomainAction::CreateProject { project_id, .. }
            | DomainAction::UpdateProject { project_id, .. }
            | DomainAction::CompleteProject { project_id } => {
                let pscope = project_scope_key(*project_id);
                let mut fanout = vec![pscope.clone()];
                if let Some(area_id) = after.projects.get(project_id).and_then(|p| p.area_id) {
                    push_unique(&mut fanout, area_scope_key(area_id));
                }
                push_unique(&mut fanout, user_scope);
                Ok(OpRouting {
                    scope_key: pscope,
                    entity_type: EntityKind::Project.as_str().to_string(),
                    entity_id: project_id.to_string(),
                    fanout_scopes: fanout,
                })
            }
            DomainAction::CreateArea { area_id, .. } | DomainAction::UpdateArea { area_id, .. } => {
                let ascope = area_scope_key(*area_id);
                Ok(OpRouting {
                    scope_key: ascope.clone(),
                    entity_type: EntityKind::Area.as_str().to_string(),
                    entity_id: area_id.to_string(),
                    fanout_scopes: vec![ascope, user_scope],
                })
            }
            DomainAction::CreateHeading {
                heading_id,
                project_id,
                ..
            } => {
                let pscope = project_scope_key(*project_id);
                Ok(OpRouting {
                    scope_key: pscope.clone(),
                    entity_type: EntityKind::Heading.as_str().to_string(),
                    entity_id: heading_id.to_string(),
                    fanout_scopes: vec![pscope, user_scope],
                })
            }
            DomainAction::RenameHeading { heading_id, .. }
            | DomainAction::ArchiveHeading { heading_id }
            | DomainAction::UnarchiveHeading { heading_id }
            | DomainAction::TrashHeading { heading_id, .. }
            | DomainAction::RestoreHeading { heading_id } => {
                let pid = after
                    .headings
                    .get(heading_id)
                    .map(|h| h.project_id)
                    .or(old_heading_project);
                let (scope_key, fanout) = match pid {
                    Some(p) => {
                        let ps = project_scope_key(p);
                        (ps.clone(), vec![ps, user_scope])
                    }
                    None => (user_scope.clone(), vec![user_scope]),
                };
                Ok(OpRouting {
                    scope_key,
                    entity_type: EntityKind::Heading.as_str().to_string(),
                    entity_id: heading_id.to_string(),
                    fanout_scopes: fanout,
                })
            }
            DomainAction::UpsertChecklistItem {
                item_id, task_id, ..
            } => {
                let parent = after.tasks.get(task_id).and_then(|t| t.parent);
                Ok(task_parent_routing(
                    actor_id,
                    EntityKind::ChecklistItem,
                    item_id.as_uuid(),
                    parent,
                    None,
                ))
            }
            DomainAction::ToggleChecklistItem { item_id, .. }
            | DomainAction::DeleteChecklistItem { item_id } => {
                let parent = after
                    .checklist_items
                    .get(item_id)
                    .and_then(|ci| after.tasks.get(&ci.task_id))
                    .or_else(|| after.tasks.values().next())
                    .and_then(|t| t.parent);
                Ok(task_parent_routing(
                    actor_id,
                    EntityKind::ChecklistItem,
                    item_id.as_uuid(),
                    parent,
                    None,
                ))
            }
            DomainAction::DeleteTag { .. } | DomainAction::UpsertTag { .. } => {
                unreachable!("tag writes use the atomic tag path");
            }
            DomainAction::SetItemTags { target, .. } => match target {
                TagTarget::Task(tid) => {
                    let parent = after.tasks.get(tid).and_then(|t| t.parent);
                    Ok(task_parent_routing(
                        actor_id,
                        EntityKind::Task,
                        tid.as_uuid(),
                        parent,
                        None,
                    ))
                }
                TagTarget::Project(pid) => {
                    let pscope = project_scope_key(*pid);
                    Ok(OpRouting {
                        scope_key: pscope.clone(),
                        entity_type: EntityKind::Project.as_str().to_string(),
                        entity_id: pid.to_string(),
                        fanout_scopes: vec![pscope, user_scope],
                    })
                }
                TagTarget::Area(aid) => {
                    let ascope = area_scope_key(*aid);
                    Ok(OpRouting {
                        scope_key: ascope.clone(),
                        entity_type: EntityKind::Area.as_str().to_string(),
                        entity_id: aid.to_string(),
                        fanout_scopes: vec![ascope, user_scope],
                    })
                }
            },
            DomainAction::ReorderItem {
                context, item_id, ..
            } => {
                let entity_id = order_entity_uuid(*context, *item_id).to_string();
                let (scope_key, fanout_scopes) = match context {
                    OrderContext::Project(pid) => {
                        let s = project_scope_key(*pid);
                        (s.clone(), vec![s, user_scope])
                    }
                    OrderContext::Heading(hid) => match after.headings.get(hid) {
                        Some(h) => {
                            let s = project_scope_key(h.project_id);
                            (s.clone(), vec![s, user_scope])
                        }
                        None => (user_scope.clone(), vec![user_scope]),
                    },
                    OrderContext::Area(aid) => {
                        let s = area_scope_key(*aid);
                        (s.clone(), vec![s, user_scope])
                    }
                    OrderContext::Checklist(tid) => {
                        let parent = after.tasks.get(tid).and_then(|t| t.parent);
                        return Ok(task_parent_routing(
                            actor_id,
                            EntityKind::OrderEntry,
                            order_entity_uuid(*context, *item_id),
                            parent,
                            None,
                        ));
                    }
                    OrderContext::Inbox | OrderContext::Tags | OrderContext::PersonalToday(_) => {
                        (user_scope.clone(), vec![user_scope])
                    }
                };
                Ok(OpRouting {
                    scope_key,
                    entity_type: EntityKind::OrderEntry.as_str().to_string(),
                    entity_id,
                    fanout_scopes,
                })
            }
            DomainAction::UpsertReminder {
                reminder_id,
                task_id,
                ..
            } => {
                let parent = after.tasks.get(task_id).and_then(|t| t.parent);
                Ok(task_parent_routing(
                    actor_id,
                    EntityKind::Reminder,
                    reminder_id.as_uuid(),
                    parent,
                    None,
                ))
            }
            DomainAction::DismissReminder { reminder_id }
            | DomainAction::SnoozeReminder { reminder_id, .. } => {
                let parent = after
                    .reminders
                    .get(reminder_id)
                    .and_then(|r| after.tasks.get(&r.task_id))
                    .and_then(|t| t.parent);
                Ok(task_parent_routing(
                    actor_id,
                    EntityKind::Reminder,
                    reminder_id.as_uuid(),
                    parent,
                    None,
                ))
            }
            DomainAction::UpsertRepeatTemplate {
                template_id,
                parent,
                ..
            } => Ok(task_parent_routing(
                actor_id,
                EntityKind::RepeatTemplate,
                template_id.as_uuid(),
                *parent,
                None,
            )),
            DomainAction::PauseRepeatTemplate { template_id, .. }
            | DomainAction::StopRepeatTemplate { template_id } => {
                let parent = after
                    .repeat_templates
                    .get(template_id)
                    .and_then(|t| t.parent);
                Ok(task_parent_routing(
                    actor_id,
                    EntityKind::RepeatTemplate,
                    template_id.as_uuid(),
                    parent,
                    None,
                ))
            }
            DomainAction::UpsertExternalRef {
                external_ref_id,
                task_id,
                ..
            } => {
                let parent = after.tasks.get(task_id).and_then(|t| t.parent);
                Ok(task_parent_routing(
                    actor_id,
                    EntityKind::ExternalRef,
                    external_ref_id.as_uuid(),
                    parent,
                    None,
                ))
            }
            DomainAction::AssignPersonalPlan { .. } => {
                unreachable!("handled by personal plan guard above")
            }
        }
    }
}

struct OpRouting {
    scope_key: String,
    entity_type: String,
    entity_id: String,
    fanout_scopes: Vec<String>,
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.iter().any(|existing| existing == &item) {
        list.push(item);
    }
}

fn parent_scope_key(parent: TaskParent) -> Option<String> {
    match parent {
        TaskParent::Project { project_id, .. } => Some(project_scope_key(project_id)),
        TaskParent::Area(area_id) => Some(area_scope_key(area_id)),
    }
}

fn task_parent_routing(
    actor_id: UserId,
    entity_kind: EntityKind,
    entity_uuid: Uuid,
    parent: Option<TaskParent>,
    secondary_parent: Option<TaskParent>,
) -> OpRouting {
    let user_scope = user_scope_key(actor_id);
    let mut fanout = Vec::new();
    let scope_key = match parent.and_then(parent_scope_key) {
        Some(s) => {
            push_unique(&mut fanout, s.clone());
            s
        }
        None => user_scope.clone(),
    };
    if let Some(sec) = secondary_parent.and_then(parent_scope_key) {
        push_unique(&mut fanout, sec);
    }
    push_unique(&mut fanout, user_scope);

    OpRouting {
        scope_key,
        entity_type: entity_kind.as_str().to_string(),
        entity_id: entity_uuid.to_string(),
        fanout_scopes: fanout,
    }
}

fn action_tag_ids(action: &DomainAction) -> Option<&[TagId]> {
    match action {
        DomainAction::CreateArea { tag_ids, .. }
        | DomainAction::CreateProject { tag_ids, .. }
        | DomainAction::CreateTask { tag_ids, .. }
        | DomainAction::SetItemTags { tag_ids, .. } => Some(tag_ids),
        _ => None,
    }
}

fn action_tag_ids_mut(action: &mut DomainAction) -> Option<&mut Vec<TagId>> {
    match action {
        DomainAction::CreateArea { tag_ids, .. }
        | DomainAction::CreateProject { tag_ids, .. }
        | DomainAction::CreateTask { tag_ids, .. }
        | DomainAction::SetItemTags { tag_ids, .. } => Some(tag_ids),
        _ => None,
    }
}

fn push_rejection(
    rejected: &mut Vec<RejectedOp>,
    acks: &mut Vec<SyncPushAck>,
    op_id: OpId,
    err: ApiError,
) {
    rejected.push(RejectedOp {
        op_id,
        code: err.code.clone(),
        reason: err.message.clone(),
    });
    acks.push(SyncPushAck {
        op_id,
        server_seq: 0,
        status: PushOpStatus::Rejected,
        error: Some(err),
    });
}

fn parse_authorized_containers(scopes: &[String]) -> (BTreeSet<AreaId>, BTreeSet<ProjectId>) {
    let mut areas = BTreeSet::new();
    let mut projects = BTreeSet::new();
    for scope in scopes {
        if let Some(raw) = scope.strip_prefix("area:")
            && let Ok(id) = AreaId::from_str(raw)
        {
            areas.insert(id);
        } else if let Some(raw) = scope.strip_prefix("project:")
            && let Ok(id) = ProjectId::from_str(raw)
        {
            projects.insert(id);
        }
    }
    (areas, projects)
}

const fn field_key_to_str(key: FieldKey) -> &'static str {
    match key {
        FieldKey::Title => "title",
        FieldKey::Name => "name",
        FieldKey::Text => "text",
        FieldKey::Notes => "notes",
        FieldKey::Deadline => "deadline",
        FieldKey::EffortMinutes => "effort_minutes",
        FieldKey::AssigneeId => "assignee_id",
        FieldKey::Parent => "parent",
        FieldKey::AreaId => "area_id",
        FieldKey::ProjectId => "project_id",
        FieldKey::Processing => "processing",
        FieldKey::Lifecycle => "lifecycle",
        FieldKey::Completed => "completed",
        FieldKey::LoggedAt => "logged_at",
        FieldKey::TrashedAt => "trashed_at",
        FieldKey::ArchivedAt => "archived_at",
        FieldKey::Planning => "planning",
        FieldKey::EveningIntent => "evening_intent",
        FieldKey::TodayOrder => "today_order",
        FieldKey::SourceUrl => "source_url",
        FieldKey::TagIds => "tag_ids",
        FieldKey::ParentId => "parent_id",
        FieldKey::ShortcutSlot => "shortcut_slot",
        FieldKey::Position => "position",
        FieldKey::Time => "time",
        FieldKey::Timezone => "timezone",
        FieldKey::ReminderState => "reminder_state",
        FieldKey::TargetKind => "target_kind",
        FieldKey::Mode => "mode",
        FieldKey::Cadence => "cadence",
        FieldKey::DeadlineOffsetDays => "deadline_offset_days",
        FieldKey::ReminderTime => "reminder_time",
        FieldKey::EndDate => "end_date",
        FieldKey::Paused => "paused",
        FieldKey::StoppedAt => "stopped_at",
        FieldKey::Provider => "provider",
        FieldKey::ExternalId => "external_id",
        FieldKey::ExternalUrl => "external_url",
        FieldKey::RemoteStatus => "remote_status",
        FieldKey::SyncMode => "sync_mode",
        FieldKey::LastSyncedAt => "last_synced_at",
        FieldKey::Deleted => "deleted",
        FieldKey::CreatedMeta => "created_meta",
        FieldKey::UpdatedMeta => "updated_meta",
    }
}

fn parse_field_key(raw: &str) -> Option<FieldKey> {
    match raw {
        "title" => Some(FieldKey::Title),
        "name" => Some(FieldKey::Name),
        "text" => Some(FieldKey::Text),
        "notes" => Some(FieldKey::Notes),
        "deadline" => Some(FieldKey::Deadline),
        "effort_minutes" => Some(FieldKey::EffortMinutes),
        "assignee_id" => Some(FieldKey::AssigneeId),
        "parent" => Some(FieldKey::Parent),
        "area_id" => Some(FieldKey::AreaId),
        "project_id" => Some(FieldKey::ProjectId),
        "processing" => Some(FieldKey::Processing),
        "lifecycle" => Some(FieldKey::Lifecycle),
        "completed" => Some(FieldKey::Completed),
        "logged_at" => Some(FieldKey::LoggedAt),
        "trashed_at" => Some(FieldKey::TrashedAt),
        "archived_at" => Some(FieldKey::ArchivedAt),
        "planning" => Some(FieldKey::Planning),
        "evening_intent" => Some(FieldKey::EveningIntent),
        "today_order" => Some(FieldKey::TodayOrder),
        "source_url" => Some(FieldKey::SourceUrl),
        "tag_ids" => Some(FieldKey::TagIds),
        "parent_id" => Some(FieldKey::ParentId),
        "shortcut_slot" => Some(FieldKey::ShortcutSlot),
        "position" => Some(FieldKey::Position),
        "time" => Some(FieldKey::Time),
        "timezone" => Some(FieldKey::Timezone),
        "reminder_state" => Some(FieldKey::ReminderState),
        "target_kind" => Some(FieldKey::TargetKind),
        "mode" => Some(FieldKey::Mode),
        "cadence" => Some(FieldKey::Cadence),
        "deadline_offset_days" => Some(FieldKey::DeadlineOffsetDays),
        "reminder_time" => Some(FieldKey::ReminderTime),
        "end_date" => Some(FieldKey::EndDate),
        "paused" => Some(FieldKey::Paused),
        "stopped_at" => Some(FieldKey::StoppedAt),
        "provider" => Some(FieldKey::Provider),
        "external_id" => Some(FieldKey::ExternalId),
        "external_url" => Some(FieldKey::ExternalUrl),
        "remote_status" => Some(FieldKey::RemoteStatus),
        "sync_mode" => Some(FieldKey::SyncMode),
        "last_synced_at" => Some(FieldKey::LastSyncedAt),
        "deleted" => Some(FieldKey::Deleted),
        "created_meta" => Some(FieldKey::CreatedMeta),
        "updated_meta" => Some(FieldKey::UpdatedMeta),
        _ => None,
    }
}
